package llm

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"strings"
	"time"

	"danmo-work/core/adapter/llm/agentpb"
	"danmo-work/core/domain"
	"danmo-work/core/port"
	"github.com/google/uuid"
	"google.golang.org/grpc"
	"google.golang.org/grpc/credentials/insecure"
)

// AgentdClient is a transport-only LLMProvider backend. The Go TurnRunner and
// its event/recovery semantics remain authoritative during migration.
type AgentdClient struct {
	conn   *grpc.ClientConn
	client agentpb.LlmServiceClient
}

func NewAgentdClient(address string) (*AgentdClient, error) {
	conn, err := grpc.NewClient(address, grpc.WithTransportCredentials(insecure.NewCredentials()))
	if err != nil {
		return nil, fmt.Errorf("connect agentd: %w", err)
	}
	return &AgentdClient{conn: conn, client: agentpb.NewLlmServiceClient(conn)}, nil
}

func (c *AgentdClient) Close() error { return c.conn.Close() }

type agentChatOptions struct {
	providerID string
	provider   domain.LLMProviderConfig
	modelName  string
	effort     string
	effortCfg  *EffortConfig
	timeout    time.Duration
}

func (c *AgentdClient) chat(ctx context.Context, req port.LLMChatRequest, options agentChatOptions) (port.LLMChatResponse, error) {
	requestJSON, err := marshalAgentChatRequest(req, options)
	if err != nil {
		return port.LLMChatResponse{}, err
	}
	protocol := domain.NormalizeProtocol(options.provider.Provider)
	authStyle := "bearer"
	if protocol == domain.LLMProviderAnthropic {
		authStyle = "x_api_key"
	}
	reply, err := c.client.Chat(ctx, &agentpb.ChatRequest{
		CallId:          uuid.NewString(),
		ProviderId:      agentCatalogProviderID(options.providerID),
		ModelId:         agentCatalogModelID(options.providerID, options.modelName),
		RequestJson:     string(requestJSON),
		Credential:      options.provider.APIKey,
		BaseUrl:         options.provider.BaseURL,
		Protocol:        string(protocol),
		Dialect:         req.GenParams.ProtocolDialect,
		UpstreamModelId: req.Model,
		AuthStyle:       authStyle,
		TimeoutMs:       uint64(options.timeout.Milliseconds()),
	})
	if err != nil {
		if ctx.Err() != nil {
			return port.LLMChatResponse{}, ctx.Err()
		}
		return port.LLMChatResponse{}, err
	}
	if !reply.Ok {
		return port.LLMChatResponse{}, agentReplyError(reply, options.timeout)
	}
	return parseAgentChatResponse(reply)
}

// Sparse migration aliases: catalog identity is resolved independently from
// the upstream model ID, which always remains the user's configured value.
func agentCatalogProviderID(providerID string) string {
	switch providerID {
	case "qwen", "dashscope", "bailian":
		return "alibaba"
	case "moonshot", "kimi":
		return "moonshotai"
	case "zhipu", "zhipuai":
		return "zai"
	default:
		return providerID
	}
}

func agentCatalogModelID(providerID, modelID string) string {
	if providerID == "moonshot" || providerID == "kimi" {
		switch modelID {
		case "k3", "k3-256k", "kimi-for-coding":
			return "kimi-k3"
		}
	}
	return modelID
}

func agentReplyError(reply *agentpb.ChatResponse, timeout time.Duration) error {
	if reply.HttpStatus != 0 {
		body := reply.ErrorBodyJson
		if body == "" {
			body = reply.ErrorMessage
		}
		return classifyHTTPError(int(reply.HttpStatus), []byte(body))
	}
	if reply.ErrorKind == "timeout" {
		seconds := int(timeout / time.Second)
		return fmt.Errorf("LLM request timed out after %ds (raise runtime.turn.llm_http_timeout_sec for long reasoning): %s", seconds, reply.ErrorMessage)
	}
	if reply.ErrorKind == "cancelled" {
		return context.Canceled
	}
	if reply.ErrorMessage == "" {
		return fmt.Errorf("agentd chat failed")
	}
	return fmt.Errorf("%s", reply.ErrorMessage)
}

type AgentMigrationResult struct {
	SettingsJSON   string
	ResolvedJSON   string
	ParametersJSON string
}

// MigrateModel explicitly mirrors one existing provider/model into agentd
// settings. It is never called implicitly by Chat, so Go SQLite remains the
// sole authority until the caller chooses to switch its settings reads.
func (c *AgentdClient) RegisterTool(ctx context.Context, descriptor *agentpb.ToolDescriptor) error {
	_, err := agentpb.NewToolServiceClient(c.conn).RegisterTool(ctx, &agentpb.RegisterToolRequest{Descriptor_: descriptor})
	return err
}

