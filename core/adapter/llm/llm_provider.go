package llm

import (
	"context"
	"fmt"
	"strings"
	"time"

	"danmo-work/core/domain"
	"danmo-work/core/port"
	"danmo-work/core/service"
)

type DefaultLLMProviderClient struct {
	mgr      *service.LLMConfigManager
	modelCfg *service.ModelConfigRegistry
	configs  *service.ConfigManager
	agent    *AgentdClient
}

func NewDefaultLLMProvider(mgr *service.LLMConfigManager, modelCfg *service.ModelConfigRegistry, configs *service.ConfigManager) port.LLMProvider {
	return &DefaultLLMProviderClient{mgr: mgr, modelCfg: modelCfg, configs: configs}
}

func NewAgentdLLMProvider(mgr *service.LLMConfigManager, modelCfg *service.ModelConfigRegistry, configs *service.ConfigManager, address string) (port.LLMProvider, error) {
	agent, err := NewAgentdClient(address)
	if err != nil {
		return nil, err
	}
	return &DefaultLLMProviderClient{mgr: mgr, modelCfg: modelCfg, configs: configs, agent: agent}, nil
}

func (c *DefaultLLMProviderClient) chatTimeout(ctx context.Context) time.Duration {
	if c.configs != nil {
		if cfg, err := c.configs.Get(ctx); err == nil && cfg != nil {
			if sec := cfg.Runtime.Turn.LLMHTTPTimeoutSec; sec > 0 {
				return time.Duration(sec) * time.Second
			}
		}
	}
	return DefaultChatHTTPTimeout
}

type preparedChat struct {
	request      port.LLMChatRequest
	providerName string
	modelName    string
	effort       string
	cfg          domain.LLMProviderConfig
	protocol     domain.LLMProviderType
	effortCfg    *EffortConfig
	timeout      time.Duration
}

func (c *DefaultLLMProviderClient) prepareChat(ctx context.Context, req port.LLMChatRequest) (preparedChat, error) {
	providerName, modelName, effort := ParseModelID(req.Model)
	if providerName == "" {
		return preparedChat{}, fmt.Errorf("model not specified or invalid format (expected provider/model)")
	}

	cfg, mn, err := c.mgr.ResolveProvider(ctx, providerName+"/"+modelName)
	if err != nil {
		return preparedChat{}, err
	}
	if mn == "" {
		mn = modelName
	}
	req.Model = mn
	modelID := providerName + "/" + modelName

	if c.modelCfg == nil || !c.modelCfg.SupportsVision(modelID) {
		req.Messages = stripImageParts(req.Messages)
	}
	if c.modelCfg != nil {
		registryParams := c.modelCfg.GenParams(modelID)
		if registryParams != nil {
			if req.GenParams == nil {
				req.GenParams = registryParams
			} else {
				gp := req.GenParams
				rp := registryParams
				if gp.MaxTokens == 0 {
					gp.MaxTokens = rp.MaxTokens
				}
				if gp.Temperature == 0 {
					gp.Temperature = rp.Temperature
				}
				if gp.TopP == 0 {
					gp.TopP = rp.TopP
				}
				if gp.FrequencyPenalty == 0 {
					gp.FrequencyPenalty = rp.FrequencyPenalty
				}
				if gp.PresencePenalty == 0 {
					gp.PresencePenalty = rp.PresencePenalty
				}
				if len(gp.Stop) == 0 {
					gp.Stop = rp.Stop
				}
			}
		}
	}
	if req.GenParams == nil {
		req.GenParams = &port.ModelGenParams{}
	}

	protocol := domain.NormalizeProtocol(cfg.Provider)
	if protocol == domain.LLMProviderOpenAI || protocol == domain.LLMProviderLocal {
		if req.GenParams.ProtocolDialect == "" {
			req.GenParams.ProtocolDialect = domain.ResolveProtocolDialect(cfg, modelName)
		}
		if len(req.GenParams.EffortBudgetTokens) == 0 {
			req.GenParams.EffortBudgetTokens = defaultEffortBudgetTokens(req.GenParams.ProtocolDialect)
		}
	}

	var effortCfg *EffortConfig
	if protocol == domain.LLMProviderAnthropic {
		mode := req.GenParams.ThinkingMode
		if mode == "" {
			mode = "adaptive"
		}
		budgets := req.GenParams.EffortBudgetTokens
		if len(budgets) == 0 {
			budgets = defaultAnthropicEffortBudgets()
		}
		effortCfg = &EffortConfig{ThinkingMode: mode, EffortBudgetTokens: budgets}
	}
	return preparedChat{
		request: req, providerName: providerName, modelName: modelName, effort: effort,
		cfg: cfg, protocol: protocol, effortCfg: effortCfg, timeout: c.chatTimeout(ctx),
	}, nil
}

