package runtime

import (
	"context"
	"encoding/json"
	"sync"

	"danmo-work/core/domain"
	"danmo-work/core/port"
)

// TraceLLMExchange is a frozen request/response pair used as a migration oracle.
type TraceLLMExchange struct {
	Request  json.RawMessage `json:"request"`
	Response json.RawMessage `json:"response"`
	Error    string          `json:"error,omitempty"`
}

// TraceLLMProvider records without changing the wrapped provider's behavior.
type TraceLLMProvider struct {
	inner     port.LLMProvider
	mu        sync.Mutex
	exchanges []TraceLLMExchange
}

func NewTraceLLMProvider(inner port.LLMProvider) *TraceLLMProvider {
	return &TraceLLMProvider{inner: inner}
}

func (p *TraceLLMProvider) Chat(ctx context.Context, req port.LLMChatRequest) (port.LLMChatResponse, error) {
	requestJSON, _ := json.Marshal(req)
	resp, err := p.inner.Chat(ctx, req)
	responseJSON, _ := json.Marshal(resp)
	exchange := TraceLLMExchange{Request: requestJSON, Response: responseJSON}
	if err != nil {
		exchange.Error = err.Error()
	}
	p.mu.Lock()
	p.exchanges = append(p.exchanges, exchange)
	p.mu.Unlock()
	return resp, err
}

func (p *TraceLLMProvider) Exchanges() []TraceLLMExchange {
	p.mu.Lock()
	defer p.mu.Unlock()
	return append([]TraceLLMExchange(nil), p.exchanges...)
}

// TraceEventStream delegates to the original stream and records the exact
// returned event, including its sequence and payload.
type TraceEventStream struct {
	inner  port.EventStream
	mu     sync.Mutex
	events []domain.StreamEvent
}

func NewTraceEventStream(inner port.EventStream) *TraceEventStream {
	return &TraceEventStream{inner: inner}
}

func (s *TraceEventStream) Publish(ctx context.Context, sessionID, turnID, typ string, payload any) domain.StreamEvent {
	event := s.inner.Publish(ctx, sessionID, turnID, typ, payload)
	s.mu.Lock()
	s.events = append(s.events, event)
	s.mu.Unlock()
	return event
}
func (s *TraceEventStream) Subscribe(sessionID string) chan domain.StreamEvent {
	return s.inner.Subscribe(sessionID)
}
func (s *TraceEventStream) Unsubscribe(sessionID string, ch chan domain.StreamEvent) {
	s.inner.Unsubscribe(sessionID, ch)
}
func (s *TraceEventStream) ListSince(sessionID string, since int64) []domain.StreamEvent {
	return s.inner.ListSince(sessionID, since)
}
func (s *TraceEventStream) Events() []domain.StreamEvent {
	s.mu.Lock()
	defer s.mu.Unlock()
	return append([]domain.StreamEvent(nil), s.events...)
}

type TraceTurnLogEntry struct {
	TurnID string         `json:"turnId,omitempty"`
	Type   string         `json:"type"`
	Data   map[string]any `json:"data"`
}

type RunTrace struct {
	Exchanges     []TraceLLMExchange   `json:"exchanges"`
	Events        []domain.StreamEvent `json:"events"`
	TurnLog       []TraceTurnLogEntry  `json:"turn_log"`
	TurnStatus    map[string]string    `json:"turn_status"`
	SessionStatus map[string]string    `json:"session_status"`
	Approvals     map[string]string    `json:"approvals"`
}

func CaptureRunTrace(llm *TraceLLMProvider, stream *TraceEventStream) RunTrace {
	return RunTrace{Exchanges: llm.Exchanges(), Events: stream.Events()}
}
