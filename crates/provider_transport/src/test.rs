use std::sync::{Arc, Mutex};

use uuid::Uuid;
use wiremock::matchers::{body_partial_json, header, method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use crate::{
    COMPOSIO_MAX_BODY_BYTES, COMPOSIO_MAX_DOWNLOAD_BYTES, ComposioAccount, ComposioProxy,
    ComposioProxyConfig, ComposioToolkit, Credential, ProxyPurpose, ProxyUsage, TransportError,
    UsageRecorder, execute, purpose_of,
};

#[derive(Default)]
struct Recorded(Mutex<Vec<ProxyUsage>>);

impl UsageRecorder for Recorded {
    fn record(&self, usage: ProxyUsage) {
        self.0.lock().unwrap().push(usage);
    }
}

fn account(link_id: Uuid) -> ComposioAccount {
    ComposioAccount {
        connected_account_id: "ca_test".into(),
        composio_user_id: "macro-user".into(),
        toolkit: ComposioToolkit::Gmail,
        link_id: Some(link_id),
    }
}

fn proxy(server: &MockServer, usage: Arc<Recorded>) -> ComposioProxy {
    ComposioProxy::new(ComposioProxyConfig {
        api_key: "test-key".into(),
        api_url: server.uri(),
    })
    .unwrap()
    .with_usage(usage)
}

fn gmail_request(builder: reqwest::RequestBuilder) -> reqwest::Request {
    builder.build().unwrap()
}

#[tokio::test]
async fn rewrites_headers_query_and_body_into_parameters() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/tools/execute/proxy"))
        .and(header("x-api-key", "test-key"))
        .and(body_partial_json(serde_json::json!({
            "endpoint": "https://gmail.googleapis.com/gmail/v1/users/me/messages/send",
            "method": "POST",
            "connected_account_id": "ca_test",
            "user_id": "macro-user",
            "body": { "raw": "abc" },
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "status": 200,
            "headers": { "x-provider": "yes" },
            "data": { "id": "m1" },
        })))
        .expect(1)
        .mount(&server)
        .await;
    let usage = Arc::new(Recorded::default());
    let link_id = Uuid::now_v7();
    let client = reqwest::Client::new();
    let request = gmail_request(
        client
            .post(
                "https://gmail.googleapis.com/gmail/v1/users/me/messages/send?uploadType=multipart",
            )
            .header("If-Match", "v1")
            .json(&serde_json::json!({ "raw": "abc" })),
    );

    let response = proxy(&server, usage.clone())
        .execute(&account(link_id), request)
        .await
        .unwrap();

    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["x-provider"], "yes");
    assert_eq!(
        response.url().as_str(),
        "https://gmail.googleapis.com/gmail/v1/users/me/messages/send?uploadType=multipart"
    );
    let body: serde_json::Value = response.json().await.unwrap();
    assert_eq!(body, serde_json::json!({ "id": "m1" }));

    let sent: serde_json::Value =
        serde_json::from_slice(&server.received_requests().await.unwrap()[0].body).unwrap();
    let parameters = sent["parameters"].as_array().unwrap();
    assert!(parameters.contains(&serde_json::json!({
        "name": "uploadType", "value": "multipart", "type": "query"
    })));
    assert!(parameters.contains(&serde_json::json!({
        "name": "if-match", "value": "v1", "type": "header"
    })));
    assert!(parameters.iter().all(
        |parameter| parameter["name"] != "authorization" && parameter["name"] != "content-type"
    ));
    assert_eq!(
        usage.0.lock().unwrap().as_slice(),
        [ProxyUsage {
            link_id: Some(link_id),
            toolkit: "gmail".into(),
            purpose: ProxyPurpose::Send,
            failed: false,
        }]
    );
}

#[tokio::test]
async fn refuses_an_authorization_header_without_calling_composio() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&server)
        .await;
    let request = gmail_request(
        reqwest::Client::new()
            .get("https://graph.microsoft.com/v1.0/me")
            .bearer_auth("leaked"),
    );

    let error = proxy(&server, Arc::default())
        .execute(&account(Uuid::now_v7()), request)
        .await
        .unwrap_err();

    assert!(matches!(error, TransportError::Unsupported(_)), "{error:?}");
}