func (c *AgentdClient) ListTools(ctx context.Context, scope string) (string, error) {
	reply, err := agentpb.NewToolServiceClient(c.conn).ListTools(ctx, &agentpb.ListToolsRequest{Scope: scope})
	if err != nil {
		return "", err
	}
	return reply.ToolsJson, nil
}

func (c *AgentdClient) MigrateModel(ctx context.Context, providerID, modelName string, cfg domain.LLMProviderConfig, dialect, upstreamModelID string) (*AgentMigrationResult, error) {
	settings := agentpb.NewModelSettingsServiceClient(c.conn)
	protocol := domain.NormalizeProtocol(cfg.Provider)
	authStyle := "bearer"
	if protocol == domain.LLMProviderAnthropic {
		authStyle = "x_api_key"
	}
	catalogProviderID := agentCatalogProviderID(providerID)
	secretRef := "provider/" + catalogProviderID + "/api-key"
	if cfg.ID != "" {
		secretRef = "provider/" + cfg.ID + "/api-key"
	}
	patch := &agentpb.ConnectionPatch{
		BaseUrl: stringPtr(cfg.BaseURL), SecretRef: stringPtr(secretRef),
		Protocol: stringPtr(string(protocol)), Dialect: stringPtr(dialect),
		UpstreamModelId: stringPtr(upstreamModelID), AuthStyle: stringPtr(authStyle),
	}
	if _, err := settings.ConfigureProvider(ctx, &agentpb.ConfigureProviderRequest{
		Scope: "default", ProviderId: catalogProviderID, Patch: patch,
	}); err != nil {
		return nil, fmt.Errorf("configure provider in agentd: %w", err)
	}
	enabled, err := settings.EnableModel(ctx, &agentpb.EnableModelRequest{
		Scope: "default", ProviderId: catalogProviderID,
		ModelId: agentCatalogModelID(providerID, modelName), Patch: patch,
	})
	if err != nil {
		return nil, fmt.Errorf("enable model in agentd: %w", err)
	}
	return &AgentMigrationResult{
		SettingsJSON: enabled.SettingsJson, ResolvedJSON: enabled.ResolvedJson, ParametersJSON: enabled.ParametersJson,
	}, nil
}

func stringPtr(value string) *string { return &value }
func (c *AgentdClient) chatStream(ctx context.Context, req port.LLMChatRequest, options agentChatOptions) (<-chan port.LLMStreamEvent, error) {
	requestJSON, err := marshalAgentChatRequest(req, options)
	if err != nil {
		return nil, err
	}
	protocol := domain.NormalizeProtocol(options.provider.Provider)
	authStyle := "bearer"
	if protocol == domain.LLMProviderAnthropic {
		authStyle = "x_api_key"
	}
	stream, err := c.client.ChatStream(ctx, &agentpb.ChatRequest{
		CallId: uuid.NewString(), ProviderId: agentCatalogProviderID(options.providerID),
		ModelId: agentCatalogModelID(options.providerID, options.modelName), RequestJson: string(requestJSON),
		Credential: options.provider.APIKey, BaseUrl: options.provider.BaseURL,
		Protocol: string(protocol), Dialect: req.GenParams.ProtocolDialect,
		UpstreamModelId: req.Model, AuthStyle: authStyle, TimeoutMs: uint64(options.timeout.Milliseconds()),
	})
	if err != nil {
		return nil, err
	}
	out := make(chan port.LLMStreamEvent, 32)
	go func() {
		defer close(out)
		for {
			event, err := stream.Recv()
			if err != nil {
				if err != io.EOF {
					select {
					case out <- port.LLMStreamEvent{Type: "error", Done: true, Err: err}:
					case <-ctx.Done():
					}
				}
				return
			}
			converted := convertAgentStreamEvent(event)
			if converted.Type == "" {
				continue
			}
			select {
			case out <- converted:
			case <-ctx.Done():
				return
			}
			if converted.Done {
				return
			}
		}
	}()
	return out, nil
}

type agentStreamEnvelope struct {
	Type string          `json:"type"`
	Data json.RawMessage `json:"data"`
}

