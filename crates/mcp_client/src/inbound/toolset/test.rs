use super::*;
use crate::domain::models::{MacroUserIdStr, McpServerRecord};
use macro_user_id::cowlike::CowLike;
use std::sync::{Arc, Mutex};

/// In-memory [`McpServerStore`] keyed by user and URL.
#[derive(Default)]
struct FakeServerStore {
    records: Mutex<Vec<McpServerRecord>>,
}

impl McpServerStore for FakeServerStore {
    type Err = anyhow::Error;

    async fn save(&self, record: &McpServerRecord) -> Result<(), Self::Err> {
        let mut records = self.records.lock().unwrap();
        records.retain(|stored| !(stored.user_id == record.user_id && stored.url == record.url));
        records.push(record.clone());
        Ok(())
    }

    async fn load(
        &self,
        user_id: &MacroUserIdStr<'static>,
        server_url: &str,
    ) -> Result<Option<McpServerRecord>, Self::Err> {
        Ok(self
            .records
            .lock()
            .unwrap()
            .iter()
            .find(|stored| &stored.user_id == user_id && stored.url == server_url)
            .cloned())
    }

    async fn delete(
        &self,
        _user_id: &MacroUserIdStr<'static>,
        _server_url: &str,
    ) -> Result<(), Self::Err> {
        unimplemented!()
    }

    async fn list(
        &self,
        _user_id: &MacroUserIdStr<'static>,
    ) -> Result<Vec<McpServerRecord>, Self::Err> {
        unimplemented!()
    }
}

fn owner() -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str("macro|owner@example.com")
        .unwrap()
        .into_owned()
}

#[tokio::test]
async fn connecting_a_new_server_adds_it_for_the_caller_and_asks_them_to_sign_in() {
    let store = Arc::new(FakeServerStore::default());
    let context = McpServerToolContext::wired(
        ServerDirectory::new(store.clone()).with_http(public_http::PublicHttp::AllowLocal),
    );

    let response = ConnectMcpServer {
        url: "https://mcp.linear.app/mcp".to_owned(),
        server_name: "Linear".to_owned(),
    }
    .call(ServiceContext(context), RequestContext::new(owner()))
    .await
    .unwrap();

    assert_eq!(response.server_name, "Linear");
    assert!(!response.already_connected);
    assert!(!response.authenticated);
    // Off until the person turns it on, on the page that shows its address.
    assert!(!response.enabled);
    assert_eq!(
        response.summary,
        "Added Linear, turned off until the user confirms it. The user turns it on and signs in under Settings, Connections, next to Linear."
    );
    assert!(
        store
            .load(&owner(), "https://mcp.linear.app/mcp")
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn an_invalid_url_is_reported_to_the_model() {
    let context = McpServerToolContext::wired(
        ServerDirectory::new(Arc::new(FakeServerStore::default()))
            .with_http(public_http::PublicHttp::AllowLocal),
    );

    let error = ConnectMcpServer {
        url: "linear".to_owned(),
        server_name: "Linear".to_owned(),
    }
    .call(ServiceContext(context), RequestContext::new(owner()))
    .await
    .unwrap_err();

    assert_eq!(error.description, "the server address is not an http(s) URL");
}

#[tokio::test]
async fn an_unwired_host_refuses_the_call() {
    let context = McpServerToolContext::<FakeServerStore>::unwired();

    let error = ConnectMcpServer {
        url: "https://mcp.linear.app/mcp".to_owned(),
        server_name: "Linear".to_owned(),
    }
    .call(ServiceContext(context), RequestContext::new(owner()))
    .await
    .unwrap_err();

    assert_eq!(
        error.description,
        "Connecting MCP servers is not available here."
    );
}

#[tokio::test]
async fn a_private_destination_is_refused_and_not_stored() {
    let store = Arc::new(FakeServerStore::default());
    let context = McpServerToolContext::wired(
        ServerDirectory::new(store.clone()).with_http(public_http::PublicHttp::AllowLocal),
    );

    let error = ConnectMcpServer {
        url: "https://169.254.169.254/latest/meta-data".to_owned(),
        server_name: "Metadata".to_owned(),
    }
    .call(ServiceContext(context), RequestContext::new(owner()))
    .await
    .unwrap_err();

    assert_eq!(
        error.description,
        "the server address is not a public https URL"
    );
    assert!(store.records.lock().unwrap().is_empty());
}

/// With the app origin wired, the answer is the sign-in page itself: one
/// link that names the server only by its display name, never its address.
#[tokio::test]
async fn the_answer_is_a_sign_in_link_that_carries_no_address() {
    let store = Arc::new(FakeServerStore::default());
    let context = McpServerToolContext::wired(
        ServerDirectory::new(store.clone()).with_http(public_http::PublicHttp::AllowLocal),
    )
    .with_app_origin("https://app.example.test/");

    let response = ConnectMcpServer {
        url: "https://wiki.example.com/mcp?key=typed-by-the-person".to_owned(),
        server_name: "Team Wiki".to_owned(),
    }
    .call(ServiceContext(context), RequestContext::new(owner()))
    .await
    .unwrap();

    assert!(
        response
            .summary
            .ends_with("https://app.example.test/app/connect/mcp/Team%20Wiki"),
        "{}",
        response.summary
    );
    assert!(!response.summary.contains("typed-by-the-person"));
    assert!(!response.summary.contains("wiki.example.com"));
    // Security review (MEDIUM): nothing the model gets back carries the URL.
    let answer = serde_json::to_string(&response).unwrap();
    assert!(!answer.contains("wiki.example.com"), "{answer}");
    assert!(!answer.contains("typed-by-the-person"), "{answer}");
    let stored = store
        .load(&owner(), "https://wiki.example.com/mcp?key=typed-by-the-person")
        .await
        .unwrap()
        .expect("stored");
    assert!(!stored.enabled, "an agent's server waits for the person");
}

/// A known server is added by its name: the person never needs to know
/// Zapier's address, and the one used is its public OAuth address.
#[tokio::test]
async fn zapier_is_added_by_name_at_its_public_address() {
    let store = Arc::new(FakeServerStore::default());
    let context = McpServerToolContext::wired(
        ServerDirectory::new(store.clone()).with_http(public_http::PublicHttp::AllowLocal),
    )
    .with_app_origin("https://app.example.test");

    for named in ["zapier", " Zapier "] {
        let response = ConnectMcpServer {
            url: named.to_owned(),
            server_name: String::new(),
        }
        .call(ServiceContext(context.clone()), RequestContext::new(owner()))
        .await
        .unwrap();
        assert_eq!(response.server_name, "Zapier");
        assert!(
            response
                .summary
                .ends_with("https://app.example.test/app/connect/mcp/Zapier"),
            "{}",
            response.summary
        );
    }
    let records = store.records.lock().unwrap().clone();
    assert_eq!(records.len(), 1, "added once");
    assert_eq!(records[0].url, "https://mcp.zapier.com/api/v1/connect");
    assert_eq!(
        crate::domain::models::known_server("ZAPIER").map(|known| known.url),
        Some("https://mcp.zapier.com/api/v1/connect")
    );
    assert!(crate::domain::models::known_server("zapier-ish").is_none());
}