#[tokio::test]
async fn fetches_binary_data_without_credentials() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/tools/execute/proxy"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "status": 200,
            "headers": { "content-type": "application/octet-stream" },
            "binary_data": {
                "url": format!("{}/download/blob", server.uri()),
                "contentType": "image/png",
                "size": 4,
            },
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/download/blob"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![1, 2, 3, 4]))
        .expect(1)
        .mount(&server)
        .await;
    let request = gmail_request(
        reqwest::Client::new().get("https://graph.microsoft.com/v1.0/me/photo/$value"),
    );

    let response = proxy(&server, Arc::default())
        .execute(&account(Uuid::now_v7()), request)
        .await
        .unwrap();

    assert_eq!(response.headers()["content-type"], "image/png");
    assert_eq!(response.bytes().await.unwrap().as_ref(), [1, 2, 3, 4]);
    let download: &Request = &server.received_requests().await.unwrap()[1];
    assert!(!download.headers.contains_key("x-api-key"));
    assert!(!download.headers.contains_key("authorization"));
}

#[tokio::test]
async fn refuses_a_binary_answer_over_the_download_limit() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/tools/execute/proxy"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "status": 200,
            "headers": {},
            "binary_data": { "url": format!("{}/download/blob", server.uri()) },
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/download/blob"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![
            0_u8;
            COMPOSIO_MAX_DOWNLOAD_BYTES
                + 1
        ]))
        .mount(&server)
        .await;
    let request = gmail_request(
        reqwest::Client::new()
            .get("https://gmail.googleapis.com/gmail/v1/users/me/messages/m1/attachments/a1"),
    );

    let error = proxy(&server, Arc::default())
        .execute(&account(Uuid::now_v7()), request)
        .await
        .unwrap_err();

    assert!(
        matches!(error, TransportError::TooLarge { limit, .. } if limit == COMPOSIO_MAX_DOWNLOAD_BYTES),
        "{error:?}"
    );
}

#[tokio::test]
async fn maps_provider_statuses_inside_the_envelope() {
    for (status, retry_after) in [(429_u16, Some("17")), (401, None)] {
        let server = MockServer::start().await;
        let mut headers = serde_json::Map::new();
        if let Some(retry_after) = retry_after {
            headers.insert("retry-after".into(), retry_after.into());
        }
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "status": status,
                "headers": headers,
                "data": { "error": { "code": status } },
            })))
            .mount(&server)
            .await;
        let usage = Arc::new(Recorded::default());
        let request = gmail_request(
            reqwest::Client::new().get("https://gmail.googleapis.com/gmail/v1/users/me/profile"),
        );

        let response = proxy(&server, usage.clone())
            .execute(&account(Uuid::now_v7()), request)
            .await
            .unwrap();

        assert_eq!(response.status().as_u16(), status);
        assert_eq!(
            response
                .headers()
                .get("retry-after")
                .map(|value| value.to_str().unwrap()),
            retry_after
        );
        assert!(usage.0.lock().unwrap()[0].failed);
    }
}

