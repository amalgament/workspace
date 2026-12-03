//! The owner-facing use cases: make, list, replace the login of, and delete
//! a team's connections. Only the team's owners and admins reach them,
//! unless the host lets members make connections
//! ([`ConnectionServiceImpl::with_members_creating`]): then any member makes
//! one and sees the team's, its creator manages it like an owner, and only
//! an owner or admin confirms what it may read and change, which is what
//! lets anyone on the team use it.

#[cfg(test)]
mod test;

use std::sync::Arc;

use chrono::Utc;
use macro_user_id::user_id::MacroUserIdStr;
use uuid::Uuid;

use super::access::check_access;
use super::echo::{MIN_LOGIN_BYTES, PLACEHOLDER_PASSWORD_BELOW, is_key_username};
use super::hosts::{
    MESSAGING_HOST_REFUSAL, build_url, check_token_url, is_messaging_host, normalize_host,
    normalize_hosts,
};
use super::models::{
    AuthKind, AuthSettings, ConnectionAccess, ConnectionError, ConnectionSummary, ConnectionTest,
    CreatedConnection, CustomConnection, FetchError, FieldGuide, HOSTS_PER_CONNECTION, HeldLogin,
    MAX_GUIDE_INSTRUCTIONS_CHARS, MAX_GUIDE_LABEL_CHARS, MAX_HELP_URL_BYTES, MAX_NAME_CHARS,
    MAX_SECRET_BYTES, MAX_SETTING_BYTES, NewConnection, SecretField, Secrets, StoredConnection,
    TeamConnectionSettings, TestOutcome, secrets_path,
};
use super::ports::{
    ConnectionFetch, ConnectionRepo, ConnectionService, InsertOutcome, SecretSealer, TeamRoles,
};

/// Headers a `header` login may not be sent in: the transport sets them.
const RESERVED_HEADERS: [&str; 9] = [
    "cookie",
    "host",
    "content-length",
    "content-type",
    "transfer-encoding",
    "connection",
    "proxy-authorization",
    "te",
    "upgrade",
];

/// What a connection with more than one API host is told.
pub const ONE_HOST_REFUSAL: &str =
    "a connection calls exactly one host; an OAuth sign-in on another host goes in its token URL";

/// What a confirmation for another token host than the stored one is told:
/// the page the person read is out of date.
pub const TOKEN_HOST_CHANGED_REFUSAL: &str =
    "where this connection signs in has changed; reload the page and confirm again";

/// Most custom connections one team keeps.
pub const MAX_TEAM_CONNECTIONS: usize = 25;

/// What a team at its connection limit is told.
pub const TEAM_CONNECTIONS_REFUSAL: &str =
    "This team already has 25 custom connections. Remove one it no longer uses, then try again.";

/// The context a connection's login is sealed under, so a sealed login
/// copied to another row or team never opens.
pub fn seal_context(team: Uuid, id: Uuid) -> Vec<u8> {
    format!("custom-connection:v1:{team}:{id}").into_bytes()
}

/// A connection as owners see it.
pub fn summary(stored: &StoredConnection) -> ConnectionSummary {
    let connection = &stored.connection;
    ConnectionSummary {
        id: connection.id,
        name: connection.name.clone(),
        hosts: connection.hosts.clone(),
        auth_kind: connection.auth.kind,
        header_name: connection.auth.header_name.clone(),
        token_url: connection.auth.token_url.clone(),
        token_host: connection.token_host.clone(),
        scope: connection.auth.scope.clone(),
        read_paths: connection.read_paths.clone(),
        operations: connection.operations.clone(),
        access_confirmed: connection.access_confirmed,
        has_secret: stored.sealed.is_some(),
        field_guides: connection.field_guides.clone(),
        testable: connection.test_path.is_some(),
        created_at: connection.created_at,
        updated_at: connection.updated_at,
    }
}

/// Refuse a request made from a page that showed another sign-in host than
/// the stored one: a confirmation or a login is only for the hosts the
/// person read.
fn check_shown_token_host(
    shown: Option<&str>,
    stored: Option<&str>,
) -> Result<(), ConnectionError> {
    let shown = shown
        .map(str::trim)
        .filter(|host| !host.is_empty())
        .map(normalize_host)
        .transpose()
        .map_err(ConnectionError::Invalid)?;
    if shown.as_deref() != stored {
        return Err(ConnectionError::Invalid(
            TOKEN_HOST_CHANGED_REFUSAL.to_owned(),
        ));
    }
    Ok(())
}

