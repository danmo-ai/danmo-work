package port

import (
	"context"
	"danmo-work/core/domain"
	"encoding/json"
)

// ChatContentPart is a multimodal content block (text or image) for vision models.
type ChatContentPart struct {
	Type     string // "text" | "image"
	Text     string
	MimeType string // image/* for image parts
	Data     string // raw base64 for image parts
	Name     string
}

type ChatMessage struct {
	Role       string
	Content    string            // text-only shortcut; ignored for content when Parts is set for user msgs with images
	Parts      []ChatContentPart // optional multimodal parts (user images)
	ToolCalls  []ChatToolCall
	ToolCallID string
	Name       string
	// ReasoningContent is prior-turn chain-of-thought to echo for dialects
	// that require it (DeepSeek/Qwen/Kimi tool-call multi-turn).
	ReasoningContent string
	// ReasoningSignature is the opaque signature Anthropic returns with a
	// thinking block. It must be echoed back verbatim alongside the thinking
	// text when replaying an assistant turn that also carries tool_use, or the
	// API rejects the request (thinking-enabled requests require the original
	// thinking block to precede tool_use).
	ReasoningSignature string
	// ReasoningRedacted carries the opaque data of an Anthropic
	// redacted_thinking block, echoed back verbatim on replay.
	ReasoningRedacted string
}

type ChatToolCall struct {
	ID        string
	Name      string
	Arguments map[string]any
	// RepairedFrom holds the original argument bytes when the adapter had to
	// repair damaged JSON (unescaped quotes, raw newlines, trailing commas)
	// to produce Arguments. Empty when the model output parsed cleanly.
	// The runtime records it as a tool.args_repaired stream event for audit.
	RepairedFrom string
}

type LLMChatRequest struct {
	Model      string
	Messages   []ChatMessage
	Tools      []domain.ToolSchema
	ToolChoice string
	GenParams  *ModelGenParams // optional; nil = provider defaults
}

// ModelGenParams carries per-model generation parameters.
// Zero values mean "use provider default" (do not send to API).
// ProtocolDialect is resolved from the provider×model binding (not YAML).
// ThinkingMode / EffortBudgetTokens are filled by the dispatcher for Anthropic
// / budget dialects when the client needs them (built-in defaults).
type ModelGenParams struct {
	MaxTokens          int
	Temperature        float64
	TopP               float64
	FrequencyPenalty   float64
	PresencePenalty    float64
	Stop               []string
	ThinkingMode       string         // Anthropic: "adaptive" (default) or "enabled"
	EffortBudgetTokens map[string]int // effort → budget_tokens (Qwen / Anthropic enabled)
	// ProtocolDialect: see domain.ProtocolDialectInfos / PROTOCOL_DIALECTS.md
	ProtocolDialect string
}

type LLMChatResponse struct {
	Content            string
	ReasoningContent   string // thinking/reasoning trace from reasoning models
	ReasoningSignature string // Anthropic thinking-block signature (echo on replay)
	ReasoningRedacted  string // Anthropic redacted_thinking data (echo on replay)
	ToolCalls          []ChatToolCall
	Usage              *LLMUsage
	Done               bool
	// EffectiveParameters is the exact PreparedChat view returned by agentd.
	// Nil for legacy in-process providers and native protocol requests.
	EffectiveParameters json.RawMessage
}

type LLMUsage struct {
	PromptTokens        int
	CompletionTokens    int
	TotalTokens         int
	CacheReadTokens     int
	CacheCreationTokens int
}

func (u *LLMUsage) Empty() bool {
	if u == nil {
		return true
	}
	return u.PromptTokens == 0 && u.CompletionTokens == 0 && u.TotalTokens == 0 &&
		u.CacheReadTokens == 0 && u.CacheCreationTokens == 0
}

type LLMProvider interface {
	Chat(ctx context.Context, req LLMChatRequest) (LLMChatResponse, error)
}

// LLMStreamProvider is optional. Existing non-streaming providers only need
// to implement LLMProvider; callers can type-assert streaming when available.
type LLMStreamProvider interface {
	ChatStream(ctx context.Context, req LLMChatRequest) (<-chan LLMStreamEvent, error)
}

type LLMStreamEvent struct {
	Type                string
	Text                string
	Reasoning           string
	ToolCall            *ChatToolCall
	Usage               *LLMUsage
	EffectiveParameters json.RawMessage
	Done                bool
	Err                 error
}
