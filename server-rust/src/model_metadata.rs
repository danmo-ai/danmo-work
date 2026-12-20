//! Local JSON adapters for models.dev-compatible documents.
//! These adapters perform no HTTP and have no models.dev endpoint configuration.

use serde_json::{json, Value};

use model_client::{metadata::*, Effort, Error, Result};

#[derive(Debug, Clone)]
pub struct ModelsDevV2Input {
    pub provider: Value,
    pub model: Value,
}
impl ModelsDevV2Input {
    pub fn new(provider: Value, model: Value) -> Self {
        Self { provider, model }
    }
    pub fn from_provider_json(bytes: &[u8], model_id: &str) -> Result<Self> {
        let provider: Value = serde_json::from_slice(bytes)
            .map_err(|error| Error::InvalidMetadata(error.to_string()))?;
        let model = provider
            .get("models")
            .and_then(Value::as_object)
            .and_then(|models| models.get(model_id))
            .cloned()
            .ok_or_else(|| {
                Error::InvalidMetadata(format!("model {model_id} is absent from provider document"))
            })?;
        Ok(Self { provider, model })
    }
}

#[derive(Debug, Clone, Default)]
pub struct ModelsDevV2Adapter;
impl MetadataAdapter for ModelsDevV2Adapter {
    type Source = ModelsDevV2Input;
    fn adapt(&self, source: Self::Source) -> Result<ProviderModelMetadata> {
        let provider = adapt_provider(&source.provider)?;
        let model = adapt_v2_model(&source.model)?;
        Ok(ProviderModelMetadata { provider, model })
    }
}

fn adapt_provider(value: &Value) -> Result<ProviderMetadata> {
    Ok(ProviderMetadata {
        id: required_string(value, "id")?,
        name: optional_string(value, "name").unwrap_or_default(),
        npm: optional_string(value, "npm"),
        api: optional_string(value, "api"),
        env: value
            .get("env")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        extra: object(value, "metadata"),
    })
}

fn adapt_v2_model(value: &Value) -> Result<ModelMetadata> {
    let capabilities_value = value
        .get("capabilities")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let reasoning_value = capabilities_value
        .get("reasoning")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let reasoning_options = adapt_v2_reasoning_options(&reasoning_value);
    let api_value = value
        .get("api")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let api = api_value
        .into_iter()
        .map(|(protocol, entry)| ApiMetadata {
            protocol,
            base_url: optional_string(&entry, "base_url"),
            path: optional_string(&entry, "path"),
            compatibility: CompatibilityMetadata {
                reasoning_field: entry
                    .pointer("/compatibility/reasoning_field")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                max_tokens_field: entry
                    .pointer("/compatibility/max_tokens_field")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            },
            extra: object(&entry, "capabilities"),
        })
        .collect();
    Ok(ModelMetadata {
        id: required_string(value, "id")?,
        canonical_id: optional_string(value, "canonical_id"),
        name: optional_string(value, "name").unwrap_or_default(),
        release_date: required_string(value, "release_date")?,
        status: optional_string(value, "status"),
        modalities: modalities(value),
        capabilities: Capabilities {
            tool_call: capabilities_value
                .pointer("/tools/supported")
                .and_then(Value::as_bool),
            reasoning: reasoning_value.get("supported").and_then(Value::as_bool),
            structured_output: bool_field(&capabilities_value, "structured_output"),
            temperature: bool_field(&capabilities_value, "temperature"),
            stream_usage: bool_field(&capabilities_value, "stream_usage"),
            reasoning_options,
            reasoning_default: adapt_v2_reasoning_default(&reasoning_value),
        },
        limit: limit(value),
        cost: value.get("cost").cloned(),
        api,
        recommended_api: optional_string(value, "recommended_api"),
        provider: None,
        extra: object(value, "metadata"),
    })
}

