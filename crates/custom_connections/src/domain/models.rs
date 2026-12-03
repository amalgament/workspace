//! A custom connection, its login, and the fetch a worker asks for.

use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

/// Longest connection name, in characters.
pub const MAX_NAME_CHARS: usize = 200;
/// API hosts one connection calls: exactly one, which the person sees when
/// they confirm it. An OAuth sign-in may go to a separate token host as
/// well, shown and confirmed with it, and used for nothing else.
pub const HOSTS_PER_CONNECTION: usize = 1;
/// Most hosts a hosts list may name before the one-host rule.
pub const MAX_HOSTS: usize = 10;
/// Longest secret field, in bytes.
pub const MAX_SECRET_BYTES: usize = 4096;
/// Longest scope or header name, in bytes.
pub const MAX_SETTING_BYTES: usize = 512;
/// Longest field label a person reads, in characters.
pub const MAX_GUIDE_LABEL_CHARS: usize = 80;
/// Longest field instructions a person reads, in characters.
pub const MAX_GUIDE_INSTRUCTIONS_CHARS: usize = 600;
/// Longest help link, in bytes.
pub const MAX_HELP_URL_BYTES: usize = 500;

/// How a connection logs in to its API.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    strum::AsRefStr,
    strum::EnumString,
    strum::Display,
)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum AuthKind {
    /// `Authorization: Bearer <token>`.
    Bearer,
    /// One header of the API's choosing, such as `X-Api-Key: <value>`.
    Header,
    /// HTTP Basic with a username and password.
    Basic,
    /// An OAuth2 password grant at a token URL, then a bearer token.
    OauthPassword,
    /// An OAuth2 client credentials grant at a token URL, then a bearer token.
    OauthClientCredentials,
    /// No login: the secret an app signs what it sends with, so a worker
    /// can check a delivery's signature (`worker.verifySignature`). Never
    /// sent anywhere.
    SigningSecret,
}

impl AuthKind {
    /// Whether the login is exchanged for a token first.
    pub fn uses_token_url(self) -> bool {
        matches!(self, Self::OauthPassword | Self::OauthClientCredentials)
    }
}

/// The parts of a login that are not secret, stored plain so they can be
/// listed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AuthSettings {
    /// How it logs in.
    pub kind: AuthKind,
    /// The header a `header` login is sent in.
    #[serde(default)]
    pub header_name: Option<String>,
    /// Where an OAuth login gets its token: https, on the API host or on a
    /// separate token host, with no login, port, query or fragment.
    #[serde(default)]
    pub token_url: Option<String>,
    /// The OAuth scope to ask for, when the API wants one.
    #[serde(default)]
    pub scope: Option<String>,
}

/// The secret parts of a login. Only ever sealed, or held in memory for the
/// one call that adds it; its `Debug` shows which fields are set, never
/// their values.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Secrets {
    /// A `bearer` token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// A `header` login's value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_value: Option<String>,
    /// A `basic` or `oauth_password` username.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// A `basic` or `oauth_password` password.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    /// An OAuth client id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    /// An OAuth client secret.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    /// A `signing_secret` connection's secret.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signing_secret: Option<String>,
}

impl Secrets {
    /// Overwrite every field. Called when the login is dropped.
    pub(crate) fn wipe(&mut self) {
        use zeroize::Zeroize;
        for value in [
            &mut self.token,
            &mut self.header_value,
            &mut self.username,
            &mut self.password,
            &mut self.client_id,
            &mut self.client_secret,
            &mut self.signing_secret,
        ]
        .into_iter()
        .flatten()
        {
            value.zeroize();
        }
    }
}

/// A login held for one call or one seal, overwritten when dropped.
pub(crate) struct HeldLogin(pub(crate) Secrets);

impl std::ops::Deref for HeldLogin {
    type Target = Secrets;

    fn deref(&self) -> &Secrets {
        &self.0
    }
}

impl Drop for HeldLogin {
    fn drop(&mut self) {
        self.0.wipe();
    }
}

