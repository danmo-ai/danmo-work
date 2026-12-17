package runtime

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"testing"
	"time"

	"danmo-work/core/adapter/llm"
	"danmo-work/core/domain"
	"danmo-work/core/runtime/permission"
	"danmo-work/core/runtime/tool"
	"danmo-work/core/runtime/tool/builtin"
	"danmo-work/core/service"
	sqlitestore "danmo-work/core/store/sqlite"
	"danmo-work/core/store/turnlog"
)

type traceToolHandler struct {
	name       string
	delay      time.Duration
	cancel     context.CancelFunc
	risk       domain.RiskLevel
	content    string
	err        error
	panicValue any
}

func (h *traceToolHandler) Name() string { return h.name }
func (h *traceToolHandler) RiskLevel() domain.RiskLevel {
	if h.risk != "" {
		return h.risk
	}
	return domain.RiskLow
}
func (h *traceToolHandler) Describe(map[string]any) string { return h.name }
func (h *traceToolHandler) Schema() domain.ToolSchema {
	return domain.ToolSchema{Name: h.name, Description: h.name, Parameters: map[string]any{"type": "object"}}
}
func (h *traceToolHandler) Execute(ctx context.Context, _ map[string]any) (domain.ToolResult, error) {
	if h.cancel != nil {
		h.cancel()
	}
	if h.delay > 0 {
		select {
		case <-time.After(h.delay):
		case <-ctx.Done():
			return domain.ToolResult{}, ctx.Err()
		}
	}
	if h.cancel != nil {
		<-ctx.Done()
		return domain.ToolResult{}, ctx.Err()
	}
	if h.panicValue != nil {
		panic(h.panicValue)
	}
	if h.err != nil {
		return domain.ToolResult{}, h.err
	}
	if h.content != "" {
		return domain.ToolResult{Content: h.content}, nil
	}
	return domain.ToolResult{Content: h.name + "-ok"}, nil
}

type traceTurnResult struct {
	trace RunTrace
	err   error
}

type traceRunSettings struct {
	doomThreshold  int
	maxSteps       int
	compaction     bool
	autoApprove    bool
	permissionMode domain.PermissionMode
	approval       approvalGate
	contextWindow  int
	maxLLMFailures int
	claimSteers    func() []Message
}

func runTraceTurn(t *testing.T, mock *llm.MockClient, handlers ...tool.Handler) traceTurnResult {
	t.Helper()
	return runTraceTurnWithSettings(t, mock, traceRunSettings{maxSteps: 5, autoApprove: true, permissionMode: domain.PermModeAuto}, handlers...)
}

