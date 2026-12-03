//! One worker call through a connection: checked against the connection,
//! then sent with the login added by the server. OAuth tokens are cached in
//! memory per connection and login version until a minute before they
//! expire. A token request goes to the confirmed token URL only (the API
//! host or the connection's separate token host), carries only the grant's
//! fields, counts toward the connection's caps, and what it answers never
//! leaves this module. Logs carry the connection, host, method, status and
//! duration; never the path, the login or a body.

#[cfg(test)]
mod test;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use base64::Engine;
use serde_json::Value;
use uuid::Uuid;

use super::access::{MatchedCall, body_names_recipient, check_call_path, check_query, match_call};
use super::echo::{LoginWatch, PLACEHOLDER_PASSWORD_BELOW, is_key_username};
use super::hosts::{build_url, check_token_url, is_messaging_host};
use super::models::{
    AuthKind, FetchError, FetchMethod, FetchRequest, FetchResponse, HOSTS_PER_CONNECTION,
    HeldLogin, MAX_SIGNATURE_BYTES, MAX_SIGNED_BODY_BYTES, ReadPath, Secrets, SignInRefusal,
    SignatureEncoding, SignatureVerdict, StoredConnection, VerifySignature, WriteOperation,
};
use super::ports::{
    CallSlot, ConnectionFetch, ConnectionRepo, ConnectionTeams, HttpTransport, OutboundRequest,
    OutboundResponse, PreparedFetch, SecretSealer, TransportError,
};
use super::service::seal_context;

/// What a fetch through a signing secret answers.
static SIGNING_ONLY: std::sync::LazyLock<FetchError> = std::sync::LazyLock::new(|| {
    FetchError::Invalid("this connection only checks signatures; it makes no calls".to_owned())
});

/// Calls one connection takes a minute, across every run of its team.
pub const CALLS_PER_MINUTE: i32 = 60;
/// Calls one connection takes a UTC day, across every run of its team. Not
/// shown to people until it is reached.
pub const CUSTOM_CONNECTION_DAILY_CALLS: i32 = 2_000;
/// Largest request body, in bytes.
pub const MAX_REQUEST_BODY_BYTES: usize = 256 * 1024;
/// Most extra headers one call sends.
pub const MAX_HEADERS: usize = 20;
/// Longest extra header value, in bytes.
pub const MAX_HEADER_VALUE_BYTES: usize = 1024;
/// How long before its expiry a cached token is dropped.
pub const TOKEN_MARGIN: Duration = Duration::from_secs(60);
/// A token's life when the token response does not say.
const DEFAULT_TOKEN_LIFE: Duration = Duration::from_secs(300);
/// The longest a token is cached, whatever the response says.
const MAX_TOKEN_LIFE: Duration = Duration::from_secs(24 * 60 * 60);

/// The only headers a caller may set, matched in any letter case. Every
/// other header is dropped: an allow list, so a header that reroutes the
/// call or overrides its method (`X-HTTP-Method-Override`, `X-Original-URL`
/// and their kind) never reaches the API.
pub const ALLOWED_HEADERS: [&str; 5] = [
    "accept",
    "accept-language",
    "if-none-match",
    "if-modified-since",
    "user-agent",
];

/// The header a change's body type is given in; allowed on changes only.
const CONTENT_TYPE: &str = "content-type";

/// A cached OAuth token.
struct CachedToken {
    token: zeroize::Zeroizing<String>,
    usable_until: Instant,
}

/// Calls through connections over the repository, the sealer and the
/// transport.
pub struct FetchServiceImpl<Repo, Http> {
    repo: Repo,
    sealer: Arc<dyn SecretSealer>,
    http: Http,
    tokens: Mutex<HashMap<(Uuid, i32), CachedToken>>,
    daily_calls: i32,
}

impl<Repo, Http> FetchServiceImpl<Repo, Http> {
    /// The service.
    pub fn new(repo: Repo, sealer: Arc<dyn SecretSealer>, http: Http) -> Self {
        Self {
            repo,
            sealer,
            http,
            tokens: Mutex::new(HashMap::new()),
            daily_calls: CUSTOM_CONNECTION_DAILY_CALLS,
        }
    }