impl fmt::Debug for Secrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let set = |field: &Option<String>| if field.is_some() { "<set>" } else { "<none>" };
        f.debug_struct("Secrets")
            .field("token", &set(&self.token))
            .field("header_value", &set(&self.header_value))
            .field("username", &set(&self.username))
            .field("password", &set(&self.password))
            .field("client_id", &set(&self.client_id))
            .field("client_secret", &set(&self.client_secret))
            .field("signing_secret", &set(&self.signing_secret))
            .finish()
    }
}

/// One secret field of a login.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, strum::AsRefStr, strum::Display,
)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
#[strum(serialize_all = "camelCase")]
pub enum SecretField {
    /// A `bearer` login's secret.
    Token,
    /// A `header` login's secret.
    HeaderValue,
    /// A username.
    Username,
    /// A password.
    Password,
    /// An OAuth client id.
    ClientId,
    /// An OAuth client secret.
    ClientSecret,
    /// A signing secret.
    SigningSecret,
}

/// What the person sees for one field when they enter the login: plain
/// text in the app's own words, written by the AI. Never a secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FieldGuide {
    /// The field.
    pub field: SecretField,
    /// What the app calls it, such as "Client Secret".
    pub label: String,
    /// Where to find it, such as "In the app, open Settings, then
    /// Integrations, and copy the code labeled Client Secret."
    pub instructions: String,
    /// A help page on one of the connection's hosts (https).
    #[serde(default)]
    pub help_url: Option<String>,
}

/// The hash a signature is made with.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SignatureAlgorithm {
    /// HMAC-SHA256.
    #[default]
    Sha256,
}

/// How a signature is written.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SignatureEncoding {
    /// Hexadecimal, either case.
    #[default]
    Hex,
    /// Standard base64.
    Base64,
}

/// Longest body a signature is checked over, in bytes.
pub const MAX_SIGNED_BODY_BYTES: usize = 1024 * 1024;
/// Longest signature header value, in bytes.
pub const MAX_SIGNATURE_BYTES: usize = 1024;

/// A worker asking whether a delivery's signature was made with a
/// connection's signing secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VerifySignature {
    /// The `signing_secret` connection.
    pub connection: Uuid,
    /// The delivery's raw body, exactly as it arrived.
    pub body: String,
    /// The signature header's value.
    pub signature: String,
    /// The hash; sha256 when omitted.
    #[serde(default)]
    pub algo: SignatureAlgorithm,
    /// How the signature is written; hex when omitted.
    #[serde(default)]
    pub encoding: SignatureEncoding,
    /// Text before the signature in the header, such as `sha256=`.
    #[serde(default)]
    pub prefix: Option<String>,
}

/// Whether a signature checked out. Never says why not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignatureVerdict {
    /// Whether the signature was made with the connection's secret over
    /// the body.
    pub valid: bool,
}

/// How a "Test the connection" call went, without anything the API said.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum TestOutcome {
    /// The API took the login.
    Connected,
    /// The API refused the login.
    Refused,
    /// The API answered, but not with success.
    Unexpected,
    /// The API could not be reached.
    Unreachable,
    /// No login was entered yet.
    NotReady,
    /// What it may use (and where it signs in) is not confirmed yet.
    NotConfirmed,
    /// The connection has no test path to read.
    NotConfigured,
    /// The API's answer carried this connection's login, so none of it was
    /// shown (`FetchError::LoginEchoed`). Not that the API was unreachable.
    LoginEchoed,
}

/// A team's settings for custom connections.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct TeamConnectionSettings {
    /// Whether this host lets members make connections at all
    /// (`CUSTOM_CONNECTIONS_FOR_ALL`); when not, only owners and admins do
    /// and there is nothing to choose.
    pub members_can_be_allowed: bool,
    /// Whether members who are not owners or admins may make connections:
    /// the team's choice, on until an owner or admin turns it off. Always
    /// false when the host does not allow it.
    pub members_may_create: bool,
}