func (c *DefaultLLMProviderClient) Chat(ctx context.Context, req port.LLMChatRequest) (port.LLMChatResponse, error) {
	prepared, err := c.prepareChat(ctx, req)
	if err != nil {
		return port.LLMChatResponse{}, err
	}
	if c.agent != nil && prepared.protocol != domain.LLMProviderMock {
		return c.agent.chat(ctx, prepared.request, agentChatOptions{
			providerID: prepared.providerName, provider: prepared.cfg, modelName: prepared.modelName,
			effort: prepared.effort, effortCfg: prepared.effortCfg, timeout: prepared.timeout,
		})
	}
	switch prepared.protocol {
	case domain.LLMProviderAnthropic:
		return NewAnthropicMessagesClientWithTimeout(prepared.cfg.BaseURL, prepared.cfg.APIKey, prepared.timeout).Chat(ctx, prepared.request, prepared.effort, prepared.effortCfg)
	case domain.LLMProviderMock:
		return NewMock().Chat(ctx, prepared.request)
	case domain.LLMProviderOpenAI:
		return NewOpenAIChatCompletionsClientWithTimeout(prepared.cfg.BaseURL, prepared.cfg.APIKey, prepared.timeout).Chat(ctx, prepared.request, prepared.effort)
	case domain.LLMProviderOpenAIResponses:
		return NewOpenAIResponsesClientWithTimeout(prepared.cfg.BaseURL, prepared.cfg.APIKey, prepared.timeout).Chat(ctx, prepared.request, prepared.effort)
	default:
		return port.LLMChatResponse{}, fmt.Errorf("unsupported LLM protocol %q", prepared.cfg.Provider)
	}
}

func (c *DefaultLLMProviderClient) ChatStream(ctx context.Context, req port.LLMChatRequest) (<-chan port.LLMStreamEvent, error) {
	prepared, err := c.prepareChat(ctx, req)
	if err != nil {
		return nil, err
	}
	if c.agent == nil || prepared.protocol == domain.LLMProviderMock {
		return nil, fmt.Errorf("streaming is only available through agentd")
	}
	return c.agent.chatStream(ctx, prepared.request, agentChatOptions{
		providerID: prepared.providerName, provider: prepared.cfg, modelName: prepared.modelName,
		effort: prepared.effort, effortCfg: prepared.effortCfg, timeout: prepared.timeout,
	})
}
func ParseModelID(modelID string) (providerName, modelName, effort string) {
	parts := strings.SplitN(modelID, "/", 3)
	if len(parts) >= 1 {
		providerName = parts[0]
	}
	if len(parts) >= 2 {
		modelName = parts[1]
	}
	if len(parts) >= 3 {
		effort = parts[2]
	}
	return
}

// stripImageParts returns a shallow copy of messages with multimodal Parts cleared.
func stripImageParts(msgs []port.ChatMessage) []port.ChatMessage {
	out := make([]port.ChatMessage, len(msgs))
	for i, m := range msgs {
		out[i] = m
		if len(m.Parts) > 0 {
			out[i].Parts = nil
		}
	}
	return out
}

// defaultEffortBudgetTokens returns built-in thinking_budget maps for dialects
// that accept token budgets (currently Qwen). Empty for others.
func defaultEffortBudgetTokens(dialect string) map[string]int {
	switch dialect {
	case domain.ProtocolDialectQwen:
		return map[string]int{
			"low":    4096,
			"medium": 16384,
			"high":   32768,
			"xhigh":  262144,
			"max":    262144,
		}
	default:
		return nil
	}
}

func defaultAnthropicEffortBudgets() map[string]int {
	return map[string]int{
		"high": 16000,
		"max":  32000,
	}
}
