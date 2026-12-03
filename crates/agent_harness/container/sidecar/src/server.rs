//! The bridge itself: one websocket connection piped to one harness process.

use std::process::Stdio;
use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::Semaphore;

#[cfg(test)]
mod test;

/// Shared handler state.
#[derive(Clone)]
pub struct Config {
    harness: String,
    workspace: String,
    /// The harness's arguments; `None` is `acp --cwd <workspace>`.
    args: Option<Vec<String>>,
    /// Only one agent connection at a time (ACP is 1:1).
    busy: Arc<Semaphore>,
}

impl Config {
    pub fn new(harness: String, workspace: String) -> Self {
        Self {
            harness,
            workspace,
            args: None,
            busy: Arc::new(Semaphore::new(1)),
        }
    }

    /// Start the harness with `args` (whitespace separated) instead of
    /// `acp --cwd <workspace>`. A blank value keeps the default.
    #[must_use]
    pub fn with_args(mut self, args: Option<&str>) -> Self {
        self.args = args
            .map(|args| {
                args.split_whitespace()
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .filter(|args| !args.is_empty());
        self
    }

    fn harness_args(&self) -> Vec<String> {
        self.args
            .clone()
            .unwrap_or_else(|| vec!["acp".to_owned(), "--cwd".to_owned(), self.workspace.clone()])
    }
}

pub fn app(config: Config) -> Router {
    Router::new()
        .route("/ping", get(async || "ok"))
        .route("/", get(bridge))
        .with_state(config)
}

async fn bridge(State(config): State<Config>, ws: WebSocketUpgrade) -> Response {
    let Ok(permit) = config.busy.clone().try_acquire_owned() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "an agent connection is already active",
        )
            .into_response();
    };
    // ACP frames carry file contents; don't limit their size.
    ws.max_message_size(usize::MAX)
        .max_frame_size(usize::MAX)
        .on_upgrade(move |socket| async move {
            pipe(socket, &config).await;
            drop(permit);
        })
        .into_response()
}

async fn pipe(socket: WebSocket, config: &Config) {
    let harness = config.harness.as_str();
    let mut child = match Command::new(harness)
        .args(config.harness_args())
        .current_dir(&config.workspace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit()) // → sandbox logs
        .kill_on_drop(true)
        .spawn()
    {
        Ok(child) => child,
        Err(e) => {
            tracing::error!(error = ?e, harness, "failed to spawn harness");
            return;
        }
    };
    let mut stdin = child.stdin.take().expect("stdin was piped");
    let stdout = child.stdout.take().expect("stdout was piped");
    tracing::info!("agent connected, harness spawned");

    let (mut ws_tx, mut ws_rx) = socket.split();
    let mut lines = BufReader::new(stdout).lines();
    loop {
        tokio::select! {
            line = lines.next_line() => match line {
                Ok(Some(line)) => {
                    if ws_tx.send(Message::Text(line.into())).await.is_err() {
                        break;
                    }
                }
                Ok(None) => {
                    tracing::info!("harness exited, closing socket");
                    let _ = ws_tx.send(Message::Close(None)).await;
                    break;
                }
                Err(e) => {
                    tracing::error!(error = ?e, "failed to read harness stdout, closing socket");
                    let _ = ws_tx.send(Message::Close(None)).await;
                    break;
                }
            },
            msg = ws_rx.next() => {
                let bytes = match msg {
                    Some(Ok(Message::Binary(data))) => data,
                    Some(Ok(Message::Text(text))) => text.into(),
                    // axum answers pings itself; ignore strays.
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                };
                if stdin.write_all(&bytes).await.is_err()
                    || stdin.write_all(b"\n").await.is_err()
                {
                    break;
                }
            },
        }
    }

    let _ = child.kill().await;
    tracing::info!("agent disconnected, harness killed");
}
