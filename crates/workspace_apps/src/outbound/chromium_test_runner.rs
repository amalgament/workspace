//! [`AppTestRunner`] over the app test runner container
//! (`services/app-test-runner`): one WebSocket per run. The harness sends
//! the version and the steps; the runner sends back each bridge call the app
//! makes, which the [`TestBridge`] answers here as the viewer, and finally
//! the trace. The runner holds no credentials, so every call that reaches
//! data is decided on this side of the socket.

#[cfg(test)]
mod test;

use std::time::Duration;

use futures::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Semaphore;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

use crate::domain::app_test::{
    AppTestRunner, ConsoleEntry, RunTrace, StepOutcome, TestBridge, TestPage, TestStep,
};

/// Longest one run may take, the runner's own minute plus room.
const RUN_LIMIT: Duration = Duration::from_secs(90);
/// How many times a refused connection is tried again, a second apart, while
/// the runner restarts.
const CONNECT_TRIES: u32 = 3;
const CONNECT_PAUSE: Duration = Duration::from_secs(1);
/// How many times a run the runner turned away as busy (another host
/// process's run) is tried again, a second apart.
const BUSY_TRIES: u32 = 45;
/// Largest message the runner may send: a trace is at most a few hundred
/// kilobytes of shortened text.
const MAX_MESSAGE_BYTES: usize = 4 * 1024 * 1024;
/// Most messages one run may send: every bridge call the bridge answers,
/// past its own limit, plus the trace.
const MAX_MESSAGES: usize = crate::domain::app_test::MAX_BRIDGE_CALLS + 100;
/// The address prefix of a runner reached over a Unix socket.
const UNIX_PREFIX: &str = "unix:";
/// The request a WebSocket over the Unix socket opens with (the host part
/// is not used to route).
const UNIX_REQUEST: &str = "ws://app-test-runner/run";

/// The runner at `url`, one run at a time from this process.
pub struct ChromiumTestRunner {
    url: String,
    gate: Semaphore,
}

impl ChromiumTestRunner {
    /// A runner reached at `url`: `unix:/run/app-tests/runner.sock` for the
    /// container's socket, or a `ws://` address.
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            gate: Semaphore::new(1),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RunMessage<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    html: &'a str,
    css: &'a str,
    js: &'a str,
    steps: &'a [TestStep],
}

#[derive(Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum Incoming {
    Call {
        id: u64,
        method: String,
        #[serde(default)]
        args: Value,
    },
    Trace {
        loaded: bool,
        #[serde(default)]
        loaded_text: String,
        #[serde(default)]
        steps: Vec<WireStep>,
        #[serde(default)]
        console: Vec<ConsoleEntry>,
        #[serde(default)]
        blocked_requests: Vec<String>,
    },
    Failed {
        error: String,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireStep {
    ok: bool,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    visible_text: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ResultMessage {
    #[serde(rename = "type")]
    kind: &'static str,
    id: u64,
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<String>,
}

impl ChromiumTestRunner {
    /// Open the run socket: a Unix socket for a `unix:` address (the
    /// container's, on the shared volume), else a TCP WebSocket (tests and
    /// a local runner). A refused connection is tried again while the
    /// runner restarts.
    async fn connect(&self) -> Result<Socket, rootcause::Report> {
        let mut tries = 0;
        loop {
            let attempt = match self.url.strip_prefix(UNIX_PREFIX) {
                Some(path) => connect_unix(path).await.map(Socket::Unix),
                None => tokio_tungstenite::connect_async_with_config(
                    self.url.as_str(),
                    Some(frame_limits()),
                    false,
                )
                .await
                .map(|(socket, _)| Socket::Tcp(socket))
                .map_err(|error| rootcause::report!("{error}")),
            };
            match attempt {
                Ok(socket) => return Ok(socket),
                Err(error) => {
                    tries += 1;
                    if tries >= CONNECT_TRIES {
                        return Err(rootcause::report!(
                            "the app test runner could not be reached: {error}"
                        ));
                    }
                    tokio::time::sleep(CONNECT_PAUSE).await;
                }
            }
        }
    }

    /// One run, waiting while the runner is busy with another.
    async fn run_when_free(
        &self,
        page: &TestPage,
        steps: &[TestStep],
        bridge: &dyn TestBridge,
    ) -> Result<RunTrace, rootcause::Report> {
        let mut tries = 0;
        loop {
            match self.run_once(page, steps, bridge).await? {
                Some(trace) => return Ok(trace),
                None => {
                    tries += 1;
                    if tries >= BUSY_TRIES {
                        return Err(rootcause::report!(
                            "the test browser stayed busy with another test"
                        ));
                    }
                    tokio::time::sleep(CONNECT_PAUSE).await;
                }
            }
        }
    }

    /// One run; `None` when the runner turned it away as busy before it
    /// started.
    async fn run_once(
        &self,
        page: &TestPage,
        steps: &[TestStep],
        bridge: &dyn TestBridge,
    ) -> Result<Option<RunTrace>, rootcause::Report> {
        match self.connect().await? {
            Socket::Tcp(socket) => session(socket, page, steps, bridge).await,
            Socket::Unix(socket) => session(socket, page, steps, bridge).await,
        }
    }
}

/// The run socket, over TCP or a Unix socket.
enum Socket {
    Tcp(
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    ),
    Unix(tokio_tungstenite::WebSocketStream<tokio::net::UnixStream>),
}

/// The frame and message limits the harness reads the runner with, so a
/// runner cannot make it buffer more than this.
fn frame_limits() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_MESSAGE_BYTES))
}

