use std::{process::Stdio, sync::Arc, time::Duration};

use agent_core::ToolContext;
use agent_runtime::{RunError, ToolApprovalRequirement, ToolHandler, ToolResult};
use async_trait::async_trait;
use danmo_agent::{AgentError, EmbeddedAgent};
use model_client::Tool;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::sandbox::SandboxRuntime;

const DEFAULT_TIMEOUT_SECONDS: u64 = 30;
const MAX_CAPTURE_BYTES: usize = 1 << 20;
const WAIT_DELAY_SECONDS: u64 = 5;

#[derive(Default)]
struct ExecShellToolHandler {
    sandbox: Option<SandboxRuntime>,
}
#[async_trait]
impl ToolHandler for ExecShellToolHandler {
    fn name(&self) -> &str {
        "exec_shell"
    }
    fn risk_high(&self) -> bool {
        true
    }
    fn approval_requirement(
        &self,
        arguments: &Value,
        _context: &ToolContext,
    ) -> Option<ToolApprovalRequirement> {
        let command = arguments
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        if command.is_empty() {
            return None;
        }
        let status = self
            .sandbox
            .as_ref()
            .and_then(|runtime| runtime.status_value().ok());
        let strong = status.as_ref().is_some_and(|value| {
            let enabled = value["enabled"].as_bool().unwrap_or(false);
            let backend = value["backend"].as_str().unwrap_or_default();
            let mode = value["mode"].as_str().unwrap_or_default();
            enabled
                && matches!(mode, "workspace-write" | "read-only")
                && !matches!(backend, "" | "host-weak" | "disabled")
        });
        if !strong {
            return Some(ToolApprovalRequirement {
                reason: "unsandboxed".into(),
                domain: String::new(),
            });
        }
        if looks_dangerous_shell_command(command) {
            return Some(ToolApprovalRequirement {
                reason: "dangerous_command".into(),
                domain: String::new(),
            });
        }
        let network = status
            .as_ref()
            .and_then(|value| value["network"].as_str())
            .unwrap_or("deny");
        if network == "deny" && looks_like_network_command(command) {
            return Some(ToolApprovalRequirement {
                reason: "network".into(),
                domain: String::new(),
            });
        }
        if network == "allowlist" {
            let domains: Vec<String> = status
                .as_ref()
                .and_then(|value| value["allowlistDomains"].as_array())
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            for host in extract_shell_hosts(command) {
                if !crate::netproxy::match_host(&host, &domains) {
                    return Some(ToolApprovalRequirement {
                        reason: "network_domain".into(),
                        domain: host,
                    });
                }
            }
        }
        Some(ToolApprovalRequirement {
            reason: "auto_allow".into(),
            domain: String::new(),
        })
    }
    fn describe(&self, arguments: &Value) -> String {
        let command = arguments
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if command.is_empty() {
            return "exec_shell".into();
        }
        if command.chars().count() > 100 {
            format!("{}...", command.chars().take(100).collect::<String>())
        } else {
            command.into()
        }
    }
    fn schema(&self) -> Tool {
        Tool {
            name: "exec_shell".into(),
            description: Some("Execute a shell command in the main project directory or an explicitly selected accessible directory and return combined stdout/stderr. HIGH RISK — requires user approval. Use for builds, tests, git operations, or commands with no structured tool alternative.".into()),
            parameters: json!({"type":"object","properties":{
                "command":{"type":"string","description":"Shell command to execute"},
                "workdir":{"type":"string","description":"Optional working directory: omitted for main, @alias/path for an accessible directory, or a configured absolute directory path"},
                "timeout":{"type":"integer","description":"Timeout in seconds (default: 30)"}
            },"required":["command"]}),
        }
    }
    async fn execute(
        &self,
        arguments: Value,
        context: &ToolContext,
        cancellation: CancellationToken,
    ) -> Result<ToolResult, RunError> {
        let command = arguments
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if command.is_empty() {
            return Err(RunError::Tool("command is required".into()));
        }
        let timeout = arguments
            .get("timeout")
            .and_then(Value::as_u64)
            .filter(|timeout| *timeout > 0)
            .unwrap_or(DEFAULT_TIMEOUT_SECONDS);
        let workspace = context.require_workspace().map_err(RunError::Tool)?;
        let workspace_context = workspace.context();
        let work_dir = match arguments.get("workdir").and_then(Value::as_str) {
            None => workspace_context.root.clone(),
            Some(requested) if requested.trim().is_empty() => {
                return Err(RunError::Tool("workdir must not be empty".into()));
            }
            Some(requested) => workspace
                .resolve_read_path(requested)
                .map_err(RunError::Tool)?,
        };
        if !work_dir.is_dir() {
            return Err(RunError::Tool(format!(
                "workdir is not a directory: {}",
                work_dir.display()
            )));
        }
        apply_context_grants(&self.sandbox, context);
        let allow_network = context.network_approved
            || self
                .sandbox
                .as_ref()
                .is_some_and(|runtime| runtime.has_session_network(&context.session_id));
        execute_shell_with_sandbox(
            command,
            &work_dir,
            workspace_context,
            timeout,
            cancellation,
            self.sandbox.as_ref(),
            &context.project_id,
            allow_network,
        )
        .await
    }
}