fn internal(error: impl std::error::Error + Send + Sync + 'static) -> ConnectionError {
    ConnectionError::Internal(rootcause::Report::new(error).into_dynamic())
}

fn check_name(name: &str) -> Result<String, ConnectionError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
        return Err(ConnectionError::Invalid(format!(
            "a connection name is 1 to {MAX_NAME_CHARS} characters"
        )));
    }
    Ok(name.to_owned())
}

/// A setting with no control characters, trimmed, or `None` when blank.
fn setting(value: Option<&str>, what: &str) -> Result<Option<String>, ConnectionError> {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    if value.len() > MAX_SETTING_BYTES || value.chars().any(char::is_control) {
        return Err(ConnectionError::Invalid(format!(
            "the {what} is at most {MAX_SETTING_BYTES} bytes, on one line"
        )));
    }
    Ok(Some(value.to_owned()))
}

/// The login's settings as stored, once they fit its kind and API host, and
/// the separate token host its OAuth token URL is on, if any.
pub fn check_settings(
    auth: &AuthSettings,
    api_host: &str,
) -> Result<(AuthSettings, Option<String>), ConnectionError> {
    let header_name = setting(auth.header_name.as_deref(), "header name")?;
    let token_url = setting(auth.token_url.as_deref(), "token URL")?;
    let scope = setting(auth.scope.as_deref(), "scope")?;
    let header_name = match (auth.kind, header_name) {
        (AuthKind::Header, Some(name)) => {
            let lower = name.to_ascii_lowercase();
            if !lower
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                || RESERVED_HEADERS.contains(&lower.as_str())
            {
                return Err(ConnectionError::Invalid(format!(
                    "{name} cannot carry a login; use a header such as X-Api-Key"
                )));
            }
            Some(name)
        }
        (AuthKind::Header, None) => {
            return Err(ConnectionError::Invalid(
                "a header login needs the header's name, such as X-Api-Key".to_owned(),
            ));
        }
        (_, Some(_)) => {
            return Err(ConnectionError::Invalid(
                "only a header login has a header name".to_owned(),
            ));
        }
        (_, None) => None,
    };
    let (token_url, token_host) = match (auth.kind.uses_token_url(), token_url) {
        (true, Some(url)) => {
            let checked = check_token_url(&url, api_host).map_err(ConnectionError::Invalid)?;
            (Some(checked.url.to_string()), checked.token_host)
        }
        (true, None) => {
            return Err(ConnectionError::Invalid(
                "an OAuth login needs its token URL".to_owned(),
            ));
        }
        (false, Some(_)) => {
            return Err(ConnectionError::Invalid(
                "only an OAuth login has a token URL".to_owned(),
            ));
        }
        (false, None) => (None, None),
    };
    if scope.is_some() && !auth.kind.uses_token_url() {
        return Err(ConnectionError::Invalid(
            "only an OAuth login has a scope".to_owned(),
        ));
    }
    Ok((
        AuthSettings {
            kind: auth.kind,
            header_name,
            token_url,
            scope,
        },
        token_host,
    ))
}

/// The fields a login kind needs, and those it may also have.
pub fn kind_fields(kind: AuthKind) -> (&'static [SecretField], &'static [SecretField]) {
    match kind {
        AuthKind::Bearer => (&[SecretField::Token], &[]),
        AuthKind::Header => (&[SecretField::HeaderValue], &[]),
        AuthKind::Basic => (&[SecretField::Username, SecretField::Password], &[]),
        AuthKind::OauthPassword => (
            &[
                SecretField::Username,
                SecretField::Password,
                SecretField::ClientId,
            ],
            &[SecretField::ClientSecret],
        ),
        AuthKind::OauthClientCredentials => {
            (&[SecretField::ClientId, SecretField::ClientSecret], &[])
        }
        AuthKind::SigningSecret => (&[SecretField::SigningSecret], &[]),
    }
}