    /// The same service with another daily cap, for tests.
    #[cfg(test)]
    pub(crate) fn with_daily_calls(mut self, daily_calls: i32) -> Self {
        self.daily_calls = daily_calls;
        self
    }

    /// The repository, for tests that change a stored row.
    #[cfg(test)]
    pub(crate) fn repo_for_tests(&self) -> &Repo {
        &self.repo
    }
}

/// Whether `header` (after `prefix`) is the HMAC-SHA256 of `body` under
/// `secret`, written in `encoding`. The comparison is constant time; a
/// header that does not decode is simply not a match.
pub fn signature_matches(
    secret: &[u8],
    body: &[u8],
    header: &str,
    encoding: SignatureEncoding,
    prefix: Option<&str>,
) -> bool {
    use hmac::Mac;
    let header = header.trim();
    let signature = match prefix.filter(|prefix| !prefix.is_empty()) {
        Some(prefix) => match header.strip_prefix(prefix) {
            Some(rest) => rest,
            None => return false,
        },
        None => header,
    };
    let decoded = match encoding {
        SignatureEncoding::Hex => hex::decode(signature).ok(),
        SignatureEncoding::Base64 => base64::engine::general_purpose::STANDARD
            .decode(signature)
            .ok(),
    };
    let Some(decoded) = decoded else {
        return false;
    };
    let Ok(mut mac) = hmac::Hmac::<sha2::Sha256>::new_from_slice(secret) else {
        return false;
    };
    mac.update(body);
    mac.verify_slice(&decoded).is_ok()
}

/// The caller's headers that are allowed ([`ALLOWED_HEADERS`], and
/// `content-type` on a change), lower-cased; every other one is dropped.
/// The login's own header is never the caller's.
fn caller_headers(
    headers: Option<&serde_json::Map<String, Value>>,
    login_header: Option<&str>,
    writes: bool,
) -> Result<Vec<(String, String)>, FetchError> {
    let Some(headers) = headers else {
        return Ok(Vec::new());
    };
    if headers.len() > MAX_HEADERS {
        return Err(FetchError::Invalid(format!(
            "a call sends at most {MAX_HEADERS} headers"
        )));
    }
    let mut kept = Vec::with_capacity(headers.len());
    for (name, value) in headers {
        let lower = name.to_ascii_lowercase();
        let allowed =
            ALLOWED_HEADERS.contains(&lower.as_str()) || (writes && lower == CONTENT_TYPE);
        if !allowed || login_header.is_some_and(|login| login.eq_ignore_ascii_case(&lower)) {
            continue;
        }
        let Value::String(value) = value else {
            return Err(FetchError::Invalid(format!("header {name} must be text")));
        };
        if value.len() > MAX_HEADER_VALUE_BYTES || value.chars().any(char::is_control) {
            return Err(FetchError::Invalid(format!(
                "header {name} is at most {MAX_HEADER_VALUE_BYTES} bytes, on one line"
            )));
        }
        kept.push((lower, value.clone()));
    }
    Ok(kept)
}

/// What a refused change body is told.
const BODY_SHAPE_REFUSAL: &str = "a change's body is JSON, or form fields sent with content-type application/x-www-form-urlencoded";

/// The body to send with its content type, and its fields for the
/// recipient check: JSON (an object, array, number or true/false; sent as
/// `application/json`), or text only as form fields
/// (`application/x-www-form-urlencoded`). Any other body is refused, since
/// free text cannot be checked for who it reaches.
/// A change's body as sent (its content type and bytes) and its fields.
type RequestBody = ((String, Vec<u8>), Value);

