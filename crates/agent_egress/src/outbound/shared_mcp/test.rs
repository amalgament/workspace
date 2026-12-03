//! The adapter between the proxy and the share gate: which share a key
//! names, what the gate is told, and where the owner's token goes.

use super::*;
use crate::domain::model::{AgentSessionId, UpstreamCredential};
use macro_user_id::user_id::MacroUserIdStr;
use mcp_client::domain::models::{
    McpServerRecord, ServerShareUse, ShareMode, SharedServerKey, StoredCredentials,
};
use rmcp::transport::auth::OAuthTokenResponse;
use std::sync::Mutex;

const OWNER_TOKEN: &str = "mcs-owner-token-9be2";
const URL: &str = "https://notes.example.com/mcp";

fn user(email: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from_email(email).expect("a valid user id")
}

fn owner() -> MacroUserIdStr<'static> {
    user("owner@macro.com")
}

fn grantee() -> MacroUserIdStr<'static> {
    user("grantee@macro.com")
}

fn record(credentials: Option<StoredCredentials>) -> McpServerRecord {
    McpServerRecord {
        user_id: owner(),
        url: URL.to_owned(),
        server_name: "Notes".to_owned(),
        credentials,
        enabled: true,
    }
}

fn signed_in() -> Option<StoredCredentials> {
    let token: OAuthTokenResponse = serde_json::from_value(serde_json::json!({
        "access_token": OWNER_TOKEN,
        "token_type": "bearer",
    }))
    .expect("a token response");
    Some(StoredCredentials::new(
        "client-id".to_owned(),
        Some(token),
        Vec::new(),
        None,
    ))
}

/// A sign-in that started and never finished: no token to stamp.
fn lapsed() -> Option<StoredCredentials> {
    Some(StoredCredentials::new(
        "client-id".to_owned(),
        None,
        Vec::new(),
        None,
    ))
}

/// A store nothing here writes: no token is near expiry.
struct NoWrites;

impl McpServerStore for NoWrites {
    type Err = std::convert::Infallible;

    async fn save(&self, _record: &McpServerRecord) -> Result<(), Self::Err> {
        unreachable!("nothing here refreshes a token")
    }

    async fn load(
        &self,
        _user_id: &MacroUserIdStr<'static>,
        _server_url: &str,
    ) -> Result<Option<McpServerRecord>, Self::Err> {
        unreachable!()
    }

    async fn delete(
        &self,
        _user_id: &MacroUserIdStr<'static>,
        _server_url: &str,
    ) -> Result<(), Self::Err> {
        unreachable!()
    }

    async fn list(
        &self,
        _user_id: &MacroUserIdStr<'static>,
    ) -> Result<Vec<McpServerRecord>, Self::Err> {
        unreachable!()
    }
}

/// The share gate: one server shared with the grantee, and a record of
/// what it was asked. It refuses an unattended call, as the real one does.
struct Gate {
    shared: SharedServer,
    /// (principal, tool, read_only, attended) of each decision asked for.
    asked: Mutex<Vec<(String, String, bool, bool)>>,
    recorded: Mutex<Vec<ServerShareUse>>,
    finished: Mutex<Vec<UseOutcome>>,
}

impl Gate {
    fn sharing(credentials: Option<StoredCredentials>, hidden: bool) -> Arc<Self> {
        Arc::new(Self {
            shared: SharedServer {
                share_id: SHARE_ID,
                server: record(credentials),
                mode: ShareMode::ReadWrite,
                hidden,
            },
            asked: Mutex::default(),
            recorded: Mutex::default(),
            finished: Mutex::default(),
        })
    }
}

#[async_trait::async_trait]
impl ServerShareGate for Gate {
    async fn shared_with(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> anyhow::Result<Vec<SharedServer>> {
        Ok(if *user == grantee() {
            vec![self.shared.clone()]
        } else {
            Vec::new()
        })
    }

    async fn authorize(&self, request: ServerUse<'_>) -> Result<UseGrant, UseRefusal> {
        assert_eq!(request.owner, &owner());
        assert_eq!(request.server_url, URL);
        self.asked.lock().expect("lock").push((
            request.principal.to_string(),
            request.tool.to_owned(),
            request.read_only,
            request.attended,
        ));
        if !request.attended {
            return Err(UseRefusal::Unattended);
        }
        Ok(UseGrant::Shared {
            shared: self.shared.clone(),
            use_id: uuid::Uuid::now_v7(),
        })
    }

    async fn finish(&self, _id: uuid::Uuid, outcome: UseOutcome) {
        self.finished.lock().expect("lock").push(outcome);
    }

    async fn record(&self, record: ServerShareUse) {
        self.recorded.lock().expect("lock").push(record);
    }
}

/// Whether the session's record says nobody is behind the turn.
struct Turns(bool);

#[async_trait::async_trait]
impl SessionAttendance for Turns {
    async fn unattended(&self, _session: AgentSessionId) -> bool {
        self.0
    }
}

fn adapter(gate: &Arc<Gate>, unattended: bool) -> SharedMcpServers<NoWrites> {
    SharedMcpServers::new(
        gate.clone(),
        Arc::new(NoWrites),
        mcp_client::outbound::guarded_http::McpHttp::new(
            mcp_client::outbound::guarded_http::AddressPolicy::AnyAddress,
        )
        .expect("clients"),
        Arc::new(Turns(unattended)),
    )
}

/// The grant the test gate holds.
const SHARE_ID: uuid::Uuid = uuid::Uuid::from_u128(0x0190_b6d2_0000_7000_8000_0000_0000_0001);

fn key() -> SharedServerKey {
    SharedServerKey::for_share(SHARE_ID)
}

fn request<'a>(
    principal: &'a MacroUserIdStr<'static>,
    key: &'a SharedServerKey,
    present: bool,
) -> SharedCallRequest<'a> {
    SharedCallRequest {
        session: AgentSessionId::new(),
        principal,
        key,
        tool: "read_notes",
        read_only: true,
        present,
    }
}