/// Plain text a person reads: trimmed, within `max` characters, with no
/// markup, link or control character (a newline is allowed in `multiline`).
fn plain_text(
    value: &str,
    max: usize,
    what: &str,
    multiline: bool,
) -> Result<String, ConnectionError> {
    let value = value.trim();
    let lower = value.to_ascii_lowercase();
    let bad_char = value
        .chars()
        .any(|c| c == '<' || c == '>' || (c.is_control() && !(multiline && c == '\n')));
    if value.is_empty()
        || value.chars().count() > max
        || bad_char
        || lower.contains("://")
        || lower.contains("www.")
        || lower.contains("](")
    {
        return Err(ConnectionError::Invalid(format!(
            "the {what} is plain text of 1 to {max} characters, with no links or markup"
        )));
    }
    Ok(value.to_owned())
}

/// What the person sees for each field, once it fits the login kind: plain
/// text, one guide per field the kind uses, and a help page only on one of
/// the connection's hosts.
pub fn check_guides(
    kind: AuthKind,
    guides: &[FieldGuide],
    hosts: &[String],
) -> Result<Vec<FieldGuide>, ConnectionError> {
    let (required, optional) = kind_fields(kind);
    let mut checked: Vec<FieldGuide> = Vec::with_capacity(guides.len());
    for guide in guides {
        if !required.contains(&guide.field) && !optional.contains(&guide.field) {
            return Err(ConnectionError::Invalid(format!(
                "a {kind} login has no {} field",
                guide.field
            )));
        }
        if checked.iter().any(|seen| seen.field == guide.field) {
            return Err(ConnectionError::Invalid(format!(
                "the {} field is described twice",
                guide.field
            )));
        }
        let help_url = guide
            .help_url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .map(|url| check_help_url(url, hosts))
            .transpose()?;
        checked.push(FieldGuide {
            field: guide.field,
            label: plain_text(&guide.label, MAX_GUIDE_LABEL_CHARS, "field label", false)?,
            instructions: plain_text(
                &guide.instructions,
                MAX_GUIDE_INSTRUCTIONS_CHARS,
                "field instructions",
                true,
            )?,
            help_url,
        });
    }
    Ok(checked)
}

/// A help page link, once it is plain https on one of `hosts`.
fn check_help_url(url: &str, hosts: &[String]) -> Result<String, ConnectionError> {
    let refused = || {
        ConnectionError::Invalid(
            "a help link must be an https page on one of the connection's hosts".to_owned(),
        )
    };
    if url.len() > MAX_HELP_URL_BYTES {
        return Err(refused());
    }
    let parsed = url::Url::parse(url).map_err(|_| refused())?;
    let host = parsed
        .host_str()
        .map(normalize_host)
        .transpose()
        .map_err(|_| refused())?;
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
        || !host.is_some_and(|host| hosts.contains(&host))
    {
        return Err(refused());
    }
    Ok(parsed.to_string())
}

/// The test path as stored, once a GET to it on the first host is a valid
/// call.
pub fn check_test_path(
    path: Option<&str>,
    hosts: &[String],
) -> Result<Option<String>, ConnectionError> {
    let Some(path) = path.map(str::trim).filter(|path| !path.is_empty()) else {
        return Ok(None);
    };
    build_url(hosts, None, path, None)
        .map_err(|error| ConnectionError::Invalid(format!("the test path: {error}")))?;
    if crm::domain::dnd::outside::looks_like_send(path) {
        return Err(ConnectionError::Invalid(
            "the test path must only read from the app".to_owned(),
        ));
    }
    Ok(Some(path.to_owned()))
}

/// The login fields that are credentials of their own, held to
/// [`MIN_LOGIN_BYTES`].
const CREDENTIAL_FIELDS: [&str; 4] = ["token", "headerValue", "clientSecret", "signingSecret"];

