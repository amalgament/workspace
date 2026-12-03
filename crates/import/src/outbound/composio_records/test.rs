use std::sync::Mutex;

use pipedream_mcp::domain::models::PipedreamConnection;
use provider_transport::{ComposioProxyConfig, ProxyUsage, UsageRecorder};
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;

#[derive(Default)]
struct Counted(Mutex<Vec<ProxyUsage>>);

impl UsageRecorder for Counted {
    fn record(&self, usage: ProxyUsage) {
        self.0.lock().unwrap().push(usage);
    }
}

/// The person's stored connections.
struct Store(Vec<PipedreamConnection>);

impl ConnectionStore for Store {
    type Err = String;

    async fn save(&self, _: &PipedreamConnection) -> Result<(), String> {
        unimplemented!()
    }

    async fn load(
        &self,
        user: &MacroUserIdStr<'static>,
        app_slug: &str,
    ) -> Result<Option<PipedreamConnection>, String> {
        Ok(self
            .0
            .iter()
            .find(|connection| connection.user_id == *user && connection.app_slug == app_slug)
            .cloned())
    }

    async fn delete(&self, _: &MacroUserIdStr<'static>, _: &str) -> Result<(), String> {
        unimplemented!()
    }

    async fn list(&self, _: &MacroUserIdStr<'static>) -> Result<Vec<PipedreamConnection>, String> {
        unimplemented!()
    }
}

fn user() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from("macro|owner@example.com".to_owned()).unwrap()
}

fn records(server: &MockServer, usage: Arc<Counted>, enabled: bool) -> ComposioRecords<Store> {
    let proxy = ComposioProxy::new(ComposioProxyConfig {
        api_key: "test-key".into(),
        api_url: server.uri(),
    })
    .unwrap()
    .with_usage(usage);
    ComposioRecords::new(
        Arc::new(Store(vec![PipedreamConnection {
            user_id: user(),
            app_slug: "someapp".into(),
            server_name: "Some App".into(),
            account_id: "ca_1".into(),
            enabled,
            provider: Default::default(),
        }])),
        proxy,
    )
}

/// A read runs the tool for the person's account, counts the call as an
/// import, and tells a rate limit from another failure without keeping the
/// tool's message.
#[tokio::test]
async fn reads_through_the_persons_account_and_classifies_failures() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/tools/execute/SOMEAPP_LIST_THINGS"))
        .and(body_partial_json(serde_json::json!({
            "connected_account_id": "ca_1",
            "user_id": composio_user_id(user().as_ref()),
            "arguments": { "limit": 20 },
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": { "things": [{ "id": "1" }] }, "successful": true,
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/tools/execute/SOMEAPP_LIST_BUSY"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": {}, "successful": false, "error": "HTTP 429: rate limit exceeded",
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/tools/execute/SOMEAPP_LIST_SECRET"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": {}, "successful": false, "error": "token sk-secret is wrong",
        })))
        .mount(&server)
        .await;
    let usage = Arc::new(Counted::default());
    let reader = records(&server, usage.clone(), true);
    let args = serde_json::json!({ "limit": 20 });

    let read = reader
        .read(&user(), "someapp", "SOMEAPP_LIST_THINGS", args.clone())
        .await
        .unwrap();
    let busy = reader
        .read(&user(), "someapp", "SOMEAPP_LIST_BUSY", args.clone())
        .await;
    let failed = reader
        .read(&user(), "someapp", "SOMEAPP_LIST_SECRET", args.clone())
        .await;
    let unconnected = reader.read(&user(), "otherapp", "OTHER_LIST", args).await;

    assert_eq!(read["things"][0]["id"], "1");
    assert!(matches!(busy, Err(AppReadError::RateLimited { .. })));
    let failed = failed.unwrap_err();
    assert!(matches!(failed, AppReadError::Failed(_)));
    assert!(!failed.to_string().contains("sk-secret"));
    assert!(matches!(unconnected, Err(AppReadError::NotConnected(_))));
    let counted = usage.0.lock().unwrap();
    assert_eq!(counted.len(), 3, "a call that never left is not counted");
    assert!(
        counted
            .iter()
            .all(|usage| usage.purpose == ProxyPurpose::Import && usage.toolkit == "someapp")
    );
}

/// A turned-off connection is not read.
#[tokio::test]
async fn a_disabled_connection_is_not_connected() {
    let server = MockServer::start().await;
    let reader = records(&server, Arc::new(Counted::default()), false);
    let read = reader
        .read(
            &user(),
            "someapp",
            "SOMEAPP_LIST_THINGS",
            serde_json::json!({}),
        )
        .await;
    assert!(matches!(read, Err(AppReadError::NotConnected(_))));
}

/// A connection stored under Macro's slug for an app (Airtable's
/// `airtable_oauth`) is read through Composio's toolkit for it (`airtable`).
#[tokio::test]
async fn an_app_name_reads_through_its_composio_toolkit() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/tools/execute/AIRTABLE_LIST_BASES"))
        .and(body_partial_json(serde_json::json!({
            "connected_account_id": "ca_air",
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": { "bases": [] }, "successful": true,
        })))
        .expect(1)
        .mount(&server)
        .await;
    let usage = Arc::new(Counted::default());
    let proxy = ComposioProxy::new(ComposioProxyConfig {
        api_key: "test-key".into(),
        api_url: server.uri(),
    })
    .unwrap()
    .with_usage(usage.clone());
    let reader = ComposioRecords::new(
        Arc::new(Store(vec![PipedreamConnection {
            user_id: user(),
            app_slug: "airtable_oauth".into(),
            server_name: "Airtable".into(),
            account_id: "ca_air".into(),
            enabled: true,
            provider: Default::default(),
        }])),
        proxy,
    );

    reader
        .read(
            &user(),
            "airtable_oauth",
            "AIRTABLE_LIST_BASES",
            serde_json::json!({}),
        )
        .await
        .unwrap();
    let counted = usage.0.lock().unwrap();
    assert_eq!(counted.len(), 1);
    assert_eq!(counted[0].toolkit, "airtable");
}