/// Connect to the runner's Unix socket at `path`, refusing anything there
/// that is not a socket (a symlink the runner planted, say), then speak
/// WebSocket over it.
async fn connect_unix(
    path: &str,
) -> Result<tokio_tungstenite::WebSocketStream<tokio::net::UnixStream>, rootcause::Report> {
    use std::os::unix::fs::FileTypeExt;
    let kind = tokio::fs::symlink_metadata(path)
        .await
        .map_err(|error| rootcause::report!("{error}"))?
        .file_type();
    if !kind.is_socket() {
        return Err(rootcause::report!("{path} is not a socket"));
    }
    let stream = tokio::net::UnixStream::connect(path)
        .await
        .map_err(|error| rootcause::report!("{error}"))?;
    let (socket, _) =
        tokio_tungstenite::client_async_with_config(UNIX_REQUEST, stream, Some(frame_limits()))
            .await
            .map_err(|error| rootcause::report!("{error}"))?;
    Ok(socket)
}

/// One run over an open socket; `None` when the runner turned it away as
/// busy before it started.
async fn session<S>(
    mut socket: tokio_tungstenite::WebSocketStream<S>,
    page: &TestPage,
    steps: &[TestStep],
    bridge: &dyn TestBridge,
) -> Result<Option<RunTrace>, rootcause::Report>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let run = serde_json::to_string(&RunMessage {
        kind: "run",
        html: &page.html,
        css: &page.css,
        js: &page.js,
        steps,
    })
    .map_err(|error| rootcause::report!("a test run could not be written: {error}"))?;
    socket
        .send(Message::text(run))
        .await
        .map_err(|error| rootcause::report!("the app test runner went away: {error}"))?;
    let mut answered = false;
    let mut messages = 0_usize;
    while let Some(frame) = socket.next().await {
        messages += 1;
        if messages > MAX_MESSAGES {
            return Err(rootcause::report!(
                "the app test runner sent more than {MAX_MESSAGES} messages"
            ));
        }
        let frame =
            frame.map_err(|error| rootcause::report!("the app test runner went away: {error}"))?;
        let text = match &frame {
            Message::Text(text) => text.as_str(),
            Message::Close(Some(close)) if !answered && close.code == CloseCode::Again => {
                return Ok(None);
            }
            Message::Close(_) => break,
            _ => continue,
        };
        answered = true;
        let incoming: Incoming = serde_json::from_str(text).map_err(|error| {
            rootcause::report!("the app test runner sent something unexpected: {error}")
        })?;
        match incoming {
            Incoming::Call { id, method, args } => {
                let answer = match bridge.call(&method, args).await {
                    Ok(value) => ResultMessage {
                        kind: "result",
                        id,
                        ok: true,
                        value: Some(value),
                        error: None,
                        code: None,
                    },
                    Err(failure) => ResultMessage {
                        kind: "result",
                        id,
                        ok: false,
                        value: None,
                        error: Some(failure.message),
                        code: Some(failure.code),
                    },
                };
                let answer = serde_json::to_string(&answer).map_err(|error| {
                    rootcause::report!("a bridge answer could not be written: {error}")
                })?;
                socket.send(Message::text(answer)).await.map_err(|error| {
                    rootcause::report!("the app test runner went away: {error}")
                })?;
            }
            Incoming::Trace {
                loaded,
                loaded_text,
                steps,
                console,
                blocked_requests,
            } => {
                // The runner closes after its trace; nothing else is read.
                let _ = socket.close(None).await;
                return Ok(Some(RunTrace {
                    loaded,
                    loaded_text,
                    steps: steps
                        .into_iter()
                        .map(|step| StepOutcome {
                            ok: step.ok,
                            error: step.error,
                            visible_text: step.visible_text,
                        })
                        .collect(),
                    console,
                    blocked_requests,
                }));
            }
            Incoming::Failed { error } => {
                return Err(rootcause::report!("the test browser failed: {error}"));
            }
        }
    }
    Err(rootcause::report!(
        "the test browser stopped before it finished the run"
    ))
}

impl AppTestRunner for ChromiumTestRunner {
    #[tracing::instrument(
        name = "apps.test.browser",
        skip_all,
        fields(app_id = %page.app_id, version = page.version),
        err
    )]
    async fn run<'a>(
        &'a self,
        page: &'a TestPage,
        steps: &'a [TestStep],
        bridge: &'a dyn TestBridge,
    ) -> Result<RunTrace, rootcause::Report> {
        let _turn = self
            .gate
            .acquire()
            .await
            .map_err(|error| rootcause::report!("the test browser is closed: {error}"))?;
        tokio::time::timeout(RUN_LIMIT, self.run_when_free(page, steps, bridge))
            .await
            .map_err(|_| rootcause::report!("the test run took longer than a minute and a half"))?
    }
}