/// Refuse a login that does not fit its kind: every field it needs, and no
/// field it does not use. Values must fit on one header line, and a
/// credential of its own is at least [`MIN_LOGIN_BYTES`].
pub fn check_secrets(kind: AuthKind, secrets: &Secrets) -> Result<(), ConnectionError> {
    let fields = [
        ("token", &secrets.token),
        ("headerValue", &secrets.header_value),
        ("username", &secrets.username),
        ("password", &secrets.password),
        ("clientId", &secrets.client_id),
        ("clientSecret", &secrets.client_secret),
        ("signingSecret", &secrets.signing_secret),
    ];
    let (required, optional): (&[&str], &[&str]) = match kind {
        AuthKind::Bearer => (&["token"], &[]),
        AuthKind::Header => (&["headerValue"], &[]),
        AuthKind::Basic => (&["username", "password"], &[]),
        AuthKind::OauthPassword => (&["username", "password", "clientId"], &["clientSecret"]),
        AuthKind::OauthClientCredentials => (&["clientId", "clientSecret"], &[]),
        AuthKind::SigningSecret => (&["signingSecret"], &[]),
    };
    for (name, value) in fields {
        match value {
            Some(value) => {
                if !required.contains(&name) && !optional.contains(&name) {
                    return Err(ConnectionError::Invalid(format!(
                        "a {kind} login has no {name}"
                    )));
                }
                if value.is_empty()
                    || value.len() > MAX_SECRET_BYTES
                    || value.chars().any(char::is_control)
                {
                    return Err(ConnectionError::Invalid(format!(
                        "{name} is 1 to {MAX_SECRET_BYTES} bytes, on one line"
                    )));
                }
                // A credential of its own this short would match ordinary
                // text, so any answer would be withheld as carrying it
                // (`echo`). Usernames and passwords are not held to it: a
                // key sent as the username often has a placeholder password.
                if CREDENTIAL_FIELDS.contains(&name) && value.len() < MIN_LOGIN_BYTES {
                    return Err(ConnectionError::Invalid(format!(
                        "{name} is at least {MIN_LOGIN_BYTES} bytes"
                    )));
                }
            }
            None if required.contains(&name) => {
                return Err(ConnectionError::Invalid(format!(
                    "a {kind} login needs {name}"
                )));
            }
            None => {}
        }
    }
    // A password is at least 8 bytes, so it can be told apart from ordinary
    // words in an answer (`echo`). The one exception is Basic with an API
    // key as the username and a placeholder password of 1 to 3 characters:
    // the username is then the credential, and is watched.
    if let Some(password) = &secrets.password
        && password.len() < MIN_LOGIN_BYTES
    {
        let placeholder = kind == AuthKind::Basic
            && password.len() < PLACEHOLDER_PASSWORD_BELOW
            && secrets.username.as_deref().is_some_and(is_key_username);
        if !placeholder {
            return Err(ConnectionError::Invalid(format!(
                "password is at least {MIN_LOGIN_BYTES} bytes, or 1 to 3 when the username is the app's own secret code"
            )));
        }
    }
    Ok(())
}

/// The owner-facing service over its repository, team roles and sealer.
pub struct ConnectionServiceImpl<Repo, Roles> {
    repo: Repo,
    roles: Roles,
    sealer: Arc<dyn SecretSealer>,
    fetch: Option<Arc<dyn ConnectionFetch>>,
    /// Whether members make connections; `None` follows the process's
    /// switch ([`allow_members_creating`]).
    members_create: Option<bool>,
}

