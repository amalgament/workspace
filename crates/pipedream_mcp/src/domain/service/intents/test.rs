use std::collections::HashMap;
use std::sync::Mutex;

use macro_user_id::cowlike::CowLike;

use super::*;
use crate::domain::models::{ConnectStart, ConnectToken, PipedreamAccount};
use crate::domain::ports::StartConnectionError;

const OWNER: &str = "macro|owner@example.com";
const OTHER: &str = "macro|other@example.com";

fn user(id: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str(id).unwrap().into_owned()
}

/// Connections, intents and purposes in memory, with the rules the
/// Postgres adapter keeps (one person's, once, unexpired, confirmed).
#[derive(Default)]
struct Fake {
    connections: Mutex<HashMap<(String, String), PipedreamConnection>>,
    intents: Mutex<Vec<ConnectionIntent>>,
    purposes: Mutex<HashMap<(String, String), ConnectionPurpose>>,
    deleted_accounts: Mutex<Vec<String>>,
}

impl Fake {
    fn connected(&self, who: &str, app: &str) {
        self.connections.lock().unwrap().insert(
            (who.into(), app.into()),
            PipedreamConnection {
                user_id: user(who),
                app_slug: app.into(),
                server_name: "HubSpot".into(),
                account_id: format!("ca_{app}"),
                enabled: true,
                provider: crate::domain::models::ConnectionProvider::Pipedream,
            },
        );
    }
}

impl ConnectionStore for Fake {
    type Err = anyhow::Error;
    async fn save(&self, record: &PipedreamConnection) -> anyhow::Result<()> {
        self.connections.lock().unwrap().insert(
            (record.user_id.to_string(), record.app_slug.clone()),
            record.clone(),
        );
        Ok(())
    }
    async fn load(
        &self,
        user_id: &MacroUserIdStr<'static>,
        app_slug: &str,
    ) -> anyhow::Result<Option<PipedreamConnection>> {
        Ok(self
            .connections
            .lock()
            .unwrap()
            .get(&(user_id.to_string(), app_slug.to_owned()))
            .cloned())
    }
    async fn delete(
        &self,
        user_id: &MacroUserIdStr<'static>,
        app_slug: &str,
    ) -> anyhow::Result<()> {
        self.connections
            .lock()
            .unwrap()
            .remove(&(user_id.to_string(), app_slug.to_owned()));
        Ok(())
    }
    async fn list(
        &self,
        user_id: &MacroUserIdStr<'static>,
    ) -> anyhow::Result<Vec<PipedreamConnection>> {
        Ok(self
            .connections
            .lock()
            .unwrap()
            .values()
            .filter(|c| &c.user_id == user_id)
            .cloned()
            .collect())
    }
}

