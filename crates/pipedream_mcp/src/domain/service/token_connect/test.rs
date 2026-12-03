use super::*;
use crate::domain::models::{ConnectStart, ConnectorOverlay, PipedreamAccount};
use crate::domain::ports::StartConnectionError;
use macro_user_id::cowlike::CowLike;
use std::collections::HashMap;
use std::sync::Mutex;

fn user() -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str("macro|owner@example.com")
        .unwrap()
        .into_owned()
}

#[derive(Default)]
struct Store {
    records: Mutex<HashMap<String, PipedreamConnection>>,
    accounts: Mutex<HashMap<String, (String, String)>>,
    /// Saving fails, as a database outage would.
    broken: bool,
}

impl ConnectionStore for Store {
    type Err = anyhow::Error;

    async fn save(&self, record: &PipedreamConnection) -> Result<(), Self::Err> {
        self.records
            .lock()
            .unwrap()
            .insert(record.app_slug.clone(), record.clone());
        Ok(())
    }

    async fn load(
        &self,
        _: &MacroUserIdStr<'static>,
        app_slug: &str,
    ) -> Result<Option<PipedreamConnection>, Self::Err> {
        Ok(self.records.lock().unwrap().get(app_slug).cloned())
    }

    async fn delete(&self, _: &MacroUserIdStr<'static>, _: &str) -> Result<(), Self::Err> {
        unreachable!()
    }

    async fn list(
        &self,
        _: &MacroUserIdStr<'static>,
    ) -> Result<Vec<PipedreamConnection>, Self::Err> {
        unreachable!()
    }
}

impl ConnectorOverlays for Store {
    async fn overlays(&self) -> anyhow::Result<Vec<ConnectorOverlay>> {
        Ok(Vec::new())
    }

    async fn overlay(&self, _: &str) -> anyhow::Result<Option<ConnectorOverlay>> {
        Ok(None)
    }
}

impl ProviderAccounts for Store {
    async fn provider_account(
        &self,
        _: &MacroUserIdStr<'static>,
        app_slug: &str,
        account_id: &str,
    ) -> anyhow::Result<Option<String>> {
        Ok(self
            .accounts
            .lock()
            .unwrap()
            .get(app_slug)
            .filter(|(account, _)| account == account_id)
            .map(|(_, provider_account)| provider_account.clone()))
    }

    async fn save_with_provider_account(
        &self,
        record: &PipedreamConnection,
        provider_account: Option<&str>,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(!self.broken, "the database is down");
        self.records
            .lock()
            .unwrap()
            .insert(record.app_slug.clone(), record.clone());
        let mut accounts = self.accounts.lock().unwrap();
        match provider_account {
            Some(provider_account) => accounts.insert(
                record.app_slug.clone(),
                (record.account_id.clone(), provider_account.to_owned()),
            ),
            None => accounts.remove(&record.app_slug),
        };
        Ok(())
    }
}

/// A provider whose token accounts belong to `owner`.
struct Provider {
    owner: String,
    tokens: Mutex<Vec<String>>,
    deleted: Mutex<Vec<String>>,
}

impl Provider {
    fn for_owner(owner: &str) -> Self {
        Self {
            owner: owner.to_owned(),
            tokens: Mutex::new(Vec::new()),
            deleted: Mutex::new(Vec::new()),
        }
    }
}

impl PipedreamConnect for Provider {
    fn external_user_id(&self, user: &MacroUserIdStr<'static>) -> String {
        user.as_ref().to_owned()
    }

    async fn start_connection(
        &self,
        _: &str,
        _: Option<&str>,
    ) -> Result<ConnectStart, StartConnectionError> {
        unreachable!()
    }

    async fn get_account(&self, account_id: &str) -> anyhow::Result<Option<PipedreamAccount>> {
        Ok(Some(PipedreamAccount {
            id: account_id.to_owned(),
            external_user_id: Some(self.owner.clone()),
            app_slug: "highlevel_mcp".to_owned(),
            app_name: "highlevel_mcp".to_owned(),
            healthy: true,
            created_at: None,
        }))
    }

    async fn list_accounts(&self, _: &str, _: &str) -> anyhow::Result<Vec<PipedreamAccount>> {
        unreachable!()
    }

