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
    println!(
        "session={} turns={} events={}",
        session.id,
        turns.len(),
        events.len()
    );
}
