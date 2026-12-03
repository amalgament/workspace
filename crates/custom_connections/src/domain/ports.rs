//! What the connection services need, and what they offer.

use std::time::Duration;

use async_trait::async_trait;
use macro_user_id::user_id::MacroUserIdStr;
use url::Url;
use uuid::Uuid;

use super::access::MatchedCall;
use super::models::{
    ConnectionAccess, ConnectionError, ConnectionSummary, ConnectionTest, CreatedConnection,
    FetchError, FetchMethod, FetchRequest, FetchResponse, NewConnection, ReadPath, Secrets,
    SignatureVerdict, StoredConnection, TeamConnectionSettings, VerifySignature, WriteOperation,
};

/// Where connections are kept.
pub trait ConnectionRepo: Send + Sync + 'static {
    /// The adapter's error.
    type Err: std::error::Error + Send + Sync + 'static;

    /// Store a new connection; false when its team already has one by that
    /// name.
    fn insert(
        &self,
        connection: &StoredConnection,
    ) -> impl Future<Output = Result<bool, Self::Err>> + Send;

    /// Store a new connection unless its team already has `max_per_team`,
    /// or one by that name, or, when `by_member` (a maker who is not an
    /// owner or admin), the team stopped members making connections; the
    /// checks and the insert hold the team's lock, so concurrent makers and
    /// a concurrent change of the setting cannot slip past them.
    fn insert_within(
        &self,
        connection: &StoredConnection,
        max_per_team: usize,
        by_member: bool,
    ) -> impl Future<Output = Result<InsertOutcome, Self::Err>> + Send;

    /// One connection, on any team.
    fn get(
        &self,
        id: Uuid,
    ) -> impl Future<Output = Result<Option<StoredConnection>, Self::Err>> + Send;

    /// A team's connections, by name.
    fn list(
        &self,
        team: Uuid,
    ) -> impl Future<Output = Result<Vec<StoredConnection>, Self::Err>> + Send;

    /// Replace the team's connection's sealed login and bump its secret
    /// version, in one statement and only while its token host is still
    /// `token_host` (the sign-in host the person was shown); false when
    /// there is no such connection on the team or its token host changed.
    fn set_secrets(
        &self,
        id: Uuid,
        team: Uuid,
        sealed: &[u8],
        token_host: Option<&str>,
    ) -> impl Future<Output = Result<bool, Self::Err>> + Send;

    /// Replace what the team's connection may read and change, and mark it
    /// confirmed, in one statement and only while its token host is still
    /// `token_host`; false when there is no such connection on the team or
    /// its token host changed.
    fn set_access(
        &self,
        id: Uuid,
        team: Uuid,
        read_paths: &[ReadPath],
        operations: &[WriteOperation],
        token_host: Option<&str>,
    ) -> impl Future<Output = Result<bool, Self::Err>> + Send;

    /// Replace the team's connection's checked token URL and token host. A
    /// token host other than the stored one, in the same statement,
    /// un-confirms the connection, clears its sealed login and bumps its
    /// secret version, so a login typed for one host is never sent to
    /// another (the schema does so too). False when there is no such
    /// connection on the team.
    fn set_token_url(
        &self,
        id: Uuid,
        team: Uuid,
        token_url: &str,
        token_host: Option<&str>,
    ) -> impl Future<Output = Result<bool, Self::Err>> + Send;

    /// Delete the team's connection; false when there was none.
    fn delete(&self, id: Uuid, team: Uuid) -> impl Future<Output = Result<bool, Self::Err>> + Send;

    /// Count one call through `id` in the current UTC day and minute while
    /// fewer than `per_day` and `per_minute` were counted. One conditional
    /// statement, so concurrent calls never pass a cap together. A call
    /// the minute refuses still counts toward the day (it errs low).
    fn take_call(
        &self,
        id: Uuid,
        per_minute: i32,
        per_day: i32,
    ) -> impl Future<Output = Result<CallSlot, Self::Err>> + Send;

    /// Whether members of `team` who are not owners or admins may make
    /// connections: the team's own choice, `true` until an owner or admin
    /// changed it.
    fn members_may_create(
        &self,
        team: Uuid,
    ) -> impl Future<Output = Result<bool, Self::Err>> + Send;

    /// Record `team`'s choice of whether its members may make connections,
    /// made by `by`.
    fn set_members_may_create(
        &self,
        team: Uuid,
        allowed: bool,
        by: &str,
    ) -> impl Future<Output = Result<(), Self::Err>> + Send;
}