    async fn delete_account(&self, account_id: &str) -> anyhow::Result<()> {
        self.deleted.lock().unwrap().push(account_id.to_owned());
        Ok(())
    }
}

impl TokenConnect for Provider {
    async fn connect_with_token(
        &self,
        _: &str,
        _: &str,
        token: &ProviderToken,
        _: Option<&str>,
    ) -> Result<String, TokenConnectError> {
        self.tokens.lock().unwrap().push(token.expose().to_owned());
        Ok("ca_token".to_owned())
    }
}

fn request<'a>(token: &'a ProviderToken, location: Option<&'a str>) -> TokenConnection<'a> {
    TokenConnection {
        app_slug: "highlevel_mcp",
        token,
        provider_account: location,
        server_name: Some("GoHighLevel"),
    }
}

#[tokio::test]
async fn a_token_connection_is_recorded_with_its_location() {
    let store = Store::default();
    let provider = Provider::for_owner("macro|owner@example.com");
    let token = ProviderToken::new(" pit-abc ").unwrap();

    let record = connect_with_token(&store, &provider, &user(), request(&token, Some(" loc_1 ")))
        .await
        .unwrap();

    assert_eq!(record.account_id, "ca_token");
    assert_eq!(record.server_name, "GoHighLevel");
    assert_eq!(*provider.tokens.lock().unwrap(), ["pit-abc"]);
    assert_eq!(
        store
            .provider_account(&user(), "highlevel_mcp", "ca_token")
            .await
            .unwrap()
            .as_deref(),
        Some("loc_1")
    );
}

#[tokio::test]
async fn a_malformed_location_is_refused_before_the_token_leaves() {
    let store = Store::default();
    let provider = Provider::for_owner("macro|owner@example.com");
    let token = ProviderToken::new("pit-abc").unwrap();

    let error = connect_with_token(
        &store,
        &provider,
        &user(),
        request(&token, Some("loc/../1")),
    )
    .await
    .unwrap_err();

    assert!(matches!(
        error,
        TokenConnectionError::InvalidProviderAccount
    ));
    assert!(provider.tokens.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_account_that_cannot_be_recorded_is_deleted() {
    let store = Store::default();
    let provider = Provider::for_owner("macro|someone-else@example.com");
    let token = ProviderToken::new("pit-abc").unwrap();

    let error = connect_with_token(&store, &provider, &user(), request(&token, None))
        .await
        .unwrap_err();

    assert!(matches!(
        error,
        TokenConnectionError::Complete(PipedreamConnectError::NotFound)
    ));
    assert_eq!(*provider.deleted.lock().unwrap(), ["ca_token"]);
    assert!(store.records.lock().unwrap().is_empty());
}

#[tokio::test]
async fn reconnecting_deletes_the_account_it_replaces() {
    let store = Store::default();
    store.records.lock().unwrap().insert(
        "highlevel_mcp".to_owned(),
        PipedreamConnection {
            user_id: user(),
            app_slug: "highlevel_mcp".to_owned(),
            server_name: "GoHighLevel".to_owned(),
            account_id: "ca_old".to_owned(),
            enabled: true,
            provider: crate::domain::models::ConnectionProvider::Pipedream,
        },
    );
    let provider = Provider::for_owner("macro|owner@example.com");
    let token = ProviderToken::new("pit-new").unwrap();

    let record = connect_with_token(&store, &provider, &user(), request(&token, Some("loc_2")))
        .await
        .unwrap();

    assert_eq!(record.account_id, "ca_token");
    assert_eq!(*provider.deleted.lock().unwrap(), ["ca_old"]);
}

#[tokio::test]
async fn a_failed_save_deletes_the_new_account_and_keeps_the_old_one() {
    let store = Store {
        broken: true,
        ..Store::default()
    };
    let provider = Provider::for_owner("macro|owner@example.com");
    let token = ProviderToken::new("pit-new").unwrap();

    let error = connect_with_token(&store, &provider, &user(), request(&token, Some("loc_2")))
        .await
        .unwrap_err();

    assert!(
        matches!(error, TokenConnectionError::Internal(_)),
        "{error:?}"
    );
    assert_eq!(*provider.deleted.lock().unwrap(), ["ca_token"]);
    assert!(store.accounts.lock().unwrap().is_empty());
}
