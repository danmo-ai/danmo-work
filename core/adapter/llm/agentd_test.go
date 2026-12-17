package llm

import (
	"context"
	"encoding/json"
	"os"
	"strings"
	"testing"
	"time"

	"danmo-work/core/adapter/llm/agentpb"
	"danmo-work/core/domain"
	"danmo-work/core/port"
)

func TestAgentCatalogAliases(t *testing.T) {
	if got := agentCatalogProviderID("qwen"); got != "alibaba" {
		t.Fatalf("qwen alias: %s", got)
	}
	if got := agentCatalogProviderID("moonshot"); got != "moonshotai" {
		t.Fatalf("moonshot alias: %s", got)
	}
	if got := agentCatalogProviderID("zhipu"); got != "zai" {
		t.Fatalf("zhipu alias: %s", got)
	}
	if got := agentCatalogModelID("moonshot", "k3-256k"); got != "kimi-k3" {
		t.Fatalf("model alias: %s", got)
	}
	if got := agentCatalogModelID("moonshot", "kimi-k2.7-code"); got != "kimi-k2.7-code" {
		t.Fatalf("exact model changed: %s", got)
	}
}

func TestAgentReasoningPreservesLegacyOffSemantics(t *testing.T) {
	req := port.LLMChatRequest{
		Messages:  []port.ChatMessage{{Role: "user", Content: "hi"}},
		GenParams: &port.ModelGenParams{ProtocolDialect: domain.ProtocolDialectDeepSeek},
	}
	body, err := marshalAgentChatRequest(req, agentChatOptions{
		providerID: "deepseek", modelName: "deepseek-chat", effort: "off",
		provider: domain.LLMProviderConfig{Provider: domain.LLMProviderOpenAI},
	})
	if err != nil {
		t.Fatal(err)
	}
	var decoded map[string]any
	if err := json.Unmarshal(body, &decoded); err != nil {
		t.Fatal(err)
	}
	reasoning := decoded["reasoning"].(map[string]any)
	if reasoning["enabled"] != false {
		t.Fatalf("Chat off must remain an explicit disable: %s", body)
	}

	body, err = marshalAgentChatRequest(req, agentChatOptions{
		providerID: "openai", modelName: "gpt-test", effort: "off",
		provider: domain.LLMProviderConfig{Provider: domain.LLMProviderOpenAIResponses},
	})
	if err != nil {
		t.Fatal(err)
	}
	decoded = nil
	if err := json.Unmarshal(body, &decoded); err != nil {
		t.Fatal(err)
	}
	if _, exists := decoded["reasoning"]; exists {
		t.Fatalf("Responses off must stay omitted for legacy parity: %s", body)
	}
}

func TestAgentdLive(t *testing.T) {
	address := os.Getenv("WORK_AGENTD_ADDR")
	if address == "" {
		t.Skip("WORK_AGENTD_ADDR is not set")
	}
	client, err := NewAgentdClient(address)
	if err != nil {
		t.Fatal(err)
	}
	defer client.Close()
	response, err := client.chat(context.Background(), port.LLMChatRequest{
		Model:     "deepseek-chat",
		Messages:  []port.ChatMessage{{Role: "user", Content: "hi"}},
		GenParams: &port.ModelGenParams{ProtocolDialect: domain.ProtocolDialectDeepSeek},
	}, agentChatOptions{
		providerID: "deepseek", modelName: "deepseek-chat", effort: "medium", timeout: 5 * time.Second,
		provider: domain.LLMProviderConfig{Provider: domain.LLMProviderOpenAI, APIKey: "secret"},
	})
	if err != nil {
		t.Fatal(err)
	}
	if response.Content != "ok" || response.ReasoningContent != "done" {
		t.Fatalf("unexpected response: %+v", response)
	}
	if response.Usage == nil || response.Usage.PromptTokens != 3 || response.Usage.TotalTokens != 4 {
		t.Fatalf("unexpected usage: %+v", response.Usage)
	}
	var effective map[string]any
	if err := json.Unmarshal(response.EffectiveParameters, &effective); err != nil {
		t.Fatal(err)
	}
	reasoning := effective["reasoning"].(map[string]any)["effective"].(map[string]any)
	if reasoning["effort"] != "high" {
		t.Fatalf("expected medium -> high, got %s", response.EffectiveParameters)
	}

	_, err = client.chat(context.Background(), port.LLMChatRequest{
		Model: "deepseek-chat", Messages: []port.ChatMessage{{Role: "user", Content: "hi"}},
		GenParams: &port.ModelGenParams{ProtocolDialect: domain.ProtocolDialectDeepSeek},
	}, agentChatOptions{
		providerID: "deepseek", modelName: "deepseek-chat", effort: "medium", timeout: 5 * time.Second,
		provider: domain.LLMProviderConfig{Provider: domain.LLMProviderOpenAI, APIKey: "bad"},
	})
	if err == nil || err.Error() != "authentication failed (401): check your API key" {
		t.Fatalf("structured HTTP error did not preserve legacy classification: %v", err)
	}
}