#[tokio::test]
async fn maps_composio_account_errors_to_auth_required() {
    for (status, body) in [
        (
            400_u16,
            r#"{"error":{"message":"Connected account is not active"}}"#,
        ),
        (404, r#"{"error":{"message":"not found"}}"#),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(status).set_body_string(body))
            .mount(&server)
            .await;
        let usage = Arc::new(Recorded::default());
        let request = gmail_request(
            reqwest::Client::new().get("https://gmail.googleapis.com/gmail/v1/users/me/profile"),
        );

        let error = proxy(&server, usage.clone())
            .execute(&account(Uuid::now_v7()), request)
            .await
            .unwrap_err();

        assert!(matches!(error, TransportError::AuthRequired), "{error:?}");
        assert!(usage.0.lock().unwrap()[0].failed);
    }
}

/// An endpoint outside the toolkit's domain is Composio refusing the
/// endpoint, not the account: a refusal that is never retried, with
/// Composio's message, even though that message names the connected account.
#[tokio::test]
async fn an_origin_mismatch_is_a_permanent_refusal_with_its_message() {
    for body in [
        r#"{"error":{"message":"Proxy endpoint host services.leadconnectorhq.com is not on the same registrable domain as the toolkit's base URL www.gohighlevel.com for this connected account","code":2810,"slug":"ExternalProxy_OriginMismatch","status":400}}"#,
        r#"{"message":"Proxy endpoint host services.leadconnectorhq.com is not on the same registrable domain as the toolkit's base URL www.gohighlevel.com for this connected account","slug":"ExternalProxy_OriginMismatch"}"#,
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(400).set_body_string(body))
            .mount(&server)
            .await;
        let request = gmail_request(
            reqwest::Client::new().get("https://gmail.googleapis.com/gmail/v1/users/me/profile"),
        );

        let error = proxy(&server, Arc::default())
            .execute(&account(Uuid::now_v7()), request)
            .await
            .unwrap_err();

        assert!(!error.is_transient(), "{error:?}");
        let TransportError::Refused {
            status: 400,
            message,
        } = &error
        else {
            panic!("{error:?}");
        };
        assert!(
            message.contains("ExternalProxy_OriginMismatch"),
            "{message}"
        );
        assert!(
            message.contains("services.leadconnectorhq.com is not on the same registrable domain"),
            "{message}"
        );
        assert!(!message.contains("test-key"), "{message}");
    }
}

/// A long origin-mismatch message is cut short.
#[tokio::test]
async fn an_origin_mismatch_message_is_bounded() {
    let body = serde_json::json!({
        "error": { "message": "x".repeat(2_000), "code": 2810 }
    })
    .to_string();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(400).set_body_string(body))
        .mount(&server)
        .await;
    let request = gmail_request(
        reqwest::Client::new().get("https://gmail.googleapis.com/gmail/v1/users/me/profile"),
    );

    let error = proxy(&server, Arc::default())
        .execute(&account(Uuid::now_v7()), request)
        .await
        .unwrap_err();

    assert!(
        matches!(&error, TransportError::Refused { message, .. } if message.len() < 400),
        "{error:?}"
    );
}

#[tokio::test]
async fn a_composio_refusal_never_carries_its_body() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(500)
                .set_body_string(r#"{"error":"echo of private-subject-line"}"#),
        )
        .mount(&server)
        .await;
    let request = gmail_request(
        reqwest::Client::new().get("https://gmail.googleapis.com/gmail/v1/users/me/profile"),
    );

    let error = proxy(&server, Arc::default())
        .execute(&account(Uuid::now_v7()), request)
        .await
        .unwrap_err();

    let message = error.to_string();
    assert!(message.contains("500"), "{message}");
    assert!(!message.contains("private-subject-line"), "{message}");
}

#[tokio::test]
async fn composio_rate_limit_is_transient_with_its_retry_after() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "30"))
        .mount(&server)
        .await;
    let request = gmail_request(
        reqwest::Client::new().get("https://gmail.googleapis.com/gmail/v1/users/me/profile"),
    );

    let error = proxy(&server, Arc::default())
        .execute(&account(Uuid::now_v7()), request)
        .await
        .unwrap_err();

    assert!(error.is_transient());
    assert!(matches!(
        error,
        TransportError::RateLimited { retry_after: Some(retry_after) }
            if retry_after.as_secs() == 30
    ));
}

#[tokio::test]
async fn refuses_bodies_over_the_limit_without_calling_composio() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&server)
        .await;
    let raw = "a".repeat(COMPOSIO_MAX_BODY_BYTES);
    let request = gmail_request(
        reqwest::Client::new()
            .post("https://gmail.googleapis.com/gmail/v1/users/me/messages/send")
            .json(&serde_json::json!({ "raw": raw })),
    );

    let error = proxy(&server, Arc::default())
        .execute(&account(Uuid::now_v7()), request)
        .await
        .unwrap_err();

    assert!(
        matches!(error, TransportError::TooLarge { .. }),
        "{error:?}"
    );
}

