package runtime

import (
	"context"
	"encoding/json"
	"os"
	"testing"

	"danmo-work/core/adapter/llm"
	"danmo-work/core/domain"
	"danmo-work/core/port"
)

func TestTraceRecorderCapturesFrozenExchangeAndEvent(t *testing.T) {
	provider := NewTraceLLMProvider(llm.NewMock().AddText("ok"))
	stream := NewTraceEventStream(NewStreamEventManager(nil))
	_, err := provider.Chat(context.Background(), port.LLMChatRequest{Model: "mock/model", Messages: []port.ChatMessage{{Role: "user", Content: "hi"}}})
	if err != nil {
		t.Fatal(err)
	}
	stream.Publish(context.Background(), "session", "turn", domain.EventAgentMessage, domain.AgentMessagePayload{Text: "ok"})
	trace := CaptureRunTrace(provider, stream)
	if len(trace.Exchanges) != 1 || len(trace.Events) != 1 {
		t.Fatalf("unexpected trace: %+v", trace)
	}
	if !containsJSON(trace.Exchanges[0].Request, "mock/model") || !containsJSON(trace.Exchanges[0].Response, "ok") {
		t.Fatalf("exchange was not frozen: %+v", trace.Exchanges[0])
	}
	if trace.Events[0].Type != domain.EventAgentMessage {
		t.Fatalf("unexpected event: %+v", trace.Events[0])
	}
}

func containsJSON(data []byte, text string) bool {
	for i := 0; i+len(text) <= len(data); i++ {
		if string(data[i:i+len(text)]) == text {
			return true
		}
	}
	return false
}
func TestBasicTraceFixtureSchema(t *testing.T) {
	data, err := os.ReadFile("../../../danmo-agent/tests/fixtures/go-basic-trace.json")
	if err != nil {
		t.Fatal(err)
	}
	var trace RunTrace
	if err := json.Unmarshal(data, &trace); err != nil {
		t.Fatal(err)
	}
	if len(trace.Exchanges) != 1 || len(trace.Events) != 5 {
		t.Fatalf("unexpected fixture: %+v", trace)
	}
	if trace.Events[1].Type != domain.EventAgentThinking || trace.Events[3].Type != domain.EventLLMUsage {
		t.Fatalf("event order or types changed: %+v", trace.Events)
	}
	var usage domain.LLMUsagePayload
	if err := json.Unmarshal(trace.Events[3].Payload, &usage); err != nil {
		t.Fatal(err)
	}
	if usage.PromptTokens != 3 || usage.TotalTokens != 4 {
		t.Fatalf("unexpected usage: %+v", usage)
	}
}