/// What storing a new connection found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsertOutcome {
    /// Stored.
    Inserted,
    /// The team already has a connection by that name.
    NameTaken,
    /// The team already has as many connections as it may.
    TeamFull,
    /// The team stopped members making connections.
    MembersMayNot,
}

/// What counting a call found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallSlot {
    /// Counted: the call may go.
    Taken,
    /// The minute is full.
    MinuteFull,
    /// The day is full.
    DayFull,
}

/// Seals and opens logins. Object-safe (`Arc<dyn>`) so hosts wire their
/// key service; production seals under a KMS envelope.
#[async_trait]
pub trait SecretSealer: Send + Sync + 'static {
    /// Seal `plaintext`, bound to `context` so it opens under that context
    /// only.
    async fn seal(&self, context: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, rootcause::Report>;

    /// Open what [`Self::seal`] made under the same `context`.
    async fn open(&self, context: &[u8], sealed: &[u8]) -> Result<Vec<u8>, rootcause::Report>;

    /// Whether this sealer can seal at all; a host without its key cannot.
    fn available(&self) -> bool {
        true
    }
}

/// A sealer for hosts that only start connections and never hold a login,
/// such as the AI tools: it seals and opens nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoSealer;

#[async_trait]
impl SecretSealer for NoSealer {
    async fn seal(&self, _context: &[u8], _plaintext: &[u8]) -> Result<Vec<u8>, rootcause::Report> {
        Err(rootcause::report!("this host cannot store logins").into_dynamic())
    }

    async fn open(&self, _context: &[u8], _sealed: &[u8]) -> Result<Vec<u8>, rootcause::Report> {
        Err(rootcause::report!("this host cannot open logins").into_dynamic())
    }

    fn available(&self) -> bool {
        false
    }
}

/// A person's team and whether they run it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TeamStanding {
    /// Their team.
    pub team: Uuid,
    /// Whether they are its owner or an admin.
    pub manages: bool,
}

/// Who is on which team.
pub trait TeamRoles: Send + Sync + 'static {
    /// `user`'s team and standing on it, or `None` when they are on no team.
    fn standing(
        &self,
        user: &MacroUserIdStr<'_>,
    ) -> impl Future<Output = Result<Option<TeamStanding>, rootcause::Report>> + Send;
}

/// One outside HTTP request, with its login already added.
#[derive(Clone)]
pub struct OutboundRequest {
    /// The method.
    pub method: FetchMethod,
    /// The full https URL.
    pub url: Url,
    /// The headers, the login's among them.
    pub headers: Vec<(String, String)>,
    /// A form body (a token request), sent url-encoded.
    pub form: Option<Vec<(String, String)>>,
    /// A body, with its content type.
    pub body: Option<(String, Vec<u8>)>,
}

impl OutboundRequest {
    /// Overwrite what can hold the login: header values, form values and the
    /// body. Called when the request is dropped.
    pub(crate) fn wipe(&mut self) {
        use zeroize::Zeroize;
        for (_, value) in &mut self.headers {
            value.zeroize();
        }
        if let Some(form) = &mut self.form {
            for (_, value) in form.iter_mut() {
                value.zeroize();
            }
        }
        if let Some((_, body)) = &mut self.body {
            body.zeroize();
        }
    }
}

impl Drop for OutboundRequest {
    fn drop(&mut self) {
        self.wipe();
    }
}

impl std::fmt::Debug for OutboundRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the headers, form or body: they hold the login.
        f.debug_struct("OutboundRequest")
            .field("method", &self.method)
            .field("host", &self.url.host_str())
            .finish_non_exhaustive()
    }
}