/// A test's answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ConnectionTest {
    /// How it went.
    pub outcome: TestOutcome,
    /// Why the sign-in host refused the login, when it said so in the
    /// OAuth error form.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sign_in: Option<SignInRefusal>,
}

/// The OAuth `error` a token request was refused with
/// (RFC 6749 section 5.2). Any other value is `Other`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum SignInReason {
    /// The username or password (or other grant) is wrong.
    InvalidGrant,
    /// The client id or secret is not known.
    InvalidClient,
    /// The scope was refused.
    InvalidScope,
    /// The client may not sign in this way.
    UnauthorizedClient,
    /// The host does not take this kind of sign-in.
    UnsupportedGrantType,
    /// The request is missing something or malformed.
    InvalidRequest,
    /// Another error value.
    Other,
}

impl SignInReason {
    /// The reason for an OAuth `error` value.
    pub fn from_error(error: &str) -> Self {
        match error {
            "invalid_grant" => Self::InvalidGrant,
            "invalid_client" => Self::InvalidClient,
            "invalid_scope" => Self::InvalidScope,
            "unauthorized_client" => Self::UnauthorizedClient,
            "unsupported_grant_type" => Self::UnsupportedGrantType,
            "invalid_request" => Self::InvalidRequest,
            _ => Self::Other,
        }
    }

    /// The value as logged and shown.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidGrant => "invalid_grant",
            Self::InvalidClient => "invalid_client",
            Self::InvalidScope => "invalid_scope",
            Self::UnauthorizedClient => "unauthorized_client",
            Self::UnsupportedGrantType => "unsupported_grant_type",
            Self::InvalidRequest => "invalid_request",
            Self::Other => "other",
        }
    }

    /// What it means, in plain words.
    fn plain(self) -> &'static str {
        match self {
            Self::InvalidGrant => "the username or password is wrong",
            Self::InvalidClient => "it does not know this client id or secret",
            Self::InvalidScope => "it refused the scope",
            Self::UnauthorizedClient => "this client may not sign in this way",
            Self::UnsupportedGrantType => "it does not take this kind of sign-in",
            Self::InvalidRequest => "the sign-in request is missing something it needs",
            Self::Other => "it refused the sign-in",
        }
    }
}

/// Why a sign-in host refused a token request: its OAuth `error` and, when
/// the description starts with one, an ADFS (`MSIS`) or Entra (`AADSTS`)
/// code. Never the description's text or anything else it answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SignInRefusal {
    /// The OAuth error.
    pub reason: SignInReason,
    /// The ADFS or Entra code, such as `MSIS9659`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

/// Longest code kept: the prefix and up to this many digits.
const MAX_SIGN_IN_CODE_DIGITS: usize = 8;

impl SignInRefusal {
    /// The refusal a token response's body states, or `None` when it is not
    /// an OAuth error object.
    pub fn from_body(body: &[u8]) -> Option<Self> {
        let body: serde_json::Value = serde_json::from_slice(body).ok()?;
        let reason = SignInReason::from_error(body.get("error")?.as_str()?);
        let code = body
            .get("error_description")
            .and_then(serde_json::Value::as_str)
            .and_then(sign_in_code);
        Some(Self { reason, code })
    }
}

/// The code `description` starts with, when it matches
/// `^(MSIS|AADSTS)\d+`; nothing after the digits is kept.
fn sign_in_code(description: &str) -> Option<String> {
    let prefix = ["MSIS", "AADSTS"]
        .into_iter()
        .find(|prefix| description.starts_with(prefix))?;
    let digits: String = description[prefix.len()..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    if digits.is_empty() || digits.len() > MAX_SIGN_IN_CODE_DIGITS {
        return None;
    }
    Some(format!("{prefix}{digits}"))
}

impl std::fmt::Display for SignInRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({}", self.reason.plain(), self.reason.as_str())?;
        if let Some(code) = &self.code {
            write!(f, ", {code}")?;
        }
        write!(f, ")")
    }
}

