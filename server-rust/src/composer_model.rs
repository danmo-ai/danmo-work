//! Parse Composer `modelId` values of the form `provider/model` or
//! `provider/model/{effort}`. Model ids themselves already carry one slash, so
//! only a known effort tail is treated as reasoning level.

use model_types::{Effort, GenerationOptions, ReasoningConfig};

/// Effort tails the Composer may append. Includes catalog extras (`minimal`,
/// `ultra`) even though the native splitter currently lists a smaller set.
const COMPOSER_EFFORTS: &[&str] = &[
    "off", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposerModelId {
    pub provider_config_id: String,
    pub model_id: String,
    /// `None` when the Composer omitted a suffix, which means effort is off.
    pub effort: Option<String>,
}

pub fn is_composer_effort(value: &str) -> bool {
    COMPOSER_EFFORTS.contains(&value)
}

/// Split a Composer model id into provider, catalog model, and optional effort.
/// The remaining head must still be `provider/model`; a catalog model named
/// `high` therefore stays a model id rather than an effort suffix.
pub fn parse_composer_model_id(raw: &str) -> Option<ComposerModelId> {
    let raw = raw.trim();
    let (base, effort) = match raw.rsplit_once('/') {
        Some((head, tail)) if is_composer_effort(tail) && head.contains('/') => {
            (head, Some(tail.to_owned()))
        }
        _ => (raw, None),
    };
    let (provider_config_id, model_id) = base.split_once('/')?;
    if provider_config_id.is_empty() || model_id.is_empty() {
        return None;
    }
    Some(ComposerModelId {
        provider_config_id: provider_config_id.to_owned(),
        model_id: model_id.to_owned(),
        effort,
    })
}

/// Map a Composer effort onto per-run generation controls. An omitted suffix
/// and an explicit `off` both disable reasoning for the turn.
pub fn generation_for_composer_effort(effort: Option<&str>) -> GenerationOptions {
    let reasoning = match effort {
        Some(level) if level != "off" => ReasoningConfig {
            enabled: Some(true),
            effort: parse_effort_level(level),
            budget_tokens: None,
        },
        _ => ReasoningConfig {
            enabled: Some(false),
            effort: None,
            budget_tokens: None,
        },
    };
    GenerationOptions {
        reasoning: Some(reasoning),
        ..Default::default()
    }
}

fn parse_effort_level(value: &str) -> Option<Effort> {
    match value {
        "minimal" => Some(Effort::Minimal),
        "low" => Some(Effort::Low),
        "medium" => Some(Effort::Medium),
        "high" => Some(Effort::High),
        "xhigh" => Some(Effort::XHigh),
        "max" => Some(Effort::Max),
        "ultra" => Some(Effort::Ultra),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_strips_known_effort_and_keeps_provider_model() {
        let parsed = parse_composer_model_id("deepseek/deepseek-flash/high").unwrap();
        assert_eq!(parsed.provider_config_id, "deepseek");
        assert_eq!(parsed.model_id, "deepseek-flash");
        assert_eq!(parsed.effort.as_deref(), Some("high"));

        let off = parse_composer_model_id("deepseek/deepseek-flash").unwrap();
        assert_eq!(off.provider_config_id, "deepseek");
        assert_eq!(off.model_id, "deepseek-flash");
        assert_eq!(off.effort, None);

        let extra = parse_composer_model_id("deepseek/deepseek-flash/ultra").unwrap();
        assert_eq!(extra.model_id, "deepseek-flash");
        assert_eq!(extra.effort.as_deref(), Some("ultra"));

        let named_high = parse_composer_model_id("deepseek/high").unwrap();
        assert_eq!(named_high.model_id, "high");
        assert_eq!(named_high.effort, None);

        assert!(parse_composer_model_id("deepseek-flash").is_none());
        let unknown = parse_composer_model_id("a/b/c").unwrap();
        assert_eq!(unknown.provider_config_id, "a");
        assert_eq!(unknown.model_id, "b/c");
        assert_eq!(unknown.effort, None);
    }

    #[test]
    fn generation_maps_off_and_selected_effort() {
        let off = generation_for_composer_effort(None);
        assert_eq!(
            off.reasoning.as_ref().and_then(|value| value.enabled),
            Some(false)
        );
        assert_eq!(off.reasoning.as_ref().and_then(|value| value.effort), None);

        let high = generation_for_composer_effort(Some("high"));
        assert_eq!(
            high.reasoning.as_ref().and_then(|value| value.enabled),
            Some(true)
        );
        assert_eq!(
            high.reasoning.as_ref().and_then(|value| value.effort),
            Some(Effort::High)
        );
    }
}
