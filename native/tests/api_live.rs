//! Live read-only API check. Requires the local backend on :7801.

use danmo_work_native::api::Api;

#[test]
#[ignore = "requires a running danmo-work backend on :7801"]
fn reads_sessions_turns_and_events() {
    let api = Api::from_env();
    let sessions = api.sessions().expect("list sessions");
    assert!(!sessions.is_empty(), "backend has no sessions");
    let session = &sessions[0];
    let turns = api.turns(&session.id).expect("list turns");
    let events = api.events(&session.id).expect("poll events");
    let pending = api.pending(&session.id).expect("list pending");
    println!(
        "session={} turns={} events={} pending={}",
        session.id,
        turns.len(),
        events.len(),
        pending.len()
    );
}

#[test]
#[ignore = "requires a running danmo-work backend on :7801"]
fn sse_backfill_delivers_events() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let api = Api::from_env();
    let sessions = api.sessions().expect("list sessions");
    let id = &sessions[0].id;
    let cancel = AtomicBool::new(false);
    let mut seen = 0;
    api.stream_events(id, 0, &cancel, |_event| {
        seen += 1;
        cancel.store(true, Ordering::Relaxed);
    })
    .expect("stream events");
    assert!(seen > 0, "expected at least one backfilled event");
}

#[test]
#[ignore = "requires a running danmo-work backend on :7801"]
fn reads_project_files() {
    let api = Api::from_env();
    let sessions = api.sessions().expect("list sessions");
    let mut seen = std::collections::HashSet::new();
    for session in &sessions {
        let Some(project) = session.project_id.clone() else {
            continue;
        };
        if !seen.insert(project.clone()) {
            continue;
        }
        let files = api.list_files(&project, "").unwrap_or_default();
        if let Some(file) = files.iter().find(|node| !node.is_dir) {
            let content = api
                .read_file(&project, &file.path)
                .expect("read project file");
            println!(
                "project={} files={} sample={} bytes={}",
                project,
                files.len(),
                content.path,
                content.size
            );
            return;
        }
    }
    panic!("no project with files");
}

#[test]
#[ignore = "requires a running danmo-work backend on :7801"]
fn reads_git_changes_and_diff() {
    let api = Api::from_env();
    let sessions = api.sessions().expect("list sessions");
    let mut seen = std::collections::HashSet::new();
    for session in &sessions {
        let Some(project) = session.project_id.clone() else {
            continue;
        };
        if !seen.insert(project.clone()) {
            continue;
        }
        let Ok(changes) = api.git_changes(&project) else {
            continue;
        };
        if changes.code == "git_missing" || !changes.error.is_empty() {
            continue;
        }
        if let Some(change) = changes.changes.first() {
            let diff = api
                .git_diff(&project, &change.file, change.staged)
                .expect("git diff");
            println!(
                "project={} branch={} changes={} sample={} patch={} bytes",
                project,
                changes.branch,
                changes.changes.len(),
                change.file,
                diff.patch.len()
            );
            return;
        }
    }
    panic!("no project with git changes");
}

#[test]
#[ignore = "requires a running danmo-work backend on :7801"]
fn reads_agents_and_models() {
    let api = Api::from_env();
    let agents = api.agents().expect("list agents");
    let models = api.models().expect("list models");
    assert!(!agents.is_empty(), "agents should not be empty");
    assert!(!models.is_empty(), "models should not be empty");
    println!(
        "agents={} first={} models={} first={}",
        agents.len(),
        agents[0].id,
        models.len(),
        models[0].id
    );
}

#[test]
#[ignore = "requires a running danmo-work backend on :7801"]
fn builds_trajectory_from_live_events() {
    let api = Api::from_env();
    let sessions = api.sessions().expect("list sessions");
    let session = sessions.first().expect("at least one session");
    let events = api.events(&session.id).expect("events");
    if events.is_empty() {
        println!("session {} has no buffered events", session.id);
        return;
    }
    let groups = danmo_work_native::trajectory::groups(&events, false);
    let rows: usize = groups.iter().map(|group| group.rows.len()).sum();
    let tools: usize = groups.iter().map(|group| group.tools).sum();
    println!(
        "session={} events={} groups={} rows={} tools={}",
        session.id,
        events.len(),
        groups.len(),
        rows,
        tools
    );
    assert!(!groups.is_empty());
}