/// What came back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboundResponse {
    /// The HTTP status.
    pub status: u16,
    /// Its content type, if it said.
    pub content_type: Option<String>,
    /// The body, at most the transport's cap.
    pub body: Vec<u8>,
}

/// Why an outside request failed before a response came back.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TransportError {
    /// No answer in time.
    #[error("timed out")]
    Timeout,
    /// The response was over the cap.
    #[error("response over {0} bytes")]
    TooLarge(usize),
    /// The name resolved only to addresses that are not public.
    #[error("the host resolves to an address that is not public")]
    AddressNotAllowed,
    /// The host could not be reached.
    #[error("could not connect")]
    Unreachable,
}

/// Sends one outside request: no redirects followed, a time limit, a
/// response size cap and only public addresses.
pub trait HttpTransport: Send + Sync + 'static {
    /// Send `request` and read its response.
    fn send(
        &self,
        request: OutboundRequest,
    ) -> impl Future<Output = Result<OutboundResponse, TransportError>> + Send;

    /// The response size cap, in bytes.
    fn max_response_bytes(&self) -> usize;

    /// The time limit of one request.
    fn timeout(&self) -> Duration;
}

/// A fetch checked against its connection, ready to send. Holds no
/// plaintext login.
#[derive(Debug, Clone)]
pub struct PreparedFetch {
    pub(crate) stored: StoredConnection,
    pub(crate) method: FetchMethod,
    pub(crate) url: Url,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Option<(String, Vec<u8>)>,
    pub(crate) matched: MatchedCall,
    /// The change's body names a person to reach (a phone, an email, a
    /// `to`): it leaves the workspace toward them, so the caller holds it
    /// for its person's approval before [`ConnectionFetch::send`].
    pub(crate) names_people: bool,
}

impl PreparedFetch {
    /// Whether this change names a person to reach. Such a change is never
    /// sent without its person's approval of the exact call: the caller
    /// holds it ([`ConnectionFetch::prepare`] no longer refuses it), after
    /// the do-not-contact check.
    pub fn names_people(&self) -> bool {
        self.names_people
    }

    /// The declared operation this call is, when it is a change; `None` for
    /// a read.
    pub fn operation(&self) -> Option<&WriteOperation> {
        match &self.matched {
            MatchedCall::Read(_) => None,
            MatchedCall::Write(operation) => Some(operation),
        }
    }

    /// The connection.
    pub fn connection_id(&self) -> Uuid {
        self.stored.connection.id
    }

    /// The host the call goes to.
    pub fn host(&self) -> &str {
        self.url.host_str().unwrap_or_default()
    }

    /// The method.
    pub fn method(&self) -> FetchMethod {
        self.method
    }

    /// The URL path, as sent.
    pub fn path(&self) -> &str {
        self.url.path()
    }

    /// The values the call put in its template's placeholders, decoded:
    /// `/loans/{id}` called as `/loans/L-1` gives `["L-1"]`.
    pub fn placeholder_values(&self) -> Vec<String> {
        let template = match &self.matched {
            MatchedCall::Read(read) => read.path.as_str(),
            MatchedCall::Write(operation) => operation.path.as_str(),
        };
        template
            .split('/')
            .zip(self.url.path().split('/'))
            .filter(|(want, _)| want.starts_with('{') && want.ends_with('}'))
            .map(|(_, got)| percent_decoded(got))
            .collect()
    }