func runTraceTurnWithSettings(t *testing.T, mock *llm.MockClient, settings traceRunSettings, handlers ...tool.Handler) traceTurnResult {
	t.Helper()
	provider := NewTraceLLMProvider(mock)
	stream := NewTraceEventStream(NewStreamEventManager(nil))
	registry := tool.NewRegistry()
	for _, handler := range handlers {
		registry.Register(handler)
	}
	if settings.maxSteps == 0 {
		settings.maxSteps = 5
	}
	if settings.permissionMode == "" {
		settings.permissionMode = domain.PermModeAuto
	}
	if settings.maxLLMFailures == 0 {
		settings.maxLLMFailures = 1
	}
	store := &testConfigStore{cfg: &domain.ConfigFile{Runtime: domain.ConfigRuntimeSection{
		AutoApprove: settings.autoApprove,
		Turn: domain.ConfigTurnSection{
			DoomLoopThreshold: settings.doomThreshold,
			MaxStepsDefault:   settings.maxSteps,
			MaxLLMFailures:    settings.maxLLMFailures,
		},
		Compaction: domain.ConfigCompactionSection{
			Enabled:             settings.compaction,
			TriggerRatio:        0.5,
			LowWaterRatio:       0.5,
			ToolTruncate:        100,
			KeepRecentToolSteps: 1,
		},
	}}}
	store.cfg.Runtime.PermissionMode = settings.permissionMode
	runner := NewTurnRunner(provider, stream, permission.NewGate(nil), registry, store)
	runner.Approval = settings.approval
	if settings.contextWindow > 0 {
		store.cfg.LLM.Models = []domain.ModelConfig{{Model: "mock/model", ContextWindow: settings.contextWindow, MaxOutput: 100}}
		limits := NewModelConfigRegistry()
		limits.SetModels(store.cfg.LLM.Models)
		runner.ModelLimits = limits
	}
	trace := CaptureRunTrace(provider, stream)
	trace.TurnStatus = map[string]string{}
	trace.SessionStatus = map[string]string{}
	trace.Approvals = map[string]string{}
	runner.Log = func(typ string, data map[string]any) {
		trace.TurnLog = append(trace.TurnLog, TraceTurnLogEntry{Type: typ, Data: data})
	}
	report, _, err := runner.Run(context.Background(), TurnContext{
		SessionID: "session-1", TurnID: "turn-1", Model: "mock/model",
		Agent: domain.Agent{ID: "agent-1"}, MaxSteps: settings.maxSteps,
		Messages: []Message{{Role: RoleUser, Content: "hi"}}, ClaimSteers: settings.claimSteers,
	})
	trace.TurnStatus["turn-1"] = string(turnStatus(err, report))
	status := turnStatus(err, report)
	trace.SessionStatus["session-1"] = string(domain.SessionStatusCompleted)
	if status != domain.TurnCompleted {
		trace.SessionStatus["session-1"] = string(domain.SessionStatusFailed)
	}
	recorded := CaptureRunTrace(provider, stream)
	trace.Exchanges = recorded.Exchanges
	trace.Events = recorded.Events
	for i := range trace.Events {
		trace.Events[i].CreatedAt = time.Time{}
	}
	return traceTurnResult{trace: trace, err: err}
}
func TestParallelToolsTraceFixture(t *testing.T) {
	mock := llm.NewMock().AddParallelToolCalls(
		llm.ParallelCall{Name: "tool_a", Args: map[string]any{}},
		llm.ParallelCall{Name: "tool_b", Args: map[string]any{}},
	).AddText("done")
	result := runTraceTurn(t, mock,
		&traceToolHandler{name: "tool_a", delay: 30 * time.Millisecond},
		&traceToolHandler{name: "tool_b", delay: time.Millisecond},
	)
	if result.err != nil {
		t.Fatal(result.err)
	}
	compareOrWriteTraceFixture(t, "turn-parallel-tools.json", result.trace)
}

func TestCancelDuringToolTraceFixture(t *testing.T) {
	mock := llm.NewMock().AddToolCall("tool_wait", map[string]any{})
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	result := runTraceTurnWithContext(t, ctx, mock, &traceToolHandler{name: "tool_wait", cancel: cancel})
	if !errors.Is(result.err, context.Canceled) {
		t.Fatalf("expected cancellation, got %v", result.err)
	}
	compareOrWriteTraceFixture(t, "turn-cancel-tool.json", result.trace)
}

func runTraceTurnWithContext(t *testing.T, ctx context.Context, mock *llm.MockClient, handlers ...tool.Handler) traceTurnResult {
	t.Helper()
	provider := NewTraceLLMProvider(mock)
	stream := NewTraceEventStream(NewStreamEventManager(nil))
	registry := tool.NewRegistry()
	for _, handler := range handlers {
		registry.Register(handler)
	}
	store := &testConfigStore{cfg: &domain.ConfigFile{Runtime: domain.ConfigRuntimeSection{AutoApprove: true}}}
	store.cfg.Runtime.PermissionMode = domain.PermModeAuto
	runner := NewTurnRunner(provider, stream, permission.NewGate(nil), registry, store)
	trace := CaptureRunTrace(provider, stream)
	trace.TurnStatus = map[string]string{}
	trace.SessionStatus = map[string]string{}
	trace.Approvals = map[string]string{}
	runner.Log = func(typ string, data map[string]any) {
		trace.TurnLog = append(trace.TurnLog, TraceTurnLogEntry{Type: typ, Data: data})
	}
	_, _, err := runner.Run(ctx, TurnContext{
		SessionID: "session-1", TurnID: "turn-1", Model: "mock/model", Agent: domain.Agent{ID: "agent-1"},
		Messages: []Message{{Role: RoleUser, Content: "hi"}},
	})
	trace.TurnStatus["turn-1"] = "cancelled"
	trace.SessionStatus["session-1"] = "completed"
	recorded := CaptureRunTrace(provider, stream)
	trace.Exchanges = recorded.Exchanges
	trace.Events = recorded.Events
	for i := range trace.Events {
		trace.Events[i].CreatedAt = time.Time{}
	}
	return traceTurnResult{trace: trace, err: err}
}