fn request_body(
    body: Option<&Value>,
    headers: &[(String, String)],
) -> Result<Option<RequestBody>, FetchError> {
    let Some(body) = body else {
        return Ok(None);
    };
    let content_type = headers
        .iter()
        .find(|(name, _)| name == CONTENT_TYPE)
        .map(|(_, value)| value.to_ascii_lowercase());
    let (content_type, bytes, fields) = match body {
        Value::String(text) => {
            if !content_type
                .as_deref()
                .is_some_and(|kind| kind.starts_with("application/x-www-form-urlencoded"))
            {
                return Err(FetchError::Invalid(BODY_SHAPE_REFUSAL.to_owned()));
            }
            let mut fields = serde_json::Map::new();
            for (name, value) in url::form_urlencoded::parse(text.as_bytes()) {
                fields.insert(name.into_owned(), Value::String(value.into_owned()));
            }
            (
                "application/x-www-form-urlencoded".to_owned(),
                text.clone().into_bytes(),
                Value::Object(fields),
            )
        }
        Value::Null => return Ok(None),
        other => {
            if content_type
                .as_deref()
                .is_some_and(|kind| !kind.contains("json"))
            {
                return Err(FetchError::Invalid(BODY_SHAPE_REFUSAL.to_owned()));
            }
            (
                "application/json".to_owned(),
                serde_json::to_vec(other).map_err(|_| FetchError::Internal)?,
                other.clone(),
            )
        }
    };
    if bytes.len() > MAX_REQUEST_BODY_BYTES {
        return Err(FetchError::Invalid(format!(
            "a request body is at most {MAX_REQUEST_BODY_BYTES} bytes"
        )));
    }
    Ok(Some(((content_type, bytes), fields)))
}

fn transport_error(error: TransportError) -> FetchError {
    match error {
        TransportError::Timeout => FetchError::Timeout,
        TransportError::TooLarge(cap) => FetchError::TooLarge(cap),
        TransportError::AddressNotAllowed => {
            FetchError::HostNotAllowed("the host does not resolve to a public address".to_owned())
        }
        TransportError::Unreachable => FetchError::Unreachable,
    }
}

/// The login values a call carried, wiped when dropped.
type LoginValues = Vec<zeroize::Zeroizing<String>>;

/// The echo check ([`super::echo`]) for every login value a call carried:
/// the sealed secrets that are credentials (not the client id, which an API
/// may name back, nor a username that names a person), each login header's
/// value without a scheme and the credential after a scheme (`Bearer`,
/// `Basic`), with their pieces; and whole only, `user:password` (its pieces
/// would include the username) and a header value with its scheme. Any length is looked for: a value too short to be
/// safe is refused at creation where the kind allows
/// ([`super::echo::MIN_LOGIN_BYTES`]), and one stored before then refuses
/// on any match.
fn login_watch(secrets: &Secrets, login: &[(String, String)]) -> LoginWatch {
    let mut values: LoginValues = [
        &secrets.token,
        &secrets.header_value,
        &secrets.client_secret,
        &secrets.signing_secret,
    ]
    .into_iter()
    .flatten()
    .map(|value| zeroize::Zeroizing::new(value.clone()))
    .collect();
    // Every password but a placeholder is looked for alone. New ones are at
    // least 8 bytes (`check_secrets`); a shorter one saved before that rule
    // refuses on any match.
    if let Some(password) = &secrets.password
        && password.len() >= PLACEHOLDER_PASSWORD_BELOW
    {
        values.push(zeroize::Zeroizing::new(password.clone()));
    }
    // The username is the credential only in the API-key shape: a key sent
    // as the username with no password or a placeholder one. Any other
    // username names the person, and profile answers echo it.
    if let Some(username) = &secrets.username
        && secrets
            .password
            .as_ref()
            .is_none_or(|password| password.len() < PLACEHOLDER_PASSWORD_BELOW)
        && is_key_username(username)
    {
        values.push(zeroize::Zeroizing::new(username.clone()));
    }
    let mut whole: LoginValues = secrets
        .username
        .as_ref()
        .zip(secrets.password.as_ref())
        .map(|(username, password)| zeroize::Zeroizing::new(format!("{username}:{password}")))
        .into_iter()
        .collect();
    for (_, value) in login {
        // A header value with its scheme is looked for whole, and the
        // credential after the scheme in pieces too: a piece of the whole
        // value would start with the scheme (`Bearer t`) and match plain
        // words.
        match value.split_once(' ') {
            Some((_, credential)) => {
                whole.push(zeroize::Zeroizing::new(value.clone()));
                values.push(zeroize::Zeroizing::new(credential.to_owned()));
            }
            None => values.push(zeroize::Zeroizing::new(value.clone())),
        }
    }
    values.retain(|value| !value.is_empty());
    values.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    values.dedup_by(|a, b| a.as_str() == b.as_str());
    LoginWatch::with_whole(&values, &whole)
}

