use serde_json::{Map, Value};

#[derive(Clone, Copy)]
enum Kind {
    Bool,
    Int,
    Float,
    Str,
    NamedStr(&'static str),
    SliceStr,
    SliceStruct(&'static str, &'static str),
    MapStruct(&'static str, &'static str),
    Struct(&'static str, &'static str),
}

#[derive(Clone, Copy)]
struct Field {
    name: &'static str,
    kind: Kind,
}

fn fields(schema: &str) -> &'static [Field] {
    const UPDATE_CONFIG: &[Field] = &[
        Field {
            name: "data",
            kind: Kind::Struct("ConfigDataSection", "domain.ConfigDataSection"),
        },
        Field {
            name: "server",
            kind: Kind::Struct("ConfigServerSection", "domain.ConfigServerSection"),
        },
        Field {
            name: "instance",
            kind: Kind::Struct("ConfigInstanceSection", "domain.ConfigInstanceSection"),
        },
        Field {
            name: "runtime",
            kind: Kind::Struct("ConfigRuntimeSection", "domain.ConfigRuntimeSection"),
        },
        Field {
            name: "search",
            kind: Kind::Struct(
                "UpsertSearchConfigRequest",
                "domain.UpsertSearchConfigRequest",
            ),
        },
        Field {
            name: "llm",
            kind: Kind::Struct("ConfigLLMSection", "domain.ConfigLLMSection"),
        },
        Field {
            name: "market",
            kind: Kind::Struct("ConfigMarketSection", "domain.ConfigMarketSection"),
        },
        Field {
            name: "channels",
            kind: Kind::Struct("ConfigChannelsSection", "domain.ConfigChannelsSection"),
        },
        Field {
            name: "remote",
            kind: Kind::Struct("ConfigRemoteSection", "domain.ConfigRemoteSection"),
        },
    ];
    const DATA: &[Field] = &[
        Field {
            name: "dir",
            kind: Kind::Str,
        },
        Field {
            name: "database",
            kind: Kind::Str,
        },
        Field {
            name: "storeDatabase",
            kind: Kind::Str,
        },
        Field {
            name: "historyDatabase",
            kind: Kind::Str,
        },
        Field {
            name: "store",
            kind: Kind::Str,
        },
    ];
    const SERVER: &[Field] = &[Field {
        name: "listenAddr",
        kind: Kind::Str,
    }];
    const INSTANCE: &[Field] = &[Field {
        name: "id",
        kind: Kind::Str,
    }];
    const REMOTE: &[Field] = &[
        Field {
            name: "enabled",
            kind: Kind::Bool,
        },
        Field {
            name: "hubUrl",
            kind: Kind::Str,
        },
        Field {
            name: "localBase",
            kind: Kind::Str,
        },
        Field {
            name: "tlsInsecure",
            kind: Kind::Bool,
        },
    ];
    const RUNTIME: &[Field] = &[
        Field {
            name: "autoApprove",
            kind: Kind::Bool,
        },
        Field {
            name: "permissionMode",
            kind: Kind::NamedStr("domain.PermissionMode"),
        },
        Field {
            name: "permissionRules",
            kind: Kind::SliceStruct("PermissionRule", "domain.PermissionRule"),
        },
        Field {
            name: "sandbox",
            kind: Kind::Struct("ConfigSandboxSection", "domain.ConfigSandboxSection"),
        },
        Field {
            name: "environment",
            kind: Kind::Struct(
                "ConfigEnvironmentSection",
                "domain.ConfigEnvironmentSection",
            ),
        },
        Field {
            name: "browser",
            kind: Kind::Struct("ConfigBrowserSection", "domain.ConfigBrowserSection"),
        },
        Field {
            name: "computer",
            kind: Kind::Struct("ConfigComputerSection", "domain.ConfigComputerSection"),
        },
        Field {
            name: "turn",
            kind: Kind::Struct("ConfigTurnSection", "domain.ConfigTurnSection"),
        },
        Field {
            name: "team",
            kind: Kind::Struct("ConfigTeamSection", "domain.ConfigTeamSection"),
        },
        Field {
            name: "tools",
            kind: Kind::Struct("ConfigToolsSection", "domain.ConfigToolsSection"),
        },
        Field {
            name: "memory",
            kind: Kind::Struct("ConfigMemorySection", "domain.ConfigMemorySection"),
        },
        Field {
            name: "table",
            kind: Kind::Struct("ConfigTableSection", "domain.ConfigTableSection"),
        },
        Field {
            name: "knowledge",
            kind: Kind::Struct("ConfigKnowledgeSection", "domain.ConfigKnowledgeSection"),
        },
        Field {
            name: "compaction",
            kind: Kind::Struct("ConfigCompactionSection", "domain.ConfigCompactionSection"),
        },
        Field {
            name: "retention",
            kind: Kind::Struct("ConfigRetentionSection", "domain.ConfigRetentionSection"),
        },
    ];
    const PERMISSION_RULE: &[Field] = &[
        Field {
            name: "pattern",
            kind: Kind::Str,
        },
        Field {
            name: "action",
            kind: Kind::NamedStr("domain.PermAction"),
        },
    ];
    const SANDBOX: &[Field] = &[
        Field {
            name: "enabled",
            kind: Kind::Bool,
        },
        Field {
            name: "mode",
            kind: Kind::NamedStr("domain.SandboxMode"),
        },
        Field {
            name: "network",
            kind: Kind::NamedStr("domain.SandboxNetwork"),
        },
        Field {
            name: "allowlistDomains",
            kind: Kind::SliceStr,
        },
        Field {
            name: "backend",
            kind: Kind::Str,
        },
        Field {
            name: "profile",
            kind: Kind::Str,
        },
        Field {
            name: "image",
            kind: Kind::Str,
        },
        Field {
            name: "tarPath",
            kind: Kind::Str,
        },
        Field {
            name: "workspaceMount",
            kind: Kind::Str,
        },
        Field {
            name: "resources",
            kind: Kind::Struct("EnvironmentResources", "domain.EnvironmentResources"),
        },
        Field {
            name: "desktopWidth",
            kind: Kind::Int,
        },
        Field {
            name: "desktopHeight",
            kind: Kind::Int,
        },
        Field {
            name: "desktopMaxShotEdge",
            kind: Kind::Int,
        },
    ];
    const ENVIRONMENT_RESOURCES: &[Field] = &[
        Field {
            name: "cpus",
            kind: Kind::Str,
        },
        Field {
            name: "memory",
            kind: Kind::Str,
        },
        Field {
            name: "pids",
            kind: Kind::Int,
        },
    ];
    const ENVIRONMENT: &[Field] = &[
        Field {
            name: "backend",
            kind: Kind::NamedStr("domain.EnvironmentBackend"),
        },
        Field {
            name: "engine",
            kind: Kind::NamedStr("domain.EnvironmentEngine"),
        },
        Field {
            name: "image",
            kind: Kind::Str,
        },
        Field {
            name: "tarPath",
            kind: Kind::Str,
        },
        Field {
            name: "workspaceMount",
            kind: Kind::Str,
        },
        Field {
            name: "resources",
            kind: Kind::Struct("EnvironmentResources", "domain.EnvironmentResources"),
        },
    ];
    const BROWSER: &[Field] = &[
        Field {
            name: "enabled",
            kind: Kind::Bool,
        },
        Field {
            name: "executablePath",
            kind: Kind::Str,
        },
        Field {
            name: "cdpUrl",
            kind: Kind::Str,
        },
    ];
    const COMPUTER: &[Field] = &[
        Field {
            name: "enabled",
            kind: Kind::Bool,
        },
        Field {
            name: "display",
            kind: Kind::Str,
        },
        Field {
            name: "maxShotEdge",
            kind: Kind::Int,
        },
        Field {
            name: "target",
            kind: Kind::Str,
        },
    ];
    const TURN: &[Field] = &[
        Field {
            name: "doomLoopThreshold",
            kind: Kind::Int,
        },
        Field {
            name: "maxStepsDefault",
            kind: Kind::Int,
        },
        Field {
            name: "maxLLMFailures",
            kind: Kind::Int,
        },
        Field {
            name: "llmHttpTimeoutSec",
            kind: Kind::Int,
        },
    ];
    const TEAM: &[Field] = &[Field {
        name: "maxDelegationDepth",
        kind: Kind::Int,
    }];
    const TOOLS: &[Field] = &[Field {
        name: "maxOutputChars",
        kind: Kind::Int,
    }];
    const MEMORY: &[Field] = &[Field {
        name: "readTopK",
        kind: Kind::Int,
    }];
    const TABLE: &[Field] = &[
        Field {
            name: "maxRowsPerUpsert",
            kind: Kind::Int,
        },
        Field {
            name: "maxRowsPerTurn",
            kind: Kind::Int,
        },
        Field {
            name: "maxRowsPerTable",
            kind: Kind::Int,
        },
        Field {
            name: "maxRowBytes",
            kind: Kind::Int,
        },
        Field {
            name: "maxTablesPerScope",
            kind: Kind::Int,
        },
        Field {
            name: "queryDefaultLimit",
            kind: Kind::Int,
        },
        Field {
            name: "queryMaxLimit",
            kind: Kind::Int,
        },
        Field {
            name: "maxRowChars",
            kind: Kind::Int,
        },
    ];
    const KNOWLEDGE: &[Field] = &[
        Field {
            name: "searchTopK",
            kind: Kind::Int,
        },
        Field {
            name: "chapterMaxTokens",
            kind: Kind::Int,
        },
        Field {
            name: "vectorHybrid",
            kind: Kind::Bool,
        },
    ];
    const COMPACTION: &[Field] = &[
        Field {
            name: "enabled",
            kind: Kind::Bool,
        },
        Field {
            name: "model",
            kind: Kind::Str,
        },
        Field {
            name: "triggerRatio",
            kind: Kind::Float,
        },
        Field {
            name: "lowWaterRatio",
            kind: Kind::Float,
        },
        Field {
            name: "cutTokens",
            kind: Kind::Int,
        },
        Field {
            name: "turnInterval",
            kind: Kind::Int,
        },
        Field {
            name: "subInterval",
            kind: Kind::Int,
        },
        Field {
            name: "toolTruncate",
            kind: Kind::Int,
        },
        Field {
            name: "keepRecentToolSteps",
            kind: Kind::Int,
        },
    ];
    const RETENTION: &[Field] = &[Field {
        name: "historyMaxAgeDays",
        kind: Kind::Int,
    }];
    const SEARCH: &[Field] = &[
        Field {
            name: "provider",
            kind: Kind::NamedStr("domain.SearchProvider"),
        },
        Field {
            name: "baseUrl",
            kind: Kind::Str,
        },
        Field {
            name: "apiKey",
            kind: Kind::Str,
        },
        Field {
            name: "timeoutMs",
            kind: Kind::Int,
        },
        Field {
            name: "maxResults",
            kind: Kind::Int,
        },
        Field {
            name: "proxy",
            kind: Kind::Str,
        },
        Field {
            name: "userAgent",
            kind: Kind::Str,
        },
        Field {
            name: "htmlFallback",
            kind: Kind::Bool,
        },
    ];
    const LLM: &[Field] = &[
        Field {
            name: "providers",
            kind: Kind::SliceStruct("LLMProviderPreset", "domain.LLMProviderPreset"),
        },
        Field {
            name: "models",
            kind: Kind::SliceStruct("ModelConfig", "domain.ModelConfig"),
        },
    ];
    const LLM_PROVIDER_PRESET: &[Field] = &[
        Field {
            name: "id",
            kind: Kind::Str,
        },
        Field {
            name: "name",
            kind: Kind::Str,
        },
        Field {
            name: "provider",
            kind: Kind::NamedStr("domain.LLMProviderType"),
        },
        Field {
            name: "baseUrl",
            kind: Kind::Str,
        },
        Field {
            name: "defaultProtocolDialect",
            kind: Kind::Str,
        },
        Field {
            name: "icon",
            kind: Kind::Str,
        },
        Field {
            name: "description",
            kind: Kind::Str,
        },
    ];
    const MODEL_CONFIG: &[Field] = &[
        Field {
            name: "model",
            kind: Kind::Str,
        },
        Field {
            name: "context_window",
            kind: Kind::Int,
        },
        Field {
            name: "max_output",
            kind: Kind::Int,
        },
        Field {
            name: "temperature",
            kind: Kind::Float,
        },
        Field {
            name: "top_p",
            kind: Kind::Float,
        },
        Field {
            name: "frequency_penalty",
            kind: Kind::Float,
        },
        Field {
            name: "presence_penalty",
            kind: Kind::Float,
        },
        Field {
            name: "stop",
            kind: Kind::SliceStr,
        },
        Field {
            name: "available_efforts",
            kind: Kind::SliceStr,
        },
        Field {
            name: "vision",
            kind: Kind::Bool,
        },
    ];
    const MARKET: &[Field] = &[
        Field {
            name: "cacheTtlHours",
            kind: Kind::Int,
        },
        Field {
            name: "sources",
            kind: Kind::SliceStruct("MarketSource", "domain.MarketSource"),
        },
    ];
    const MARKET_SOURCE: &[Field] = &[
        Field {
            name: "id",
            kind: Kind::Str,
        },
        Field {
            name: "name",
            kind: Kind::Str,
        },
        Field {
            name: "kind",
            kind: Kind::Str,
        },
        Field {
            name: "platform",
            kind: Kind::Str,
        },
        Field {
            name: "repo",
            kind: Kind::Str,
        },
        Field {
            name: "ref",
            kind: Kind::Str,
        },
        Field {
            name: "catalogPath",
            kind: Kind::Str,
        },
        Field {
            name: "token",
            kind: Kind::Str,
        },
        Field {
            name: "enabled",
            kind: Kind::Bool,
        },
        Field {
            name: "priority",
            kind: Kind::Int,
        },
    ];
    const CHANNELS: &[Field] = &[
        Field {
            name: "weixin",
            kind: Kind::Struct("ConfigWeixinChannel", "domain.ConfigWeixinChannel"),
        },
        Field {
            name: "feishu",
            kind: Kind::Struct("ConfigFeishuChannel", "domain.ConfigFeishuChannel"),
        },
        Field {
            name: "wecom",
            kind: Kind::Struct("ConfigWecomChannel", "domain.ConfigWecomChannel"),
        },
        Field {
            name: "qq",
            kind: Kind::Struct("ConfigQQChannel", "domain.ConfigQQChannel"),
        },
    ];
    const WEIXIN: &[Field] = &[
        Field {
            name: "enabled",
            kind: Kind::Bool,
        },
        Field {
            name: "defaultAgentId",
            kind: Kind::Str,
        },
        Field {
            name: "defaultModelId",
            kind: Kind::Str,
        },
        Field {
            name: "autoApprove",
            kind: Kind::Bool,
        },
        Field {
            name: "defaultProjectId",
            kind: Kind::Str,
        },
    ];
    const FEISHU: &[Field] = &[
        Field {
            name: "enabled",
            kind: Kind::Bool,
        },
        Field {
            name: "defaultAgentId",
            kind: Kind::Str,
        },
        Field {
            name: "defaultModelId",
            kind: Kind::Str,
        },
        Field {
            name: "autoApprove",
            kind: Kind::Bool,
        },
        Field {
            name: "appId",
            kind: Kind::Str,
        },
        Field {
            name: "appSecret",
            kind: Kind::Str,
        },
        Field {
            name: "domain",
            kind: Kind::Str,
        },
        Field {
            name: "projectId",
            kind: Kind::Str,
        },
        Field {
            name: "richProgress",
            kind: Kind::Bool,
        },
    ];
    const WECOM: &[Field] = &[
        Field {
            name: "enabled",
            kind: Kind::Bool,
        },
        Field {
            name: "defaultAgentId",
            kind: Kind::Str,
        },
        Field {
            name: "defaultModelId",
            kind: Kind::Str,
        },
        Field {
            name: "autoApprove",
            kind: Kind::Bool,
        },
        Field {
            name: "botId",
            kind: Kind::Str,
        },
        Field {
            name: "secret",
            kind: Kind::Str,
        },
        Field {
            name: "wsUrl",
            kind: Kind::Str,
        },
        Field {
            name: "projectId",
            kind: Kind::Str,
        },
    ];
    const QQ: &[Field] = &[
        Field {
            name: "enabled",
            kind: Kind::Bool,
        },
        Field {
            name: "defaultAgentId",
            kind: Kind::Str,
        },
        Field {
            name: "defaultModelId",
            kind: Kind::Str,
        },
        Field {
            name: "autoApprove",
            kind: Kind::Bool,
        },
        Field {
            name: "appId",
            kind: Kind::Str,
        },
        Field {
            name: "clientSecret",
            kind: Kind::Str,
        },
        Field {
            name: "projectId",
            kind: Kind::Str,
        },
        Field {
            name: "nativeC2cStream",
            kind: Kind::Bool,
        },
        Field {
            name: "group",
            kind: Kind::Struct("ConfigQQGroupPolicy", "domain.ConfigQQGroupPolicy"),
        },
    ];
    const QQ_GROUP: &[Field] = &[
        Field {
            name: "requireMention",
            kind: Kind::Bool,
        },
        Field {
            name: "denyTools",
            kind: Kind::SliceStr,
        },
        Field {
            name: "groups",
            kind: Kind::MapStruct("ConfigQQGroupOverride", "domain.ConfigQQGroupOverride"),
        },
    ];
    const QQ_GROUP_OVERRIDE: &[Field] = &[
        Field {
            name: "requireMention",
            kind: Kind::Bool,
        },
        Field {
            name: "denyTools",
            kind: Kind::SliceStr,
        },
    ];
    match schema {
        "UpdateConfigFileRequest" => UPDATE_CONFIG,
        "ConfigDataSection" => DATA,
        "ConfigServerSection" => SERVER,
        "ConfigInstanceSection" => INSTANCE,
        "ConfigRemoteSection" => REMOTE,
        "ConfigRuntimeSection" => RUNTIME,
        "PermissionRule" => PERMISSION_RULE,
        "ConfigSandboxSection" => SANDBOX,
        "EnvironmentResources" => ENVIRONMENT_RESOURCES,
        "ConfigEnvironmentSection" => ENVIRONMENT,
        "ConfigBrowserSection" => BROWSER,
        "ConfigComputerSection" => COMPUTER,
        "ConfigTurnSection" => TURN,
        "ConfigTeamSection" => TEAM,
        "ConfigToolsSection" => TOOLS,
        "ConfigMemorySection" => MEMORY,
        "ConfigTableSection" => TABLE,
        "ConfigKnowledgeSection" => KNOWLEDGE,
        "ConfigCompactionSection" => COMPACTION,
        "ConfigRetentionSection" => RETENTION,
        "UpsertSearchConfigRequest" => SEARCH,
        "ConfigLLMSection" => LLM,
        "LLMProviderPreset" => LLM_PROVIDER_PRESET,
        "ModelConfig" => MODEL_CONFIG,
        "ConfigMarketSection" => MARKET,
        "MarketSource" => MARKET_SOURCE,
        "ConfigChannelsSection" => CHANNELS,
        "ConfigWeixinChannel" => WEIXIN,
        "ConfigFeishuChannel" => FEISHU,
        "ConfigWecomChannel" => WECOM,
        "ConfigQQChannel" => QQ,
        "ConfigQQGroupPolicy" => QQ_GROUP,
        "ConfigQQGroupOverride" => QQ_GROUP_OVERRIDE,
        _ => &[],
    }
}

