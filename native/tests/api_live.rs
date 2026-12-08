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
fn reads_llm_configs_without_keys() {
    let api = Api::from_env();
    let configs = api.llm_configs().expect("llm configs");
    assert!(!configs.is_empty(), "configs should not be empty");
    for config in &configs {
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