impl ConnectionIntents for Fake {
    async fn create(
        &self,
        intent: &ConnectionIntent,
        max_per_hour: i64,
    ) -> Result<(), IntentError> {
        let mut intents = self.intents.lock().unwrap();
        let recent = intents
            .iter()
            .filter(|i| i.user_id == intent.user_id)
            .count() as i64;
        if recent >= max_per_hour {
            return Err(IntentError::RateLimited);
        }
        intents.push(intent.clone());
        Ok(())
    }
    async fn intent(
        &self,
        id: Uuid,
        user: &MacroUserIdStr<'static>,
    ) -> anyhow::Result<Option<ConnectionIntent>> {
        Ok(self
            .intents
            .lock()
            .unwrap()
            .iter()
            .find(|i| i.id == id && &i.user_id == user)
            .cloned())
    }
    async fn confirm(
        &self,
        id: Uuid,
        user: &MacroUserIdStr<'static>,
        purpose: ConnectionPurpose,
        now: DateTime<Utc>,
    ) -> anyhow::Result<Option<ConnectionIntent>> {
        let mut intents = self.intents.lock().unwrap();
        Ok(intents
            .iter_mut()
            .find(|i| {
                i.id == id && &i.user_id == user && i.kind == IntentKind::Connect && i.is_open(now)
            })
            .map(|i| {
                i.purpose = Some(purpose);
                i.confirmed_at = Some(now);
                i.clone()
            }))
    }
    async fn consume(
        &self,
        id: Uuid,
        user: &MacroUserIdStr<'static>,
        kind: IntentKind,
        app_slug: &str,
        now: DateTime<Utc>,
    ) -> anyhow::Result<Option<ConnectionIntent>> {
        let mut intents = self.intents.lock().unwrap();
        Ok(intents
            .iter_mut()
            .find(|i| {
                i.id == id
                    && &i.user_id == user
                    && i.kind == kind
                    && i.app_slug == app_slug
                    && i.is_open(now)
                    && (kind == IntentKind::Disconnect || i.confirmed_at.is_some())
            })
            .map(|i| {
                i.used_at = Some(now);
                i.clone()
            }))
    }
    async fn purposes(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> anyhow::Result<HashMap<String, ConnectionPurpose>> {
        Ok(self
            .purposes
            .lock()
            .unwrap()
            .iter()
            .filter(|((who, _), _)| who == user.as_ref())
            .map(|((_, app), purpose)| (app.clone(), *purpose))
            .collect())
    }
    async fn set_purpose(
        &self,
        user: &MacroUserIdStr<'static>,
        app_slug: &str,
        purpose: ConnectionPurpose,
    ) -> anyhow::Result<()> {
        self.purposes
            .lock()
            .unwrap()
            .insert((user.to_string(), app_slug.to_owned()), purpose);
        Ok(())
    }

    async fn one_time_connections(
        &self,
        _: u32,
    ) -> anyhow::Result<Vec<crate::domain::models::OneTimeConnection>> {
        unreachable!("intents never list one-time connections")
    }

    async fn delete_one_time(
        &self,
        _: &crate::domain::models::OneTimeConnection,
    ) -> anyhow::Result<bool> {
        unreachable!("intents never delete one-time connections")
    }

    async fn disconnected_after_import(
        &self,
        _: &MacroUserIdStr<'static>,
    ) -> anyhow::Result<Vec<crate::domain::models::DisconnectedAfterImport>> {
        Ok(Vec::new())
    }

    async fn pending_provider_deletes(
        &self,
        _: u32,
    ) -> anyhow::Result<Vec<crate::domain::models::PendingProviderDelete>> {
        unreachable!("intents never delete provider accounts")
    }

    async fn record_provider_delete(
        &self,
        _: &crate::domain::models::PendingProviderDelete,
        _: bool,
    ) -> anyhow::Result<u16> {
        unreachable!("intents never delete provider accounts")
    }

    async fn mark_provider_delete_alerted(
        &self,
        _: &crate::domain::models::PendingProviderDelete,
    ) -> anyhow::Result<bool> {
        unreachable!("intents never delete provider accounts")
    }
}

impl PipedreamConnect for Fake {
    fn external_user_id(&self, user: &MacroUserIdStr<'static>) -> String {
        user.to_string()
    }
    async fn start_connection(
        &self,
        _: &str,
        _: Option<&str>,
    ) -> Result<ConnectStart, StartConnectionError> {
        Ok(ConnectStart::HostedUi(ConnectToken {
            token: "t".into(),
            expires_at: "2099-01-01T00:00:00Z".into(),
            connect_link_url: "https://example.invalid".into(),
        }))
    }
    async fn get_account(&self, _: &str) -> anyhow::Result<Option<PipedreamAccount>> {
        Ok(None)
    }
    async fn list_accounts(&self, _: &str, _: &str) -> anyhow::Result<Vec<PipedreamAccount>> {
        Ok(vec![])
    }
    async fn delete_account(&self, account_id: &str) -> anyhow::Result<()> {
        self.deleted_accounts
            .lock()
            .unwrap()
            .push(account_id.to_owned());
        Ok(())
    }
}

/// No Macro Connect: nobody is on it and it holds no connection.
impl MacroConnect for Fake {
    async fn connect_only(&self, _: &MacroUserIdStr<'static>) -> bool {
        false
    }
    async fn app_for_slug(
        &self,
        _: &str,
    ) -> anyhow::Result<Option<crate::domain::models::ConnectApp>> {
        Ok(None)
    }
    async fn create_connect_session(
        &self,
        _: &MacroUserIdStr<'static>,
        _: &crate::domain::models::ConnectApp,
    ) -> anyhow::Result<String> {
        unreachable!("intents never start a Macro Connect session")
    }
    async fn is_connected(&self, _: &MacroUserIdStr<'static>, _: &str) -> anyhow::Result<bool> {
        Ok(false)
    }
    async fn delete_connection(&self, _: &MacroUserIdStr<'static>, _: &str) -> anyhow::Result<()> {
        unreachable!("these connections are not on Macro Connect")
    }
}

#[tokio::test]
async fn starting_a_connection_records_an_intent_and_connects_nothing() {
    let fake = Fake::default();
    let now = Utc::now();
    let intent = start_connection(
        &fake,
        &user(OWNER),
        " HubSpot ",
        ConnectionPurpose::OneTimeImport,
        now,
    )
    .await
    .unwrap();
    assert_eq!(intent.app_slug, "hubspot");
    assert_eq!(intent.kind, IntentKind::Connect);
    assert_eq!(
        intent.expires_at,
        now + Duration::minutes(CONNECT_LINK_MINUTES)
    );
    assert!(fake.connections.lock().unwrap().is_empty());
    // An app name that cannot be a slug is refused before anything is kept.
    for bad in ["", "hub spot", "../hubspot", "a/b"] {
        assert!(matches!(
            start_connection(&fake, &user(OWNER), bad, ConnectionPurpose::Keep, now).await,
            Err(ConnectionToolError::BadApp(_))
        ));
    }
}

#[tokio::test]
async fn disconnecting_takes_a_second_call_with_the_code() {
    let fake = Fake::default();
    fake.connected(OWNER, "hubspot");
    let now = Utc::now();
    let owner = user(OWNER);

    let Disconnect::Confirm { code, .. } =
        disconnect_with_code(&fake, &fake, &fake, &owner, "hubspot", None, now)
            .await
            .unwrap()
    else {
        panic!("the first call must only ask for confirmation");
    };
    assert!(fake.load(&owner, "hubspot").await.unwrap().is_some());

    // A made-up code, or another person's call with this one, does nothing.
    assert!(matches!(
        disconnect_with_code(
            &fake,
            &fake,
            &fake,
            &owner,
            "hubspot",
            Some(Uuid::now_v7()),
            now
        )
        .await,
        Err(ConnectionToolError::BadCode)
    ));
    fake.connected(OTHER, "hubspot");
    assert!(matches!(
        disconnect_with_code(
            &fake,
            &fake,
            &fake,
            &user(OTHER),
            "hubspot",
            Some(code),
            now
        )
        .await,
        Err(ConnectionToolError::BadCode)
    ));

    let done = disconnect_with_code(&fake, &fake, &fake, &owner, "hubspot", Some(code), now)
        .await
        .unwrap();
    assert!(matches!(done, Disconnect::Done(ref c) if c.app_slug == "hubspot"));
    assert!(fake.load(&owner, "hubspot").await.unwrap().is_none());
    assert_eq!(*fake.deleted_accounts.lock().unwrap(), ["ca_hubspot"]);
    // The other person's connection is untouched, and the code works once.
    assert!(fake.load(&user(OTHER), "hubspot").await.unwrap().is_some());
    fake.connected(OWNER, "hubspot");
    assert!(matches!(
        disconnect_with_code(&fake, &fake, &fake, &owner, "hubspot", Some(code), now).await,
        Err(ConnectionToolError::BadCode)
    ));
}

#[tokio::test]
async fn an_app_that_is_not_connected_cannot_be_disconnected() {
    let fake = Fake::default();
    assert!(matches!(
        disconnect_with_code(
            &fake,
            &fake,
            &fake,
            &user(OWNER),
            "hubspot",
            None,
            Utc::now()
        )
        .await,
        Err(ConnectionToolError::NotConnected(_))
    ));
}

#[tokio::test]
async fn only_the_purpose_the_person_confirmed_is_recorded() {
    let fake = Fake::default();
    let now = Utc::now();
    let owner = user(OWNER);
    let intent = start_connection(&fake, &owner, "hubspot", ConnectionPurpose::Keep, now)
        .await
        .unwrap();
    // Unconfirmed: the connection keeps the default.
    assert_eq!(
        apply_confirmed_purpose(&fake, &owner, "hubspot", intent.id, now)
            .await
            .unwrap(),
        None
    );
    // The agent asked for keep; the person chose one-time import on the page.
    fake.confirm(intent.id, &owner, ConnectionPurpose::OneTimeImport, now)
        .await
        .unwrap();
    // Not for another app or another person.
    assert_eq!(
        apply_confirmed_purpose(&fake, &owner, "notion", intent.id, now)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        apply_confirmed_purpose(&fake, &user(OTHER), "hubspot", intent.id, now)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        apply_confirmed_purpose(&fake, &owner, "hubspot", intent.id, now)
            .await
            .unwrap(),
        Some(ConnectionPurpose::OneTimeImport)
    );
    assert_eq!(
        fake.purposes(&owner).await.unwrap().get("hubspot"),
        Some(&ConnectionPurpose::OneTimeImport)
    );
}

/// A provider that can connect only the apps it names, and cannot answer
/// for `flaky`.
struct Connectable(&'static [&'static str]);