var traceCurrentTime = regexp.MustCompile("Current time: [^)]+")
var traceWorkingDirectory = regexp.MustCompile(`Working directory: .*?\\n`)

func compareOrWriteTraceFixture(t *testing.T, name string, trace RunTrace) {
	for i := range trace.Exchanges {
		trace.Exchanges[i].Request = traceCurrentTime.ReplaceAll(trace.Exchanges[i].Request, []byte("Current time: <normalized>"))
		trace.Exchanges[i].Request = traceWorkingDirectory.ReplaceAll(trace.Exchanges[i].Request, []byte("Working directory: <normalized>"))
		trace.Exchanges[i].Response = traceCurrentTime.ReplaceAll(trace.Exchanges[i].Response, []byte("Current time: <normalized>"))
	}
	t.Helper()
	actual, err := json.MarshalIndent(trace, "", "  ")
	if err != nil {
		t.Fatal(err)
	}
	actual = append(actual, '\n')
	path := "../../../danmo-agent/tests/fixtures/" + name
	if os.Getenv("UPDATE_TRACE_FIXTURES") == "1" {
		if err := os.WriteFile(path, actual, 0o644); err != nil {
			t.Fatal(err)
		}
		return
	}
	expected, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	if string(expected) != string(actual) {
		t.Fatalf("trace fixture %s differs\nexpected:\n%s\nactual:\n%s", name, expected, actual)
	}
}

func TestRecoverRunningTraceFixture(t *testing.T) {
	st, err := sqlitestore.New(filepath.Join(t.TempDir(), "work.db"))
	if err != nil {
		t.Fatal(err)
	}
	turnLogStore := turnlog.NewTurnLogStore(st.TurnLogs())
	turnLogs := service.NewTurnLogManager(turnLogStore)
	turns := service.NewTurnManager(st.Turns())
	approvals := service.NewApprovalManager(st.Approvals())
	sessions := service.NewSessionManager(st, nil, nil)
	stream := NewTraceEventStream(NewStreamEventManager(st.StreamEvents()))
	engine := &Engine{turns: turns, turnLog: turnLogs, approvals: approvals, sessions: sessions, stream: stream}
	ctx := context.Background()
	if err := st.Sessions().Create(ctx, domain.Session{ID: "session-1", AgentID: "agent-1", Content: "hi", Status: domain.SessionStatusActive}); err != nil {
		t.Fatal(err)
	}
	for _, turn := range []domain.TurnLog{
		{ID: "turn-nested", SessionID: "session-1", AgentID: "agent-1", Goal: "nested", Status: domain.TurnRunning},
		{ID: "turn-empty", SessionID: "session-1", AgentID: "agent-1", Goal: "empty", Status: domain.TurnRunning},
	} {
		if err := turns.Create(ctx, turn); err != nil {
			t.Fatal(err)
		}
	}
	if err := turnLogs.CreateNested("turn-nested", "session-1", "project-1", "agent-1", "nested"); err != nil {
		t.Fatal(err)
	}
	turnLogs.Append("turn-nested", "assistant", map[string]any{"tool_calls": []any{map[string]any{"id": "call-1", "name": "write", "arguments": map[string]any{}}}})
	if err := turnLogs.Create("turn-empty", "session-1", "project-1", "agent-1", "empty"); err != nil {
		t.Fatal(err)
	}
	if err := approvals.Create(ctx, domain.Approval{ID: "approval-1", SessionID: "session-1", TurnID: "turn-nested", ToolName: "write", Status: "pending"}); err != nil {
		t.Fatal(err)
	}

	engine.RecoverRunning(ctx)

	trace := RunTrace{Exchanges: []TraceLLMExchange{}, TurnLog: []TraceTurnLogEntry{}, TurnStatus: map[string]string{}, SessionStatus: map[string]string{}, Approvals: map[string]string{}}
	for _, id := range []string{"turn-nested", "turn-empty"} {
		turn, err := turns.Get(ctx, id)
		if err != nil {
			t.Fatal(err)
		}
		trace.TurnStatus[id] = string(turn.Status)
		for _, entry := range turnLogStore.ListEntries(id) {
			trace.TurnLog = append(trace.TurnLog, TraceTurnLogEntry{TurnID: id, Type: entry.Type, Data: entry.Data})
		}
	}
	session, err := sessions.Get(ctx, "session-1")
	if err != nil {
		t.Fatal(err)
	}
	trace.SessionStatus["session-1"] = string(session.Status)
	approval, err := approvals.Get(ctx, "approval-1")
	if err != nil {
		t.Fatal(err)
	}
	trace.Approvals["approval-1"] = approval.Status
	trace.Events = stream.Events()
	for i := range trace.Events {
		trace.Events[i].CreatedAt = time.Time{}
	}
	compareOrWriteTraceFixture(t, "recover-nested-empty-approval.json", trace)
}

