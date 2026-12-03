use super::*;
use std::time::Duration;

#[tokio::test]
async fn connection_failure_has_monitorable_context_and_preserves_cause() {
    // Take a free port, then close it so connection attempts are refused.
    // (A bound but non-listening socket hangs instead of refusing on macOS.)
    let addr = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let client = ReqwestEditingWorkerClient::new(
        format!("http://{addr}"),
        Arc::new(
            Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap(),
        ),
    );

    let error = client
        .edit(
            "test-document",
            &"test-token".to_owned().into(),
            "edit",
            EditMode::Supervised,
            None,
        )
        .await
        .err()
        .expect("a connection to a port that is not listening must fail");

    assert_eq!(error.to_string(), "editing worker request failed");
    assert!(error.downcast_ref::<reqwest::Error>().unwrap().is_connect());
}

#[tokio::test]
async fn timeout_has_monitorable_context_and_preserves_cause() {
    // Keep the connection queued without serving a response.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = ReqwestEditingWorkerClient::new(
        format!("http://{}", listener.local_addr().unwrap()),
        Arc::new(
            Client::builder()
                .no_proxy()
                .timeout(Duration::from_millis(100))
                .build()
                .unwrap(),
        ),
    );

    let error = client
        .edit(
            "test-document",
            &"test-token".to_owned().into(),
            "edit",
            EditMode::Supervised,
            None,
        )
        .await
        .err()
        .expect("a worker that never responds must time out");

    assert_eq!(error.to_string(), "editing worker request failed");
    assert!(error.downcast_ref::<reqwest::Error>().unwrap().is_timeout());
}

