// Generated from the route table in lib.rs. Used for trailing-slash redirects.
pub(crate) const ROUTES: &[(&str, &[&str])] = &[
    ("/api/v1/health", &["GET"]),
    ("/api/v1/version", &["GET"]),
    ("/api/v1/approvals/{approval_id}/decide", &["POST"]),
    ("/api/v1/asks/{ask_id}/resolve", &["POST"]),
    ("/api/v1/memories", &["GET", "DELETE"]),
    ("/api/v1/tables", &["GET"]),
    ("/api/v1/tables/{table}/rows", &["GET"]),
    (
        "/api/v1/tables/{table}/rows/{key}",
        &["GET", "PUT", "DELETE"],
    ),
    ("/api/v1/sessions", &["POST", "GET"]),
    ("/api/v1/sessions/activity", &["GET"]),
    ("/api/v1/sessions/{session_id}", &["GET", "PATCH", "DELETE"]),
    ("/api/v1/projects", &["POST", "GET"]),
    ("/api/v1/agents", &["GET", "POST"]),
    ("/api/v1/agents/{agent_id}", &["GET", "PUT", "DELETE"]),
    ("/api/v1/agents/{agent_id}/reset", &["POST"]),
    ("/api/v1/agents/{agent_id}/available-skills", &["GET"]),
    ("/api/v1/plugins", &["GET"]),
    (
        "/api/v1/plugins/{plugin_id}/workbenches/{workbench_id}/{*asset_path}",
        &["GET"],
    ),
    ("/api/v1/mcp/servers", &["GET", "POST"]),
    ("/api/v1/mcp/servers/{id}", &["GET", "PUT", "DELETE"]),
    ("/api/v1/mcp/servers/{id}/refresh-tools", &["POST"]),
    ("/api/v1/mcp/servers/{id}/tools/{tool_name}", &["PATCH"]),
    ("/api/v1/mcp/servers/{id}/oauth/begin", &["POST"]),
    ("/api/v1/mcp/servers/{id}/oauth/complete", &["POST"]),
    ("/api/v1/mcp/catalog", &["GET"]),
    ("/api/v1/mcp/catalog/{id}/install", &["POST"]),
    ("/api/v1/search/config", &["GET", "PUT"]),
    ("/api/v1/config", &["GET", "PUT"]),
    ("/api/v1/sandbox/status", &["GET"]),
    ("/api/v1/environment/status", &["GET"]),
    ("/api/v1/environment/tar/download", &["POST"]),
    ("/api/v1/browser/status", &["GET"]),
    ("/api/v1/computer/status", &["GET"]),
    ("/api/v1/remote/status", &["GET"]),
    ("/api/v1/remote", &["PUT"]),
    ("/api/v1/remote/pair/code", &["POST"]),
    ("/api/v1/remote/pair/revoke", &["POST"]),
    ("/api/v1/channels/weixin/status", &["GET"]),
    ("/api/v1/channels/weixin", &["PUT"]),
    ("/api/v1/channels/weixin/login/start", &["POST"]),
    ("/api/v1/channels/weixin/login/wait", &["POST"]),
    ("/api/v1/channels/weixin/logout", &["POST"]),
    ("/api/v1/channels/weixin/accounts/{id}", &["PUT"]),
    ("/api/v1/channels/weixin/bindings", &["GET"]),
    ("/api/v1/channels/feishu/status", &["GET"]),
    ("/api/v1/channels/feishu", &["PUT"]),
    ("/api/v1/channels/wecom/status", &["GET"]),
    ("/api/v1/channels/wecom", &["PUT"]),
    ("/api/v1/channels/qq/status", &["GET"]),
    ("/api/v1/channels/qq", &["PUT"]),
    ("/api/v1/channels/{channel}/test", &["POST"]),
    ("/api/v1/channels/pair/code", &["POST"]),
    ("/api/v1/market/sources", &["GET"]),
    ("/api/v1/market/catalog", &["GET"]),
    ("/api/v1/market/install", &["POST"]),
    ("/api/v1/market/uninstall", &["POST"]),
    ("/api/v1/automations", &["GET", "POST"]),
    ("/api/v1/automations/{id}", &["GET", "PUT", "DELETE"]),
    ("/api/v1/automations/{id}/toggle", &["POST"]),
    ("/api/v1/automations/{id}/run", &["POST"]),
    ("/api/v1/hooks/{*path}", &["POST"]),
    ("/api/v1/skills", &["GET", "POST"]),
    ("/api/v1/skills/import", &["POST"]),
    ("/api/v1/skills/{id}", &["GET", "PUT", "DELETE"]),
    ("/api/v1/skills/{id}/reset", &["POST"]),
    ("/api/v1/skills/{id}/export", &["GET"]),
    ("/api/v1/skills/{id}/files", &["GET"]),
    (
        "/api/v1/skills/{id}/files/{*path}",
        &["GET", "PUT", "DELETE"],
    ),
    ("/api/v1/knowledge/bases", &["GET", "POST"]),
    ("/api/v1/knowledge/bases/{id}", &["GET", "PUT", "DELETE"]),
    ("/api/v1/knowledge/bases/{id}/docs", &["GET", "POST"]),
    ("/api/v1/knowledge/docs/{doc_id}", &["GET", "PUT", "DELETE"]),
    ("/api/v1/proxy/{*target}", &["GET"]),
    ("/api/v1/sessions/{session_id}/browser/live", &["GET"]),
    ("/api/v1/projects/{project_id}", &["GET", "PATCH", "DELETE"]),
    ("/api/v1/projects/{project_id}/sessions", &["GET"]),
    ("/api/v1/sessions/{session_id}/usage", &["GET"]),
    ("/api/v1/sessions/{session_id}/file-changes", &["GET"]),
    ("/api/v1/sessions/{session_id}/snapshots", &["POST"]),
    ("/api/v1/sessions/{session_id}/ai-review/status", &["GET"]),
    ("/api/v1/sessions/{session_id}/ai-review/diff", &["GET"]),
    (
        "/api/v1/sessions/{session_id}/turns/{turn_id}/ai-review/revert",
        &["POST"],
    ),
    (
        "/api/v1/sessions/{session_id}/turns/{turn_id}/ai-review/apply-hunks",
        &["POST"],
    ),
    ("/api/v1/projects/{project_id}/usage", &["GET"]),
    ("/api/v1/usage/summary", &["GET"]),
    ("/api/v1/usage/series", &["GET"]),
    ("/api/v1/usage/models", &["GET"]),
    ("/api/v1/usage/agents", &["GET"]),
    ("/api/v1/projects/{project_id}/terminal", &["GET"]),
    ("/api/v1/projects/{project_id}/files", &["GET"]),
    (
        "/api/v1/projects/{project_id}/files/content",
        &["GET", "PUT"],
    ),
    ("/api/v1/projects/{project_id}/files/upload", &["POST"]),
    ("/api/v1/projects/{project_id}/raw/{*filepath}", &["GET"]),
    ("/api/v1/projects/{project_id}/raw", &["GET"]),
    ("/api/v1/projects/{project_id}/raw/", &["GET"]),
    ("/api/v1/git-credentials", &["GET", "DELETE"]),
    ("/api/v1/projects/{project_id}/git-credentials", &["POST"]),
    ("/api/v1/projects/{project_id}/git-stream", &["GET"]),
    ("/api/v1/projects/{project_id}/git-changes", &["GET"]),
    ("/api/v1/projects/{project_id}/git-diff", &["GET"]),
    ("/api/v1/projects/{project_id}/git-branches", &["GET"]),
    ("/api/v1/projects/{project_id}/git-checkout", &["POST"]),
    ("/api/v1/projects/{project_id}/git-remotes", &["GET"]),
    ("/api/v1/projects/{project_id}/git-remote/add", &["POST"]),
    ("/api/v1/projects/{project_id}/git-stage", &["POST"]),
    ("/api/v1/projects/{project_id}/git-commit", &["POST"]),
    ("/api/v1/projects/{project_id}/git-log", &["GET"]),
    ("/api/v1/sessions/{session_id}/turns", &["POST", "GET"]),
    ("/api/v2/sessions/{session_id}/timeline", &["GET"]),
    ("/api/v2/sessions/{session_id}/timeline/stream", &["GET"]),
    ("/api/v1/sessions/{session_id}/pending", &["GET", "POST"]),
    ("/api/v1/sessions/{session_id}/pending/clear", &["POST"]),
    ("/api/v1/sessions/{session_id}/pending/order", &["PUT"]),
    (
        "/api/v1/sessions/{session_id}/pending/{pending_id}",
        &["PATCH", "DELETE"],
    ),
    (
        "/api/v1/sessions/{session_id}/pending/{pending_id}/steer",
        &["POST"],
    ),
    ("/api/v1/sessions/{session_id}/turns/{turn_id}", &["DELETE"]),
    (
        "/api/v1/sessions/{session_id}/turns/{turn_id}/log",
        &["GET"],
    ),
    (
        "/api/v1/sessions/{session_id}/turns/{turn_id}/fork",
        &["POST"],
    ),
    (
        "/api/v1/sessions/{session_id}/turns/{turn_id}/retry",
        &["POST"],
    ),
    (
        "/api/v1/sessions/{session_id}/turns/{turn_id}/resume",
        &["POST"],
    ),
    ("/api/v1/model-providers", &["GET"]),
    ("/api/v1/model-providers/{id}", &["PUT", "DELETE"]),
    ("/api/v1/model-providers/{id}/refresh-models", &["POST"]),
    (
        "/api/v1/model-providers/{id}/models/{*model_id}",
        &["PATCH"],
    ),
    ("/api/v1/model-catalog/providers", &["GET"]),
    ("/api/v1/model-catalog/providers/{id}/models", &["GET"]),
    ("/api/v1/model-catalog/providers/{id}/refresh", &["POST"]),
    ("/api/v1/model-catalog/refresh", &["POST"]),
    ("/api/v1/models", &["GET"]),
    ("/api/v1/agent/providers/fetch-models", &["POST"]),
    ("/api/v1/agent/providers/{provider}/fetch-models", &["POST"]),
    ("/api/v1/agent/providers/{provider}/models", &["GET"]),
    ("/api/v1/agent/resolve", &["POST"]),
    ("/api/v1/agent/prepare", &["POST"]),
    ("/api/v1/agent/chat", &["POST"]),
    ("/api/v1/agent/chat/stream", &["POST"]),
    ("/api/v1/agent/cancel", &["POST"]),
    ("/api/v1/agent/runs", &["POST"]),
    ("/api/v1/agent/runs/{run_id}", &["GET"]),
    ("/api/v1/agent/runs/{run_id}/result", &["GET"]),
    ("/api/v1/agent/runs/{run_id}/checkpoint", &["GET", "PUT"]),
    ("/api/v1/agent/runs/{run_id}/cancel", &["POST"]),
    (
        "/api/v1/sessions/{session_id}/turns/{turn_id}/pause",
        &["POST"],
    ),
    ("/api/v1/sessions/{session_id}/export", &["GET"]),
    ("/api/v1/agent/runs/{run_id}/pause", &["POST"]),
    ("/api/v1/agent/runs/{run_id}/execution", &["GET"]),
    ("/api/v1/agent/runs/{run_id}/resume", &["POST"]),
    ("/api/v1/agent/settings", &["GET"]),
    ("/api/v1/agent/settings/providers/{provider}", &["PUT"]),
    (
        "/api/v1/agent/settings/providers/{provider}/models/{model}/enable",
        &["POST"],
    ),
    (
        "/api/v1/agent/settings/providers/{provider}/models/{model}/disable",
        &["POST"],
    ),
];

fn path_matches(pattern: &str, path: &str) -> bool {
    let pattern_segments: Vec<&str> = pattern.split('/').collect();
    let path_segments: Vec<&str> = path.split('/').collect();
    let mut index = 0usize;
    while index < pattern_segments.len() {
        let segment = pattern_segments[index];
        if let Some(_wild) = segment.strip_prefix("{*") {
            return path_segments.len() > index;
        }
        if index >= path_segments.len() {
            return false;
        }
        if segment.starts_with('{') && segment.ends_with('}') {
            if path_segments[index].is_empty() {
                return false;
            }
            index += 1;
            continue;
        }
        if segment != path_segments[index] {
            return false;
        }
        index += 1;
    }
    index == path_segments.len()
}

pub(crate) fn matches(method: &str, path: &str) -> bool {
    ROUTES
        .iter()
        .any(|(pattern, methods)| methods.contains(&method) && path_matches(pattern, path))
}
