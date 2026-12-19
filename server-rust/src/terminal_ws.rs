use std::{
    collections::HashMap,
    io::{Read, Write},
    path::Path,
    time::Duration,
};

use axum::{
    extract::{
        ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade},
        FromRequestParts, Path as AxumPath, State,
    },
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use futures_util::{SinkExt, StreamExt};
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::mpsc;

use crate::AppState;

const DEFAULT_COLS: u16 = 120;
const DEFAULT_ROWS: u16 = 32;

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TerminalClientMessage {
    #[serde(rename = "type")]
    kind: String,
    data: String,
    cols: u16,
    rows: u16,
}

fn default_shell() -> String {
    std::env::var("SHELL")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "/bin/bash".to_string())
}

fn query_dimension(params: &HashMap<String, String>, key: &str, fallback: u16) -> u16 {
    params
        .get(key)
        .and_then(|value| value.parse::<i64>().ok())
        .filter(|value| *value > 0 && *value < 1000)
        .map(|value| value as u16)
        .unwrap_or(fallback)
}

fn json_error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(json!({"error": message.into()}))).into_response()
}

pub async fn project_terminal(
    State(state): State<AppState>,
    AxumPath(project_id): AxumPath<String>,
    crate::json::FirstValueQuery(params): crate::json::FirstValueQuery<HashMap<String, String>>,
    request: axum::extract::Request,
) -> Response {
    let Some(projects) = state.projects.clone() else {
        return json_error(StatusCode::NOT_FOUND, "project manager unavailable");
    };
    let project = match projects.get(&project_id) {
        Ok(project) => project,
        Err(error) => {
            let message = match error {
                crate::product::ProductError::NotFound(_) => "record not found".to_string(),
                other => other.to_string(),
            };
            return json_error(StatusCode::NOT_FOUND, message);
        }
    };
    let cols = query_dimension(&params, "cols", DEFAULT_COLS);
    let rows = query_dimension(&params, "rows", DEFAULT_ROWS);
    let directory = if project.directory.trim().is_empty() {
        projects.project_dir(&project.id).join("files")
    } else {
        std::path::PathBuf::from(&project.directory)
    };
    let _ = std::fs::create_dir_all(&directory);
    let shell = default_shell();
    let (mut parts, _) = request.into_parts();
    let ws = match WebSocketUpgrade::from_request_parts(&mut parts, &state).await {
        Ok(ws) => ws,
        Err(rejection) => return rejection.into_response(),
    };
    ws.on_upgrade(move |socket| handle_terminal(socket, shell, directory, cols, rows))
}

struct TerminalSession {
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
    writer_tx: mpsc::UnboundedSender<Vec<u8>>,
}
impl Drop for TerminalSession {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start_session(
    shell: &str,
    directory: &Path,
    cols: u16,
    rows: u16,
) -> Result<(TerminalSession, Box<dyn Read + Send>), String> {
    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|error| error.to_string())?;
    let mut command = CommandBuilder::new(shell);
    if std::path::Path::new(shell)
        .file_name()
        .and_then(|name| name.to_str())
        == Some("zsh")
    {
        command.args(["-o", "NO_PROMPT_SP", "-i"]);
    }
    command.cwd(directory);
    command.env("TERM", "xterm-256color");
    let child = pair
        .slave
        .spawn_command(command)
        .map_err(|error| error.to_string())?;
    drop(pair.slave);
    let reader = pair
        .master
        .try_clone_reader()
        .map_err(|error| error.to_string())?;
    let mut writer = pair
        .master
        .take_writer()
        .map_err(|error| error.to_string())?;
    let (writer_tx, mut writer_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    tokio::task::spawn_blocking(move || {
        while let Some(data) = writer_rx.blocking_recv() {
            if writer.write_all(&data).is_err() {
                break;
            }
            let _ = writer.flush();
        }
    });
    let session = TerminalSession {
        master: pair.master,
        child,
        writer_tx,
    };
    Ok((session, reader))
}

fn resize(session: &TerminalSession, cols: u16, rows: u16) {
    let _ = session.master.resize(PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    });
}

fn close_frame(code: u16, reason: &str) -> Message {
    Message::Close(Some(CloseFrame {
        code,
        reason: reason.to_string().into(),
    }))
}

async fn send_close(
    sink: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    code: u16,
    reason: &str,
) {
    let _ =
        tokio::time::timeout(Duration::from_secs(5), sink.send(close_frame(code, reason))).await;
}

async fn handle_terminal(
    socket: WebSocket,
    shell: String,
    directory: std::path::PathBuf,
    cols: u16,
    rows: u16,
) {
    let (mut sink, mut stream) = socket.split();
    let (session, reader) = match start_session(&shell, &directory, cols, rows) {
        Ok(pair) => pair,
        Err(error) => {
            let _ = sink
                .send(Message::Text(
                    format!("\x1b[31m启动终端失败: {error}\x1b[0m\r\n").into(),
                ))
                .await;
            send_close(&mut sink, 1011, "pty start failed").await;
            return;
        }
    };
    let (output_tx, mut output_rx) = mpsc::unbounded_channel::<Option<Vec<u8>>>();
    tokio::task::spawn_blocking(move || {
        let mut reader = reader;
        let mut buffer = [0u8; 8192];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => {
                    let _ = output_tx.send(None);
                    break;
                }
                Ok(count) => {
                    if output_tx.send(Some(buffer[..count].to_vec())).is_err() {
                        break;
                    }
                }
                Err(_) => {
                    let _ = output_tx.send(None);
                    break;
                }
            }
        }
    });

    loop {
        tokio::select! {
            incoming = stream.next() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        if let Ok(message) = serde_json::from_str::<TerminalClientMessage>(text.as_str()) {
                            match message.kind.as_str() {
                                "input" => {
                                    let _ = session.writer_tx.send(message.data.into_bytes());
                                }
                                "resize" if message.cols > 0 && message.rows > 0 => {
                                    resize(&session, message.cols, message.rows);
                                }
                                _ => {}
                            }
                        }
                    }
                    Some(Ok(Message::Binary(data))) => {
                        let _ = session.writer_tx.send(data.to_vec());
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(_)) => break,
                }
            }
            output = output_rx.recv() => {
                match output {
                    Some(Some(data)) => {
                        if sink.send(Message::Binary(data.into())).await.is_err() {
                            break;
                        }
                    }
                    Some(None) | None => {
                        send_close(&mut sink, 1000, "terminal exited").await;
                        break;
                    }
                }
            }
        }
    }
}
