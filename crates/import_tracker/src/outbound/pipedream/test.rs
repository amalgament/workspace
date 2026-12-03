use super::*;
use pipedream_mcp::domain::ports::AppToolAnswer;
use serde_json::json;
#[path = "../../../test_support.rs"]
mod support;

#[tokio::test(start_paused = true)]
async fn rate_limit_holds_the_shared_account_and_retries() {
    let proxy = Arc::new(support::Proxy::new(vec![
        json!({"limited":true}),
        json!({"ok":true}),
        json!({"ok":true}),
    ]));
    proxy.responses.lock().unwrap()[0].status = StatusCode::TOO_MANY_REQUESTS;
    proxy.responses.lock().unwrap()[0]
        .headers
        .insert(http::header::RETRY_AFTER, "10".parse().unwrap());
    let user = MacroUserIdStr::try_from_email("owner@example.com").unwrap();
    let connections = Connections::new(
        Arc::new(support::Store),
        Some(proxy.clone()),
        "linear",
        Duration::from_secs(1),
    );
    let a = connections.open(&user).await.unwrap();
    let b = connections.open(&user).await.unwrap();
    assert!(Arc::ptr_eq(&a.pacer, &b.pacer));
    let started = Instant::now();
    assert_eq!(
        a.read(Method::POST, "https://api.linear.app/graphql", None)
            .await
            .unwrap(),
        json!({"ok":true})
    );
    assert_eq!(Instant::now() - started, Duration::from_secs(10));
    b.read(Method::POST, "https://api.linear.app/graphql", None)
        .await
        .unwrap();
    assert_eq!(Instant::now() - started, Duration::from_secs(11));
}

#[tokio::test(start_paused = true)]
async fn a_rate_limit_stop_ends_the_read_at_the_first_429_without_retrying() {
    let proxy = Arc::new(support::Proxy::new(vec![
        json!({"limited":true}),
        json!({"ok":true}),
    ]));
    proxy.responses.lock().unwrap()[0].status = StatusCode::TOO_MANY_REQUESTS;
    proxy.responses.lock().unwrap()[0]
        .headers
        .insert(http::header::RETRY_AFTER, "10".parse().unwrap());
    let user = MacroUserIdStr::try_from_email("owner@example.com").unwrap();
    let connections = Connections::new(
        Arc::new(support::Store),
        Some(proxy.clone()),
        "highlevel_mcp",
        Duration::from_secs(1),
    )
    .with_rate_limit_stop(1);
    let session = connections.open(&user).await.unwrap();
    let started = Instant::now();
    let error = session
        .read(Method::GET, "https://example.test/contacts", None)
        .await
        .unwrap_err();
    assert!(
        matches!(error, TrackerError::Upstream { status: 429, ref message } if message.contains("Retry-After 10s")),
        "{error:?}"
    );
    assert_eq!(proxy.requests.lock().unwrap().len(), 1, "no retry");
    assert!(
        Instant::now() - started < Duration::from_secs(10),
        "no hold"
    );
}

fn tool_answer(successful: bool, data: serde_json::Value, error: Option<&str>) -> AppToolAnswer {
    AppToolAnswer {
        successful,
        data,
        error: error.map(str::to_owned),
    }
}

