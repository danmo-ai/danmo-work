//! Host-owned vendor/model -> dialect routing.
//!
//! model-client executes an explicit dialect or the protocol standard; it no
//! longer knows any catalog vocabulary. This module owns the models.dev
//! provider/model ID vocabulary and the matching algorithm, and resolves the
//! dialect at model-save time (persisted alongside the metadata snapshot).
//! A None result means the protocol standard dialect.

use model_client::Protocol;

/// Normalize models.dev catalog provider aliases to a canonical vendor key.
fn canonical_vendor(catalog_provider_id: &str) -> &str {
    match catalog_provider_id {
        "alibaba-cn" | "alibaba-coding-plan" | "alibaba-coding-plan-cn" => "alibaba",
        "zai" | "zhipuai" => "zhipu",
        other => other,
    }
}

#[derive(Clone, Copy)]
enum ModelMatch {
    Any,
    Exact(&'static str),
    Prefix(&'static str),
}

#[derive(Clone, Copy)]
struct Binding {
    vendor: &'static str,
    model: ModelMatch,
    protocol: Protocol,
    dialect: &'static str,
}

fn bindings() -> Vec<Binding> {
    use ModelMatch::{Any, Exact, Prefix};
    use Protocol::{AnthropicMessages, OpenAiChat, OpenAiResponses};
    vec![
        Binding {
            vendor: "deepseek",
            model: Any,
            protocol: OpenAiChat,
            dialect: "deepseek",
        },
        Binding {
            vendor: "moonshotai",
            model: Any,
            protocol: OpenAiChat,
            dialect: "kimi",
        },
        Binding {
            vendor: "moonshotai",
            model: Exact("kimi-code"),
            protocol: OpenAiChat,
            dialect: "kimi_code",
        },
        Binding {
            vendor: "moonshotai",
            model: Exact("kimi-for-coding"),
            protocol: OpenAiChat,
            dialect: "kimi_code",
        },
        Binding {
            vendor: "moonshotai",
            model: Prefix("kimi-k2.7-code"),
            protocol: OpenAiChat,
            dialect: "kimi_code",
        },
        Binding {
            vendor: "moonshotai",
            model: Prefix("kimi-k3"),
            protocol: OpenAiChat,
            dialect: "kimi_k3",
        },
        Binding {
            vendor: "zhipu",
            model: Any,
            protocol: OpenAiChat,
            dialect: "glm",
        },
        Binding {
            vendor: "minimax",
            model: Any,
            protocol: OpenAiChat,
            dialect: "minimax",
        },
        Binding {
            vendor: "minimax",
            model: Any,
            protocol: AnthropicMessages,
            dialect: "minimax",
        },
        Binding {
            vendor: "xai",
            model: Any,
            protocol: OpenAiChat,
            dialect: "grok",
        },
        Binding {
            vendor: "qianfan",
            model: Any,
            protocol: OpenAiChat,
            dialect: "qianfan",
        },
        Binding {
            vendor: "hunyuan",
            model: Any,
            protocol: OpenAiChat,
            dialect: "hunyuan",
        },
        Binding {
            vendor: "alibaba",
            model: Prefix("qwen"),
            protocol: OpenAiChat,
            dialect: "qwen",
        },
        Binding {
            vendor: "alibaba",
            model: Prefix("qwen"),
            protocol: OpenAiResponses,
            dialect: "qwen",
        },
        Binding {
            vendor: "alibaba",
            model: Prefix("ernie"),
            protocol: OpenAiChat,
            dialect: "qianfan_ernie",
        },
    ]
}

/// Split a model name into its family stem (before the first ASCII digit),
/// leading version number, and variant tail (after the version):
/// `kimi-k3.1-pro` -> ("kimi-k", 3.1, "-pro"). Version inheritance requires an
/// identical stem AND tail, so a plain model never inherits a `-code` variant's
/// dialect (and vice versa). Names without a parseable version return None.
fn family_version(value: &str) -> Option<(&str, f64, &str)> {
    let start = value.find(|ch: char| ch.is_ascii_digit())?;
    let rest = &value[start..];
    let end = rest
        .find(|ch: char| !ch.is_ascii_digit() && ch != '.')
        .unwrap_or(rest.len());
    let token = &rest[..end];
    if token.ends_with('.') {
        return None;
    }
    let version = token.parse::<f64>().ok()?;
    Some((&value[..start], version, &rest[end..]))
}

fn match_name(model: ModelMatch) -> Option<&'static str> {
    match model {
        ModelMatch::Exact(name) | ModelMatch::Prefix(name) => Some(name),
        ModelMatch::Any => None,
    }
}

/// Resolve the dialect ID for a catalog model, or None for the protocol
/// standard. Routing order: exact model > longest family prefix > nearest
/// known predecessor version > vendor default > standard.
pub fn resolve_dialect(
    catalog_provider_id: &str,
    model_id: &str,
    protocol: Protocol,
) -> Option<String> {
    let vendor = canonical_vendor(catalog_provider_id);
    let scoped: Vec<Binding> = bindings()
        .into_iter()
        .filter(|binding| binding.vendor == vendor && binding.protocol == protocol)
        .collect();
    let qualify = |dialect: &str| format!("{}/{}", protocol.as_str(), dialect);
    if let Some(binding) = scoped
        .iter()
        .rev()
        .find(|binding| matches!(binding.model, ModelMatch::Exact(name) if name == model_id))
    {
        return Some(qualify(binding.dialect));
    }
    if let Some(binding) = scoped
        .iter()
        .filter_map(|binding| match binding.model {
            ModelMatch::Prefix(prefix) if model_id.starts_with(prefix) => {
                Some((prefix.len(), binding))
            }
            _ => None,
        })
        .max_by_key(|(len, _)| *len)
        .map(|(_, binding)| binding)
    {
        return Some(qualify(binding.dialect));
    }
    if let Some((stem, version, tail)) = family_version(model_id) {
        if let Some(binding) = scoped
            .iter()
            .filter_map(|binding| {
                let name = match_name(binding.model)?;
                let (donor_stem, donor_version, donor_tail) = family_version(name)?;
                (donor_stem == stem && donor_tail == tail && donor_version <= version)
                    .then_some((donor_version, binding))
            })
            .max_by(|(left, _), (right, _)| left.total_cmp(right))
            .map(|(_, binding)| binding)
        {
            return Some(qualify(binding.dialect));
        }
    }
    if let Some(binding) = scoped
        .iter()
        .rev()
        .find(|binding| matches!(binding.model, ModelMatch::Any))
    {
        return Some(qualify(binding.dialect));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn family_version_parses_stem_and_leading_number() {
        assert_eq!(family_version("kimi-k4"), Some(("kimi-k", 4.0, "")));
        assert_eq!(
            family_version("kimi-k2.7-code"),
            Some(("kimi-k", 2.7, "-code"))
        );
        assert_eq!(family_version("qwen3.5-plus"), Some(("qwen", 3.5, "-plus")));
        assert_eq!(
            family_version("ernie-4.5-turbo"),
            Some(("ernie-", 4.5, "-turbo"))
        );
        assert_eq!(family_version("qwen"), None);
        assert_eq!(family_version("deepseek-chat"), None);
        assert_eq!(family_version("model-4."), None);
    }

    #[test]
    fn vendor_defaults_and_standard_fallback() {
        assert_eq!(
            resolve_dialect("deepseek", "deepseek-chat", Protocol::OpenAiChat).as_deref(),
            Some("openai_chat/deepseek")
        );
        assert_eq!(
            resolve_dialect("acme", "mystery", Protocol::OpenAiChat),
            None
        );
        // Third-party models on a marketplace vendor stay standard.
        assert_eq!(
            resolve_dialect("alibaba", "deepseek-r1", Protocol::OpenAiChat),
            None
        );
    }

    #[test]
    fn family_prefix_routes_new_models() {
        assert_eq!(
            resolve_dialect("alibaba", "qwen4-max", Protocol::OpenAiChat).as_deref(),
            Some("openai_chat/qwen")
        );
        assert_eq!(
            resolve_dialect("alibaba", "qwen4-max", Protocol::OpenAiResponses).as_deref(),
            Some("openai_responses/qwen")
        );
        assert_eq!(
            resolve_dialect("alibaba", "ernie-5.0-turbo", Protocol::OpenAiChat).as_deref(),
            Some("openai_chat/qianfan_ernie")
        );
    }

    #[test]
    fn new_versions_inherit_nearest_predecessor() {
        assert_eq!(
            resolve_dialect("moonshotai", "kimi-k4", Protocol::OpenAiChat).as_deref(),
            Some("openai_chat/kimi_k3")
        );
        assert_eq!(
            resolve_dialect("moonshotai", "kimi-k2.8-code", Protocol::OpenAiChat).as_deref(),
            Some("openai_chat/kimi_code")
        );
        // Older than every known version: vendor default.
        assert_eq!(
            resolve_dialect("moonshotai", "kimi-k2.5", Protocol::OpenAiChat).as_deref(),
            Some("openai_chat/kimi")
        );
    }

    #[test]
    fn version_inheritance_never_crosses_variant_lines() {
        // Real models.dev moonshotai models route correctly.
        assert_eq!(
            resolve_dialect("moonshotai", "kimi-k2.6", Protocol::OpenAiChat).as_deref(),
            Some("openai_chat/kimi")
        );
        assert_eq!(
            resolve_dialect("moonshotai", "kimi-k3.1-pro", Protocol::OpenAiChat).as_deref(),
            Some("openai_chat/kimi_k3")
        );
        // A plain newer kimi must NOT inherit the -code variant's forced
        // thinking: no same-tail predecessor -> vendor default, not kimi_code.
        assert_eq!(
            resolve_dialect("moonshotai", "kimi-k2.8", Protocol::OpenAiChat).as_deref(),
            Some("openai_chat/kimi")
        );
        // The -code line inherits within its own tail.
        assert_eq!(
            resolve_dialect("moonshotai", "kimi-k2.8-code", Protocol::OpenAiChat).as_deref(),
            Some("openai_chat/kimi_code")
        );
        // Marketplace third-party models stay standard rather than guessing.
        assert_eq!(
            resolve_dialect("alibaba", "kimi-k3", Protocol::OpenAiChat),
            None
        );
        assert_eq!(
            resolve_dialect("alibaba-cn", "glm-5.4", Protocol::OpenAiChat),
            None
        );
    }

    #[test]
    fn catalog_aliases_normalize_to_canonical_vendor() {
        assert_eq!(
            resolve_dialect("alibaba-cn", "qwen4-max", Protocol::OpenAiChat).as_deref(),
            Some("openai_chat/qwen")
        );
        assert_eq!(
            resolve_dialect("alibaba-coding-plan-cn", "qwen3-max", Protocol::OpenAiChat).as_deref(),
            Some("openai_chat/qwen")
        );
        assert_eq!(
            resolve_dialect("zai", "glm-5", Protocol::OpenAiChat).as_deref(),
            Some("openai_chat/glm")
        );
        assert_eq!(
            resolve_dialect("zhipuai", "glm-5", Protocol::OpenAiChat).as_deref(),
            Some("openai_chat/glm")
        );
    }
}