/// What a worker gets back: the status, the content type, and the body as
/// JSON when it is JSON, otherwise as text.
fn fetch_response(response: OutboundResponse) -> FetchResponse {
    let mut headers = serde_json::Map::new();
    if let Some(content_type) = &response.content_type {
        headers.insert(
            "content-type".to_owned(),
            Value::String(content_type.clone()),
        );
    }
    let is_json = response
        .content_type
        .as_deref()
        .is_some_and(|content_type| content_type.to_ascii_lowercase().contains("json"));
    let json = is_json
        .then(|| serde_json::from_slice::<Value>(&response.body).ok())
        .flatten();
    let text = (json.is_none() && !response.body.is_empty())
        .then(|| String::from_utf8_lossy(&response.body).into_owned());
    FetchResponse {
        status: response.status,
        headers,
        json,
        text,
    }
}

impl<Repo: ConnectionRepo, Http: HttpTransport> FetchServiceImpl<Repo, Http> {
    /// The team's connection `id`.
    async fn team_row(&self, team: Uuid, id: Uuid) -> Result<StoredConnection, FetchError> {
        self.repo
            .get(id)
            .await
            .map_err(|error| {
                tracing::error!(error = ?error, "could not read a custom connection");
                FetchError::Internal
            })?
            .filter(|stored| stored.connection.team_id == team)
            .ok_or(FetchError::NotFound)
    }

    /// The connection's login, opened for this call only.
    async fn open(&self, stored: &StoredConnection) -> Result<HeldLogin, FetchError> {
        let sealed = stored.sealed.as_deref().ok_or(FetchError::NotReady)?;
        let connection = &stored.connection;
        let plaintext = self
            .sealer
            .open(&seal_context(connection.team_id, connection.id), sealed)
            .await
            .map_err(|error| {
                tracing::error!(error = ?error, connection_id = %connection.id, "a connection's login did not open");
                FetchError::Internal
            })?;
        let plaintext = zeroize::Zeroizing::new(plaintext);
        serde_json::from_slice(&plaintext)
            .map(HeldLogin)
            .map_err(|_| FetchError::Internal)
    }

    fn cached_token(&self, key: (Uuid, i32)) -> Option<String> {
        let tokens = self.tokens.lock().ok()?;
        tokens
            .get(&key)
            .filter(|cached| Instant::now() < cached.usable_until)
            .map(|cached| cached.token.to_string())
    }

    fn forget_token(&self, key: (Uuid, i32)) {
        if let Ok(mut tokens) = self.tokens.lock() {
            tokens.remove(&key);
        }
    }

    /// Take one of the connection's calls, or say which cap is full.
    async fn take_call(&self, connection: Uuid) -> Result<(), FetchError> {
        match self
            .repo
            .take_call(connection, CALLS_PER_MINUTE, self.daily_calls)
            .await
            .map_err(|error| {
                tracing::error!(error = ?error, "could not count a custom connection call");
                FetchError::Internal
            })? {
            CallSlot::Taken => Ok(()),
            CallSlot::MinuteFull => Err(FetchError::RateLimited(CALLS_PER_MINUTE)),
            CallSlot::DayFull => Err(FetchError::DailyLimit),
        }
    }