func TestResumeTurnTraceFixture(t *testing.T) {
	st, err := sqlitestore.New(filepath.Join(t.TempDir(), "work.db"))
	if err != nil {
		t.Fatal(err)
	}
	mock := llm.NewMock().AddText("resumed")
	provider := NewTraceLLMProvider(mock)
	stream := NewTraceEventStream(NewStreamEventManager(st.StreamEvents()))
	turnLogStore := turnlog.NewTurnLogStore(st.TurnLogs())
	turnLogs := service.NewTurnLogManager(turnLogStore)
	turns := service.NewTurnManager(st.Turns())
	sessions := service.NewSessionManager(st, nil, mock)
	agents := service.NewAgentManager(t.TempDir())
	agent := domain.Agent{ID: "agent-1", Name: "Agent", SystemPrompt: "system", Steps: 5}
	if err := agents.Upsert(context.Background(), agent); err != nil {
		t.Fatal(err)
	}
	config := &testConfigStore{cfg: &domain.ConfigFile{Runtime: domain.ConfigRuntimeSection{AutoApprove: true}}}
	config.cfg.Runtime.PermissionMode = domain.PermModeAuto
	engine := NewEngine(
		sessions, turns, nil, service.NewApprovalManager(st.Approvals()), turnLogs, agents,
		service.NewSkillManager(t.TempDir()), builtin.NewKnowledge(), nil, provider, stream,
		turnlog.NewCheckpointStore(st.Checkpoints()), config, t.TempDir(),
	)
	ctx := context.Background()
	if err := st.Sessions().Create(ctx, domain.Session{ID: "session-1", AgentID: agent.ID, ModelID: "mock/model", Content: "hi", Status: domain.SessionStatusActive}); err != nil {
		t.Fatal(err)
	}
	if err := turns.Create(ctx, domain.TurnLog{ID: "turn-1", SessionID: "session-1", AgentID: agent.ID, Goal: "hi", Status: domain.TurnRunning}); err != nil {
		t.Fatal(err)
	}
	if err := turnLogs.Create("turn-1", "session-1", "project-1", agent.ID, "hi"); err != nil {
		t.Fatal(err)
	}
	turnLogs.Append("turn-1", "user", map[string]any{"content": "hi"})
	turnLogs.Append("turn-1", "assistant", map[string]any{"tool_calls": []any{map[string]any{"id": "call-1", "name": "write", "arguments": map[string]any{}}}})
	if err := turnlog.NewCheckpointStore(st.Checkpoints()).Save("session-1", &domain.CompactionCheckpoint{SessionID: "session-1", TurnID: "turn-1", Summary: "previous summary", TurnCount: 1}); err != nil {
		t.Fatal(err)
	}

	if err := engine.ResumeTurn(ctx, "session-1", "turn-1"); err != nil {
		t.Fatal(err)
	}
	deadline := time.Now().Add(3 * time.Second)
	for {
		turn, _ := turns.Get(ctx, "turn-1")
		if turn.Status != domain.TurnRunning {
			break
		}
		if time.Now().After(deadline) {
			t.Fatal("resume did not finish")
		}
		time.Sleep(10 * time.Millisecond)
	}

	trace := RunTrace{TurnStatus: map[string]string{}, SessionStatus: map[string]string{}, Approvals: map[string]string{}}
	turn, _ := turns.Get(ctx, "turn-1")
	trace.TurnStatus["turn-1"] = string(turn.Status)
	session, _ := sessions.Get(ctx, "session-1")
	trace.SessionStatus["session-1"] = string(session.Status)
	for _, entry := range turnLogStore.ListEntries("turn-1") {
		trace.TurnLog = append(trace.TurnLog, TraceTurnLogEntry{TurnID: "turn-1", Type: entry.Type, Data: entry.Data})
	}
	recorded := CaptureRunTrace(provider, stream)
	trace.Exchanges = recorded.Exchanges
	trace.Events = recorded.Events
	for i := range trace.Events {
		trace.Events[i].CreatedAt = time.Time{}
	}
	compareOrWriteTraceFixture(t, "resume-checkpoint-tool-pair.json", trace)
}