/// The process's switch for members making connections
/// (`CUSTOM_CONNECTIONS_FOR_ALL`), set once at startup by the host that
/// serves the calls; off until then.
static MEMBERS_CREATING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Let members make connections in this process: every service built
/// without [`ConnectionServiceImpl::with_members_creating`] follows it.
pub fn allow_members_creating() {
    MEMBERS_CREATING.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Whether this process lets members make connections.
#[must_use]
pub fn members_creating_allowed() -> bool {
    MEMBERS_CREATING.load(std::sync::atomic::Ordering::Relaxed)
}

impl<Repo, Roles> ConnectionServiceImpl<Repo, Roles> {
    /// The service. Hosts that never store a login wire
    /// [`super::ports::NoSealer`].
    pub fn new(repo: Repo, roles: Roles, sealer: Arc<dyn SecretSealer>) -> Self {
        Self {
            repo,
            roles,
            sealer,
            fetch: None,
            members_create: None,
        }
    }

    /// The same service, letting any member of a team make a connection
    /// (`CUSTOM_CONNECTIONS_FOR_ALL`). Its creator then replaces its login,
    /// tests it, changes its sign-in address and deletes it; confirming
    /// what it may read and change stays with the team's owners and admins.
    #[must_use]
    pub fn with_members_creating(mut self, on: bool) -> Self {
        self.members_create = Some(on);
        self
    }

    /// Whether members make connections here: this service's own setting,
    /// else the process's switch.
    fn members_on(&self) -> bool {
        self.members_create.unwrap_or_else(members_creating_allowed)
    }

    /// The same service, testing connections through `fetch`. Without it,
    /// a test answers that the connection cannot be reached.
    #[must_use]
    pub fn with_fetch(mut self, fetch: Arc<dyn ConnectionFetch>) -> Self {
        self.fetch = Some(fetch);
        self
    }
}

/// A test call's outcome, from the status alone.
fn test_outcome(result: &Result<u16, FetchError>) -> TestOutcome {
    match result {
        Ok(status) if (200..300).contains(status) => TestOutcome::Connected,
        Ok(401 | 403) | Err(FetchError::AuthFailed | FetchError::SignInRefused(_)) => {
            TestOutcome::Refused
        }
        Ok(_) => TestOutcome::Unexpected,
        Err(FetchError::NotReady) => TestOutcome::NotReady,
        Err(FetchError::NotConfirmed) => TestOutcome::NotConfirmed,
        Err(FetchError::LoginEchoed) => TestOutcome::LoginEchoed,
        Err(_) => TestOutcome::Unreachable,
    }
}

impl<Repo: ConnectionRepo, Roles: TeamRoles> ConnectionServiceImpl<Repo, Roles> {
    /// The team `user` manages.
    async fn managed_team(&self, user: &MacroUserIdStr<'_>) -> Result<Uuid, ConnectionError> {
        let standing = self
            .roles
            .standing(user)
            .await
            .map_err(ConnectionError::Internal)?
            .ok_or(ConnectionError::NoTeam)?;
        if !standing.manages {
            return Err(ConnectionError::Forbidden);
        }
        Ok(standing.team)
    }

    /// `user`'s team, whose connections they may see: any team they
    /// manage, or any team at all when members make connections.
    async fn member_team(&self, user: &MacroUserIdStr<'_>) -> Result<Uuid, ConnectionError> {
        if !self.members_on() {
            return self.managed_team(user).await;
        }
        Ok(self
            .roles
            .standing(user)
            .await
            .map_err(ConnectionError::Internal)?
            .ok_or(ConnectionError::NoTeam)?
            .team)
    }

    /// `user`'s team, when they may make a connection on it: any team they
    /// manage, or, when members make connections, any team whose owners and
    /// admins did not turn that off.
    async fn creating_team(
        &self,
        user: &MacroUserIdStr<'_>,
    ) -> Result<(Uuid, bool), ConnectionError> {
        if !self.members_on() {
            return Ok((self.managed_team(user).await?, false));
        }
        let standing = self
            .roles
            .standing(user)
            .await
            .map_err(ConnectionError::Internal)?
            .ok_or(ConnectionError::NoTeam)?;
        if !standing.manages
            && !self
                .repo
                .members_may_create(standing.team)
                .await
                .map_err(internal)?
        {
            return Err(ConnectionError::Forbidden);
        }
        Ok((standing.team, !standing.manages))
    }

    /// The settings `team` has, as this host offers them.
    async fn settings_of(&self, team: Uuid) -> Result<TeamConnectionSettings, ConnectionError> {
        Ok(TeamConnectionSettings {
            members_can_be_allowed: self.members_on(),
            members_may_create: self.members_on()
                && self.repo.members_may_create(team).await.map_err(internal)?,
        })
    }

    /// Connection `id` of `user`'s team, when `user` may manage it: an owner
    /// or admin always, its creator when members make connections.
    async fn managed_connection(
        &self,
        user: &MacroUserIdStr<'_>,
        id: Uuid,
    ) -> Result<(Uuid, StoredConnection), ConnectionError> {
        let standing = self
            .roles
            .standing(user)
            .await
            .map_err(ConnectionError::Internal)?
            .ok_or(ConnectionError::NoTeam)?;
        if !standing.manages && !self.members_on() {
            return Err(ConnectionError::Forbidden);
        }
        let stored = self.team_connection(standing.team, id).await?;
        let created_it = stored.connection.created_by.as_deref() == Some(user.as_ref());
        if !standing.manages && !created_it {
            return Err(ConnectionError::Forbidden);
        }
        Ok((standing.team, stored))
    }

    /// The team's connection `id`.
    async fn team_connection(
        &self,
        team: Uuid,
        id: Uuid,
    ) -> Result<StoredConnection, ConnectionError> {
        self.repo
            .get(id)
            .await
            .map_err(internal)?
            .filter(|stored| stored.connection.team_id == team)
            .ok_or(ConnectionError::NotFound)
    }

    async fn seal(
        &self,
        team: Uuid,
        id: Uuid,
        secrets: &Secrets,
    ) -> Result<Vec<u8>, ConnectionError> {
        let plaintext = zeroize::Zeroizing::new(serde_json::to_vec(secrets).map_err(internal)?);
        self.sealer
            .seal(&seal_context(team, id), &plaintext)
            .await
            .map_err(ConnectionError::Internal)
    }
}

impl<Repo: ConnectionRepo, Roles: TeamRoles> ConnectionService
    for ConnectionServiceImpl<Repo, Roles>
{
    #[tracing::instrument(
        name = "custom_connections.create",
        skip_all,
        fields(connection_id),
        err
    )]
    async fn create(
        &self,
        user: &MacroUserIdStr<'static>,
        request: NewConnection,
        secrets: Option<Secrets>,
    ) -> Result<CreatedConnection, ConnectionError> {
        // Overwritten once sealed, refused or not.
        let secrets = secrets.map(HeldLogin);
        let (team, by_member) = self.creating_team(user).await?;
        let name = check_name(&request.name)?;
        let hosts = normalize_hosts(&request.hosts).map_err(ConnectionError::Invalid)?;
        if hosts.len() != HOSTS_PER_CONNECTION {
            return Err(ConnectionError::Invalid(ONE_HOST_REFUSAL.to_owned()));
        }
        if hosts.iter().any(|host| is_messaging_host(host)) {
            return Err(ConnectionError::Invalid(MESSAGING_HOST_REFUSAL.to_owned()));
        }
        let (auth, token_host) = check_settings(&request.auth, &hosts[0])?;
        let field_guides = check_guides(auth.kind, &request.field_guides, &hosts)?;
        let test_path = check_test_path(request.test_path.as_deref(), &hosts)?;
        let (read_paths, operations) = check_access(&request.read_paths, &request.operations)
            .map_err(ConnectionError::Invalid)?;
        if auth.kind == AuthKind::SigningSecret
            && (!read_paths.is_empty() || !operations.is_empty())
        {
            return Err(ConnectionError::Invalid(
                "a signing secret makes no calls, so it reads and changes nothing".to_owned(),
            ));
        }
        if auth.kind == AuthKind::SigningSecret && test_path.is_some() {
            return Err(ConnectionError::Invalid(
                "a signing secret makes no calls, so it has no test path".to_owned(),
            ));
        }
        if let Some(secrets) = &secrets {
            check_secrets(auth.kind, secrets)?;
        }
        let id = Uuid::now_v7();
        tracing::Span::current().record("connection_id", tracing::field::display(id));
        let sealed = match &secrets {
            Some(secrets) => Some(self.seal(team, id, secrets).await?),
            None => None,
        };
        let now = Utc::now();
        let stored = StoredConnection {
            connection: CustomConnection {
                id,
                team_id: team,
                name: name.clone(),
                hosts,
                auth,
                token_host,
                read_paths,
                operations,
                // What the AI proposes runs only once a person confirms it.
                access_confirmed: false,
                field_guides,
                test_path,
                secret_version: 0,
                created_by: Some(user.as_ref().to_owned()),
                created_at: now,
                updated_at: now,
            },
            sealed,
        };
        // The team's limit and, for a member, the team's choice are checked
        // again under the team's lock with the insert, so neither concurrent
        // makers nor a concurrent change of the setting slip past them.
        match self
            .repo
            .insert_within(&stored, MAX_TEAM_CONNECTIONS, by_member)
            .await
            .map_err(internal)?
        {
            InsertOutcome::Inserted => {}
            InsertOutcome::NameTaken => return Err(ConnectionError::NameTaken(name)),
            InsertOutcome::TeamFull => {
                return Err(ConnectionError::Invalid(
                    TEAM_CONNECTIONS_REFUSAL.to_owned(),
                ));
            }
            InsertOutcome::MembersMayNot => return Err(ConnectionError::Forbidden),
        }
        Ok(CreatedConnection {
            connection: summary(&stored),
            secrets_path: secrets_path(id),
        })
    }

    #[tracing::instrument(name = "custom_connections.list", skip_all, err)]
    async fn list(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> Result<Vec<ConnectionSummary>, ConnectionError> {
        let team = self.member_team(user).await?;
        Ok(self
            .repo
            .list(team)
            .await
            .map_err(internal)?
            .iter()
            .map(summary)
            .collect())
    }

    #[tracing::instrument(name = "custom_connections.get", skip_all, fields(connection_id = %id), err)]
    async fn get(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
    ) -> Result<ConnectionSummary, ConnectionError> {
        let team = self.member_team(user).await?;
        Ok(summary(&self.team_connection(team, id).await?))
    }

    #[tracing::instrument(name = "custom_connections.replace_secrets", skip_all, fields(connection_id = %id), err)]
    async fn replace_secrets(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
        secrets: Secrets,
        shown_sign_in_host: String,
    ) -> Result<ConnectionSummary, ConnectionError> {
        let secrets = HeldLogin(secrets);
        let (team, stored) = self.managed_connection(user, id).await?;
        // A login goes only to the sign-in host the person was shown (the
        // token host, else the API host); a page read before the host moved,
        // or one that names none, takes none.
        let token_host = stored.connection.token_host.as_deref();
        let sign_in_host = token_host.or(stored.connection.hosts.first().map(String::as_str));
        let shown = Some(shown_sign_in_host.trim())
            .filter(|host| !host.is_empty())
            .map(normalize_host)
            .transpose()
            .map_err(ConnectionError::Invalid)?;
        if sign_in_host.is_none() || shown.as_deref() != sign_in_host {
            return Err(ConnectionError::Invalid(
                TOKEN_HOST_CHANGED_REFUSAL.to_owned(),
            ));
        }
        check_secrets(stored.connection.auth.kind, &secrets)?;
        let sealed = self.seal(team, id, &secrets).await?;
        if !self
            .repo
            .set_secrets(id, team, &sealed, token_host)
            .await
            .map_err(internal)?
        {
            // Gone, or its token host changed since it was read.
            return Err(ConnectionError::Invalid(
                TOKEN_HOST_CHANGED_REFUSAL.to_owned(),
            ));
        }
        Ok(summary(&self.team_connection(team, id).await?))
    }

    #[tracing::instrument(name = "custom_connections.test", skip_all, fields(connection_id = %id, outcome), err)]
    async fn test(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
    ) -> Result<ConnectionTest, ConnectionError> {
        let (team, stored) = self.managed_connection(user, id).await?;
        let (outcome, sign_in) = match (&stored.connection.test_path, &self.fetch) {
            (None, _) => (TestOutcome::NotConfigured, None),
            (Some(_), _) if stored.sealed.is_none() => (TestOutcome::NotReady, None),
            (Some(_), None) => (TestOutcome::Unreachable, None),
            (Some(path), Some(_)) if crm::domain::dnd::outside::looks_like_send(path) => {
                // A row saved before the path rule still cannot send through Test.
                (TestOutcome::NotConfigured, None)
            }
            (Some(_), Some(fetch)) => {
                // Only the status is kept, and a sign-in refusal's OAuth
                // class and code: nothing else the API answered reaches the
                // person or a log.
                let status = match fetch.prepare_test(team, id).await {
                    Ok(prepared) => fetch.send(prepared).await.map(|response| response.status),
                    Err(error) => Err(error),
                };
                let sign_in = match &status {
                    Err(FetchError::SignInRefused(refusal)) => Some(refusal.clone()),
                    _ => None,
                };
                (test_outcome(&status), sign_in)
            }
        };
        tracing::Span::current().record("outcome", tracing::field::debug(outcome));
        Ok(ConnectionTest { outcome, sign_in })
    }

    #[tracing::instrument(name = "custom_connections.confirm_access", skip_all, fields(connection_id = %id, reads, changes), err)]
    async fn confirm_access(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
        access: ConnectionAccess,
    ) -> Result<ConnectionSummary, ConnectionError> {
        let team = self.managed_team(user).await?;
        let stored = self.team_connection(team, id).await?;
        if stored.connection.hosts.len() != HOSTS_PER_CONNECTION {
            return Err(ConnectionError::Invalid(ONE_HOST_REFUSAL.to_owned()));
        }
        // The person confirms the token host they were shown; a page read
        // before it changed confirms nothing.
        check_shown_token_host(
            access.token_host.as_deref(),
            stored.connection.token_host.as_deref(),
        )?;
        let (read_paths, operations) = check_access(&access.read_paths, &access.operations)
            .map_err(ConnectionError::Invalid)?;
        // A person confirms what was proposed, leaving any of it out; nothing
        // new is added here.
        if read_paths
            .iter()
            .any(|read| !stored.connection.read_paths.contains(read))
            || operations
                .iter()
                .any(|operation| !stored.connection.operations.contains(operation))
        {
            return Err(ConnectionError::Invalid(
                "only what was proposed for this connection can be confirmed".to_owned(),
            ));
        }
        let span = tracing::Span::current();
        span.record("reads", read_paths.len());
        span.record("changes", operations.len());
        if !self
            .repo
            .set_access(
                id,
                team,
                &read_paths,
                &operations,
                stored.connection.token_host.as_deref(),
            )
            .await
            .map_err(internal)?
        {
            // Gone, or its token host changed since it was read.
            return Err(ConnectionError::Invalid(
                TOKEN_HOST_CHANGED_REFUSAL.to_owned(),
            ));
        }
        Ok(summary(&self.team_connection(team, id).await?))
    }

    #[tracing::instrument(name = "custom_connections.change_token_url", skip_all, fields(connection_id = %id, separate_host), err)]
    async fn change_token_url(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
        token_url: String,
    ) -> Result<ConnectionSummary, ConnectionError> {
        let (team, stored) = self.managed_connection(user, id).await?;
        let connection = &stored.connection;
        if connection.hosts.len() != HOSTS_PER_CONNECTION {
            return Err(ConnectionError::Invalid(ONE_HOST_REFUSAL.to_owned()));
        }
        let (auth, token_host) = check_settings(
            &AuthSettings {
                token_url: Some(token_url),
                ..connection.auth.clone()
            },
            &connection.hosts[0],
        )?;
        let token_url = auth.token_url.ok_or_else(|| {
            ConnectionError::Invalid("only an OAuth login has a token URL".to_owned())
        })?;
        tracing::Span::current().record("separate_host", token_host.is_some());
        // A new token host un-confirms the connection and clears its login,
        // so the stored password or client secret is never sent to it: a
        // person confirms the access and types the login again on a page
        // that shows the new host.
        if !self
            .repo
            .set_token_url(id, team, &token_url, token_host.as_deref())
            .await
            .map_err(internal)?
        {
            return Err(ConnectionError::NotFound);
        }
        Ok(summary(&self.team_connection(team, id).await?))
    }

    #[tracing::instrument(name = "custom_connections.team_settings", skip_all, err)]
    async fn team_settings(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> Result<TeamConnectionSettings, ConnectionError> {
        // Where members never make connections there is no such setting,
        // as before it existed.
        if !self.members_on() {
            return Err(ConnectionError::NotFound);
        }
        let team = self
            .roles
            .standing(user)
            .await
            .map_err(ConnectionError::Internal)?
            .ok_or(ConnectionError::NoTeam)?
            .team;
        self.settings_of(team).await
    }

    #[tracing::instrument(name = "custom_connections.set_members_may_create", skip_all, fields(allowed = allowed), err)]
    async fn set_members_may_create(
        &self,
        user: &MacroUserIdStr<'static>,
        allowed: bool,
    ) -> Result<TeamConnectionSettings, ConnectionError> {
        let team = self.managed_team(user).await?;
        if !self.members_on() {
            return Err(ConnectionError::NotFound);
        }
        self.repo
            .set_members_may_create(team, allowed, user.as_ref())
            .await
            .map_err(internal)?;
        self.settings_of(team).await
    }

    #[tracing::instrument(name = "custom_connections.delete", skip_all, fields(connection_id = %id), err)]
    async fn delete(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
    ) -> Result<(), ConnectionError> {
        let (team, _) = self.managed_connection(user, id).await?;
        if !self.repo.delete(id, team).await.map_err(internal)? {
            return Err(ConnectionError::NotFound);
        }
        Ok(())
    }
}