    /// A bearer token for an OAuth connection: the cached one, or a new one
    /// from its token URL. The token request is built here alone: none of
    /// the caller's headers, query or body, only the grant's fields. What
    /// the token URL answers is read for the token and its life and never
    /// returned, in a result or an error; a refusal keeps only its OAuth
    /// `error` class and an ADFS or Entra code ([`SignInRefusal`]).
    async fn oauth_token(
        &self,
        prepared: &PreparedFetch,
        secrets: &Secrets,
    ) -> Result<String, FetchError> {
        let connection = &prepared.stored.connection;
        let key = (connection.id, connection.secret_version);
        if let Some(token) = self.cached_token(key) {
            return Ok(token);
        }
        let api_host = connection
            .hosts
            .first()
            .ok_or_else(|| FetchError::HostNotAllowed("this connection has no hosts".to_owned()))?;
        let checked = connection
            .auth
            .token_url
            .as_deref()
            .ok_or(FetchError::AuthFailed)
            .and_then(|url| check_token_url(url, api_host).map_err(FetchError::HostNotAllowed))?;
        // Only the token host a person confirmed, even for a row changed
        // outside the service.
        if checked.token_host != connection.token_host {
            return Err(FetchError::HostNotAllowed(
                "the sign-in host is not the one confirmed for this connection".to_owned(),
            ));
        }
        let token_url = checked.url;
        let mut form: Vec<(String, String)> = Vec::new();
        match connection.auth.kind {
            AuthKind::OauthPassword => {
                form.push(("grant_type".to_owned(), "password".to_owned()));
                form.push((
                    "username".to_owned(),
                    secrets.username.clone().ok_or(FetchError::NotReady)?,
                ));
                form.push((
                    "password".to_owned(),
                    secrets.password.clone().ok_or(FetchError::NotReady)?,
                ));
            }
            AuthKind::OauthClientCredentials => {
                form.push(("grant_type".to_owned(), "client_credentials".to_owned()));
            }
            AuthKind::Bearer | AuthKind::Header | AuthKind::Basic | AuthKind::SigningSecret => {
                return Err(FetchError::AuthFailed);
            }
        }
        form.push((
            "client_id".to_owned(),
            secrets.client_id.clone().ok_or(FetchError::NotReady)?,
        ));
        if let Some(secret) = &secrets.client_secret {
            form.push(("client_secret".to_owned(), secret.clone()));
        }
        if let Some(scope) = &connection.auth.scope {
            form.push(("scope".to_owned(), scope.clone()));
        }
        // A token request is a call: it counts toward the same caps.
        self.take_call(connection.id).await?;
        let response = self
            .http
            .send(OutboundRequest {
                method: FetchMethod::Post,
                url: token_url,
                headers: vec![("accept".to_owned(), "application/json".to_owned())],
                form: Some(form),
                body: None,
            })
            .await
            .map_err(transport_error)?;
        if !(200..300).contains(&response.status) {
            let refusal = SignInRefusal::from_body(&response.body);
            tracing::warn!(
                connection_id = %connection.id,
                status = response.status,
                class = "auth_failed",
                oauth_error = refusal.as_ref().map(|refusal| refusal.reason.as_str()),
                sign_in_code = refusal.as_ref().and_then(|refusal| refusal.code.as_deref()),
                "a connection's token request was refused"
            );
            return Err(refusal.map_or(FetchError::AuthFailed, FetchError::SignInRefused));
        }
        let body: Value =
            serde_json::from_slice(&response.body).map_err(|_| FetchError::AuthFailed)?;
        let token = body
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty() && !token.chars().any(char::is_control))
            .ok_or(FetchError::AuthFailed)?
            .to_owned();
        let life = body
            .get("expires_in")
            .and_then(Value::as_u64)
            .map_or(DEFAULT_TOKEN_LIFE, Duration::from_secs)
            .min(MAX_TOKEN_LIFE);
        if let Some(usable) = life.checked_sub(TOKEN_MARGIN)
            && !usable.is_zero()
            && let Ok(mut tokens) = self.tokens.lock()
        {
            tokens.insert(
                key,
                CachedToken {
                    token: zeroize::Zeroizing::new(token.clone()),
                    usable_until: Instant::now() + usable,
                },
            );
        }
        Ok(token)
    }

    /// The headers that carry the login.
    async fn login_headers(
        &self,
        prepared: &PreparedFetch,
        secrets: &Secrets,
    ) -> Result<Vec<(String, String)>, FetchError> {
        let auth = &prepared.stored.connection.auth;
        Ok(match auth.kind {
            AuthKind::Bearer => vec![(
                "authorization".to_owned(),
                format!(
                    "Bearer {}",
                    secrets.token.as_deref().ok_or(FetchError::NotReady)?
                ),
            )],
            AuthKind::Header => vec![(
                auth.header_name
                    .clone()
                    .ok_or(FetchError::NotReady)?
                    .to_ascii_lowercase(),
                secrets.header_value.clone().ok_or(FetchError::NotReady)?,
            )],
            AuthKind::Basic => {
                let pair = format!(
                    "{}:{}",
                    secrets.username.as_deref().ok_or(FetchError::NotReady)?,
                    secrets.password.as_deref().ok_or(FetchError::NotReady)?
                );
                vec![(
                    "authorization".to_owned(),
                    format!(
                        "Basic {}",
                        base64::engine::general_purpose::STANDARD.encode(pair)
                    ),
                )]
            }
            AuthKind::SigningSecret => return Err(SIGNING_ONLY.clone()),
            AuthKind::OauthPassword | AuthKind::OauthClientCredentials => vec![(
                "authorization".to_owned(),
                format!("Bearer {}", self.oauth_token(prepared, secrets).await?),
            )],
        })
    }
}

