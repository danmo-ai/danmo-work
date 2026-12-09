//! Project terminal over the backend PTY WebSocket (`GET /projects/:id/terminal`).
//!
//! Wire protocol (server/api/v1/terminal.go): binary frames carry raw PTY
//! output; client text frames are `{"type":"input"|"resize",...}`. We render a
//! light ANSI subset (SGR colours, CR/LF/backspace/clear-line) which covers
//! interactive shells; full-screen TUI apps are out of scope for now.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use tungstenite::Message;

const MAX_LINES: usize = 2000;

#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    pub text: String,
    pub color: Option<u8>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    pub spans: Vec<Span>,
}

impl Line {
    pub fn text(&self) -> String {
        self.spans.iter().map(|span| span.text.as_str()).collect()
    }

    fn push(&mut self, ch: char, color: Option<u8>) {
        if let Some(last) = self.spans.last_mut() {
            if last.color == color {
                last.text.push(ch);
                return;
            }
        }
        self.spans.push(Span {
            text: ch.to_string(),
            color,
        });
    }

    fn backspace(&mut self) {
        if let Some(last) = self.spans.last_mut() {
            last.text.pop();
            if last.text.is_empty() {
                self.spans.pop();
            }
        }
    }
}

pub struct Terminal {
    pub lines: Vec<Line>,
    current: Line,
    cr: bool,
    color: Option<u8>,
    pub input: String,
    pub connected: bool,
    pub closed: Arc<AtomicBool>,
    pub error: Option<String>,
    out: Option<Receiver<Vec<u8>>>,
    inp: Option<Sender<Vec<u8>>>,
    handle: Option<JoinHandle<()>>,
}

impl Default for Terminal {
    fn default() -> Self {
        Self::new()
    }
}

impl Terminal {
    pub fn new() -> Self {
        Self {
            lines: Vec::new(),
            current: Line::default(),
            cr: false,
            color: None,
            input: String::new(),
            connected: false,
            closed: Arc::new(AtomicBool::new(false)),
            error: None,
            out: None,
            inp: None,
            handle: None,
        }
    }

    pub fn idle(&self) -> bool {
        self.out.is_none()
    }