func convertAgentStreamEvent(event *agentpb.ChatEvent) port.LLMStreamEvent {
	if event.ErrorMessage != "" {
		return port.LLMStreamEvent{
			Type: "error", Done: true,
			Err: agentReplyError(&agentpb.ChatResponse{
				ErrorKind: event.ErrorKind, ErrorMessage: event.ErrorMessage,
				HttpStatus: event.HttpStatus, ErrorBodyJson: event.ErrorBodyJson,
			}, 0),
		}
	}
	if event.EffectiveJson != "" {
		return port.LLMStreamEvent{Type: "effective", EffectiveParameters: json.RawMessage(event.EffectiveJson)}
	}
	var envelope agentStreamEnvelope
	if err := json.Unmarshal([]byte(event.EventJson), &envelope); err != nil {
		return port.LLMStreamEvent{Type: "error", Done: true, Err: fmt.Errorf("decode agentd stream event: %w", err)}
	}
	out := port.LLMStreamEvent{Type: envelope.Type, Done: event.Done}
	switch envelope.Type {
	case "text_delta", "reasoning_delta", "reasoning_signature", "redacted_reasoning":
		_ = json.Unmarshal(envelope.Data, &out.Text)
		if envelope.Type != "text_delta" {
			out.Reasoning = out.Text
			out.Text = ""
		}
	case "tool_call_started":
		var value struct {
			ID   string `json:"id"`
			Name string `json:"name"`
		}
		if json.Unmarshal(envelope.Data, &value) == nil {
			out.ToolCall = &port.ChatToolCall{ID: value.ID, Name: value.Name}
		}
	case "tool_call_arguments_delta":
		var value struct {
			Arguments string `json:"arguments"`
		}
		if json.Unmarshal(envelope.Data, &value) == nil {
			out.Text = value.Arguments
		}
	case "tool_call_finished":
		var value struct {
			ID           string `json:"id"`
			Name         string `json:"name"`
			RawArguments string `json:"raw_arguments"`
		}
		if json.Unmarshal(envelope.Data, &value) == nil {
			args, repaired, err := parseArgs(json.RawMessage(value.RawArguments))
			if err != nil {
				out.Type, out.Err, out.Done = "error", fmt.Errorf("tool '%s' arguments: %w", value.Name, err), true
			} else {
				out.ToolCall = &port.ChatToolCall{ID: value.ID, Name: value.Name, Arguments: args, RepairedFrom: repaired}
			}
		}
	case "usage":
		var usage agentUsage
		if json.Unmarshal(envelope.Data, &usage) == nil {
			out.Usage = usage.portUsage()
		}
	case "finished":
		var finish struct {
			Usage *agentUsage `json:"usage"`
		}
		if json.Unmarshal(envelope.Data, &finish) == nil && finish.Usage != nil {
			out.Usage = finish.Usage.portUsage()
		}
	}
	return out
}

func (u *agentUsage) portUsage() *port.LLMUsage {
	return &port.LLMUsage{
		PromptTokens: u.InputTokens, CompletionTokens: u.OutputTokens, TotalTokens: u.TotalTokens,
		CacheReadTokens: u.CacheReadTokens, CacheCreationTokens: u.CacheWriteTokens,
	}
}

type agentToolCall struct {
	ID           string         `json:"id"`
	Name         string         `json:"name"`
	Arguments    map[string]any `json:"arguments"`
	RawArguments string         `json:"raw_arguments"`
	RepairedFrom string         `json:"repaired_from"`
}
type agentUsage struct {
	InputTokens      int `json:"input_tokens"`
	OutputTokens     int `json:"output_tokens"`
	TotalTokens      int `json:"total_tokens"`
	CacheReadTokens  int `json:"cache_read_tokens"`
	CacheWriteTokens int `json:"cache_write_tokens"`
}
type agentResponseBody struct {
	Content            string          `json:"content"`
	Reasoning          string          `json:"reasoning"`
	ReasoningSignature string          `json:"reasoning_signature"`
	RedactedReasoning  string          `json:"redacted_reasoning"`
	ToolCalls          []agentToolCall `json:"tool_calls"`
	Usage              *agentUsage     `json:"usage"`
}

func parseAgentChatResponse(reply *agentpb.ChatResponse) (port.LLMChatResponse, error) {
	var body agentResponseBody
	if err := json.Unmarshal([]byte(reply.ResponseJson), &body); err != nil {
		return port.LLMChatResponse{}, fmt.Errorf("decode agentd response: %w", err)
	}
	out := port.LLMChatResponse{
		Content:             body.Content,
		ReasoningContent:    body.Reasoning,
		ReasoningSignature:  body.ReasoningSignature,
		ReasoningRedacted:   body.RedactedReasoning,
		Done:                len(body.ToolCalls) == 0,
		EffectiveParameters: json.RawMessage(reply.EffectiveJson),
	}
	for _, call := range body.ToolCalls {
		out.ToolCalls = append(out.ToolCalls, port.ChatToolCall{
			ID: call.ID, Name: call.Name, Arguments: call.Arguments, RepairedFrom: call.RepairedFrom,
		})
	}
	if body.Usage != nil {
		out.Usage = body.Usage.portUsage()
	}
	return out, nil
}