/// [`ConnectionTeams`] over the repository alone.
pub struct RepoConnectionTeams<Repo>(pub Repo);

#[async_trait]
impl<Repo: ConnectionRepo> ConnectionTeams for RepoConnectionTeams<Repo> {
    async fn operations(
        &self,
        connection: Uuid,
        team: Uuid,
    ) -> Result<Option<Vec<WriteOperation>>, FetchError> {
        Ok(self
            .0
            .get(connection)
            .await
            .map_err(|error| {
                tracing::error!(error = ?error, "could not read a custom connection");
                FetchError::Internal
            })?
            .filter(|stored| stored.connection.team_id == team)
            .map(|stored| {
                if stored.connection.access_confirmed {
                    stored.connection.operations
                } else {
                    Vec::new()
                }
            }))
    }

    async fn on_team(&self, connection: Uuid, team: Uuid) -> Result<bool, FetchError> {
        Ok(self
            .0
            .get(connection)
            .await
            .map_err(|error| {
                tracing::error!(error = ?error, "could not read a custom connection");
                FetchError::Internal
            })?
            .is_some_and(|stored| stored.connection.team_id == team))
    }
}

#[async_trait]
impl<Repo: ConnectionRepo, Http: HttpTransport> ConnectionFetch for FetchServiceImpl<Repo, Http> {
    async fn prepare(
        &self,
        team: Uuid,
        request: FetchRequest,
    ) -> Result<PreparedFetch, FetchError> {
        let stored = self
            .repo
            .get(request.connection)
            .await
            .map_err(|error| {
                tracing::error!(error = ?error, "could not read a custom connection");
                FetchError::Internal
            })?
            .filter(|stored| stored.connection.team_id == team)
            .ok_or(FetchError::NotFound)?;
        if stored.connection.auth.kind == AuthKind::SigningSecret {
            return Err(SIGNING_ONLY.clone());
        }
        // Checked on every call, reads too, even for a row stored before the
        // list named its host.
        if stored
            .connection
            .hosts
            .iter()
            .chain(&stored.connection.token_host)
            .any(|host| is_messaging_host(host))
        {
            return Err(FetchError::MessagingHost);
        }
        if stored.connection.hosts.len() != HOSTS_PER_CONNECTION {
            return Err(FetchError::HostNotAllowed(
                "a connection reaches exactly one host".to_owned(),
            ));
        }
        if stored.sealed.is_none() {
            return Err(FetchError::NotReady);
        }
        if !stored.connection.access_confirmed {
            return Err(FetchError::NotConfirmed);
        }
        let method = request.method.unwrap_or(FetchMethod::Get);
        // Only what the connection declares: a GET or HEAD to a read path,
        // or exactly one declared operation that reaches no one.
        let matched = match_call(
            &stored.connection.read_paths,
            &stored.connection.operations,
            method,
            &request.path,
        )?;
        if method.reads_only() && request.body.is_some() {
            return Err(FetchError::Invalid(format!("a {method} call has no body")));
        }
        check_query(request.query.as_ref())?;
        let url = build_url(
            &stored.connection.hosts,
            request.host.as_deref(),
            &request.path,
            request.query.as_ref(),
        )?;
        let headers = caller_headers(
            request.headers.as_ref(),
            stored.connection.auth.header_name.as_deref(),
            !method.reads_only(),
        )?;
        let body = request_body(request.body.as_ref(), &headers)?;
        // A change that names a person to reach is held for its person's
        // approval by the caller, not refused here (owner decision,
        // 2026-11-25): creating a customer or sending a lead is ordinary.
        let names_people = body
            .as_ref()
            .is_some_and(|(_, fields)| body_names_recipient(fields));
        let body = body.map(|(body, _)| body);
        let headers = headers
            .into_iter()
            .filter(|(name, _)| name != CONTENT_TYPE)
            .collect();
        Ok(PreparedFetch {
            stored,
            method,
            url,
            headers,
            body,
            matched,
            names_people,
        })
    }