#[tokio::test]
async fn bearer_credentials_send_directly() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/me"))
        .and(header("authorization", "Bearer secret"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;

    let response = execute(
        &Credential::new("secret"),
        reqwest::Client::new().get(format!("{}/v1/me", server.uri())),
    )
    .await
    .unwrap();

    assert_eq!(response.status(), 204);
}

#[test]
fn purpose_is_a_fixed_category_never_a_path() {
    let cases = [
        (
            http::Method::GET,
            "https://gmail.googleapis.com/gmail/v1/users/me/history",
            ProxyPurpose::Poll,
        ),
        (
            http::Method::GET,
            "https://graph.microsoft.com/v1.0/me/mailFolders/inbox/messages/delta",
            ProxyPurpose::Poll,
        ),
        (
            http::Method::GET,
            "https://gmail.googleapis.com/gmail/v1/users/me/messages/18c2f0a9b3",
            ProxyPurpose::Body,
        ),
        (
            http::Method::GET,
            "https://gmail.googleapis.com/gmail/v1/users/me/messages",
            ProxyPurpose::Backfill,
        ),
        (
            http::Method::GET,
            "https://graph.microsoft.com/v1.0/me/messages/AAMkAGI2TG93AAA=/attachments",
            ProxyPurpose::Attachment,
        ),
        (
            http::Method::GET,
            "https://www.googleapis.com/calendar/v3/calendars/someone@example.com/events",
            ProxyPurpose::Metadata,
        ),
        (
            http::Method::GET,
            "https://gmail.googleapis.com/gmail/v1/users/me/labels",
            ProxyPurpose::Metadata,
        ),
        (
            http::Method::POST,
            "https://gmail.googleapis.com/gmail/v1/users/me/messages/send",
            ProxyPurpose::Send,
        ),
        (
            http::Method::POST,
            "https://graph.microsoft.com/v1.0/me/sendMail",
            ProxyPurpose::Send,
        ),
        (
            http::Method::POST,
            "https://gmail.googleapis.com/gmail/v1/users/me/messages/18c2f/modify",
            ProxyPurpose::Write,
        ),
        (
            http::Method::GET,
            "https://api.github.com/repos/someone/private-repo/issues",
            ProxyPurpose::Other,
        ),
    ];
    for (method, endpoint, expected) in cases {
        let purpose = purpose_of(&method, endpoint);
        assert_eq!(purpose, expected, "{method} {endpoint}");
        assert!(!purpose.as_str().contains('/'));
    }
}

/// A tool execution sends the account and arguments, returns the tool's
/// answer, and is counted like a proxy call, failed tools included.
#[tokio::test]
async fn executes_a_tool_and_counts_it() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/tools/execute/AIRTABLE_LIST_RECORDS"))
        .and(header("x-api-key", "test-key"))
        .and(body_partial_json(serde_json::json!({
            "connected_account_id": "ca_test",
            "user_id": "macro-user",
            "arguments": { "pageSize": 20 },
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": { "records": [{ "id": "rec1" }] },
            "successful": true,
            "error": null,
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/tools/execute/AIRTABLE_GET_BASE"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": {},
            "successful": false,
            "error": "429 Too Many Requests",
        })))
        .mount(&server)
        .await;
    let usage = Arc::new(Recorded::default());
    let client = proxy(&server, usage.clone());
    let call = |tool| crate::ToolExecution {
        tool_slug: tool,
        connected_account_id: "ca_test",
        composio_user_id: "macro-user",
        toolkit: "airtable",
        purpose: ProxyPurpose::Import,
        arguments: serde_json::json!({ "pageSize": 20 }),
    };

    let listed = client
        .execute_tool(call("AIRTABLE_LIST_RECORDS"))
        .await
        .unwrap();
    let refused = client
        .execute_tool(call("AIRTABLE_GET_BASE"))
        .await
        .unwrap();
    let rejected = client.execute_tool(call("../tools")).await;

    assert!(listed.successful);
    assert_eq!(listed.data["records"][0]["id"], "rec1");
    assert!(!refused.successful);
    assert_eq!(refused.error.as_deref(), Some("429 Too Many Requests"));
    assert!(matches!(rejected, Err(TransportError::Unsupported(_))));
    let counted = usage.0.lock().unwrap();
    assert_eq!(counted.len(), 3);
    assert!(
        counted
            .iter()
            .all(|usage| usage.purpose == ProxyPurpose::Import
                && usage.toolkit == "airtable"
                && usage.link_id.is_none())
    );
    assert_eq!(
        counted.iter().map(|usage| usage.failed).collect::<Vec<_>>(),
        vec![false, true, true]
    );
}