    /// What the call carries that could name a person, as one object for
    /// the do-not-contact check: the query's parameters and the body's
    /// top-level fields (a JSON object, or a form-encoded body). A JSON
    /// body that is not an object comes as `body`.
    pub fn reaching_arguments(&self) -> serde_json::Value {
        let mut fields = serde_json::Map::new();
        for (name, value) in self.url.query_pairs() {
            insert_reaching(&mut fields, name.into_owned(), value.into_owned().into());
        }
        if let Some((content_type, bytes)) = &self.body {
            match serde_json::from_slice::<serde_json::Value>(bytes) {
                Ok(serde_json::Value::Object(body)) => {
                    for (name, value) in body {
                        insert_reaching(&mut fields, name, value);
                    }
                }
                Ok(other) => {
                    insert_reaching(&mut fields, "body".to_owned(), other);
                }
                Err(_) => {
                    let text = String::from_utf8_lossy(bytes);
                    if content_type.contains("x-www-form-urlencoded") || text.contains('=') {
                        for (name, value) in url::form_urlencoded::parse(text.as_bytes()) {
                            insert_reaching(
                                &mut fields,
                                name.into_owned(),
                                value.into_owned().into(),
                            );
                        }
                    }
                }
            }
        }
        serde_json::Value::Object(fields)
    }
}

/// `text` with each `%XX` decoded; a `+` stays a `+` (paths are not forms).
fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        let hex = bytes
            .get(index + 1..index + 3)
            .and_then(|pair| std::str::from_utf8(pair).ok())
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        match (byte, hex) {
            (b'%', Some(decoded)) => {
                out.push(decoded);
                index += 3;
            }
            _ => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Keep every value when a query repeats a key or the body names the same key.
/// Dropping an earlier recipient would let a later one hide it from DND.
fn insert_reaching(
    fields: &mut serde_json::Map<String, serde_json::Value>,
    name: String,
    value: serde_json::Value,
) {
    use serde_json::map::Entry;
    match fields.entry(name) {
        Entry::Vacant(slot) => {
            slot.insert(value);
        }
        Entry::Occupied(mut slot) => {
            let prior = std::mem::replace(slot.get_mut(), serde_json::Value::Null);
            *slot.get_mut() = serde_json::Value::Array(vec![prior, value]);
        }
    }
}

#[cfg(test)]
mod reaching_tests {
    use super::insert_reaching;

    #[test]
    fn repeated_recipient_values_are_all_kept() {
        let mut fields = serde_json::Map::new();
        insert_reaching(&mut fields, "to".into(), "held@example.com".into());
        insert_reaching(&mut fields, "to".into(), "allowed@example.com".into());
        assert_eq!(
            fields.get("to"),
            Some(&serde_json::json!([
                "held@example.com",
                "allowed@example.com"
            ]))
        );
    }
}

/// Calls through a team's connections, as a worker run does. Object-safe
/// (`Arc<dyn>`) so the run service holds it without knowing the adapters.
#[async_trait]
pub trait ConnectionFetch: Send + Sync + 'static {
    /// Check a fetch without calling out: the connection is the team's and
    /// has a login, the method is allowed, the URL and headers are built.
    async fn prepare(&self, team: Uuid, request: FetchRequest)
    -> Result<PreparedFetch, FetchError>;

    /// The owner's "Test the connection" GET to `connection`'s stored test
    /// path, checked like any read but without needing the path declared or
    /// the access confirmed: only an owner or admin reaches it, and it
    /// answers only a status.
    async fn prepare_test(&self, team: Uuid, connection: Uuid)
    -> Result<PreparedFetch, FetchError>;

    /// Make a prepared call, adding the login.
    async fn send(&self, prepared: PreparedFetch) -> Result<FetchResponse, FetchError>;

    /// Whether `request.signature` is the HMAC of `request.body` under the
    /// team's `signing_secret` connection, compared in constant time. The
    /// secret never leaves the host.
    async fn verify_signature(
        &self,
        team: Uuid,
        request: VerifySignature,
    ) -> Result<SignatureVerdict, FetchError>;
}

/// Which team a connection belongs to, for the check when a worker's
/// manifest names it. Object-safe (`Arc<dyn>`) so the workers service holds
/// it without knowing the repository.
#[async_trait]
pub trait ConnectionTeams: Send + Sync + 'static {
    /// Whether `connection` belongs to `team`.
    async fn on_team(&self, connection: Uuid, team: Uuid) -> Result<bool, FetchError>;

    /// The confirmed changes `connection` of `team` may make: `None` when
    /// it is not the team's, empty until an owner or admin confirmed them.
    async fn operations(
        &self,
        connection: Uuid,
        team: Uuid,
    ) -> Result<Option<Vec<WriteOperation>>, FetchError>;
}