    async fn prepare_test(
        &self,
        team: Uuid,
        connection: Uuid,
    ) -> Result<PreparedFetch, FetchError> {
        let stored = self.team_row(team, connection).await?;
        if stored.connection.auth.kind == AuthKind::SigningSecret {
            return Err(SIGNING_ONLY.clone());
        }
        if stored
            .connection
            .hosts
            .iter()
            .chain(&stored.connection.token_host)
            .any(|host| is_messaging_host(host))
        {
            return Err(FetchError::MessagingHost);
        }
        if stored.connection.hosts.len() != HOSTS_PER_CONNECTION {
            return Err(FetchError::HostNotAllowed(
                "a connection reaches exactly one host".to_owned(),
            ));
        }
        if stored.sealed.is_none() {
            return Err(FetchError::NotReady);
        }
        // A test signs in like any call: only once a person confirmed the
        // connection, and so the host its login goes to.
        if !stored.connection.access_confirmed {
            return Err(FetchError::NotConfirmed);
        }
        let path = stored
            .connection
            .test_path
            .clone()
            .filter(|path| !crm::domain::dnd::outside::looks_like_send(path))
            .ok_or_else(|| FetchError::Invalid("this connection has no test path".to_owned()))?;
        check_call_path(&path)?;
        let url = build_url(&stored.connection.hosts, None, &path, None)?;
        Ok(PreparedFetch {
            stored,
            method: FetchMethod::Get,
            url,
            headers: Vec::new(),
            body: None,
            matched: MatchedCall::Read(ReadPath {
                path,
                description: String::new(),
            }),
            names_people: false,
        })
    }