/// Listing follows the cursor and keeps each tool's input schema.
#[tokio::test]
async fn lists_a_toolkits_tools_across_pages() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/tools"))
        .and(wiremock::matchers::query_param("cursor", "next"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "items": [{ "slug": "APP_LIST_B", "input_parameters": { "type": "object" } }],
        })))
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/tools"))
        .and(wiremock::matchers::query_param("toolkit_slug", "app"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "items": [{
                "slug": "APP_LIST_A",
                "description": "List A",
                "input_parameters": { "type": "object", "properties": { "limit": { "type": "integer" } } },
                "tags": ["readOnlyHint"],
            }],
            "next_cursor": "next",
        })))
        .with_priority(2)
        .mount(&server)
        .await;
    let tools = proxy(&server, Arc::new(Recorded::default()))
        .list_tools("app")
        .await
        .unwrap();
    assert_eq!(
        tools
            .iter()
            .map(|tool| tool.slug.as_str())
            .collect::<Vec<_>>(),
        vec!["APP_LIST_A", "APP_LIST_B"]
    );
    assert_eq!(tools[0].tags, vec!["readOnlyHint"]);
    assert_eq!(
        tools[0].input_schema["properties"]["limit"]["type"],
        "integer"
    );
}

/// A tool answer over the cap is refused, not read into memory, and still
/// counted, since Composio bills the call.
#[tokio::test]
async fn refuses_a_tool_answer_over_the_cap() {
    let server = MockServer::start().await;
    let padding = "x".repeat(crate::MAX_TOOL_ANSWER_BYTES);
    Mock::given(method("POST"))
        .and(path("/tools/execute/APP_LIST_HUGE"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": { "padding": padding }, "successful": true,
        })))
        .mount(&server)
        .await;
    let usage = Arc::new(Recorded::default());

    let refused = proxy(&server, usage.clone())
        .execute_tool(crate::ToolExecution {
            tool_slug: "APP_LIST_HUGE",
            connected_account_id: "ca_test",
            composio_user_id: "macro-user",
            toolkit: "app",
            purpose: ProxyPurpose::Import,
            arguments: serde_json::json!({}),
        })
        .await;

    assert!(matches!(refused, Err(TransportError::TooLarge { .. })));
    assert_eq!(usage.0.lock().unwrap().len(), 1);
}

/// Any other 4xx from Composio itself (not an account, timeout or rate
/// limit refusal) is permanent and names only Composio's code; a 5xx may
/// pass later.
#[tokio::test]
async fn a_composio_client_error_is_permanent_and_a_server_error_is_not() {
    for (status, body, transient) in [
        (
            400,
            r#"{"error":{"message":"bad parameter echoing secret-query","code":1234,"slug":"Proxy_BadRequest"}}"#,
            false,
        ),
        (422, "not json", false),
        (408, "", true),
        (502, r#"{"error":{"slug":"Upstream"}}"#, true),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(status).set_body_string(body))
            .mount(&server)
            .await;
        let request = gmail_request(
            reqwest::Client::new().get("https://gmail.googleapis.com/gmail/v1/users/me/profile"),
        );

        let error = proxy(&server, Arc::default())
            .execute(&account(Uuid::now_v7()), request)
            .await
            .unwrap_err();

        assert_eq!(error.is_transient(), transient, "{status}: {error:?}");
        let text = error.to_string();
        assert!(!text.contains("secret-query"), "{text}");
        if status == 400 {
            assert!(text.contains("Proxy_BadRequest (code 1234)"), "{text}");
        }
    }
}