fn modalities(value: &Value) -> Modalities {
    let values = |field: &str| {
        value
            .pointer(&format!("/modalities/{field}"))
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    };
    Modalities {
        input: values("input"),
        output: values("output"),
    }
}
fn limit(value: &Value) -> Option<ModelLimit> {
    value.get("limit").map(|limit| ModelLimit {
        context: u64_field(limit, "context"),
        input: u64_field(limit, "input"),
        output: u64_field(limit, "output"),
        extra: JsonMap::new(),
    })
}
fn adapt_v2_reasoning_default(value: &Value) -> Option<ReasoningDefault> {
    let default = value.get("default")?;
    match default.get("type")?.as_str()? {
        "toggle" => Some(ReasoningDefault::Toggle(default.get("value")?.as_bool()?)),
        "effort" => {
            let effort = match default.get("value")? {
                Value::Null => None,
                Value::String(value) if value == "none" => None,
                Value::String(value) => Some(parse_effort(value)?),
                _ => return None,
            };
            Some(ReasoningDefault::Effort(effort))
        }
        "budget" => Some(ReasoningDefault::Budget(u64_field(default, "value")?)),
        _ => None,
    }
}

fn adapt_v2_reasoning_options(value: &Value) -> Vec<ReasoningOption> {
    if value.get("supported").and_then(Value::as_bool) != Some(true) {
        return vec![];
    }
    let mut result = vec![];
    if value.get("toggle").and_then(Value::as_bool) == Some(true) {
        result.push(ReasoningOption::Toggle);
    }
    if let Some(values) = value.get("effort").and_then(Value::as_array) {
        result.push(ReasoningOption::Effort {
            values: values
                .iter()
                .filter_map(Value::as_str)
                .map(|value| match value {
                    "none" => None,
                    _ => parse_effort(value),
                })
                .collect(),
        });
    }
    if let Some(budget) = value.get("budget") {
        result.push(ReasoningOption::BudgetTokens {
            min: budget.get("min").and_then(Value::as_i64),
            max: u64_field(budget, "max"),
        });
    }
    result
}

fn required_string(value: &Value, field: &str) -> Result<String> {
    value
        .get(field)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .ok_or_else(|| Error::InvalidMetadata(format!("missing string field {field}")))
}

fn optional_string(value: &Value, field: &str) -> Option<String> {
    value.get(field).and_then(Value::as_str).map(str::to_string)
}

fn object(value: &Value, field: &str) -> JsonMap {
    value
        .get(field)
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

fn bool_field(value: &Value, field: &str) -> Option<bool> {
    value.get(field).and_then(Value::as_bool)
}

fn u64_field(value: &Value, field: &str) -> Option<u64> {
    value.get(field).and_then(Value::as_u64)
}

fn parse_effort(value: &str) -> Option<Effort> {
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

/// UI-only connection hint derived from a models.dev provider shard. Actual
/// request resolution still uses the selected model's API entry.
pub fn suggested_base_url(provider: &Value) -> Option<String> {
    if let Some(api) = provider
        .get("api")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return Some(api.into());
    }
    let mut counts = std::collections::BTreeMap::<String, (usize, usize)>::new();
    let models = provider.get("models")?.as_object()?;
    for (order, model) in models.values().enumerate() {
        if model
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|kind| kind != "chat")
        {
            continue;
        }
        let Some(api) = model.get("api").and_then(Value::as_object) else {
            continue;
        };
        let recommended = model.get("recommended_api").and_then(Value::as_str);
        let Some(entry) = recommended
            .and_then(|name| api.get(name))
            .or_else(|| api.values().next())
        else {
            continue;
        };
        let Some(base_url) = entry
            .get("base_url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            continue;
        };
        let item = counts.entry(base_url.into()).or_default();
        item.0 += 1;
        item.1 = item.1.max(order);
    }
    counts
        .into_iter()
        .max_by(|left, right| left.1 .0.cmp(&right.1 .0).then(left.1 .1.cmp(&right.1 .1)))
        .map(|(value, _)| value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggested_base_url_prefers_provider_api_then_common_model_api() {
        assert_eq!(
            suggested_base_url(&json!({"api":"https://provider.example/v1"})).as_deref(),
            Some("https://provider.example/v1")
        );
        let shard = json!({
            "models": {
                "incomplete": {"type":"chat"},
                "a": {"type":"chat","api":{"chat-completions":{"base_url":"https://models.example/v1"}},"recommended_api":"chat-completions"},
                "b": {"type":"chat","api":{"chat-completions":{"base_url":"https://models.example/v1"}},"recommended_api":"chat-completions"}
            }
        });
        assert_eq!(
            suggested_base_url(&shard).as_deref(),
            Some("https://models.example/v1")
        );
    }
}