fn bearer(call: &UpstreamCall) -> Option<String> {
    match call.authorization() {
        UpstreamCredential::Bearer(token) => Some(token.as_str().to_owned()),
        _ => None,
    }
}

#[tokio::test]
async fn an_allowed_call_is_addressed_to_the_owners_server_with_the_owners_token() {
    let gate = Gate::sharing(signed_in(), false);
    let call = adapter(&gate, false)
        .authorize(request(&grantee(), &key(), true))
        .await
        .expect("decided")
        .expect("allowed");
    assert_eq!(call.upstream.url().as_str(), URL);
    assert_eq!(bearer(&call.upstream).as_deref(), Some(OWNER_TOKEN));
    // The token is redacted wherever the call is printed.
    assert!(!format!("{call:?}").contains(OWNER_TOKEN));
    assert_eq!(
        *gate.asked.lock().unwrap(),
        vec![(grantee().to_string(), "read_notes".to_owned(), true, true)]
    );
}

#[tokio::test]
async fn a_call_is_attended_only_when_the_person_is_present_and_the_session_agrees() {
    // Not the person who prompted the turn; and a routine's session, whose
    // record says nobody is behind it even when the turn names a person.
    for (present, session_unattended) in [(false, false), (true, true), (false, true)] {
        let gate = Gate::sharing(signed_in(), false);
        let refusal = adapter(&gate, session_unattended)
            .authorize(request(&grantee(), &key(), present))
            .await
            .expect("decided")
            .expect_err("refused");
        assert!(
            refusal.starts_with("a shared server can be used only while you are present"),
            "{refusal}"
        );
        assert!(
            !gate.asked.lock().unwrap()[0].3,
            "the gate heard unattended"
        );
        // The refusal is on record, with no token in it.
        let recorded = gate.recorded.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].outcome, UseOutcome::Refused);
        assert_eq!(recorded[0].grantee_id, grantee());
    }
}

#[tokio::test]
async fn a_key_names_nothing_for_someone_the_server_is_not_shared_with() {
    let gate = Gate::sharing(signed_in(), false);
    let adapter = adapter(&gate, false);
    let stranger = user("stranger@macro.com");
    assert!(adapter.listing(&stranger, &key()).await.unwrap().is_none());
    let refusal = adapter
        .authorize(request(&stranger, &key(), true))
        .await
        .expect("decided")
        .expect_err("refused");
    assert_eq!(refusal, "this server is no longer shared with you");
    // Another key, for the grantee: the same answer.
    let other = SharedServerKey::for_share(uuid::Uuid::now_v7());
    assert!(adapter.listing(&grantee(), &other).await.unwrap().is_none());
    assert!(
        adapter
            .authorize(request(&grantee(), &other, true))
            .await
            .expect("decided")
            .is_err()
    );
    assert!(
        gate.asked.lock().unwrap().is_empty(),
        "the gate was never asked"
    );
}

#[tokio::test]
async fn a_hidden_server_is_not_listed() {
    let gate = Gate::sharing(signed_in(), true);
    assert!(
        adapter(&gate, false)
            .listing(&grantee(), &key())
            .await
            .unwrap()
            .is_none()
    );
    let shown = Gate::sharing(signed_in(), false);
    let listing = adapter(&shown, false)
        .listing(&grantee(), &key())
        .await
        .unwrap()
        .expect("listed");
    assert_eq!(bearer(&listing).as_deref(), Some(OWNER_TOKEN));
}

#[tokio::test]
async fn a_lapsed_sign_in_runs_nothing_and_closes_the_pending_use() {
    let gate = Gate::sharing(lapsed(), false);
    let refusal = adapter(&gate, false)
        .authorize(request(&grantee(), &key(), true))
        .await
        .expect("decided")
        .expect_err("refused");
    assert!(refusal.contains("needs to reconnect"), "{refusal}");
    assert_eq!(*gate.finished.lock().unwrap(), vec![UseOutcome::Error]);
}