    #[tracing::instrument(
        name = "custom_connections.verify_signature",
        skip_all,
        fields(connection_id = %request.connection, valid),
        err
    )]
    async fn verify_signature(
        &self,
        team: Uuid,
        request: VerifySignature,
    ) -> Result<SignatureVerdict, FetchError> {
        if request.body.len() > MAX_SIGNED_BODY_BYTES {
            return Err(FetchError::Invalid(format!(
                "a signed body is at most {MAX_SIGNED_BODY_BYTES} bytes"
            )));
        }
        if request.signature.len() > MAX_SIGNATURE_BYTES {
            return Err(FetchError::Invalid(format!(
                "a signature is at most {MAX_SIGNATURE_BYTES} bytes"
            )));
        }
        let stored = self
            .repo
            .get(request.connection)
            .await
            .map_err(|error| {
                tracing::error!(error = ?error, "could not read a custom connection");
                FetchError::Internal
            })?
            .filter(|stored| stored.connection.team_id == team)
            .ok_or(FetchError::NotFound)?;
        if stored.connection.auth.kind != AuthKind::SigningSecret {
            return Err(FetchError::Invalid(
                "this connection holds no signing secret".to_owned(),
            ));
        }
        let secrets = self.open(&stored).await?;
        let secret =
            zeroize::Zeroizing::new(secrets.signing_secret.clone().ok_or(FetchError::NotReady)?);
        let valid = signature_matches(
            secret.as_bytes(),
            request.body.as_bytes(),
            &request.signature,
            request.encoding,
            request.prefix.as_deref(),
        );
        tracing::Span::current().record("valid", valid);
        Ok(SignatureVerdict { valid })
    }

    #[tracing::instrument(
        name = "custom_connections.fetch",
        skip_all,
        fields(connection_id = %prepared.connection_id(), host = %prepared.host(), method = %prepared.method(), status, duration_ms, class),
        err
    )]
    async fn send(&self, prepared: PreparedFetch) -> Result<FetchResponse, FetchError> {
        // A caller can prepare before its access, send and billing checks.
        // Reserve only here, after those checks, so refused calls cannot use
        // another person's shared connection quota.
        self.take_call(prepared.connection_id()).await?;
        let started = Instant::now();
        let span = tracing::Span::current();
        let outcome: Result<(OutboundResponse, LoginWatch), FetchError> = async {
            let secrets = self.open(&prepared.stored).await?;
            let mut headers = prepared.headers.clone();
            let login = self.login_headers(&prepared, &secrets).await?;
            let watch = login_watch(&secrets, &login);
            headers.extend(login);
            let response = self
                .http
                .send(OutboundRequest {
                    method: prepared.method,
                    url: prepared.url.clone(),
                    headers,
                    form: None,
                    body: prepared.body.clone(),
                })
                .await
                .map_err(transport_error)?;
            if response.status == 401 && prepared.stored.connection.auth.kind.uses_token_url() {
                // A token the API stopped taking is fetched again next call.
                let connection = &prepared.stored.connection;
                self.forget_token((connection.id, connection.secret_version));
            }
            Ok((response, watch))
        }
        .await;
        let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        span.record("duration_ms", duration_ms);
        match outcome {
            Ok((response, watch)) => {
                span.record("status", response.status);
                let class = if (200..300).contains(&response.status) {
                    "ok".to_owned()
                } else {
                    format!("http_{}", response.status)
                };
                span.record("class", class.as_str());
                tracing::info!(
                    connection_id = %prepared.connection_id(),
                    host = %prepared.host(),
                    method = %prepared.method(),
                    status = response.status,
                    duration_ms,
                    class = class.as_str(),
                    "custom connection call"
                );
                // An API that echoes what it was sent (a debug or "whoami"
                // route) must not hand the login back to whoever made the
                // call: a teammate borrowing it, a worker, or the AI. Hiding
                // it inside the answer can never be complete, so an answer
                // that carries it in any form is withheld whole.
                if watch.found_in(response.content_type.as_deref(), &response.body) {
                    tracing::warn!(
                        connection_id = %prepared.connection_id(),
                        host = %prepared.host(),
                        method = %prepared.method(),
                        status = response.status,
                        class = FetchError::LoginEchoed.class(),
                        "custom connection answer carried its login; withheld"
                    );
                    return Err(FetchError::LoginEchoed);
                }
                Ok(fetch_response(response))
            }
            Err(error) => {
                span.record("class", error.class());
                tracing::warn!(
                    connection_id = %prepared.connection_id(),
                    host = %prepared.host(),
                    method = %prepared.method(),
                    duration_ms,
                    class = error.class(),
                    "custom connection call failed"
                );
                Err(error)
            }
        }
    }
}