/// Something a connection may read: GET or HEAD to a path template such as
/// `/loans/{id}`, and what that is in plain words.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadPath {
    /// The path template: literal segments and `{name}` placeholders, each
    /// placeholder one segment.
    pub path: String,
    /// What it reads in plain words, such as "Look up a loan's conditions".
    pub description: String,
}

/// A change a connection may make: one method on one path template, what it
/// does in plain words, and whether it reaches people (texts, emails or
/// calls anyone). One that reaches people is never run.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WriteOperation {
    /// POST, PUT, PATCH or DELETE.
    pub method: FetchMethod,
    /// The path template.
    pub path: String,
    /// What it does in plain words, such as "Mark a loan condition cleared".
    pub description: String,
    /// Whether it messages, emails, texts or calls anyone.
    pub reaches_people: bool,
}

/// What an owner or admin confirmed a connection may read and change.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConnectionAccess {
    /// What it may read; each one of those proposed.
    #[serde(default)]
    pub read_paths: Vec<ReadPath>,
    /// The changes it may make; each one of those proposed.
    #[serde(default)]
    pub operations: Vec<WriteOperation>,
    /// The separate host the sign-in goes to, exactly as the person was
    /// shown it, or none when it goes to the API host. A confirmation for
    /// another token host than the stored one is refused.
    #[serde(default)]
    pub token_host: Option<String>,
}

/// A stored connection, without its login.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomConnection {
    /// Its id.
    pub id: Uuid,
    /// The team it belongs to.
    pub team_id: Uuid,
    /// Its name.
    pub name: String,
    /// The exact hostnames calls may go to; the first is the default.
    pub hosts: Vec<String>,
    /// How it logs in.
    pub auth: AuthSettings,
    /// The host of its OAuth token URL when that is not the API host. Only
    /// the token request goes there; a call never does. Changing it
    /// un-confirms the connection.
    pub token_host: Option<String>,
    /// The only things it reads: GET or HEAD to these path templates.
    pub read_paths: Vec<ReadPath>,
    /// The only changes it makes: these declared operations.
    pub operations: Vec<WriteOperation>,
    /// Whether an owner or admin confirmed `read_paths` and `operations` on
    /// the connect page. Until then nothing is called through it.
    pub access_confirmed: bool,
    /// What the person sees for each field of the login.
    pub field_guides: Vec<FieldGuide>,
    /// A harmless path "Test the connection" reads on the first host.
    pub test_path: Option<String>,
    /// Bumped each time the login is replaced.
    pub secret_version: i32,
    /// Who made it, while they exist.
    pub created_by: Option<String>,
    /// When it was made.
    pub created_at: DateTime<Utc>,
    /// When it last changed.
    pub updated_at: DateTime<Utc>,
}

/// A connection as it is stored: its sealed login, when one was entered.
#[derive(Clone, PartialEq, Eq)]
pub struct StoredConnection {
    /// The connection.
    pub connection: CustomConnection,
    /// The sealed login.
    pub sealed: Option<Vec<u8>>,
}

impl fmt::Debug for StoredConnection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredConnection")
            .field("connection", &self.connection)
            .field("sealed", &self.sealed.as_ref().map(|_| "<sealed>"))
            .finish()
    }
}

/// A connection to make.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct NewConnection {
    /// A short name, such as "Lender API".
    pub name: String,
    /// The exact https hostnames calls may go to; the first is the default.
    pub hosts: Vec<String>,
    /// How it logs in, without the secrets.
    pub auth: AuthSettings,
    /// What it may read, proposed for the person to confirm.
    #[serde(default)]
    pub read_paths: Vec<ReadPath>,
    /// The changes it may make, proposed for the person to confirm.
    #[serde(default)]
    pub operations: Vec<WriteOperation>,
    /// What the person sees for each field of the login.
    #[serde(default)]
    pub field_guides: Vec<FieldGuide>,
    /// A harmless path "Test the connection" reads on the first host.
    #[serde(default)]
    pub test_path: Option<String>,
}