func TestAgentdLiveStream(t *testing.T) {
	address := os.Getenv("WORK_AGENTD_ADDR")
	if address == "" {
		t.Skip("WORK_AGENTD_ADDR is not set")
	}
	client, err := NewAgentdClient(address)
	if err != nil {
		t.Fatal(err)
	}
	defer client.Close()
	events, err := client.chatStream(context.Background(), port.LLMChatRequest{
		Model: "deepseek-chat", Messages: []port.ChatMessage{{Role: "user", Content: "hi"}},
		GenParams: &port.ModelGenParams{ProtocolDialect: domain.ProtocolDialectDeepSeek},
	}, agentChatOptions{
		providerID: "deepseek", modelName: "deepseek-chat", effort: "medium", timeout: 5 * time.Second,
		provider: domain.LLMProviderConfig{Provider: domain.LLMProviderOpenAI, APIKey: "secret"},
	})
	if err != nil {
		t.Fatal(err)
	}
	var effective, text, done bool
	var usage *port.LLMUsage
	for event := range events {
		if event.Err != nil {
			t.Fatal(event.Err)
		}
		if event.Type == "effective" && len(event.EffectiveParameters) > 0 {
			effective = true
		}
		if event.Type == "text_delta" {
			text = true
		}
		if event.Usage != nil {
			usage = event.Usage
		}
		if event.Done {
			done = true
		}
	}
	if !effective || !text || !done {
		t.Fatalf("missing stream events: effective=%v text=%v done=%v", effective, text, done)
	}
	if usage == nil || usage.PromptTokens != 2 || usage.TotalTokens != 3 {
		t.Fatalf("unexpected stream usage: %+v", usage)
	}
}

func TestAgentdSettingsMigration(t *testing.T) {
	address := os.Getenv("WORK_AGENTD_ADDR")
	if address == "" {
		t.Skip("WORK_AGENTD_ADDR is not set")
	}
	client, err := NewAgentdClient(address)
	if err != nil {
		t.Fatal(err)
	}
	defer client.Close()
	result, err := client.MigrateModel(context.Background(), "deepseek", "deepseek-chat", domain.LLMProviderConfig{
		ID: "deepseek-config", Provider: domain.LLMProviderOpenAI, APIKey: "actual-secret-key",
	}, domain.ProtocolDialectDeepSeek, "deepseek-chat")
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(result.ResolvedJSON, "openai_chat/deepseek") {
		t.Fatalf("unexpected resolved model: %s", result.ResolvedJSON)
	}
	if strings.Contains(result.SettingsJSON, "actual-secret-key") || !strings.Contains(result.SettingsJSON, "provider/deepseek-config/api-key") {
		t.Fatalf("secret reference was not preserved safely: %s", result.SettingsJSON)
	}
	settings, err := agentpb.NewModelSettingsServiceClient(client.conn).GetModelSettings(context.Background(), &agentpb.ModelSettingsRequest{Scope: "default"})
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(settings.SettingsJson, "deepseek/deepseek-chat") {
		t.Fatalf("model was not enabled in settings: %s", settings.SettingsJson)
	}
}