impl PipedreamConnect for Connectable {
    fn external_user_id(&self, user: &MacroUserIdStr<'static>) -> String {
        user.to_string()
    }
    async fn start_connection(
        &self,
        _: &str,
        _: Option<&str>,
    ) -> Result<ConnectStart, StartConnectionError> {
        unreachable!("the check never starts a connection")
    }
    async fn get_account(&self, _: &str) -> anyhow::Result<Option<PipedreamAccount>> {
        unreachable!()
    }
    async fn list_accounts(&self, _: &str, _: &str) -> anyhow::Result<Vec<PipedreamAccount>> {
        unreachable!()
    }
    async fn delete_account(&self, _: &str) -> anyhow::Result<()> {
        unreachable!()
    }
    async fn can_connect(&self, app_slug: &str) -> anyhow::Result<bool> {
        if app_slug == "flaky" {
            anyhow::bail!("provider unavailable");
        }
        Ok(self.0.contains(&app_slug))
    }
}

/// StartConnection refuses an app the provider cannot connect, in plain
/// words and before any link exists; Zapier's words say where it can be
/// added instead. A check that cannot answer lets the link through.
#[tokio::test]
async fn an_app_that_cannot_be_connected_is_refused_up_front() {
    let provider = Connectable(&["hubspot"]);
    ensure_connectable(&provider, " HubSpot ")
        .await
        .expect("hubspot connects");
    ensure_connectable(&provider, "flaky")
        .await
        .expect("an unanswered check does not block");

    let zapier = ensure_connectable(&provider, "Zapier")
        .await
        .expect_err("zapier refused");
    assert!(matches!(&zapier, ConnectionToolError::NotConnectable(slug) if slug == "zapier"));
    let text = zapier.to_string();
    assert!(text.starts_with("Zapier can't be connected this way"), "{text}");
    assert!(text.contains("no link was made"), "{text}");
    // It points the AI to the tool that adds Zapier's server, not to
    // Settings, and names no address for the person to paste.
    assert!(text.contains("call ConnectMcpServer with url zapier"), "{text}");
    assert!(!text.contains("Settings"), "{text}");
    assert!(!text.contains("https://"), "{text}");
    assert!(!text.contains('\u{2014}'), "no em dashes: {text}");

    let shopify = ensure_connectable(&provider, "shopify")
        .await
        .expect_err("shopify refused")
        .to_string();
    assert!(shopify.starts_with("Shopify can't be connected this way yet"), "{shopify}");
    assert!(shopify.contains("nothing was connected"), "{shopify}");

    assert!(matches!(
        ensure_connectable(&provider, "not an app!").await,
        Err(ConnectionToolError::BadApp(_))
    ));
}