    pub fn connect(&mut self, url: String) {
        self.disconnect();
        self.lines.clear();
        self.current = Line::default();
        self.error = None;
        self.closed = Arc::new(AtomicBool::new(false));
        let (out_tx, out_rx) = channel::<Vec<u8>>();
        let (inp_tx, inp_rx) = channel::<Vec<u8>>();
        let closed = self.closed.clone();
        self.out = Some(out_rx);
        self.inp = Some(inp_tx);
        self.connected = true;
        self.handle = Some(std::thread::spawn(move || {
            let mut socket = match tungstenite::connect(&url) {
                Ok((socket, _)) => socket,
                Err(error) => {
                    let _ =
                        out_tx.send(format!("\x1b[31m连接失败: {error}\x1b[0m\r\n").into_bytes());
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
                        if out_tx.send(bytes.to_vec()).is_err() {
                            return;
                        }
                    }
                    Ok(Message::Text(text)) => {
                        if out_tx.send(text.to_string().into_bytes()).is_err() {
                            return;
                        }
                    }
                    Ok(Message::Close(_)) => {
                        let _ = out_tx.send(b"\x1b[33m[terminal closed]\x1b[0m\r\n".to_vec());
                        closed.store(true, Ordering::SeqCst);
                        return;
                    }
                    Ok(_) => {}
                    Err(tungstenite::Error::Io(error))
                        if error.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(error) => {
                        let _ = out_tx.send(
                            format!("\x1b[31m[connection error: {error}]\x1b[0m\r\n").into_bytes(),
                        );
                        closed.store(true, Ordering::SeqCst);
                        return;
                    }
                }
                loop {
                    match inp_rx.try_recv() {
                        Ok(bytes) => {
                            if socket.send(Message::Binary(bytes.into())).is_err() {
                                closed.store(true, Ordering::SeqCst);
                                return;
                            }
                        }
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => {
                            closed.store(true, Ordering::SeqCst);
                            return;
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }));
    }

    pub fn disconnect(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        self.out = None;
        self.inp = None;
        self.connected = false;
    }

    pub fn send_input(&mut self, data: &str) {
        if let Some(inp) = &self.inp {
            let _ = inp.send(data.as_bytes().to_vec());
        }
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        if let Some(inp) = &self.inp {
            let payload = format!("{{\"type\":\"resize\",\"cols\":{cols},\"rows\":{rows}}}");
            let _ = inp.send(payload.into_bytes());
        }
    }

    pub fn poll(&mut self) {
        let mut chunks: Vec<Vec<u8>> = Vec::new();
        if let Some(out) = &self.out {
            while let Ok(bytes) = out.try_recv() {
                chunks.push(bytes);
            }
        }
        for bytes in chunks {
            let text = String::from_utf8_lossy(&bytes);
            self.feed(&text);
        }
        if self.closed.load(Ordering::SeqCst) {
            self.connected = false;
        }
    }

    pub fn clear(&mut self) {
        self.lines.clear();
        self.current = Line::default();
    }

    pub fn feed(&mut self, text: &str) {
        let mut chars = text.chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '\u{1b}' => {
                    if chars.peek() == Some(&'[') {
                        chars.next();
                        let mut params = String::new();
                        let mut final_byte = ' ';
                        for next in chars.by_ref() {
                            if next.is_ascii_alphabetic() {
                                final_byte = next;
                                break;
                            }
                            params.push(next);
                        }
                        match final_byte {
                            'm' => {
                                for part in params.split(';') {
                                    match part.parse::<u8>().unwrap_or(0) {
                                        0 | 39 => self.color = None,
                                        code @ (30..=37 | 90..=97) => self.color = Some(code),
                                        _ => {}
                                    }
                                }
                            }
                            'K' => self.current = Line::default(),
                            'J' => {
                                self.lines.clear();
                                self.current = Line::default();
                            }
                            _ => {}
                        }
                    } else if chars.peek() == Some(&']') {
                        for next in chars.by_ref() {
                            if next == '\u{7}' {
                                break;
                            }
                        }
                    }
                }
                '\r' => self.cr = true,
                '\n' => {
                    self.cr = false;
                    self.lines.push(std::mem::take(&mut self.current));
                    if self.lines.len() > MAX_LINES {
                        let excess = self.lines.len() - MAX_LINES;
                        self.lines.drain(..excess);
                    }
                }
                '\u{8}' => self.current.backspace(),
                '\t' => {
                    for _ in 0..4 {
                        self.current.push(' ', self.color);
                    }
                }
                ch if ch >= ' ' => {
                    if self.cr {
                        self.current = Line::default();
                        self.cr = false;
                    }
                    self.current.push(ch, self.color);
                }
                _ => {}
            }
        }
    }

    pub fn visible_lines(&self) -> Vec<Line> {
        let mut lines = self.lines.clone();
        if !self.current.spans.is_empty() {
            lines.push(self.current.clone());
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sgr_and_newlines() {
        let mut term = Terminal::new();
        term.feed("hello\r\n\x1b[31mred\x1b[0m plain\r\n");
        let lines = term.visible_lines();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text(), "hello");
        assert_eq!(lines[1].spans[0].color, Some(31));
        assert_eq!(lines[1].spans[0].text, "red");
        assert_eq!(lines[1].spans[1].color, None);
    }

    #[test]
    fn carriage_return_overwrites() {
        let mut term = Terminal::new();
        term.feed("50%\r100%");
        assert_eq!(term.visible_lines()[0].text(), "100%");
    }

    #[test]
    fn backspace_and_clear_line() {
        let mut term = Terminal::new();
        term.feed("abc\u{8}\u{8}x");
        assert_eq!(term.visible_lines()[0].text(), "ax");
        term.feed("\x1b[2K");
        assert!(term.visible_lines().is_empty());
    }
}
