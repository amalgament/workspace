use std::sync::Mutex;

use pipedream_mcp::domain::models::{ConnectionProvider, PipedreamConnection};
use pipedream_mcp::domain::ports::ProxyResponse;
use serde_json::{Value, json};

use super::*;

fn owner() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from("macro|owner@example.com".to_owned()).unwrap()
}

/// One stored connection per toolkit.
#[derive(Default)]
struct Store(Mutex<Vec<PipedreamConnection>>);

impl Store {
    fn with(account: &str, enabled: bool) -> Self {
        Self(Mutex::new(vec![PipedreamConnection {
            user_id: owner(),
            app_slug: "twitter".to_owned(),
            server_name: "X".to_owned(),
            account_id: account.to_owned(),
            enabled,
            provider: ConnectionProvider::Pipedream,
        }]))
    }
}

impl ConnectionStore for Store {
    type Err = String;

    async fn save(&self, record: &PipedreamConnection) -> Result<(), String> {
        self.0.lock().unwrap().push(record.clone());
        Ok(())
    }

    async fn load(
        &self,
        user_id: &MacroUserIdStr<'static>,
        app_slug: &str,
    ) -> Result<Option<PipedreamConnection>, String> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .iter()
            .find(|record| record.user_id == *user_id && record.app_slug == app_slug)
            .cloned())
    }

    async fn delete(
        &self,
        _user_id: &MacroUserIdStr<'static>,
        _app_slug: &str,
    ) -> Result<(), String> {
        Ok(())
    }

    async fn list(
        &self,
        user_id: &MacroUserIdStr<'static>,
    ) -> Result<Vec<PipedreamConnection>, String> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|record| record.user_id == *user_id)
            .cloned()
            .collect())
    }
}

/// Answers every tool call with `answer`, recording the accounts it ran as.
struct Proxy {
    answer: fn() -> anyhow::Result<AppToolAnswer>,
    ran_as: Mutex<Vec<String>>,
}

impl Proxy {
    fn new(answer: fn() -> anyhow::Result<AppToolAnswer>) -> Self {
        Self {
            answer,
            ran_as: Mutex::new(Vec::new()),
        }
    }
}

impl ConnectedAppProxy for Proxy {
    async fn proxy(
        &self,
        _connection: &PipedreamConnection,
        _method: http::Method,
        _url: &str,
        _headers: &http::HeaderMap,
        _body: Option<&Value>,
        _purpose: Option<ProxyPurpose>,
    ) -> anyhow::Result<ProxyResponse> {
        anyhow::bail!("not used")
    }

    async fn execute_tool(
        &self,
        connection: &PipedreamConnection,
        _tool: &str,
        _arguments: &Value,
        _purpose: ProxyPurpose,
    ) -> anyhow::Result<AppToolAnswer> {
        self.ran_as
            .lock()
            .unwrap()
            .push(connection.account_id.clone());
        (self.answer)()
    }
}

fn actions(
    store: Store,
    answer: fn() -> anyhow::Result<AppToolAnswer>,
) -> (ComposioSocialActions<Store, Proxy>, Arc<Proxy>) {
    let proxy = Arc::new(Proxy::new(answer));
    (
        ComposioSocialActions::new(Arc::new(store), proxy.clone(), None),
        proxy,
    )
}

async fn post_as(
    actions: &ComposioSocialActions<Store, Proxy>,
    connection_id: &str,
) -> ActionAnswer {
    let arguments = json!({ "text": "hi", "image_url": "https://bucket.example/a.png?sig=secret" });
    actions
        .execute(AppCall {
            user: &owner(),
            toolkit: "twitter",
            connection_id,
            action: "TWITTER_CREATION_OF_A_POST",
            arguments: &arguments,
            metered: true,
        })
        .await
        .unwrap()
}

fn posted() -> anyhow::Result<AppToolAnswer> {
    Ok(AppToolAnswer {
        successful: true,
        data: json!({ "id": "1" }),
        error: None,
    })
}

#[tokio::test]
async fn it_posts_only_through_the_approved_account_while_it_is_on() {
    let (same, proxy) = actions(Store::with("ca-1", true), posted);
    assert_eq!(
        same.account(&owner(), "twitter").await.unwrap().as_deref(),
        Some("ca-1")
    );
    assert!(matches!(
        post_as(&same, "ca-1").await,
        ActionAnswer::Done(_)
    ));
    assert_eq!(*proxy.ran_as.lock().unwrap(), vec!["ca-1".to_owned()]);

    let (replaced, proxy) = actions(Store::with("ca-2", true), posted);
    assert_eq!(
        post_as(&replaced, "ca-1").await,
        ActionAnswer::AccountChanged
    );
    assert!(proxy.ran_as.lock().unwrap().is_empty());

    let (off, proxy) = actions(Store::with("ca-1", false), posted);
    assert_eq!(off.account(&owner(), "twitter").await.unwrap(), None);
    assert_eq!(post_as(&off, "ca-1").await, ActionAnswer::AccountChanged);
    assert!(proxy.ran_as.lock().unwrap().is_empty());

    let (gone, _) = actions(Store::default(), posted);
    assert_eq!(post_as(&gone, "ca-1").await, ActionAnswer::AccountChanged);
}

#[tokio::test]
async fn a_refusal_keeps_only_our_message_and_a_lost_answer_is_unknown() {
    let (refused, _) = actions(Store::with("ca-1", true), || {
        Ok(AppToolAnswer {
            successful: false,
            data: Value::Null,
            error: Some("400: bad media https://bucket.example/a.png?sig=secret".to_owned()),
        })
    });
    let ActionAnswer::Refused(error) = post_as(&refused, "ca-1").await else {
        panic!("a refusal");
    };
    assert_eq!(
        error.category,
        crate::domain::models::ErrorCategory::Refused
    );
    assert_eq!(error.message, REFUSED);
    assert!(!error.message.contains("https://"));

    let (lost, _) = actions(Store::with("ca-1", true), || anyhow::bail!("timed out"));
    assert_eq!(post_as(&lost, "ca-1").await, ActionAnswer::Unknown);
}