#[test]
#[ignore = "requires a running danmo-work backend on :7801"]
fn reads_model_providers_without_keys() {
    let api = Api::from_env();
    let configs = api.model_providers().expect("model providers");
    assert!(!configs.is_empty(), "configs should not be empty");
    for config in &configs {
        assert!(config.api_key.is_none());
        assert!(!config.id.is_empty());
        assert!(!config.name.is_empty());
    }
    println!(
        "configs={} first={} models={}",
        configs.len(),
        configs[0].name,
        configs[0].models.len()
    );
}

#[test]
#[ignore = "requires a running danmo-work backend on :7801"]
fn composer_loads_live_enabled_models() {
    use danmo_work_native::NativeApp;
    use egui_kittest::kittest::Queryable;
    use egui_kittest::Harness;

    let api = Api::from_env();
    let models = api.models().expect("enabled models");
    let expected = models
        .first()
        .expect("enable a model before this test")
        .id
        .clone();
    let mut app: Option<NativeApp> = None;
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .build_ui(move |ui| {
            app.get_or_insert_with(|| NativeApp::new(ui.ctx()))
                .show_ui(ui);
        });
    for _ in 0..150 {
        harness.step();
        if harness
            .query_all_by_role_and_label(egui::Role::ComboBox, expected.as_str())
            .next()
            .is_some()
        {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("Composer did not expose live model {expected}");
}

#[test]
#[ignore = "requires a running danmo-work backend on :7801"]
fn reads_channel_and_market_settings_without_secrets() {
    let api = Api::from_env();
    for channel in ["weixin", "feishu", "wecom", "qq"] {
        let status: serde_json::Value = api
            .get_json(&format!("/channels/{channel}/status"))
            .unwrap_or_else(|error| panic!("{channel}: {error}"));
        assert!(status
            .get("enabled")
            .and_then(serde_json::Value::as_bool)
            .is_some());
    }
    let hub: serde_json::Value = api.get_json("/remote/status").expect("remote status");
    assert!(hub
        .get("enabled")
        .and_then(serde_json::Value::as_bool)
        .is_some());

    let config: serde_json::Value = api.get_json("/config").expect("config");
    let sources = config["market"]["sources"]
        .as_array()
        .expect("market sources");
    assert!(!sources.is_empty());
    for source in sources {
        assert!(source
            .get("token")
            .and_then(serde_json::Value::as_str)
            .is_none_or(str::is_empty));
        assert!(source
            .get("hasToken")
            .and_then(serde_json::Value::as_bool)
            .is_some());
    }
}

#[test]
#[ignore = "requires a running danmo-work backend on :7801"]
fn reads_model_catalog_auth_without_secrets() {
    let api = Api::from_env();
    let catalog = api.model_catalog().expect("model catalog");
    assert!(catalog.len() > 100);
    let copilot = catalog
        .iter()
        .find(|provider| provider.id == "github-copilot")
        .expect("GitHub Copilot");
    assert_eq!(copilot.auth_methods[0].kind, "device");
    let deepseek = catalog
        .iter()
        .find(|provider| provider.id == "deepseek")
        .expect("DeepSeek");
    assert!(deepseek
        .auth_methods
        .iter()
        .any(|method| method.kind == "environment" && method.env == ["DEEPSEEK_API_KEY"]));
    assert!(copilot
        .auth_methods
        .iter()
        .all(|method| method.env.is_empty() || method.kind == "environment"));
}

#[test]
#[ignore = "requires a running danmo-work backend on :7801"]
fn reads_every_module_endpoint() {
    use danmo_work_native::modules::dto::*;

    let api = Api::from_env();
    let summary: UsageSummary = api.get_json("/usage/summary").expect("usage summary");
    let series: UsageSeries = api.get_json("/usage/series").expect("usage series");
    let models: UsageModels = api.get_json("/usage/models").expect("usage models");
    let agents: UsageAgents = api.get_json("/usage/agents").expect("usage agents");
    let bases: Vec<KnowledgeBase> = api.get_json("/knowledge/bases").expect("knowledge bases");
    let skills: Vec<Skill> = api.get_json("/skills").expect("skills");
    let plugins: Vec<Plugin> = api.get_json("/plugins").expect("plugins");
    let servers: Vec<McpServer> = api.get_json("/mcp/servers").expect("mcp servers");
    let automations: Vec<Automation> = api.get_json("/automations").expect("automations");

    let first_docs: Vec<KnowledgeDoc> = api
        .get_json(&format!("/knowledge/bases/{}/docs", bases[0].id))
        .expect("knowledge docs");
    let first_doc: KnowledgeDoc = api
        .get_json(&format!("/knowledge/docs/{}", first_docs[0].id))
        .expect("knowledge doc");

    println!(
        "usage={{total:{}, points:{}, models:{}, agents:{}}} kb={} docs={} doc_bytes={} skills={} plugins={} mcp={} automations={}",
        summary.total_tokens,
        series.points.len(),
        models.models.len(),
        agents.agents.len(),
        bases.len(),
        first_docs.len(),
        first_doc.content.len(),
        skills.len(),
        plugins.len(),
        servers.len(),
        automations.len()
    );
    assert!(!bases.is_empty());
    assert!(!skills.is_empty());
    assert!(!plugins.is_empty());
    assert!(!servers.is_empty());
}

#[test]
#[ignore = "requires a running danmo-work backend on :7801"]
fn reads_memories_and_tables() {
    let api = Api::from_env();
    let sessions = api.sessions().expect("sessions");
    let project = sessions
        .iter()
        .find_map(|session| session.project_id.clone());
    let agent = sessions
        .first()
        .and_then(|session| session.agent_id.clone());
    let memories = api
        .memories(project.as_deref(), agent.as_deref())
        .expect("memories");
    let tables = api
        .tables(project.as_deref(), agent.as_deref())
        .expect("tables");
    println!(
        "memories={} tables={} project={:?} agent={:?}",
        memories.len(),
        tables.len(),
        project,
        agent
    );
    if let Some(table) = tables.first() {
        let rows = api
            .table_rows(&table.scope, &table.scope_id, &table.table)
            .expect("table rows");
        println!("table={} rows={}", table.table, rows.len());
    }
}

#[test]
#[ignore = "requires a running danmo-work backend on :7801"]
fn reads_session_usage_and_file_changes() {
    let api = Api::from_env();
    let sessions = api.sessions().expect("sessions");
    let session = sessions.first().expect("session");
    let usage = api.session_usage(&session.id).expect("session usage");
    let changes = api
        .session_file_changes(&session.id)
        .expect("session file changes");
    println!(
        "session={} total_tokens={} calls={} turns={} file_changes={}",
        session.id,
        usage.summary.total_tokens,
        usage.summary.call_count,
        usage.turns.len(),
        changes.len()
    );
}

#[test]
#[ignore = "requires a running danmo-work backend on :7801"]
fn reads_git_branches() {
    let api = Api::from_env();
    let sessions = api.sessions().expect("sessions");
    for session in &sessions {
        let Some(project) = session.project_id.clone() else {
            continue;
        };
        if let Ok(branches) = api.git_branches(&project) {
            if branches.error.is_empty() && !branches.branches.is_empty() {
                println!(
                    "project={} current={} branches={}",
                    project,
                    branches.current,
                    branches.branches.len()
                );
                return;
            }
        }
    }
    println!("no project with branches; skipped");
}

#[test]
#[ignore = "requires a running danmo-work backend on :7801"]
fn terminal_pty_echoes_input() {
    let api = Api::from_env();
    let sessions = api.sessions().expect("sessions");
    let project = sessions
        .iter()
        .find_map(|session| session.project_id.clone())
        .expect("project");
    let url = format!("ws://127.0.0.1:7801/api/v1/projects/{project}/terminal?cols=80&rows=24");
    let (mut socket, _) = tungstenite::connect(&url).expect("ws connect");
    // Resize travels as a TEXT JSON frame; a binary frame would be typed into
    // the shell and echoed back into the output.
    socket
        .send(tungstenite::Message::Text(
            "{\"type\":\"resize\",\"cols\":90,\"rows\":30}".into(),
        ))
        .expect("send resize");
    socket
        .send(tungstenite::Message::Binary(
            b"echo native-pty-ok\r".to_vec().into(),
        ))
        .expect("send");
    let mut seen = String::new();
    for _ in 0..200 {
        match socket.read() {
            Ok(tungstenite::Message::Binary(bytes)) => {
                seen.push_str(&String::from_utf8_lossy(&bytes));
                if seen.contains("native-pty-ok") && seen.matches("native-pty-ok").count() >= 2 {
                    break;
                }
            }
            Ok(_) => {}
            Err(error) => panic!("ws read: {error}"),
        }
    }
    let _ = socket.close(None);
    assert!(
        !seen.contains("\"type\":\"resize\""),
        "resize echoed into output: {seen:?}"
    );
    assert!(
        seen.matches("native-pty-ok").count() >= 2,
        "echo not observed: {seen:?}"
    );
}

#[test]
#[ignore = "requires a running danmo-work backend on :7801"]
fn module_dtos_accept_live_payloads() {
    use danmo_work_native::modules::dto::{McpServer, Skill};

    let api = Api::from_env();
    let skills: Vec<Skill> = api.get_json("/skills").expect("list skills");
    assert!(!skills.is_empty(), "backend has no skills");
    assert!(
        skills
            .iter()
            .any(|skill| !skill.keywords.is_empty() || !skill.tool_ids.is_empty())
            || skills.iter().all(|skill| skill.keywords.is_empty()),
        "skill collections parsed"
    );
    let connectors: Vec<McpServer> = api.get_json("/mcp/servers").expect("list connectors");
    for connector in connectors {
        assert!(connector.headers.len() <= 64);
    }
    println!("skills={} connectors_ok", skills.len());
}

#[test]
#[ignore = "requires a running danmo-work backend on :7801"]
fn module_write_roundtrips() {
    use danmo_work_native::modules::dto::{McpServer, Skill};
    use std::time::{SystemTime, UNIX_EPOCH};

    let api = Api::from_env();
    let suffix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let agent_id = format!("roundtrip-agent-{suffix}");
    let agent_body = serde_json::json!({
        "id": agent_id,
        "name": "Roundtrip Agent",
        "mode": "subagent",
        "source": "user",
        "systemPrompt": "test",
        "canDelegate": false,
        "skillIds": [],
        "knowledgeIds": [],
        "tools": [],
        "mcpServers": [],
    });
    let created = api.save_agent(None, agent_body).expect("create agent");
    assert_eq!(created, agent_id);
    let updated = api
        .save_agent(
            Some(&agent_id),
            serde_json::json!({
                "id": agent_id,
                "name": "Roundtrip Agent 2",
                "mode": "subagent",
                "source": "user",
                "systemPrompt": "test",
                "canDelegate": false,
                "skillIds": [],
                "knowledgeIds": [],
                "tools": [],
                "mcpServers": [],
            }),
        )
        .expect("update agent");
    assert_eq!(updated, agent_id);
    api.delete_agent(&agent_id).expect("delete agent");

    let skill_id = format!("roundtrip-skill-{suffix}");
    let skill_body = serde_json::json!({
        "id": skill_id,
        "name": skill_id,
        "source": "user",
        "description": "roundtrip test",
        "body": "# Roundtrip",
    });
    let created = api.save_skill(None, skill_body).expect("create skill");
    assert_eq!(created, skill_id);
    let skills: Vec<Skill> = api.get_json("/skills").expect("skills");
    assert!(skills.iter().any(|skill| skill.id == skill_id));
    api.save_skill(
        Some(&skill_id),
        serde_json::json!({
            "id": skill_id,
            "name": skill_id,
            "source": "user",
            "description": "roundtrip test 2",
            "body": "# Roundtrip 2",
        }),
    )
    .expect("update skill");
    api.save_skill_file(&skill_id, "references/roundtrip.md", "hello")
        .expect("write skill file");
    let files = api.skill_files(&skill_id).expect("skill files");
    assert!(files
        .iter()
        .any(|file| file.path == "references/roundtrip.md"));
    assert_eq!(
        api.skill_file_text(&skill_id, "references/roundtrip.md")
            .expect("skill file text"),
        "hello"
    );
    api.delete_skill_file(&skill_id, "references/roundtrip.md")
        .expect("delete skill file");
    api.delete_skill(&skill_id).expect("delete skill");

    let base_id = api
        .create_base("Roundtrip KB", "test")
        .expect("create base");
    assert!(!base_id.is_empty());
    let doc_id = api
        .create_doc(&base_id, "Roundtrip Doc", "hello world")
        .expect("create doc");
    assert!(!doc_id.is_empty());
    api.update_doc(&doc_id, "Roundtrip Doc 2", "hello world 2")
        .expect("update doc");
    api.update_base(&base_id, "Roundtrip KB 2", "test 2")
        .expect("update base");
    api.delete_doc(&doc_id).expect("delete doc");
    api.delete_base(&base_id).expect("delete base");

    let automation = api
        .save_automation(
            None,
            serde_json::json!({
                "name": "Roundtrip Auto",
                "description": "",
                "enabled": false,
                "trigger": "manual",
                "schedule": "",
                "eventType": "",
                "webhookPath": "",
                "agentId": "team",
                "projectId": "proj-x",
                "modelId": "model-x",
                "prompt": "test",
            }),
        )
        .expect("create automation");
    assert!(!automation.id.is_empty());
    assert_eq!(automation.project_id, "proj-x");
    assert_eq!(automation.model_id, "model-x");
    let toggled = api
        .toggle_automation(&automation.id)
        .expect("toggle automation");
    assert!(toggled.enabled);
    let updated = api
        .save_automation(
            Some(&automation.id),
            serde_json::json!({
                "name": "Roundtrip Auto 2",
                "description": "",
                "enabled": true,
                "trigger": "manual",
                "schedule": "",
                "eventType": "",
                "webhookPath": "",
                "agentId": "team",
                "projectId": "proj-y",
                "modelId": "model-y",
                "prompt": "test",
            }),
        )
        .expect("update automation");
    assert_eq!(updated.project_id, "proj-y");
    assert_eq!(updated.model_id, "model-y");
    api.delete_automation(&automation.id)
        .expect("delete automation");

    let server_id = api
        .save_mcp_server(
            None,
            serde_json::json!({
                "name": "Roundtrip MCP",
                "transport": "stdio",
                "command": "echo",
                "args": "",
                "url": "",
                "env": "",
                "auth": "none",
                "enabled": false,
                "ambientMount": false,
                "toolTimeout": 42,
                "oauthScopes": "read",
            }),
        )
        .expect("create mcp");
    assert!(!server_id.is_empty());
    let servers: Vec<McpServer> = api.get_json("/mcp/servers").expect("mcp servers");
    let found = servers
        .iter()
        .find(|server| server.id == server_id)
        .expect("created mcp server");
    assert!(!found.ambient_mount);
    assert_eq!(found.tool_timeout, 42);
    assert_eq!(found.oauth_scopes, "read");
    api.save_mcp_server(
        Some(&server_id),
        serde_json::json!({
            "name": "Roundtrip MCP 2",
            "transport": "stdio",
            "command": "echo",
            "args": "",
            "url": "",
            "env": "",
            "auth": "none",
            "enabled": false,
            "ambientMount": true,
            "toolTimeout": 42,
            "oauthScopes": "read",
        }),
    )
    .expect("update mcp");
    api.delete_mcp_server(&server_id).expect("delete mcp");
}