/// A connection as owners see it: never its login, only which parts of it
/// are set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ConnectionSummary {
    /// Its id.
    pub id: Uuid,
    /// Its name.
    pub name: String,
    /// The hostnames calls may go to.
    pub hosts: Vec<String>,
    /// How it logs in.
    pub auth_kind: AuthKind,
    /// The header a `header` login is sent in.
    pub header_name: Option<String>,
    /// Where an OAuth login gets its token.
    pub token_url: Option<String>,
    /// The separate host the sign-in is sent to, when it is not the API
    /// host; confirmed with what the connection reads and changes.
    pub token_host: Option<String>,
    /// The OAuth scope asked for.
    pub scope: Option<String>,
    /// What it may read.
    pub read_paths: Vec<ReadPath>,
    /// The changes it may make.
    pub operations: Vec<WriteOperation>,
    /// Whether an owner or admin confirmed what it reads and changes, and
    /// where it signs in.
    pub access_confirmed: bool,
    /// Whether the login was entered.
    pub has_secret: bool,
    /// What the person sees for each field of the login.
    pub field_guides: Vec<FieldGuide>,
    /// Whether "Test the connection" can run.
    pub testable: bool,
    /// When it was made.
    pub created_at: DateTime<Utc>,
    /// When it last changed.
    pub updated_at: DateTime<Utc>,
}

/// A new connection and the path where a person enters its login.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct CreatedConnection {
    /// The connection.
    pub connection: ConnectionSummary,
    /// The workspace path where a person types the login, in their own
    /// session: `/app/connect/custom/<id>`.
    pub secrets_path: String,
}

/// The workspace path where a person enters `id`'s login.
pub fn secrets_path(id: Uuid) -> String {
    format!("/app/connect/custom/{id}")
}

/// Why a connection request was refused or failed.
#[derive(Debug, thiserror::Error)]
pub enum ConnectionError {
    /// No such connection on the caller's team.
    #[error("no such connection")]
    NotFound,
    /// Only a team's owners and admins manage its connections.
    #[error("only a team owner or admin can manage custom connections")]
    Forbidden,
    /// The caller is on no team.
    #[error("custom connections belong to a team, and you are not on one")]
    NoTeam,
    /// The team already has a connection with this name.
    #[error("this team already has a connection named {0:?}")]
    NameTaken(String),
    /// The request is malformed; the text is safe to show.
    #[error("{0}")]
    Invalid(String),
    /// Something else failed.
    #[error("internal error: {0:?}")]
    Internal(rootcause::Report),
}

/// The methods a fetch may use.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    strum::AsRefStr,
    strum::EnumString,
    strum::Display,
)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "UPPERCASE")]
#[strum(serialize_all = "UPPERCASE", ascii_case_insensitive)]
pub enum FetchMethod {
    /// GET.
    Get,
    /// HEAD.
    Head,
    /// POST; only as a declared operation.
    Post,
    /// PUT; only as a declared operation.
    Put,
    /// PATCH; only as a declared operation.
    Patch,
    /// DELETE; only as a declared operation.
    Delete,
}

impl FetchMethod {
    /// Whether the method only reads.
    pub fn reads_only(self) -> bool {
        matches!(self, Self::Get | Self::Head)
    }
}

/// A worker's call through a connection, as the run route takes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FetchRequest {
    /// The connection.
    pub connection: Uuid,
    /// GET when omitted.
    #[serde(default)]
    pub method: Option<FetchMethod>,
    /// The path on the host, starting with `/`; never a full URL.
    pub path: String,
    /// One of the connection's hosts; the first when omitted.
    #[serde(default)]
    pub host: Option<String>,
    /// Query parameters, as name to text, number or boolean.
    #[serde(default)]
    pub query: Option<serde_json::Map<String, Value>>,
    /// Extra headers. Authorization, Cookie, Host and the login's own
    /// header are dropped.
    #[serde(default)]
    pub headers: Option<serde_json::Map<String, Value>>,
    /// A JSON body, or text sent as is.
    #[serde(default)]
    pub body: Option<Value>,
}