fn kind_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn field_error(kind: &str, owner: &str, path: &str, expected: &str) -> String {
    format!("json: cannot unmarshal {kind} into Go struct field {owner}.{path} of type {expected}")
}

fn sanitize_kind(kind: Kind, value: &Value, owner: &str, path: &str) -> Result<Value, String> {
    match kind {
        Kind::Bool => {
            if value.is_boolean() {
                Ok(value.clone())
            } else {
                Err(field_error(kind_name(value), owner, path, "bool"))
            }
        }
        Kind::Int => {
            if value.is_i64() || value.is_u64() {
                Ok(value.clone())
            } else if value.is_number() {
                Err(field_error(&format!("number {value}"), owner, path, "int"))
            } else {
                Err(field_error(kind_name(value), owner, path, "int"))
            }
        }
        Kind::Float => {
            if value.is_number() {
                Ok(value.clone())
            } else {
                Err(field_error(kind_name(value), owner, path, "float64"))
            }
        }
        Kind::Str => {
            if value.is_string() {
                Ok(value.clone())
            } else {
                Err(field_error(kind_name(value), owner, path, "string"))
            }
        }
        Kind::NamedStr(go_type) => {
            if value.is_string() {
                Ok(value.clone())
            } else {
                Err(field_error(kind_name(value), owner, path, go_type))
            }
        }
        Kind::SliceStr => {
            let Some(values) = value.as_array() else {
                return Err(field_error(kind_name(value), owner, path, "[]string"));
            };
            let mut out = Vec::with_capacity(values.len());
            for item in values {
                if item.is_null() {
                    out.push(Value::String(String::new()));
                } else if item.is_string() {
                    out.push(item.clone());
                } else {
                    return Err(field_error(kind_name(item), owner, path, "string"));
                }
            }
            Ok(Value::Array(out))
        }
        Kind::SliceStruct(schema, elem_go) => {
            let Some(values) = value.as_array() else {
                return Err(field_error(
                    kind_name(value),
                    owner,
                    path,
                    &format!("[]{}", elem_go),
                ));
            };
            let mut out = Vec::with_capacity(values.len());
            for item in values {
                if item.is_null() {
                    out.push(Value::Object(Map::new()));
                } else if let Some(object) = item.as_object() {
                    out.push(Value::Object(sanitize_object(schema, object, path)?));
                } else {
                    return Err(field_error(kind_name(item), owner, path, elem_go));
                }
            }
            Ok(Value::Array(out))
        }
        Kind::MapStruct(schema, elem_go) => {
            let Some(values) = value.as_object() else {
                return Err(field_error(
                    kind_name(value),
                    owner,
                    path,
                    &format!("map[string]{}", elem_go),
                ));
            };
            let mut out = Map::new();
            for (key, item) in values {
                if item.is_null() {
                    out.insert(key.clone(), Value::Object(Map::new()));
                } else if let Some(object) = item.as_object() {
                    out.insert(
                        key.clone(),
                        Value::Object(sanitize_object(schema, object, path)?),
                    );
                } else {
                    return Err(field_error(kind_name(item), owner, path, elem_go));
                }
            }
            Ok(Value::Object(out))
        }
        Kind::Struct(schema, go_type) => {
            let Some(object) = value.as_object() else {
                return Err(field_error(kind_name(value), owner, path, go_type));
            };
            Ok(Value::Object(sanitize_object(schema, object, path)?))
        }
    }
}

fn sanitize_object(
    schema: &str,
    object: &Map<String, Value>,
    path_prefix: &str,
) -> Result<Map<String, Value>, String> {
    let mut out = Map::new();
    for field in fields(schema) {
        let Some(value) = object.get(field.name) else {
            continue;
        };
        if value.is_null() {
            continue;
        }
        let path = if path_prefix.is_empty() {
            field.name.to_string()
        } else {
            format!("{path_prefix}.{}", field.name)
        };
        let sanitized = sanitize_kind(field.kind, value, schema, &path)?;
        out.insert(field.name.to_string(), sanitized);
    }
    Ok(out)
}

pub(crate) fn sanitize_update_config(patch: &Value) -> Result<Value, String> {
    let Some(object) = patch.as_object() else {
        return Err(format!(
            "json: cannot unmarshal {} into Go value of type domain.UpdateConfigFileRequest",
            kind_name(patch)
        ));
    };
    Ok(Value::Object(sanitize_object(
        "UpdateConfigFileRequest",
        object,
        "",
    )?))
}
