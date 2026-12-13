//! Browser live observer against a mock WebSocket screencast server.

use danmo_work_native::browser_live::{demo_browser_frame, BrowserLive};

#[test]
fn live_observer_receives_status_and_frames() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().expect("accept");
        let mut socket = tungstenite::accept(stream).expect("ws accept");
        socket
            .send(tungstenite::Message::Text(
                r#"{"type":"status","state":"live","url":"https://example.com","title":"Example"}"#
                    .into(),
            ))
            .expect("send status");
        socket
            .send(tungstenite::Message::Binary(demo_browser_frame().into()))
            .expect("send frame");
        // Keep the connection open until the observer disconnects.
        loop {
            match socket.read() {
                Ok(tungstenite::Message::Close(_)) | Err(_) => break,
                Ok(_) => {}
            }
        }
    });
    let mut live = BrowserLive::new();
    live.connect(&format!("http://{addr}"), "session-1");
    let mut seen = false;
    for _ in 0..100 {
        live.poll();
        if live.frame.is_some() && live.status.title == "Example" {
            seen = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        seen,
        "status={:?} frame={}",
        live.status,
        live.frame.is_some()
    );
    assert_eq!(live.status.url, "https://example.com");
    assert_eq!(live.frame_seq, 1);
    live.disconnect();
    let _ = server.join();
}
