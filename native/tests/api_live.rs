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