/// What a fetch answers the worker.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchResponse {
    /// The HTTP status.
    pub status: u16,
    /// The response's headers; only `content-type`.
    pub headers: serde_json::Map<String, Value>,
    /// The body parsed as JSON, when it is JSON.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub json: Option<Value>,
    /// The body as text, when it is not JSON.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// Why a fetch was refused or failed, as a class that never carries a
/// secret, a URL path or a response body.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FetchError {
    /// No such connection on the worker's team.
    #[error("connection_not_found: this connection does not exist on this team")]
    NotFound,
    /// The connection's login was never entered.
    #[error("not_ready: a person must enter this connection's login in the workspace first")]
    NotReady,
    /// The host is not one of the connection's, or not a public address.
    #[error("host_not_allowed: {0}")]
    HostNotAllowed(String),
    /// The call is not one the connection declares.
    #[error("not_declared: {0}")]
    Undeclared(String),
    /// The declared operation reaches people.
    #[error(
        "Nothing was sent. Messaging or texting people through a custom connection isn't available."
    )]
    ReachesPeople,
    /// No owner or admin confirmed what the connection may do yet.
    #[error(
        "not_confirmed: a team owner or admin must confirm what this connection may read and change first"
    )]
    NotConfirmed,
    /// The request is malformed.
    #[error("invalid: {0}")]
    Invalid(String),
    /// The login was refused or a token could not be had.
    #[error("auth_failed: the API refused this connection's login")]
    AuthFailed,
    /// The sign-in host refused the token request and said why.
    #[error("auth_failed: the sign-in host refused this connection's login: {0}")]
    SignInRefused(SignInRefusal),
    /// The connection's per-minute call limit was reached.
    #[error(
        "rate_limited: this connection reached its limit of {0} calls a minute; try again next minute"
    )]
    RateLimited(i32),
    /// The connection's daily call limit was reached.
    #[error("This connection has reached today's limit; it resets at midnight UTC.")]
    DailyLimit,
    /// The connection reaches a messaging, email or telephony API.
    #[error("Sending messages through this app isn't available from a custom connection.")]
    MessagingHost,
    /// The API did not answer in time.
    #[error("timeout: the API did not answer in time")]
    Timeout,
    /// The response was larger than allowed.
    #[error("too_large: the API's response was larger than {0} bytes")]
    TooLarge(usize),
    /// The API could not be reached.
    #[error("unreachable: the API could not be reached")]
    Unreachable,
    /// The API's answer carried this connection's login, in some form. The
    /// whole answer is withheld; a fixed message, never a part of it.
    #[error(
        "login_echoed: the app's answer contained this connection's login, so none of it is shown. If this was a change, it may have been made"
    )]
    LoginEchoed,
    /// Something on our side failed.
    #[error("internal: this call could not be made right now")]
    Internal,
}

impl FetchError {
    /// The class logged and shown first.
    pub fn class(&self) -> &'static str {
        match self {
            Self::NotFound => "connection_not_found",
            Self::NotReady => "not_ready",
            Self::HostNotAllowed(_) => "host_not_allowed",
            Self::Undeclared(_) => "not_declared",
            Self::ReachesPeople => "reaches_people",
            Self::NotConfirmed => "not_confirmed",
            Self::Invalid(_) => "invalid",
            Self::AuthFailed | Self::SignInRefused(_) => "auth_failed",
            Self::RateLimited(_) => "rate_limited",
            Self::DailyLimit => "daily_limit",
            Self::MessagingHost => "messaging_host",
            Self::Timeout => "timeout",
            Self::TooLarge(_) => "too_large",
            Self::Unreachable => "unreachable",
            Self::LoginEchoed => "login_echoed",
            Self::Internal => "internal",
        }
    }
}
