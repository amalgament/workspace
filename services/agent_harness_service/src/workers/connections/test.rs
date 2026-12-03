//! The host's connected apps for workers: only the person's own live
//! connection, never another person's, and nothing without a provider.

use std::sync::Mutex;

use pipedream_mcp::domain::models::PipedreamConnection;
use pipedream_mcp::domain::ports::{AppToolAnswer, ProxyResponse};

use super::*;

fn user(name: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from(format!("macro|{name}@test.com")).unwrap()
}

fn connection(name: &str, enabled: bool) -> PipedreamConnection {
    PipedreamConnection {
        user_id: user(name),
        app_slug: "gmail".to_owned(),
        server_name: "Gmail".to_owned(),
        account_id: format!("account-{name}"),
        enabled,
        provider: Default::default(),
    }
}

/// Alice's Gmail is live; Bob's is switched off; Carol has none.
struct Store(Vec<PipedreamConnection>);

impl ConnectionStore for Store {
    type Err = anyhow::Error;

    async fn save(&self, _record: &PipedreamConnection) -> anyhow::Result<()> {
        Ok(())
    }

    async fn load(
        &self,
        user_id: &MacroUserIdStr<'static>,
        app_slug: &str,
    ) -> anyhow::Result<Option<PipedreamConnection>> {
        Ok(self
            .0
            .iter()
            .find(|connection| &connection.user_id == user_id && connection.app_slug == app_slug)
            .cloned())
    }

    async fn delete(
        &self,
        _user_id: &MacroUserIdStr<'static>,
        _app_slug: &str,
    ) -> anyhow::Result<()> {
        Ok(())
    }

    async fn list(
        &self,
        _user_id: &MacroUserIdStr<'static>,
    ) -> anyhow::Result<Vec<PipedreamConnection>> {
        Ok(self.0.clone())
    }
}

/// Records the account each tool ran on.
#[derive(Default)]
struct Provider {
    ran: Mutex<Vec<(String, String, ProxyPurpose)>>,
}

impl ConnectedAppProxy for Provider {
    async fn proxy(
        &self,
        _connection: &PipedreamConnection,
        _method: http::Method,
        _url: &str,
        _headers: &http::HeaderMap,
        _body: Option<&Value>,
        _purpose: Option<ProxyPurpose>,
    ) -> anyhow::Result<ProxyResponse> {
        anyhow::bail!("workers never proxy")
    }

    async fn execute_tool(
        &self,
        connection: &PipedreamConnection,
        tool: &str,
        _arguments: &Value,
        purpose: ProxyPurpose,
    ) -> anyhow::Result<AppToolAnswer> {
        self.ran
            .lock()
            .unwrap()
            .push((connection.account_id.clone(), tool.to_owned(), purpose));
        Ok(AppToolAnswer {
            successful: true,
            data: serde_json::json!({"ok": true}),
            error: None,
        })
    }
}

impl ActionMetadata for Provider {
    async fn read_only(&self, _app_slug: &str, action: &str) -> anyhow::Result<Option<bool>> {
        Ok(action.contains("FETCH").then_some(true))
    }
}

fn host(provider: Option<Arc<Provider>>) -> HostConnections<Store, Provider> {
    HostConnections::new(
        Arc::new(Store(vec![
            connection("alice", true),
            connection("bob", false),
        ])),
        provider,
    )
}

#[tokio::test]
async fn a_call_runs_only_on_the_persons_own_live_connection() {
    let provider = Arc::new(Provider::default());
    let apps = host(Some(provider.clone()));
    let arguments = serde_json::json!({});

    let answer = apps
        .execute(&user("alice"), "gmail", "GMAIL_FETCH_EMAILS", &arguments)
        .await
        .unwrap();
    assert!(answer.successful);
    for name in ["bob", "carol"] {
        assert!(matches!(
            apps.execute(&user(name), "gmail", "GMAIL_FETCH_EMAILS", &arguments)
                .await,
            Err(ConnectionFailure::NotConnected(_))
        ));
    }
    apps.execute(&user("alice"), "gmail", "GMAIL_SEND_EMAIL", &arguments)
        .await
        .unwrap();

    assert_eq!(
        *provider.ran.lock().unwrap(),
        vec![
            (
                "account-alice".to_owned(),
                "GMAIL_FETCH_EMAILS".to_owned(),
                ProxyPurpose::Metadata
            ),
            (
                "account-alice".to_owned(),
                "GMAIL_SEND_EMAIL".to_owned(),
                ProxyPurpose::Send
            ),
        ]
    );
}

#[tokio::test]
async fn a_host_without_a_provider_runs_nothing() {
    let apps = host(None);
    assert!(matches!(
        apps.execute(
            &user("alice"),
            "gmail",
            "GMAIL_FETCH_EMAILS",
            &serde_json::json!({})
        )
        .await,
        Err(ConnectionFailure::Unavailable)
    ));
    assert_eq!(apps.read_only("gmail", "GMAIL_FETCH_EMAILS").await, None);
}

/// A worker's call naming a recipient is checked for do-not-contact even
/// when its action does not look like a send; with no gate installed in
/// this process, it is refused rather than sent unchecked.
#[tokio::test]
async fn a_call_naming_a_recipient_is_checked_whatever_its_name() {
    let apps = host(None);
    assert!(
        apps.check_send(
            &user("alice"),
            "hubspot:HUBSPOT_CREATE_NOTE",
            &serde_json::json!({"email": "lead@example.test"})
        )
        .await
        .is_err()
    );
    assert_eq!(
        apps.check_send(
            &user("alice"),
            "notion:NOTION_CREATE_PAGE",
            &serde_json::json!({"title": "Notes"})
        )
        .await,
        Ok(())
    );
}

/// With no public https address set, the host still starts and every email
/// a worker sends is refused with the reason, before any database work.
#[tokio::test]
async fn without_a_public_address_worker_email_is_refused_with_the_reason() {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://unused@127.0.0.1:1/unused")
        .unwrap();
    let host = host(None).with_unsubscribe_links(
        crm::outbound::dnd::PgDndRepo::new(pool),
        crm::domain::dnd::unsubscribe::public_base(Some("http://agent-harness-service:8080")),
    );
    let refusal = host
        .unsubscribe_link(uuid::Uuid::now_v7(), "lead@example.com")
        .await
        .unwrap_err();
    assert!(refusal.starts_with("Nothing was sent"), "{refusal}");
    assert!(refusal.contains("AGENT_HARNESS_PUBLIC_URL"), "{refusal}");
}