fn apply_context_grants(sandbox: &Option<SandboxRuntime>, context: &ToolContext) {
    let Some(sandbox) = sandbox else {
        return;
    };
    if context.network_approved && context.approval_scope == "session" {
        sandbox.grant_session_network(&context.session_id);
    }
    if !context.approved_domain.is_empty() {
        if context.approval_scope == "session" {
            sandbox.grant_session_domains(
                &context.session_id,
                std::slice::from_ref(&context.approved_domain),
            );
        } else {
            sandbox.grant_turn_domains(
                &context.turn_id,
                std::slice::from_ref(&context.approved_domain),
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn execute_shell_with_sandbox(
    command: &str,
    work_dir: &std::path::Path,
    workspace: &agent_core::WorkspaceContext,
    timeout_seconds: u64,
    cancellation: CancellationToken,
    sandbox: Option<&SandboxRuntime>,
    project_id: &str,
    allow_network: bool,
) -> Result<ToolResult, RunError> {
    let (mut process, cleanup_profile) = match sandbox {
        Some(runtime) => runtime
            .prepare_command_async_with_workspace_options(
                command,
                work_dir,
                workspace,
                project_id,
                allow_network,
            )
            .await
            .map_err(RunError::Tool)?,
        None => {
            let mut process = shell_command(command);
            process.current_dir(work_dir);
            (process, None)
        }
    };
    let (pipe_reader, pipe_writer) = os_pipe::pipe().map_err(io_error)?;
    let pipe_stderr = pipe_writer.try_clone().map_err(io_error)?;
    /* Combine output: stdout and stderr share one pipe so ordering between the
     * two streams is preserved. */
    process
        .stdout(Stdio::from(pipe_writer))
        .stderr(Stdio::from(pipe_stderr))
        .kill_on_drop(true);
    #[cfg(unix)]
    process.process_group(0);
    let mut child = process.spawn().map_err(io_error)?;
    drop(process);
    let pid = child.id();
    let capture = tokio::task::spawn_blocking(move || capture_pipe(pipe_reader));
    let timeout = Duration::from_secs(timeout_seconds);
    let mut timed_out = false;
    let mut cancelled = false;
    let status = tokio::select! {
        status = child.wait() => status.map_err(io_error)?,
        _ = tokio::time::sleep(timeout) => {
            timed_out = true;
            terminate_process_group(&mut child, pid).await;
            child.wait().await.map_err(io_error)?
        }
        _ = cancellation.cancelled() => {
            cancelled = true;
            terminate_process_group(&mut child, pid).await;
            child.wait().await.map_err(io_error)?
        }
    };
    let captured = tokio::time::timeout(Duration::from_secs(WAIT_DELAY_SECONDS), capture).await;
    let (mut output, truncated) = match captured {
        Ok(Ok((output, truncated))) => (output, truncated),
        _ => (b"[output capture did not terminate]".to_vec(), false),
    };
    if truncated {
        output.extend_from_slice(b"\n... (output truncated)\n");
    }
    if let Some(path) = cleanup_profile {
        let _ = std::fs::remove_file(path);
    }
    let content = String::from_utf8_lossy(&output).trim().to_owned();
    if cancelled {
        return Err(RunError::Cancelled);
    }
    if timed_out {
        let detail = format!("command timed out after {timeout_seconds}s");
        return Err(RunError::Tool(with_output(content, detail)));
    }
    if !status.success() {
        return Err(RunError::Tool(with_output(
            content,
            command_failure_detail(&status),
        )));
    }
    Ok(ToolResult {
        content,
        parts: vec![],
        meta: Value::Null,
    })
}

fn command_failure_detail(status: &std::process::ExitStatus) -> String {
    if let Some(code) = status.code() {
        return format!("command failed: exit status {code}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            let name = match signal {
                1 => "hangup",
                2 => "interrupt",
                3 => "quit",
                6 => "aborted",
                9 => "killed",
                11 => "segmentation fault",
                13 => "broken pipe",
                14 => "alarm clock",
                15 => "terminated",
                _ => return format!("command failed: signal: {signal}"),
            };
            return format!("command failed: signal: {name}");
        }
    }
    format!("command failed: {status}")
}

fn capture_pipe(mut reader: impl std::io::Read) -> (Vec<u8>, bool) {
    let mut output = Vec::new();
    let mut buffer = [0u8; 8192];
    let mut truncated = false;
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                let remaining = MAX_CAPTURE_BYTES.saturating_sub(output.len());
                output.extend_from_slice(&buffer[..count.min(remaining)]);
                if count > remaining {
                    truncated = true;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    (output, truncated)
}

#[cfg(unix)]
fn shell_command(command: &str) -> tokio::process::Command {
    let mut process = tokio::process::Command::new("/bin/sh");
    process.args(["-c", command]);
    process
}
#[cfg(windows)]
fn shell_command(command: &str) -> tokio::process::Command {
    let mut process = tokio::process::Command::new("cmd");
    process.args(["/C", command]);
    process
}

async fn terminate_process_group(child: &mut tokio::process::Child, pid: Option<u32>) {
    #[cfg(unix)]
    if let Some(pid) = pid {
        // SAFETY: the child was placed in a new process group whose id is its pid.
        // A negative pid targets that whole group, including shell descendants.
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
    let _ = child.kill().await;
}

fn with_output(content: String, detail: String) -> String {
    if content.is_empty() {
        detail
    } else {
        format!("{content}\n{detail}")
    }
}
fn io_error(error: std::io::Error) -> RunError {
    RunError::Tool(error.to_string())
}

fn looks_dangerous_shell_command(command: &str) -> bool {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_lowercase();
    let patterns = [
        r"\bsudo\b",
        r"\brm\s+(-[a-zA-Z]*r[a-zA-Z]*f|-rf|-fr)\b",
        r"\bmkfs(\.\w+)?\b",
        r"\bdd\s+.*\bif=",
        r"\b(curl|wget)\b[^|;]*\|\s*(ba)?sh\b",
        r"\bchmod\s+(-R\s+)?777\b",
    ];
    for pattern in patterns {
        if regex::Regex::new(pattern)
            .ok()
            .is_some_and(|regex| regex.is_match(&lower))
        {
            return true;
        }
    }
    let ssh_write = regex::Regex::new(r"(~|/home/[^/\s]+)/\.ssh\b")
        .ok()
        .is_some_and(|regex| regex.is_match(&lower));
    ssh_write
        && [" >", ">>", "tee ", "cp ", "mv ", "install ", "cat >"]
            .iter()
            .any(|token| lower.contains(token))
}

fn looks_like_network_command(command: &str) -> bool {
    let lower = command.trim().to_lowercase();
    if lower.is_empty() {
        return false;
    }
    const PATTERNS: &[&str] = &[
        "curl ",
        "curl	",
        "wget ",
        "wget	",
        "npm install",
        "npm i ",
        "npx ",
        "yarn add",
        "pnpm install",
        "pnpm i ",
        "pip install",
        "pip3 install",
        "uv pip",
        "go get ",
        "go install ",
        "cargo install",
        "git push",
        "git pull",
        "git fetch",
        "git clone",
        "docker pull",
        "docker push",
        "apt-get ",
        "apt install",
        "brew install",
    ];
    if PATTERNS.iter().any(|pattern| lower.contains(pattern)) {
        return true;
    }
    matches!(lower.split_whitespace().next(), Some("curl" | "wget"))
}

fn extract_shell_hosts(command: &str) -> Vec<String> {
    let url_regex =
        regex::Regex::new(r"(?i)https?://([a-z0-9]([a-z0-9-]*[a-z0-9])?\.)+[a-z]{2,}(:\d+)?").ok();
    let host_regex = regex::Regex::new(
        r"(?i)([a-z0-9]([a-z0-9-]*[a-z0-9])?\.)+(com|org|net|io|dev|ai|co|cn|app|cloud)",
    )
    .ok();
    let mut hosts = Vec::new();
    if let Some(regex) = url_regex {
        for capture in regex.captures_iter(command) {
            if let Some(full) = capture.get(0) {
                let full = full.as_str();
                let host = full
                    .split("://")
                    .nth(1)
                    .unwrap_or(full)
                    .split('/')
                    .next()
                    .unwrap_or(full)
                    .split(':')
                    .next()
                    .unwrap_or(full)
                    .to_lowercase();
                if !host.is_empty() && !hosts.contains(&host) {
                    hosts.push(host);
                }
            }
        }
    }
    if let Some(regex) = host_regex {
        for found in regex.find_iter(command) {
            let host = found.as_str().to_lowercase();
            if !hosts.contains(&host) {
                hosts.push(host);
            }
        }
    }
    hosts
}

pub fn exec_shell_tool_id() -> String {
    "exec_shell".into()
}

pub fn register_exec_shell_tool(agent: &EmbeddedAgent) -> Result<(), AgentError> {
    register_exec_shell_tool_with_config(agent, None)
}

pub fn register_exec_shell_tool_with_config(
    agent: &EmbeddedAgent,
    config: Option<crate::product_config::ConfigManager>,
) -> Result<(), AgentError> {
    register_exec_shell_tool_with_sandbox(agent, config.map(crate::sandbox::SandboxRuntime::new))
}

pub fn register_exec_shell_tool_with_sandbox(
    agent: &EmbeddedAgent,
    sandbox: Option<SandboxRuntime>,
) -> Result<(), AgentError> {
    let handler = Arc::new(ExecShellToolHandler { sandbox });
    crate::tool_schemas::register_tool(
        agent,
        agent_tool_registry::ToolDescriptor {
            id: "exec_shell".into(),
            name: "exec_shell".into(),
            description: "Execute a shell command in the project root".into(),
            parameters: handler.schema().parameters,
            risk_level: "high".into(),
            kind: agent_core::ToolKind::Execute,
            access: vec![
                agent_core::ToolAccess::FilesystemRead,
                agent_core::ToolAccess::FilesystemWrite,
                agent_core::ToolAccess::NetworkRead,
                agent_core::ToolAccess::NetworkWrite,
                agent_core::ToolAccess::Process,
            ],
            trust: agent_core::ToolTrust::TrustedLocal,
            executor_url: "local://exec_shell".into(),
            scope: String::new(),
            version: 1,
            enabled: true,
            source: "external".into(),
        },
        handler,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        product::ProductStore,
        project::{CreateProjectRequest, ProjectManager, WorkWorkspaceResolver},
    };

    fn projects() -> (tempfile::TempDir, ProjectManager, String) {
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(ProductStore::in_memory().unwrap());
        let projects = ProjectManager::new(store, temp.path());
        let project = projects
            .create(CreateProjectRequest {
                name: "Shell".into(),
                directory: "project".into(),
                ..Default::default()
            })
            .unwrap();
        (temp, projects, project.id)
    }

    #[tokio::test]
    async fn shell_captures_combined_output_workdir_and_exit_code() {
        let (_temp, projects, id) = projects();
        let handler = ExecShellToolHandler::default();
        let context = ToolContext {
            project_id: id.clone(),
            workspace: WorkWorkspaceResolver::new(projects.clone()).workspace_for_project(&id),
            ..Default::default()
        };
        let result = handler
            .execute(
                json!({"command":"printf 'out'; printf 'err' >&2; pwd"}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(result.content.contains("out"));
        assert!(result.content.contains("err"));
        assert!(result
            .content
            .contains(&projects.get(&id).unwrap().directory));
        let error = handler
            .execute(
                json!({"command":"printf 'bad'; exit 7"}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("bad"));
        assert!(error.to_string().contains("exit status 7"));
    }

    #[tokio::test]
    async fn shell_workdir_selects_accessible_directories_without_switching_main() {
        let (_temp, projects, id) = projects();
        let accessible = tempfile::tempdir().unwrap();
        projects
            .update(
                &id,
                crate::project::UpdateProjectRequest {
                    accessible_directories: Some(vec![agent_core::WorkspaceDirectory {
                        id: "docs-id".into(),
                        alias: "docs".into(),
                        path: accessible.path().to_path_buf(),
                        description: "Documentation".into(),
                        access: agent_core::WorkspaceAccess::ReadOnly,
                    }]),
                    ..Default::default()
                },
            )
            .unwrap();
        let handler = ExecShellToolHandler::default();
        let context = ToolContext {
            project_id: id.clone(),
            workspace: WorkWorkspaceResolver::new(projects.clone()).workspace_for_project(&id),
            ..Default::default()
        };
        assert!(handler.schema().parameters["properties"]
            .get("workdir")
            .is_some());

        for workdir in [
            "@docs".to_string(),
            std::fs::canonicalize(accessible.path())
                .unwrap()
                .to_string_lossy()
                .into_owned(),
        ] {
            let result = handler
                .execute(
                    json!({"command":"pwd", "workdir":workdir}),
                    &context,
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            assert_eq!(
                std::path::Path::new(result.content.trim()),
                std::fs::canonicalize(accessible.path()).unwrap()
            );
        }
        let main = handler
            .execute(json!({"command":"pwd"}), &context, CancellationToken::new())
            .await
            .unwrap();
        assert!(main.content.contains(&projects.get(&id).unwrap().directory));

        let file = accessible.path().join("not-a-directory");
        std::fs::write(&file, "x").unwrap();
        let error = handler
            .execute(
                json!({"command":"pwd", "workdir":"@docs/not-a-directory"}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("not a directory"));
    }

    #[tokio::test]
    async fn shell_timeout_and_cancellation_terminate_process_group() {
        let (_temp, projects, id) = projects();
        let root = projects.get(&id).unwrap().directory;
        let timeout = execute_shell_with_sandbox(
            "sleep 5",
            std::path::Path::new(&root),
            &agent_core::WorkspaceContext {
                root: std::path::PathBuf::from(&root),
                accessible_directories: Vec::new(),
            },
            1,
            CancellationToken::new(),
            None,
            "",
            false,
        )
        .await
        .unwrap_err();
        assert!(timeout.to_string().contains("timed out after 1s"));
        let cancellation = CancellationToken::new();
        let child_cancellation = cancellation.clone();
        let task = tokio::spawn(async move {
            execute_shell_with_sandbox(
                "sleep 30",
                std::path::Path::new(&root),
                &agent_core::WorkspaceContext {
                    root: std::path::PathBuf::from(&root),
                    accessible_directories: Vec::new(),
                },
                60,
                child_cancellation,
                None,
                "",
                false,
            )
            .await
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        cancellation.cancel();
        let result = tokio::time::timeout(Duration::from_secs(3), task)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(result, Err(RunError::Cancelled)));
    }
    struct Factory {
        provider: Arc<agent_runtime::trace::TraceChatProvider>,
    }
    #[async_trait::async_trait]
    impl danmo_agent::RunProviderFactory for Factory {
        async fn provider_for(
            &self,
            _run: &agent_core::SubmitRun,
            _snapshot: Option<&Value>,
        ) -> Result<danmo_agent::ProviderPreparation, AgentError> {
            Ok(danmo_agent::ProviderPreparation {
                provider: self.provider.clone(),
                profile: Default::default(),
                generation: Default::default(),
                snapshot: None,
            })
        }
    }

    #[tokio::test]
    async fn embedded_exec_shell_waits_for_product_approval_before_running() {
        let (_temp, projects, id) = projects();
        let provider = Arc::new(agent_runtime::trace::TraceChatProvider::with_responses(
            vec![
                model_client::ChatResponse {
                    tool_calls: vec![model_client::ToolCall::new(
                        "shell-approved",
                        "exec_shell",
                        json!({"command":"printf approved"}),
                    )],
                    ..Default::default()
                },
                agent_runtime::trace::TraceChatProvider::text("shell done"),
            ],
        ));
        let agent = EmbeddedAgent::with_config(
            Arc::new(agent_store::SqliteRunStore::in_memory().unwrap()),
            Arc::new(Factory { provider }),
            Arc::new(agent_tool_registry::ToolCatalog::default()),
            agent_runtime::RunConfig {
                interactive_permissions: true,
                ..Default::default()
            },
        );
        let store = Arc::new(ProductStore::in_memory().unwrap());
        agent.set_approval_factory(Arc::new(crate::approvals::ProductApprovalFactory::new(
            store.clone(),
        )));
        agent.set_workspace_resolver(Arc::new(WorkWorkspaceResolver::new(projects)));
        register_exec_shell_tool(&agent).unwrap();
        let manager = crate::product::ProductManager::new(store.clone(), agent.clone())
            .with_tool_grants(vec![exec_shell_tool_id()]);
        let session = manager
            .create_session(crate::product::CreateSessionRequest {
                content: "run shell".into(),
                project_id: id,
                agent_id: "agent-1".into(),
                model_id: "mock/model".into(),
                skip_auto_title: true,
                ..Default::default()
            })
            .await
            .unwrap();
        let turn = store.list_turns(&session.id).unwrap().remove(0);
        for _ in 0..100 {
            if !store.pending_approvals().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let pending = store.pending_approvals().unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].tool_name, "exec_shell");
        assert!(pending[0].description.contains("printf approved"));
        manager.decide_approval(&pending[0].id, true).unwrap();
        assert_eq!(
            agent.wait_result(&turn.agent_run_id).await.unwrap().summary,
            "shell done"
        );
        assert!(agent
            .journal(&turn.agent_run_id, 0)
            .unwrap()
            .iter()
            .any(|event| event.kind == "tool_result"
                && event.payload["name"] == "exec_shell"
                && event.payload["output"] == "approved"));
    }

    #[tokio::test]
    async fn cancelling_approval_expires_it_and_prevents_late_decision() {
        let (_temp, projects, id) = projects();
        let provider = Arc::new(agent_runtime::trace::TraceChatProvider::with_responses(
            vec![model_client::ChatResponse {
                tool_calls: vec![model_client::ToolCall::new(
                    "shell-cancelled",
                    "exec_shell",
                    json!({"command":"printf should-not-run"}),
                )],
                ..Default::default()
            }],
        ));
        let agent = EmbeddedAgent::with_config(
            Arc::new(agent_store::SqliteRunStore::in_memory().unwrap()),
            Arc::new(Factory { provider }),
            Arc::new(agent_tool_registry::ToolCatalog::default()),
            agent_runtime::RunConfig {
                interactive_permissions: true,
                ..Default::default()
            },
        );
        let store = Arc::new(ProductStore::in_memory().unwrap());
        agent.set_approval_factory(Arc::new(
            crate::approvals::ProductApprovalFactory::new(store.clone()).with_agent(&agent),
        ));
        agent.set_workspace_resolver(Arc::new(WorkWorkspaceResolver::new(projects)));
        register_exec_shell_tool(&agent).unwrap();
        let manager = crate::product::ProductManager::new(store.clone(), agent.clone())
            .with_tool_grants(vec![exec_shell_tool_id()]);
        let session = manager
            .create_session(crate::product::CreateSessionRequest {
                content: "run shell then cancel".into(),
                project_id: id,
                agent_id: "agent-1".into(),
                model_id: "mock/model".into(),
                skip_auto_title: true,
                ..Default::default()
            })
            .await
            .unwrap();
        let turn = store.list_turns(&session.id).unwrap().remove(0);
        for _ in 0..100 {
            if !store.pending_approvals().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let pending = store.pending_approvals().unwrap();
        assert_eq!(pending.len(), 1);
        manager.cancel_turn(&session.id, &turn.id).unwrap();
        assert_eq!(
            agent.wait_result(&turn.agent_run_id).await.unwrap().status,
            "cancelled"
        );
        assert_eq!(store.approval(&pending[0].id).unwrap().status, "expired");
        assert!(agent
            .journal(&turn.agent_run_id, 0)
            .unwrap()
            .iter()
            .any(|event| event.kind == "permission.decided"
                && event.payload["approvalId"] == pending[0].id
                && event.payload["approved"] == false));
        assert!(!agent
            .journal(&turn.agent_run_id, 0)
            .unwrap()
            .iter()
            .any(|event| event.kind == "tool_result"
                && event.payload["output"]
                    .as_str()
                    .is_some_and(|output| output.contains("should-not-run"))));
        manager.decide_approval(&pending[0].id, true).unwrap();
        assert_eq!(store.approval(&pending[0].id).unwrap().status, "expired");
    }
}
