//! The adapter against a stand-in runner on a local socket: it sends the
//! run, answers the runner's bridge calls through the bridge, and returns
//! the runner's trace.

use std::sync::Mutex;

use serde_json::json;
use tokio::net::TcpListener;
use uuid::Uuid;

use super::*;
use crate::domain::app_test::{BridgeFailure, BridgeFuture, ConsoleLevel};
use crate::domain::models::AppManifest;

/// A bridge that answers addRow and refuses the rest, recording each call.
#[derive(Default)]
struct RecordingBridge {
    calls: Mutex<Vec<(String, Value)>>,
}

impl TestBridge for RecordingBridge {
    fn call<'a>(&'a self, method: &'a str, args: Value) -> BridgeFuture<'a> {
        Box::pin(async move {
            self.calls
                .lock()
                .unwrap()
                .push((method.to_owned(), args.clone()));
            match method {
                "addRow" => Ok(json!({"rowId": "r1"})),
                _ => Err(BridgeFailure {
                    code: "invalid".to_owned(),
                    message: "no column named broken".to_owned(),
                }),
            }
        })
    }
}

fn page() -> TestPage {
    TestPage {
        app_id: Uuid::now_v7(),
        version: 2,
        html: "<button>Add</button>".to_owned(),
        css: String::new(),
        js: "workspace.addRow({})".to_owned(),
        manifest: AppManifest::default(),
    }
}

/// A runner that checks the run it gets, makes two bridge calls and checks
/// their answers, then sends its trace.
async fn stand_in(listener: TcpListener) -> Value {
    let (stream, _) = listener.accept().await.unwrap();
    serve(tokio_tungstenite::accept_async(stream).await.unwrap()).await
}

/// What `stand_in` does on an accepted socket of any kind.
async fn serve<S>(mut socket: tokio_tungstenite::WebSocketStream<S>) -> Value
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let run: Value = match socket.next().await.unwrap().unwrap() {
        Message::Text(text) => serde_json::from_str(text.as_str()).unwrap(),
        other => panic!("expected the run, got {other:?}"),
    };
    let mut answers = Vec::new();
    for (id, method) in [(1, "addRow"), (2, "readRows")] {
        let call = json!({"type": "call", "id": id, "method": method, "args": {"x": id}});
        socket.send(Message::text(call.to_string())).await.unwrap();
        match socket.next().await.unwrap().unwrap() {
            Message::Text(text) => {
                answers.push(serde_json::from_str::<Value>(text.as_str()).unwrap())
            }
            other => panic!("expected an answer, got {other:?}"),
        }
    }
    let trace = json!({
        "type": "trace",
        "loaded": true,
        "loadedText": "Loans",
        "steps": [{"ok": true, "visibleText": "Loans 1"}, {"ok": false, "error": "no button", "visibleText": "Loans 1"}],
        "console": [{"level": "error", "text": "boom"}],
        "blockedRequests": ["https://example.com/x.png"],
    });
    socket.send(Message::text(trace.to_string())).await.unwrap();
    json!({"run": run, "answers": answers})
}

#[tokio::test]
async fn a_run_sends_the_version_answers_calls_and_returns_the_trace() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let runner_side = tokio::spawn(stand_in(listener));
    let runner = ChromiumTestRunner::new(format!("ws://{address}/run"));
    let bridge = RecordingBridge::default();
    let steps = vec![TestStep::Click {
        target: "Add".to_owned(),
    }];
    let trace = runner.run(&page(), &steps, &bridge).await.unwrap();

    assert!(trace.loaded);
    assert_eq!(trace.loaded_text, "Loans");
    assert_eq!(trace.steps.len(), 2);
    assert_eq!(trace.steps[1].error.as_deref(), Some("no button"));
    assert_eq!(trace.console[0].level, ConsoleLevel::Error);
    assert_eq!(trace.blocked_requests, vec!["https://example.com/x.png"]);

    let seen = runner_side.await.unwrap();
    assert_eq!(seen["run"]["type"], "run");
    assert_eq!(seen["run"]["js"], "workspace.addRow({})");
    assert_eq!(
        seen["run"]["steps"][0],
        json!({"action": "click", "target": "Add"})
    );
    assert_eq!(
        seen["answers"][0],
        json!({"type": "result", "id": 1, "ok": true, "value": {"rowId": "r1"}})
    );
    assert_eq!(
        seen["answers"][1],
        json!({"type": "result", "id": 2, "ok": false, "error": "no column named broken", "code": "invalid"})
    );
    let calls = bridge.calls.lock().unwrap().clone();
    assert_eq!(
        calls,
        vec![
            ("addRow".to_owned(), json!({"x": 1})),
            ("readRows".to_owned(), json!({"x": 2}))
        ]
    );
}

#[tokio::test]
async fn a_runner_that_closes_early_is_an_error() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let runner_side = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        let _run = socket.next().await;
        socket.close(None).await.unwrap();
    });
    let runner = ChromiumTestRunner::new(format!("ws://{address}/run"));
    let error = runner
        .run(&page(), &[], &RecordingBridge::default())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("stopped before"), "{error}");
    runner_side.await.unwrap();
}

#[tokio::test]
async fn a_busy_runner_is_tried_again() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let runner_side = tokio::spawn(async move {
        // The first connection is turned away as busy, as the runner does
        // while another run holds its browser.
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        let _run = socket.next().await;
        socket
            .close(Some(tokio_tungstenite::tungstenite::protocol::CloseFrame {
                code: CloseCode::Again,
                reason: "busy".into(),
            }))
            .await
            .unwrap();
        stand_in(listener).await
    });
    let runner = ChromiumTestRunner::new(format!("ws://{address}/run"));
    let trace = runner
        .run(&page(), &[], &RecordingBridge::default())
        .await
        .unwrap();
    assert!(trace.loaded);
    runner_side.await.unwrap();
}

#[tokio::test]
async fn an_unreachable_runner_is_an_error() {
    // Bound then dropped: nothing listens there.
    let address = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    let runner = ChromiumTestRunner::new(format!("ws://{address}/run"));
    let error = runner
        .run(&page(), &[], &RecordingBridge::default())
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("could not be reached"),
        "{error}"
    );
}

/// A scratch directory for a Unix socket, removed when dropped.
struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new() -> Self {
        // A short path: a Unix socket path is limited to about 100 bytes.
        let id = Uuid::now_v7().simple().to_string();
        let path = std::path::PathBuf::from("/tmp").join(format!("atr-{}", &id[20..]));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn a_run_goes_over_the_runners_unix_socket() {
    let scratch = Scratch::new();
    let path = scratch.0.join("runner.sock");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    let runner_side = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        serve(tokio_tungstenite::accept_async(stream).await.unwrap()).await
    });
    let runner = ChromiumTestRunner::new(format!("unix:{}", path.display()));
    let trace = runner
        .run(&page(), &[], &RecordingBridge::default())
        .await
        .unwrap();
    assert!(trace.loaded);
    let seen = runner_side.await.unwrap();
    assert_eq!(seen["run"]["type"], "run");
}

#[tokio::test]
async fn a_symlink_in_place_of_the_socket_is_refused() {
    let scratch = Scratch::new();
    let real = scratch.0.join("real.sock");
    let _listener = tokio::net::UnixListener::bind(&real).unwrap();
    let planted = scratch.0.join("runner.sock");
    std::os::unix::fs::symlink(&real, &planted).unwrap();
    let runner = ChromiumTestRunner::new(format!("unix:{}", planted.display()));
    let error = runner
        .run(&page(), &[], &RecordingBridge::default())
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("could not be reached"),
        "{error}"
    );
}