#[tokio::test(start_paused = true)]
async fn a_tool_answers_its_data_paced_like_a_read() {
    let proxy = Arc::new(support::Proxy::new(vec![]));
    proxy.tool_answers.lock().unwrap().extend([
        tool_answer(true, json!({"page": 1}), None),
        tool_answer(true, json!({"page": 2}), None),
    ]);
    let user = MacroUserIdStr::try_from_email("owner@example.com").unwrap();
    let connections = Connections::new(
        Arc::new(support::Store),
        Some(proxy.clone()),
        "highlevel_mcp",
        Duration::from_secs(1),
    );
    let session = connections.open(&user).await.unwrap();
    let started = Instant::now();
    assert_eq!(
        session
            .tool("APP_LIST", &json!({"limit": 1}))
            .await
            .unwrap(),
        json!({"page": 1})
    );
    assert_eq!(
        session
            .tool("APP_LIST", &json!({"limit": 2}))
            .await
            .unwrap(),
        json!({"page": 2})
    );
    assert_eq!(Instant::now() - started, Duration::from_secs(1));
    assert_eq!(
        *proxy.tool_calls.lock().unwrap(),
        vec![
            ("APP_LIST".to_owned(), json!({"limit": 1})),
            ("APP_LIST".to_owned(), json!({"limit": 2})),
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn a_rate_limited_tool_stops_the_read_without_retrying() {
    let proxy = Arc::new(support::Proxy::new(vec![]));
    proxy.tool_answers.lock().unwrap().extend([
        tool_answer(false, json!(null), Some("HTTP 429: Too Many Requests")),
        tool_answer(true, json!({}), None),
    ]);
    let user = MacroUserIdStr::try_from_email("owner@example.com").unwrap();
    let session = Connections::new(
        Arc::new(support::Store),
        Some(proxy.clone()),
        "highlevel_mcp",
        Duration::from_secs(1),
    )
    .with_rate_limit_stop(1)
    .open(&user)
    .await
    .unwrap();
    let error = session.tool("APP_LIST", &json!({})).await.unwrap_err();
    assert!(
        matches!(error, TrackerError::Upstream { status: 429, .. }),
        "{error:?}"
    );
    assert_eq!(proxy.tool_calls.lock().unwrap().len(), 1, "no retry");
}

#[tokio::test(start_paused = true)]
async fn a_rate_limited_tool_is_held_and_retried_without_a_stop() {
    let proxy = Arc::new(support::Proxy::new(vec![]));
    proxy.tool_answers.lock().unwrap().extend([
        tool_answer(false, json!(null), Some("rate limit exceeded")),
        tool_answer(true, json!({"ok": true}), None),
    ]);
    let user = MacroUserIdStr::try_from_email("owner@example.com").unwrap();
    let session = Connections::new(
        Arc::new(support::Store),
        Some(proxy.clone()),
        "highlevel_mcp",
        Duration::from_secs(1),
    )
    .open(&user)
    .await
    .unwrap();
    assert_eq!(
        session.tool("APP_LIST", &json!({})).await.unwrap(),
        json!({"ok": true})
    );
    assert_eq!(proxy.tool_calls.lock().unwrap().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_failed_tool_is_an_upstream_error_with_its_bounded_message() {
    let proxy = Arc::new(support::Proxy::new(vec![]));
    let long = format!("Contact not found {}", "x".repeat(1_000));
    proxy
        .tool_answers
        .lock()
        .unwrap()
        .push_back(tool_answer(false, json!(null), Some(&long)));
    let user = MacroUserIdStr::try_from_email("owner@example.com").unwrap();
    let session = Connections::new(
        Arc::new(support::Store),
        Some(proxy.clone()),
        "highlevel_mcp",
        Duration::from_secs(1),
    )
    .open(&user)
    .await
    .unwrap();
    let error = session.tool("APP_GET", &json!({})).await.unwrap_err();
    let TrackerError::Upstream { status, message } = error else {
        panic!("{error:?}");
    };
    assert_eq!(status, 502);
    assert!(message.contains("Contact not found"), "{message}");
    assert!(message.len() < 400, "{message}");
}

/// A proxy whose every call Composio itself refuses with `error`.
struct Refusing {
    error: fn() -> provider_transport::TransportError,
    calls: std::sync::Mutex<u32>,
}

impl ConnectedAppProxy for Refusing {
    async fn proxy(
        &self,
        _: &PipedreamConnection,
        _: Method,
        _: &str,
        _: &HeaderMap,
        _: Option<&serde_json::Value>,
        _: Option<ProxyPurpose>,
    ) -> anyhow::Result<pipedream_mcp::domain::ports::ProxyResponse> {
        *self.calls.lock().unwrap() += 1;
        Err(anyhow::Error::new((self.error)()).context("calling the Composio proxy"))
    }

    async fn execute_tool(
        &self,
        _: &PipedreamConnection,
        _: &str,
        _: &serde_json::Value,
        _: ProxyPurpose,
    ) -> anyhow::Result<AppToolAnswer> {
        *self.calls.lock().unwrap() += 1;
        Err(anyhow::Error::new((self.error)()).context("running a Composio tool"))
    }
}

/// A refusal Composio would give again (an endpoint off the toolkit's
/// domain, an unusable account) ends the read at once, for proxied reads
/// and tools alike; a Composio failure that may pass is still retried.
#[tokio::test(start_paused = true)]
async fn a_permanent_composio_refusal_is_not_retried() {
    let user = MacroUserIdStr::try_from_email("owner@example.com").unwrap();
    let cases: [(fn() -> provider_transport::TransportError, u32); 3] = [
        (
            || provider_transport::TransportError::Refused {
                status: 400,
                message: "ExternalProxy_OriginMismatch: off the toolkit's domain".into(),
            },
            1,
        ),
        (|| provider_transport::TransportError::AuthRequired, 1),
        (
            || provider_transport::TransportError::Proxy("Composio returned 503".into()),
            5,
        ),
    ];
    for (error, calls) in cases {
        let proxy = Arc::new(Refusing {
            error,
            calls: std::sync::Mutex::new(0),
        });
        let connections = Connections::new(
            Arc::new(support::Store),
            Some(proxy.clone()),
            "hubspot",
            Duration::from_secs(1),
        );
        let session = connections.open(&user).await.unwrap();
        let read = session
            .read(
                Method::GET,
                "https://api.hubapi.com/crm/v3/objects/contacts",
                None,
            )
            .await
            .unwrap_err();
        assert!(matches!(read, TrackerError::Transport(_)), "{read:?}");
        let tool = session.tool("HUBSPOT_LIST", &json!({})).await.unwrap_err();
        assert!(matches!(tool, TrackerError::Transport(_)), "{tool:?}");
        assert_eq!(*proxy.calls.lock().unwrap(), calls * 2, "{read:?}");
    }
}