func marshalAgentChatRequest(req port.LLMChatRequest, options agentChatOptions) (json.RawMessage, error) {
	messages := make([]map[string]any, 0, len(req.Messages))
	for _, message := range req.Messages {
		content := make([]any, 0, len(message.Parts)+1)
		if message.Content != "" || len(message.Parts) == 0 {
			content = append(content, map[string]any{"type": "text", "text": message.Content})
		}
		for _, part := range message.Parts {
			switch part.Type {
			case "image":
				mime := part.MimeType
				if mime == "" {
					mime = "image/png"
				}
				content = append(content, map[string]any{
					"type":  "image",
					"image": map[string]any{"type": "base64", "media_type": mime, "data": part.Data},
				})
			default:
				text := part.Text
				if text == "" {
					text = message.Content
				}
				content = append(content, map[string]any{"type": "text", "text": text})
			}
		}
		item := map[string]any{"role": message.Role, "content": content, "tool_calls": agentRequestToolCalls(message.ToolCalls)}
		if message.ToolCallID != "" {
			item["tool_call_id"] = message.ToolCallID
		}
		if message.Name != "" {
			item["name"] = message.Name
		}
		if message.ReasoningContent != "" || message.ReasoningSignature != "" || message.ReasoningRedacted != "" {
			item["reasoning"] = map[string]any{
				"text": message.ReasoningContent, "signature": message.ReasoningSignature, "redacted": message.ReasoningRedacted,
			}
		}
		messages = append(messages, item)
	}

	body := map[string]any{"messages": messages, "extensions": map[string]any{}}
	if len(req.Tools) > 0 {
		tools := make([]map[string]any, 0, len(req.Tools))
		for _, tool := range req.Tools {
			tools = append(tools, map[string]any{"name": tool.Name, "description": tool.Description, "parameters": tool.Parameters})
		}
		body["tools"] = tools
		choice := req.ToolChoice
		if choice == "" {
			choice = "auto"
		}
		body["tool_choice"] = map[string]any{"type": choice}
	}
	if req.GenParams != nil {
		if req.GenParams.MaxTokens > 0 {
			body["max_tokens"] = req.GenParams.MaxTokens
		}
		if req.GenParams.Temperature != 0 {
			body["temperature"] = req.GenParams.Temperature
		}
		if req.GenParams.TopP != 0 {
			body["top_p"] = req.GenParams.TopP
		}
		if req.GenParams.FrequencyPenalty != 0 {
			body["frequency_penalty"] = req.GenParams.FrequencyPenalty
		}
		if req.GenParams.PresencePenalty != 0 {
			body["presence_penalty"] = req.GenParams.PresencePenalty
		}
		if len(req.GenParams.Stop) > 0 {
			body["stop"] = req.GenParams.Stop
		}
	}
	if reasoning := agentReasoning(req, options); reasoning != nil {
		body["reasoning"] = reasoning
	}
	return json.Marshal(body)
}

func agentRequestToolCalls(calls []port.ChatToolCall) []map[string]any {
	if len(calls) == 0 {
		return []map[string]any{}
	}
	out := make([]map[string]any, 0, len(calls))
	for _, call := range calls {
		raw, _ := json.Marshal(call.Arguments)
		out = append(out, map[string]any{
			"id": call.ID, "name": call.Name, "arguments": call.Arguments, "raw_arguments": string(raw),
		})
	}
	return out
}

func agentReasoning(req port.LLMChatRequest, options agentChatOptions) map[string]any {
	effort := strings.ToLower(options.effort)
	on := effort != "" && effort != "off" && effort != "none"
	protocol := domain.NormalizeProtocol(options.provider.Provider)
	if protocol != domain.LLMProviderOpenAI && !on {
		// Responses and Anthropic historically omit reasoning for empty/off.
		return nil
	}
	result := map[string]any{"enabled": on}
	if on {
		result["effort"] = effort
	}
	if protocol == domain.LLMProviderAnthropic {
		if options.effortCfg != nil && options.effortCfg.ThinkingMode == "enabled" {
			budget := options.effortCfg.EffortBudgetTokens[effort]
			if budget == 0 {
				budget = defaultAnthropicEffortBudgets()[effort]
			}
			if budget > 0 {
				result["budget_tokens"] = budget
			}
		}
		return result
	}
	if on && req.GenParams != nil && req.GenParams.ProtocolDialect == domain.ProtocolDialectQwen {
		if budget := req.GenParams.EffortBudgetTokens[effort]; budget > 0 {
			result["budget_tokens"] = budget
		}
	}
	return result
}