type traceApprovalGate struct{ reject bool }

func (g traceApprovalGate) WaitApproval(context.Context, string) (ApprovalOutcome, error) {
	return ApprovalOutcome{Approved: !g.reject, Scope: "once"}, nil
}
func (traceApprovalGate) CreateApproval(string, string, string, string, string, string) (string, error) {
	return "approval-1", nil
}

func TestApprovalTraceFixture(t *testing.T) {
	mock := llm.NewMock().AddToolCall("risky_tool", map[string]any{}).AddText("approved")
	result := runTraceTurnWithSettings(t, mock, traceRunSettings{
		maxSteps: 5, permissionMode: domain.PermModeInteractive, approval: traceApprovalGate{},
	}, &traceToolHandler{name: "risky_tool", risk: domain.RiskHigh})
	if result.err != nil {
		t.Fatal(result.err)
	}
	result.trace.Approvals["approval-1"] = "approved"
	compareOrWriteTraceFixture(t, "turn-approval.json", result.trace)
}

func TestCompactionTraceFixture(t *testing.T) {
	mock := llm.NewMock().AddToolCall("long_tool_one", map[string]any{}).AddToolCall("long_tool_two", map[string]any{}).AddText("done")
	result := runTraceTurnWithSettings(t, mock, traceRunSettings{
		maxSteps: 5, autoApprove: true, permissionMode: domain.PermModeAuto,
		compaction: true, contextWindow: 1_000,
	}, &traceToolHandler{name: "long_tool_one", content: strings.Repeat("x", 2_000)}, &traceToolHandler{name: "long_tool_two", content: strings.Repeat("y", 2_000)})
	if result.err != nil {
		t.Fatal(result.err)
	}
	compareOrWriteTraceFixture(t, "turn-compaction.json", result.trace)
}

func TestDoomLoopTraceFixture(t *testing.T) {
	mock := llm.NewMock().AddToolCall("loop_tool", map[string]any{}).AddToolCall("loop_tool", map[string]any{})
	result := runTraceTurnWithSettings(t, mock, traceRunSettings{
		maxSteps: 5, doomThreshold: 2, autoApprove: true, permissionMode: domain.PermModeAuto,
	}, &traceToolHandler{name: "loop_tool"})
	if result.err != nil {
		t.Fatal(result.err)
	}
	compareOrWriteTraceFixture(t, "turn-doom-loop.json", result.trace)
}

func TestSoftSteerTraceFixture(t *testing.T) {
	mock := llm.NewMock().AddText("initial").AddText("steered")
	claimed := false
	result := runTraceTurnWithSettings(t, mock, traceRunSettings{
		maxSteps: 5, autoApprove: true, permissionMode: domain.PermModeAuto,
		claimSteers: func() []Message {
			if claimed {
				return nil
			}
			claimed = true
			return []Message{{Content: "focus on the tests"}}
		},
	})
	if result.err != nil {
		t.Fatal(result.err)
	}
	compareOrWriteTraceFixture(t, "turn-soft-steer.json", result.trace)
}

func TestLLMFailureRetryTraceFixture(t *testing.T) {
	mock := llm.NewMock().AddError(errors.New("temporary llm failure")).AddText("recovered")
	result := runTraceTurnWithSettings(t, mock, traceRunSettings{
		maxSteps: 5, maxLLMFailures: 3, autoApprove: true, permissionMode: domain.PermModeAuto,
	})
	if result.err != nil {
		t.Fatal(result.err)
	}
	compareOrWriteTraceFixture(t, "turn-llm-failure-retry.json", result.trace)
}