#[cfg(feature = "ai_tools")]
#[tokio::test]
async fn word_document_requests_carry_the_token_and_surface_agent_errors() {
    use crate::domain::word_document::{WordDocumentOperation, WordDocumentRequest};
    use axum::{Json, Router, http::StatusCode, routing::post};

    let bodies = Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
    let seen = bodies.clone();
    let app = Router::new().route(
        "/docx",
        post(move |Json(body): Json<serde_json::Value>| {
            let seen = seen.clone();
            async move {
                let edit = body["request"]["action"] == "edit";
                seen.lock().unwrap().push(body);
                if edit {
                    (
                        StatusCode::UNPROCESSABLE_ENTITY,
                        Json(serde_json::json!({ "error": "No paragraph or block has id x." })),
                    )
                } else {
                    (
                        StatusCode::OK,
                        Json(serde_json::json!({ "content": "Word document with 2 blocks." })),
                    )
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = ReqwestEditingWorkerClient::new(
        url,
        Arc::new(Client::builder().no_proxy().build().unwrap()),
    );
    let token = "test-token".to_owned().into();

    let read = client
        .word_document(
            "doc",
            &token,
            &WordDocumentRequest::Read {
                start: None,
                count: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(read.content, "Word document with 2 blocks.");

    let error = client
        .word_document(
            "doc",
            &token,
            &WordDocumentRequest::Edit {
                operations: vec![WordDocumentOperation::Delete { id: "x".into() }],
                track_changes: None,
                author: "Jacob Beckerman".into(),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        error
            .downcast_ref::<crate::domain::word_document::WordDocumentRejected>()
            .map(ToString::to_string),
        Some("No paragraph or block has id x.".to_owned())
    );

    let bodies = bodies.lock().unwrap();
    assert_eq!(
        bodies[0],
        serde_json::json!({
            "documentId": "doc",
            "documentToken": "test-token",
            "request": { "action": "read" },
        })
    );
    assert_eq!(
        bodies[1]["request"],
        serde_json::json!({
            "action": "edit",
            "operations": [{ "type": "delete", "id": "x" }],
            "author": "Jacob Beckerman",
        })
    );
}

/// Google's unpaid Gemini tier may train on what it is sent, so no editing
/// role may name it; the fast path runs on Haiku with GPT-5 mini behind it.
#[test]
fn edit_model_chains_never_name_google() {
    let chains = edit_model_chains();
    let roles = chains.as_object().expect("roles");
    assert!(!roles.is_empty());
    for (role, chain) in roles {
        for model in chain.as_array().expect("a chain") {
            assert_ne!(model["provider"], "google", "{role}: {model}");
            assert!(
                !model["model"].as_str().unwrap().contains("gemini"),
                "{role}: {model}"
            );
        }
    }
    assert_eq!(
        chains["fast"],
        serde_json::json!([
            { "provider": "anthropic", "model": "claude-haiku-4-5" },
            { "provider": "openai", "model": "gpt-5-mini" },
        ])
    );
}

#[cfg(feature = "ai_tools")]
#[tokio::test]
async fn edit_reports_the_revision_the_worker_left() {
    use axum::{Json, Router, routing::post};

    let app = Router::new().route(
        "/edit",
        post(|| async {
            Json(serde_json::json!({
                "ops": [{}, {}],
                "usage": [{ "model": "gemini-3.8-flash", "inputTokens": 12, "outputTokens": 3 }],
                "revision": "AQID",
            }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = ReqwestEditingWorkerClient::new(
        url,
        Arc::new(Client::builder().no_proxy().build().unwrap()),
    );

    let result = client
        .edit(
            "doc",
            &"test-token".to_owned().into(),
            "Replace Q3 with Q4",
            EditMode::Fast,
            None,
        )
        .await
        .unwrap();

    assert_eq!(result.edits_applied, 2);
    assert_eq!(result.clarification, None);
    assert_eq!(result.revision.as_deref(), Some("AQID"));
}

#[cfg(feature = "ai_tools")]
#[tokio::test]
async fn spreadsheet_statuses_keep_their_meaning() {
    use crate::domain::spreadsheet::{SpreadsheetError, SpreadsheetRequest};
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers};

    let worker = MockServer::start().await;
    for (prefix, status, error) in [
        (
            "/conflict",
            409,
            "The spreadsheet changed since it was read.",
        ),
        ("/invalid", 400, "Unknown sheet Forecast."),
        (
            "/unavailable",
            502,
            "The spreadsheet sync service is unavailable. Please retry.",
        ),
    ] {
        Mock::given(matchers::method("POST"))
            .and(matchers::path(format!("{prefix}/spreadsheet")))
            .respond_with(
                ResponseTemplate::new(status).set_body_json(serde_json::json!({ "error": error })),
            )
            .mount(&worker)
            .await;
    }
    let request = SpreadsheetRequest::Edit {
        expected_revision: "seen".into(),
        operations: vec![],
    };
    let token = "token".to_owned().into();

    let conflict = ReqwestEditingWorkerClient::from_url(format!("{}/conflict", worker.uri()))
        .spreadsheet("document", &token, &request)
        .await
        .unwrap_err();
    let invalid = ReqwestEditingWorkerClient::from_url(format!("{}/invalid", worker.uri()))
        .spreadsheet("document", &token, &request)
        .await
        .unwrap_err();
    let unavailable = ReqwestEditingWorkerClient::from_url(format!("{}/unavailable", worker.uri()))
        .spreadsheet("document", &token, &request)
        .await
        .unwrap_err();

    assert!(matches!(
        &conflict,
        SpreadsheetError::RevisionConflict(message)
            if message == "The spreadsheet changed since it was read."
    ));
    assert!(matches!(
        &invalid,
        SpreadsheetError::Invalid(message) if message == "Unknown sheet Forecast."
    ));
    assert!(matches!(unavailable, SpreadsheetError::Failed(_)));
}

#[cfg(feature = "ai_tools")]
#[tokio::test]
async fn spreadsheet_instructions_carry_usage_with_every_outcome() {
    use crate::domain::spreadsheet::SpreadsheetWriterOutcome;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers};

    let worker = MockServer::start().await;
    Mock::given(matchers::method("POST"))
        .and(matchers::path("/spreadsheet/instructions"))
        .and(matchers::body_partial_json(serde_json::json!({
            "documentId": "document",
            "instructions": "Total the Revenue sheet.",
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "outcome": "refused",
            "reason": "There is no Revenue sheet.",
            "usage": [{"model": "claude-sonnet-5-5", "inputTokens": 400, "outputTokens": 30}],
        })))
        .mount(&worker)
        .await;

    let result = ReqwestEditingWorkerClient::from_url(worker.uri())
        .spreadsheet_instructions(
            "document",
            &"token".to_owned().into(),
            "Total the Revenue sheet.",
        )
        .await
        .unwrap();

    assert!(matches!(
        result.outcome,
        SpreadsheetWriterOutcome::Refused { reason } if reason == "There is no Revenue sheet."
    ));
    assert_eq!(result.usage.len(), 1);
    assert_eq!(result.usage[0].model, "claude-sonnet-5-5");
    assert_eq!(result.usage[0].input_tokens, 400);
    assert_eq!(result.usage[0].output_tokens, 30);
}

/// A client for a worker that is not listening, and the address it was given.
#[cfg(feature = "ai_tools")]
fn unreachable_worker() -> (ReqwestEditingWorkerClient, String) {
    // Take a free port, then close it so connection attempts are refused.
    let address = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .to_string();
    let client = ReqwestEditingWorkerClient::new(
        format!("http://{address}"),
        Arc::new(
            Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap(),
        ),
    );
    (client, address)
}

/// The plain message, with the worker's address nowhere in the error's text
/// or in the text of any cause.
#[cfg(feature = "ai_tools")]
fn assert_unavailable_without_address(
    error: &(dyn std::error::Error + 'static),
    address: &str,
    call: &str,
) {
    assert_eq!(error.to_string(), WORKER_UNAVAILABLE, "{call}");
    let mut chain = error.to_string();
    let mut cause = error.source();
    while let Some(error) = cause {
        chain.push_str(&format!(": {error}"));
        cause = error.source();
    }
    assert!(!chain.contains(address), "{call}: {chain}");
    assert!(!chain.contains("http://"), "{call}: {chain}");
}

/// A deployment without the editing worker must not leak the worker's
/// internal address through a tool's error, top message or causes.
#[cfg(feature = "ai_tools")]
#[tokio::test]
async fn unreachable_worker_reads_say_so_without_the_worker_address() {
    use crate::domain::{
        canvas::{CanvasError, CanvasRequest},
        spreadsheet::{SpreadsheetError, SpreadsheetRequest},
    };

    let (client, address) = unreachable_worker();
    let token = "test-token".to_owned().into();

    let spreadsheet = client
        .spreadsheet(
            "test-document",
            &token,
            &SpreadsheetRequest::Read {
                sheet_id: None,
                ranges: None,
                include_styles: None,
            },
        )
        .await
        .err()
        .expect("a worker that is not listening must fail");
    assert!(matches!(spreadsheet, SpreadsheetError::Failed(_)));
    assert_unavailable_without_address(&spreadsheet, &address, "spreadsheet");

    let instructions = client
        .spreadsheet_instructions("test-document", &token, "Total the Revenue sheet.")
        .await
        .err()
        .expect("a worker that is not listening must fail");
    assert!(matches!(instructions, SpreadsheetError::Failed(_)));
    assert_unavailable_without_address(&instructions, &address, "spreadsheet instructions");

    let canvas = client
        .canvas(
            "test-document",
            &token,
            &CanvasRequest::Read {
                item_ids: None,
                format: None,
            },
            false,
        )
        .await
        .err()
        .expect("a worker that is not listening must fail");
    assert!(matches!(canvas, CanvasError::Failed(_)));
    assert_unavailable_without_address(&canvas, &address, "canvas");

    let word = client
        .word_document(
            "test-document",
            &token,
            &crate::domain::word_document::WordDocumentRequest::Read {
                start: None,
                count: None,
            },
        )
        .await
        .err()
        .expect("a worker that is not listening must fail");
    assert_unavailable_without_address(word.as_ref(), &address, "word document");

    let markdown = client
        .read_markdown("test-document", &token)
        .await
        .err()
        .expect("a worker that is not listening must fail");
    assert_unavailable_without_address(markdown.as_ref(), &address, "read markdown");

    let write = client
        .write_markdown("test-document", &token, "seen", "text")
        .await
        .err()
        .expect("a worker that is not listening must fail");
    assert_unavailable_without_address(write.as_ref(), &address, "write markdown");

    let mark = client
        .add_comment_mark("test-document", &token, uuid::Uuid::nil(), "text", None)
        .await
        .err()
        .expect("a worker that is not listening must fail");
    assert_unavailable_without_address(mark.as_ref(), &address, "comment mark");
}

/// The edit call keeps its monitorable message and cause, without the address.
#[tokio::test]
async fn an_unreachable_worker_edit_names_no_address() {
    let address = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .to_string();
    let client = ReqwestEditingWorkerClient::new(
        format!("http://{address}"),
        Arc::new(
            Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap(),
        ),
    );

    let error = client
        .edit(
            "test-document",
            &"test-token".to_owned().into(),
            "edit",
            EditMode::Supervised,
            None,
        )
        .await
        .err()
        .expect("a connection to a port that is not listening must fail");

    assert_eq!(error.to_string(), "editing worker request failed");
    assert!(error.downcast_ref::<reqwest::Error>().unwrap().is_connect());
    let chain = format!("{error:#}");
    assert!(!chain.contains(&address), "{chain}");
    assert!(!chain.contains("http://"), "{chain}");
}

/// A deployment without the editing worker must not leak the worker's
/// internal address through a read tool's error, top message or causes.
#[cfg(feature = "ai_tools")]
#[tokio::test]
async fn an_unreachable_worker_spreadsheet_read_names_no_address() {
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let address = socket.local_addr().unwrap().to_string();
    let client = ReqwestEditingWorkerClient::new(
        format!("http://{address}"),
        Arc::new(
            Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap(),
        ),
    );

    let error = client
        .spreadsheet(
            "test-document",
            &"test-token".to_owned().into(),
            &crate::domain::spreadsheet::SpreadsheetRequest::Read {
                sheet_id: None,
                ranges: None,
                include_styles: None,
            },
        )
        .await
        .err()
        .expect("a worker that is not listening must fail");

    // A spreadsheet is read through the worker too, so the message must not
    // send the model to ReadContent for it.
    assert_eq!(error.to_string(), WORKER_UNAVAILABLE);
    assert!(!WORKER_UNAVAILABLE.contains("ReadContent"));
    let chain = format!("{error:#}");
    assert!(!chain.contains(&address), "{chain}");
    assert!(!chain.contains("http://"), "{chain}");
}

/// The mechanical tools (canvas read, render and apply, spreadsheets, Word
/// documents, inline comment marks) run no model. They must never reach the
/// worker's model route (`/edit`), ask for the canvas `edit` action, or send
/// a model chain, so the worker can serve them with no provider key and no
/// credit is held for them.
#[cfg(feature = "ai_tools")]
#[tokio::test]
async fn mechanical_calls_reach_only_mechanical_routes_and_name_no_model() {
    use crate::domain::canvas::CanvasRequest;
    use crate::domain::spreadsheet::SpreadsheetRequest;
    use crate::domain::word_document::WordDocumentRequest;
    use axum::{Json, Router, http::Uri};

    let calls = Arc::new(std::sync::Mutex::new(
        Vec::<(String, serde_json::Value)>::new(),
    ));
    let seen = calls.clone();
    let app = Router::new().fallback(move |uri: Uri, Json(body): Json<serde_json::Value>| {
        let seen = seen.clone();
        async move {
            seen.lock().unwrap().push((uri.path().to_owned(), body));
            Json(serde_json::json!({ "operationsApplied": 0, "summary": "ok" }))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = ReqwestEditingWorkerClient::new(
        url,
        Arc::new(Client::builder().no_proxy().build().unwrap()),
    );
    let token = "test-token".to_owned().into();

    // Only what is sent matters here; the stub's answers are not real ones.
    for request in [
        CanvasRequest::Read {
            item_ids: None,
            format: None,
        },
        CanvasRequest::Render {
            item_ids: None,
            crop: None,
        },
        CanvasRequest::Apply {
            expected_revision: "a".repeat(64),
            code: "editor.delete([\"box\"])".into(),
            snippets: None,
            editor_name: None,
        },
    ] {
        let _ = client.canvas("doc", &token, &request, false).await;
    }
    let _ = client
        .spreadsheet(
            "doc",
            &token,
            &SpreadsheetRequest::Read {
                sheet_id: None,
                ranges: None,
                include_styles: None,
            },
        )
        .await;
    let _ = client
        .word_document(
            "doc",
            &token,
            &WordDocumentRequest::Read {
                start: None,
                count: None,
            },
        )
        .await;
    let mark = uuid::Uuid::nil();
    let _ = client
        .add_comment_mark("doc", &token, mark, "a passage", None)
        .await;
    let _ = client.remove_comment_mark("doc", &token, mark).await;

    let calls = calls.lock().unwrap();
    let paths: Vec<&str> = calls.iter().map(|(path, _)| path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "/canvas",
            "/canvas",
            "/canvas",
            "/spreadsheet",
            "/docx",
            "/comment-mark",
            "/comment-mark",
        ]
    );
    let canvas_actions: Vec<&str> = calls
        .iter()
        .filter(|(path, _)| path == "/canvas")
        .map(|(_, body)| body["request"]["action"].as_str().unwrap())
        .collect();
    assert_eq!(canvas_actions, ["read", "render", "apply"]);
    for (path, body) in calls.iter() {
        assert_ne!(path, "/edit");
        assert!(body.get("models").is_none(), "{path}: {body}");
        assert!(body.get("prompt").is_none(), "{path}: {body}");
    }
}

/// Where the worker is not run, an unreachable worker is not a passing
/// fault: the message must not invite a retry or name a tool the host hides.
#[cfg(feature = "ai_tools")]
#[test]
fn an_unreachable_worker_reads_as_turned_off_where_it_is_not_run() {
    use crate::domain::editing_mode::AiEditingMode;

    assert_eq!(
        unavailable_message(AiEditingMode::Off, WORKER_UNAVAILABLE),
        WORKER_OFF
    );
    for mode in [AiEditingMode::Mechanical, AiEditingMode::Full] {
        assert_eq!(unavailable_message(mode, WORKER_UNAVAILABLE), WORKER_UNAVAILABLE);
    }
    assert!(WORKER_OFF.contains("turned off"));
    assert!(WORKER_OFF.contains("Do not retry"));
    assert!(!WORKER_OFF.contains("later"));
    assert!(WORKER_OFF.contains("ReplaceDocumentContent"));
    for hidden in [
        "EditDocument",
        "ReadSpreadsheet",
        "EditWordDocument",
        "ReadCanvas",
    ] {
        assert!(!WORKER_OFF.contains(hidden), "{hidden}");
    }
}
