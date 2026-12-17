use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

pub const EVENT_USER_PROMPT_SUBMIT: &str = "userPromptSubmit";
pub const EVENT_SUBAGENT_START: &str = "subagentStart";
pub const DEFAULT_TIMEOUT_SECS: u64 = 10;
pub const MAX_ADDITIONAL_CONTEXT_CHARS: usize = 4000;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HookHandler {
    #[serde(rename = "type")]
    pub kind: String,
    pub command: String,
    #[serde(rename = "timeoutSec")]
    pub timeout_sec: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HookMatcherGroup {
    pub matcher: String,
    pub hooks: Vec<HookHandler>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HooksConfig {
    pub version: i64,
    pub hooks: std::collections::BTreeMap<String, Vec<HookMatcherGroup>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ResolvedHook {
    pub plugin_name: String,
    pub plugin_root: PathBuf,
    pub event: String,
    pub matcher: String,
    pub command: String,
    pub timeout_sec: u64,
}

/// Parses and validates a plugin hooks.json (Go LoadHooksConfig parity).
pub fn load_hooks_config(path: &std::path::Path) -> Result<HooksConfig, String> {
    let text = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
    let config: HooksConfig =
        serde_json::from_str(&text).map_err(|error| format!("hooks.json parse: {error}"))?;
    for (event, groups) in &config.hooks {
        match event.as_str() {
            EVENT_USER_PROMPT_SUBMIT | EVENT_SUBAGENT_START => {}
            other => {
                return Err(format!(
                    "hooks.json: unsupported event {other:?} (v1: userPromptSubmit | subagentStart)"
                ))
            }
        }
        for (group_index, group) in groups.iter().enumerate() {
            for (hook_index, hook) in group.hooks.iter().enumerate() {
                if hook.kind != "command" {
                    return Err(format!(
                        "hooks.json: {}[{}].hooks[{}]: unsupported handler type {:?} (v1: command)",
                        event, group_index, hook_index, hook.kind
                    ));
                }
                if hook.command.trim().is_empty() {
                    return Err(format!(
                        "hooks.json: {}[{}].hooks[{}]: empty command",
                        event, group_index, hook_index
                    ));
                }
            }
        }
    }
    Ok(config)
}

pub fn resolve_hooks(
    plugin_name: &str,
    plugin_root: &str,
    config: &HooksConfig,
) -> Vec<ResolvedHook> {
    let mut out = Vec::new();
    for (event, groups) in &config.hooks {
        for group in groups {
            for hook in &group.hooks {
                out.push(ResolvedHook {
                    plugin_name: plugin_name.to_string(),
                    plugin_root: PathBuf::from(plugin_root),
                    event: event.clone(),
                    matcher: group.matcher.clone(),
                    command: hook.command.clone(),
                    timeout_sec: hook.timeout_sec,
                });
            }
        }
    }
    out
}

pub fn matcher_matches(matcher: &str, agent_id: &str) -> bool {
    if matcher.is_empty() {
        return true;
    }
    for alt in matcher.split('|') {
        if !alt.is_empty() && alt == agent_id {
            return true;
        }
    }
    false
}

pub fn hooks_for_agent(hooks: &[ResolvedHook], event: &str, agent_id: &str) -> Vec<ResolvedHook> {
    hooks
        .iter()
        .filter(|hook| hook.event == event && matcher_matches(&hook.matcher, agent_id))
        .cloned()
        .collect()
}

#[derive(Serialize)]
struct HookStdinPayload<'a> {
    event: &'a str,
    agent_id: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    session_id: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    project_id: &'a str,
    workdir: &'a str,
    goal: &'a str,
}

#[derive(Deserialize, Default)]
struct HookStdoutPayload {
    #[serde(rename = "additionalContext")]
    additional_context: String,
}

pub async fn context_text(
    hooks: &[ResolvedHook],
    event: &str,
    agent_id: &str,
    session_id: &str,
    project_id: &str,
    work_dir: &str,
    goal: &str,
) -> String {
    let matched = hooks_for_agent(hooks, event, agent_id);
    if matched.is_empty() {
        return String::new();
    }
    let mut parts = Vec::new();
    for hook in matched {
        if let Some(text) =
            run_context_hook(&hook, agent_id, session_id, project_id, work_dir, goal).await
        {
            parts.push(text);
        }
    }
    parts.join("\n\n")
}

pub fn substitute_hook_command(
    command: &str,
    plugin_root: &std::path::Path,
    work_dir: &str,
) -> String {
    let root = plugin_root.to_string_lossy();
    command
        .replace("${PLUGIN_DIR}", &root)
        .replace("${WORKDIR}", work_dir)
}

pub async fn run_context_hook(
    hook: &ResolvedHook,
    agent_id: &str,
    session_id: &str,
    project_id: &str,
    work_dir: &str,
    goal: &str,
) -> Option<String> {
    let command = substitute_hook_command(&hook.command, &hook.plugin_root, work_dir);
    let timeout = if hook.timeout_sec == 0 {
        DEFAULT_TIMEOUT_SECS
    } else {
        hook.timeout_sec
    };
    let payload = HookStdinPayload {
        event: &hook.event,
        agent_id,
        session_id,
        project_id,
        workdir: work_dir,
        goal,
    };
    let payload = match serde_json::to_vec(&payload) {
        Ok(payload) => payload,
        Err(error) => {
            tracing::warn!(%error, plugin = %hook.plugin_name, event = %hook.event, "hook payload serialization failed");
            return None;
        }
    };
    #[cfg(windows)]
    let mut builder = {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", &command]);
        cmd
    };
    #[cfg(not(windows))]
    let mut builder = {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", &command]);
        cmd
    };
    if !work_dir.is_empty() {
        builder.current_dir(work_dir);
    }
    builder
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let mut child = match builder.spawn() {
        Ok(child) => child,
        Err(error) => {
            tracing::warn!(%error, plugin = %hook.plugin_name, event = %hook.event, "hook spawn failed");
            return None;
        }
    };
    if let Some(mut stdin) = child.stdin.take() {
        if let Err(error) = stdin.write_all(&payload).await {
            tracing::warn!(%error, plugin = %hook.plugin_name, event = %hook.event, "hook stdin write failed");
            return None;
        }
        drop(stdin);
    }
    let output = match tokio::time::timeout(Duration::from_secs(timeout), child.wait_with_output())
        .await
    {
        Ok(Ok(output)) => output,
        Ok(Err(error)) => {
            tracing::warn!(%error, plugin = %hook.plugin_name, event = %hook.event, "hook run failed");
            return None;
        }
        Err(_) => {
            tracing::warn!(plugin = %hook.plugin_name, event = %hook.event, "hook timed out");
            return None;
        }
    };
    if !output.status.success() {
        tracing::warn!(
            plugin = %hook.plugin_name,
            event = %hook.event,
            stderr = %String::from_utf8_lossy(&output.stderr).trim(),
            "hook command failed"
        );
        return None;
    }
    let parsed: HookStdoutPayload = match serde_json::from_slice(&output.stdout) {
        Ok(parsed) => parsed,
        Err(error) => {
            tracing::warn!(%error, plugin = %hook.plugin_name, event = %hook.event, "hook invalid stdout JSON");
            return None;
        }
    };
    let mut text = parsed.additional_context.trim().to_string();
    if text.is_empty() {
        return None;
    }
    if text.chars().count() > MAX_ADDITIONAL_CONTEXT_CHARS {
        text = text
            .chars()
            .take(MAX_ADDITIONAL_CONTEXT_CHARS)
            .collect::<String>()
            + "…";
    }
    Some(format!(
        "<plugin-context source=\"{}/{}\">\n{}\n</plugin-context>",
        hook.plugin_name, hook.event, text
    ))
}

pub fn join_ephemeral(parts: impl IntoIterator<Item = String>) -> String {
    let non_empty: Vec<String> = parts
        .into_iter()
        .filter(|part| !part.trim().is_empty())
        .collect();
    non_empty.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_config_matches_agents_and_substitutes_placeholders() {
        let temp = tempfile::tempdir().unwrap();
        let valid = temp.path().join("hooks.json");
        std::fs::write(
            &valid,
            r#"{"version":1,"hooks":{"userPromptSubmit":[{"matcher":"main|assistant","hooks":[{"type":"command","command":"run ${PLUGIN_DIR}/a.sh ${WORKDIR}"}]}]}}"#,
        )
        .unwrap();
        let config = load_hooks_config(&valid).unwrap();
        assert_eq!(config.version, 1);
        assert_eq!(config.hooks["userPromptSubmit"].len(), 1);
        let resolved = resolve_hooks("p", "/plugins/p", &config);
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].timeout_sec, 0);
        assert!(matcher_matches("", "any"));
        assert!(matcher_matches("main|assistant", "assistant"));
        assert!(!matcher_matches("main|assistant", "worker"));
        assert_eq!(
            substitute_hook_command(&resolved[0].command, &resolved[0].plugin_root, "/work"),
            "run /plugins/p/a.sh /work"
        );
        assert!(hooks_for_agent(&resolved, EVENT_USER_PROMPT_SUBMIT, "main").len() == 1);
        assert!(hooks_for_agent(&resolved, EVENT_SUBAGENT_START, "main").is_empty());

        for (body, needle) in [
            (r#"{"hooks":{"stop":[]}}"#, "unsupported event"),
            (
                r#"{"hooks":{"userPromptSubmit":[{"hooks":[{"type":"http","command":"x"}]}]}}"#,
                "unsupported handler type",
            ),
            (
                r#"{"hooks":{"userPromptSubmit":[{"hooks":[{"type":"command","command":"  "}]}]}}"#,
                "empty command",
            ),
        ] {
            std::fs::write(&valid, body).unwrap();
            let error = load_hooks_config(&valid).unwrap_err();
            assert!(error.contains(needle), "{error}");
        }
    }

    #[tokio::test]
    async fn context_hooks_trim_truncate_wrap_and_skip_failures() {
        let long = "a".repeat(MAX_ADDITIONAL_CONTEXT_CHARS + 1);
        let command = format!("printf '%s' '{{\"additionalContext\":\"  {}  \"}}'", long);
        let hook = ResolvedHook {
            plugin_name: "demo".into(),
            plugin_root: PathBuf::from("/tmp"),
            event: EVENT_USER_PROMPT_SUBMIT.into(),
            matcher: "main".into(),
            command,
            timeout_sec: 5,
        };
        let text = context_text(
            std::slice::from_ref(&hook),
            EVENT_USER_PROMPT_SUBMIT,
            "main",
            "s1",
            "p1",
            "",
            "goal",
        )
        .await;
        assert!(text.starts_with("<plugin-context source=\"demo/userPromptSubmit\">\n"));
        assert!(text.ends_with("…\n</plugin-context>"));
        let inner = text
            .strip_prefix("<plugin-context source=\"demo/userPromptSubmit\">\n")
            .unwrap()
            .strip_suffix("\n</plugin-context>")
            .unwrap();
        assert_eq!(inner.chars().count(), MAX_ADDITIONAL_CONTEXT_CHARS + 1);

        let invalid = ResolvedHook {
            command: "printf '%s' 'not-json'".into(),
            ..hook.clone()
        };
        assert!(run_context_hook(&invalid, "main", "s1", "p1", "", "goal")
            .await
            .is_none());
        let failed = ResolvedHook {
            command: "exit 1".into(),
            ..hook.clone()
        };
        assert!(run_context_hook(&failed, "main", "s1", "p1", "", "goal")
            .await
            .is_none());
        let empty = ResolvedHook {
            command: "printf '%s' '{}'".into(),
            ..hook
        };
        assert!(run_context_hook(&empty, "main", "s1", "p1", "", "goal")
            .await
            .is_none());
    }

    #[test]
    fn plugin_manager_scans_builtin_hooks_only() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let plugins = home.join("plugins");
        for name in ["builtin-hook", "market-hook"] {
            let root = plugins.join(name);
            std::fs::create_dir_all(&root).unwrap();
            std::fs::write(
                root.join("plugin.json"),
                format!("{{\"name\":\"{name}\",\"version\":\"1.0.0\"}}"),
            )
            .unwrap();
            std::fs::write(
                root.join("hooks.json"),
                r#"{"version":1,"hooks":{"userPromptSubmit":[{"hooks":[{"type":"command","command":"echo ok"}]}]}}"#,
            )
            .unwrap();
        }
        let installed = serde_json::json!({
            "plugins": {
                "builtin-hook": {
                    "name": "builtin-hook", "version": "1.0.0",
                    "rootPath": plugins.join("builtin-hook"),
                    "marketSource": "builtin", "builtin": true,
                    "installedAt": "2026-01-01T00:00:00Z", "components": {}
                },
                "market-hook": {
                    "name": "market-hook", "version": "1.0.0",
                    "rootPath": plugins.join("market-hook"),
                    "marketSource": "local", "builtin": false,
                    "installedAt": "2026-01-01T00:00:00Z", "components": {}
                }
            }
        });
        std::fs::write(plugins.join("installed.json"), installed.to_string()).unwrap();
        let manager = crate::plugins::PluginManager::new(home.join("data"));
        let hooks = manager.hooks();
        assert_eq!(hooks.len(), 1);
        assert_eq!(hooks[0].plugin_name, "builtin-hook");
        assert_eq!(hooks[0].event, EVENT_USER_PROMPT_SUBMIT);
        let joined = join_ephemeral(vec!["".into(), "a".into(), " ".into(), "b".into()]);
        assert_eq!(joined, "a\n\nb");
    }
}