func TestUnknownToolTraceFixture(t *testing.T) {
	mock := llm.NewMock().AddToolCall("missing_tool", map[string]any{}).AddText("handled")
	result := runTraceTurn(t, mock)
	if result.err != nil {
		t.Fatal(result.err)
	}
	compareOrWriteTraceFixture(t, "turn-unknown-tool.json", result.trace)
}

func TestApprovalRejectedTraceFixture(t *testing.T) {
	mock := llm.NewMock().AddToolCall("risky_tool", map[string]any{}).AddText("rejected")
	result := runTraceTurnWithSettings(t, mock, traceRunSettings{
		maxSteps: 5, permissionMode: domain.PermModeInteractive,
		approval: traceApprovalGate{reject: true},
	}, &traceToolHandler{name: "risky_tool", risk: domain.RiskHigh})
	if result.err != nil {
		t.Fatal(result.err)
	}
	result.trace.Approvals["approval-1"] = "rejected"
	compareOrWriteTraceFixture(t, "turn-approval-rejected.json", result.trace)
}

func TestAskUserSerialOrderingTraceFixture(t *testing.T) {
	mock := llm.NewMock().AddParallelToolCalls(
		llm.ParallelCall{Name: "background_tool", Args: map[string]any{}},
		llm.ParallelCall{Name: "ask_user", Args: map[string]any{}},
	).AddText("answered")
	result := runTraceTurn(t, mock,
		&traceToolHandler{name: "background_tool"},
		&traceToolHandler{name: "ask_user", content: "user answer"},
	)
	if result.err != nil {
		t.Fatal(result.err)
	}
	compareOrWriteTraceFixture(t, "turn-ask-user-serial.json", result.trace)
}

func TestToolPanicTraceFixture(t *testing.T) {
	mock := llm.NewMock().AddToolCall("panic_tool", map[string]any{}).AddText("recovered")
	result := runTraceTurn(t, mock, &traceToolHandler{name: "panic_tool", panicValue: "boom"})
	if result.err != nil {
		t.Fatal(result.err)
	}
	compareOrWriteTraceFixture(t, "turn-tool-panic.json", result.trace)
}

func TestAlternatingDoomLoopTraceFixture(t *testing.T) {
	mock := llm.NewMock()
	for i := 0; i < 8; i++ {
		if i%2 == 0 {
			mock.AddToolCall("tool_a", map[string]any{})
		} else {
			mock.AddToolCall("tool_b", map[string]any{})
		}
	}
	result := runTraceTurnWithSettings(t, mock, traceRunSettings{
		maxSteps: 10, doomThreshold: 2, autoApprove: true, permissionMode: domain.PermModeAuto,
	}, &traceToolHandler{name: "tool_a"}, &traceToolHandler{name: "tool_b"})
	if result.err != nil {
		t.Fatal(result.err)
	}
	compareOrWriteTraceFixture(t, "turn-alternating-doom.json", result.trace)
}

func TestDoomBatchCancellationTraceFixture(t *testing.T) {
	mock := llm.NewMock().AddToolCall("loop_tool", map[string]any{}).AddParallelToolCalls(
		llm.ParallelCall{Name: "loop_tool", Args: map[string]any{}},
		llm.ParallelCall{Name: "later_tool", Args: map[string]any{}},
	)
	result := runTraceTurnWithSettings(t, mock, traceRunSettings{
		maxSteps: 5, doomThreshold: 2, autoApprove: true, permissionMode: domain.PermModeAuto,
	}, &traceToolHandler{name: "loop_tool"}, &traceToolHandler{name: "later_tool"})
	if result.err != nil {
		t.Fatal(result.err)
	}
	compareOrWriteTraceFixture(t, "turn-doom-batch-cancel.json", result.trace)
}
func TestMaxStepsTraceFixture(t *testing.T) {
	mock := llm.NewMock().AddText("final response")
	result := runTraceTurnWithSettings(t, mock, traceRunSettings{
		maxSteps: 1, autoApprove: true, permissionMode: domain.PermModeAuto,
	})
	if result.err != nil {
		t.Fatal(result.err)
	}
	compareOrWriteTraceFixture(t, "turn-max-steps.json", result.trace)
}