/// What a host without custom connections wires: no connection is on any
/// team, and every fetch is refused.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoConnections;

#[async_trait]
impl ConnectionTeams for NoConnections {
    async fn on_team(&self, _connection: Uuid, _team: Uuid) -> Result<bool, FetchError> {
        Ok(false)
    }

    async fn operations(
        &self,
        _connection: Uuid,
        _team: Uuid,
    ) -> Result<Option<Vec<WriteOperation>>, FetchError> {
        Ok(None)
    }
}

#[async_trait]
impl ConnectionFetch for NoConnections {
    async fn prepare(
        &self,
        _team: Uuid,
        _request: FetchRequest,
    ) -> Result<PreparedFetch, FetchError> {
        Err(FetchError::NotFound)
    }

    async fn prepare_test(
        &self,
        _team: Uuid,
        _connection: Uuid,
    ) -> Result<PreparedFetch, FetchError> {
        Err(FetchError::NotFound)
    }

    async fn send(&self, _prepared: PreparedFetch) -> Result<FetchResponse, FetchError> {
        Err(FetchError::NotFound)
    }

    async fn verify_signature(
        &self,
        _team: Uuid,
        _request: VerifySignature,
    ) -> Result<SignatureVerdict, FetchError> {
        Err(FetchError::NotFound)
    }
}

/// The connection use cases for a team's owners and admins.
pub trait ConnectionService: Send + Sync + 'static {
    /// Make a connection on `user`'s team, with its login when given.
    fn create(
        &self,
        user: &MacroUserIdStr<'static>,
        request: NewConnection,
        secrets: Option<Secrets>,
    ) -> impl Future<Output = Result<CreatedConnection, ConnectionError>> + Send;

    /// `user`'s team's connections.
    fn list(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> impl Future<Output = Result<Vec<ConnectionSummary>, ConnectionError>> + Send;

    /// One of `user`'s team's connections.
    fn get(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
    ) -> impl Future<Output = Result<ConnectionSummary, ConnectionError>> + Send;

    /// Replace a connection's whole login. `shown_sign_in_host` is the host
    /// the page showed the login goes to for sign-in (the token host, else
    /// the API host); a login is refused once that is not where the
    /// connection signs in.
    fn replace_secrets(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
        secrets: Secrets,
        shown_sign_in_host: String,
    ) -> impl Future<Output = Result<ConnectionSummary, ConnectionError>> + Send;

    /// Make one GET to the connection's test path with its login, and
    /// answer only whether it was accepted.
    fn test(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
    ) -> impl Future<Output = Result<ConnectionTest, ConnectionError>> + Send;

    /// Confirm what a connection may read and change: each item one the
    /// connection proposed, any of them left out.
    fn confirm_access(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
        access: ConnectionAccess,
    ) -> impl Future<Output = Result<ConnectionSummary, ConnectionError>> + Send;

    /// Replace an OAuth connection's token URL, held to the same rules as
    /// when it was made. Moving it to another token host un-confirms the
    /// connection until a person confirms it again.
    fn change_token_url(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
        token_url: String,
    ) -> impl Future<Output = Result<ConnectionSummary, ConnectionError>> + Send;

    /// `user`'s team's settings for custom connections.
    fn team_settings(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> impl Future<Output = Result<TeamConnectionSettings, ConnectionError>> + Send;

    /// Let members of `user`'s team make connections, or stop them; owners
    /// and admins only, and only where the host lets members make any.
    fn set_members_may_create(
        &self,
        user: &MacroUserIdStr<'static>,
        allowed: bool,
    ) -> impl Future<Output = Result<TeamConnectionSettings, ConnectionError>> + Send;

    /// Delete a connection. Its login stays valid at the API until revoked
    /// there.
    fn delete(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
    ) -> impl Future<Output = Result<(), ConnectionError>> + Send;
}
