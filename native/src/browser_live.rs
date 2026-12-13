//! Read-only observer of the Agent-owned sticky browser page.
//!
//! `GET /sessions/:id/browser/live` streams binary JPEG frames plus text
//! status frames (`{type:"status",state,url,title,error}`). Observers never
//! launch or drive the browser; disconnecting releases the viewer slot.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use tungstenite::Message;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LiveStatus {
    pub state: String,
    pub url: String,
    pub title: String,
    pub error: Option<String>,
}

enum LiveMsg {
    Frame(Vec<u8>),
    Status(LiveStatus),
    Closed,
}

pub struct BrowserLive {
    pub status: LiveStatus,
    pub frame: Option<Vec<u8>>,
    pub frame_seq: u64,
    pub connected: bool,
    closed: Arc<AtomicBool>,
    out: Option<Receiver<LiveMsg>>,
    handle: Option<JoinHandle<()>>,
}

impl Default for BrowserLive {
    fn default() -> Self {
        Self::new()
    }
}

impl BrowserLive {
    pub fn new() -> Self {
        Self {
            status: LiveStatus::default(),
            frame: None,
            frame_seq: 0,
            connected: false,
            closed: Arc::new(AtomicBool::new(false)),
            out: None,
            handle: None,
        }
    }

    pub fn idle(&self) -> bool {
        self.out.is_none()
    }

    pub fn connect(&mut self, base: &str, session: &str) {
        self.disconnect();
        let url = format!(
            "{}/sessions/{}/browser/live",
            base.replace("https://", "wss://")
                .replace("http://", "ws://"),
            session
        );
        self.closed = Arc::new(AtomicBool::new(false));
        let (tx, rx) = channel::<LiveMsg>();
        let closed = self.closed.clone();
        self.out = Some(rx);
        self.connected = true;
        self.status = LiveStatus {
            state: "connecting".to_owned(),
            ..Default::default()
        };
        self.handle = Some(std::thread::spawn(move || {
            let mut socket = match tungstenite::connect(&url) {
                Ok((socket, _)) => socket,
                Err(error) => {
                    let _ = tx.send(LiveMsg::Status(LiveStatus {
                        state: "error".to_owned(),
                        error: Some(format!("连接失败: {error}")),
                        ..Default::default()
                    }));
                    closed.store(true, Ordering::SeqCst);
                    return;
                }
            };
            if let tungstenite::stream::MaybeTlsStream::Plain(tcp) = socket.get_ref() {
                let _ = tcp.set_nonblocking(true);
            }
            loop {
                if closed.load(Ordering::SeqCst) {
                    let _ = socket.close(None);
                    return;
                }
                match socket.read() {
                    Ok(Message::Binary(bytes)) => {
                        if tx.send(LiveMsg::Frame(bytes.to_vec())).is_err() {
                            return;
                        }
                    }
                    Ok(Message::Text(text)) => {
                        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
                            let status = LiveStatus {
                                state: value
                                    .get("state")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("live")
                                    .to_owned(),
                                url: value
                                    .get("url")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or_default()
                                    .to_owned(),
                                title: value
                                    .get("title")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or_default()
                                    .to_owned(),
                                error: value
                                    .get("error")
                                    .and_then(|v| v.as_str())
                                    .map(str::to_owned),
                            };
                            if tx.send(LiveMsg::Status(status)).is_err() {
                                return;
                            }
                        }
                    }
                    Ok(Message::Close(_)) => {
                        let _ = tx.send(LiveMsg::Closed);
                        closed.store(true, Ordering::SeqCst);
                        return;
                    }
                    Ok(_) => {}
                    Err(tungstenite::Error::Io(error))
                        if error.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(error) => {
                        let _ = tx.send(LiveMsg::Status(LiveStatus {
                            state: "error".to_owned(),
                            error: Some(format!("连接错误: {error}")),
                            ..Default::default()
                        }));
                        closed.store(true, Ordering::SeqCst);
                        return;
                    }
                }
                std::thread::sleep(Duration::from_millis(8));
            }
        }));
    }

    pub fn disconnect(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        self.out = None;
        self.connected = false;
    }

    pub fn poll(&mut self) {
        let mut messages = Vec::new();
        if let Some(out) = &self.out {
            while let Ok(message) = out.try_recv() {
                messages.push(message);
            }
        }
        for message in messages {
            match message {
                LiveMsg::Frame(bytes) => {
                    self.frame = Some(bytes);
                    self.frame_seq += 1;
                    self.status.state = "live".to_owned();
                }
                LiveMsg::Status(status) => self.status = status,
                LiveMsg::Closed => {
                    self.status.state = "closed".to_owned();
                    self.connected = false;
                }
            }
        }
        if self.closed.load(Ordering::SeqCst) {
            self.connected = false;
        }
    }

    /// Offline demo: inject a frame so the preview window is reviewable.
    pub fn feed_demo_frame(&mut self, bytes: Vec<u8>) {
        self.frame = Some(bytes);
        self.frame_seq += 1;
        self.status = LiveStatus {
            state: "live".to_owned(),
            url: "https://example.com/weather".to_owned(),
            title: "深圳天气 · 示例页".to_owned(),
            error: None,
        };
        self.connected = true;
    }
}

/// Offline demo frame: a small gradient JPEG so the preview window is
/// reviewable without a backend or a real browser.
pub fn demo_browser_frame() -> Vec<u8> {
    let (width, height) = (480u32, 300u32);
    let mut img = image::RgbaImage::new(width, height);
    for (x, y, pixel) in img.enumerate_pixels_mut() {
        *pixel = image::Rgba([
            (40 + x * 40 / width) as u8,
            (60 + y * 60 / height) as u8,
            (90 + (x + y) * 30 / (width + height)) as u8,
            255,
        ]);
    }
    let rgb = image::DynamicImage::ImageRgba8(img).to_rgb8();
    let mut bytes = Vec::new();
    let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 80);
    let _ = image::ImageEncoder::write_image(
        encoder,
        rgb.as_raw(),
        width,
        height,
        image::ExtendedColorType::Rgb8,
    );
    bytes
}
