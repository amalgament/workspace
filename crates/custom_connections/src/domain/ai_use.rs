//! Using a team's custom connections from the AI, in workspace chat and over
//! MCP (`CUSTOM_CONNECTIONS_FOR_ALL`, owner decision 2026-11-28): every
//! member of the team may use a connection an owner or admin confirmed,
//! under the login stored on it, as a teammate uses an app connection
//! shared with them under the sharer's login.
//!
//! Nothing here loosens a call: each one is the same `prepare` and `send` a
//! worker's `worker.fetch` makes ([`ConnectionFetch`]), so only declared reads
//! and confirmed changes run, on the connection's one host, within its call
//! limits. On top of that a change that names a person to reach is refused
//! (a worker holds those for that person's approval; the AI has no such
//! hold), and the host gates every change behind the person's approval card
//! before this runs (`agent_egress::domain::approval::outward`). Nothing
//! here answers or logs a login.

#[cfg(test)]
mod test;

use std::sync::Arc;

use macro_user_id::user_id::MacroUserIdStr;
use serde::Serialize;
use uuid::Uuid;

use super::models::{
    AuthKind, ConnectionError, FetchError, FetchRequest, FetchResponse, ReadPath, StoredConnection,
    WriteOperation,
};
use super::ports::{ConnectionFetch, ConnectionRepo, TeamRoles};

/// The most response text handed to the model; the rest is cut and said so.
pub const MAX_ANSWER_CHARS: usize = 60_000;

/// Told when a change names a person to reach or reads like a send.
pub const NAMES_PEOPLE_REFUSAL: &str = "Nothing was sent. This change names a person to reach (an email address, a phone number or a recipient) or reads like a send, which the AI cannot do through a custom connection. A worker can, with that person's approval.";

/// A connection the AI may use, as the model reads it: no login, no setting
/// beyond its host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct UsableConnection {
    /// Its id, for `CallCustomConnection`.
    pub id: Uuid,
    /// Its name.
    pub name: String,
    /// The one host it calls.
    pub host: String,
    /// What it may read: GET to these path templates.
    pub reads: Vec<ReadPath>,
    /// The changes it may make, each with its method and path template.
    /// None of them reaches people.
    pub changes: Vec<WriteOperation>,
}

/// What a call answered, for the model.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct CallAnswer {
    /// The HTTP status.
    pub status: u16,
    /// The body parsed as JSON, when it is JSON and short enough.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub json: Option<serde_json::Value>,
    /// The body as text, when it is not JSON or was cut.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Whether the body was longer than the model is given.
    pub cut: bool,
}

/// Why a call through the AI did not run.
#[derive(Debug, thiserror::Error)]
pub enum UseError {
    /// The caller has no team, or the connection is not usable here.
    #[error(transparent)]
    Connection(#[from] ConnectionError),
    /// The call was refused or failed; the text never holds a login, a path
    /// or a body.
    #[error(transparent)]
    Fetch(#[from] FetchError),
    /// The change names a person to reach, or reads like a send.
    #[error("{NAMES_PEOPLE_REFUSAL}")]
    NamesPeople,
}

/// Lists and calls a team's confirmed connections for any of its members.
pub struct ConnectionUseImpl<Repo, Roles> {
    repo: Repo,
    roles: Roles,
    fetch: Arc<dyn ConnectionFetch>,
}

impl<Repo, Roles> ConnectionUseImpl<Repo, Roles> {
    /// The use cases over the repository, team roles and the call path.
    pub fn new(repo: Repo, roles: Roles, fetch: Arc<dyn ConnectionFetch>) -> Self {
        Self { repo, roles, fetch }
    }
}

/// Whether the AI may use `stored`: its access is confirmed, it has a login,
/// and it is one that makes calls.
fn usable(stored: &StoredConnection) -> bool {
    stored.connection.access_confirmed
        && stored.sealed.is_some()
        && stored.connection.auth.kind != AuthKind::SigningSecret
}

/// What the model is shown of `stored`.
fn shown(stored: &StoredConnection) -> Option<UsableConnection> {
    let connection = &stored.connection;
    Some(UsableConnection {
        id: connection.id,
        name: connection.name.clone(),
        host: connection.hosts.first()?.clone(),
        reads: connection.read_paths.clone(),
        changes: connection
            .operations
            .iter()
            .filter(|operation| !operation.reaches_people)
            .cloned()
            .collect(),
    })
}

/// `response` cut to what the model is given.
fn answer(response: FetchResponse) -> CallAnswer {
    let json_text = response
        .json
        .as_ref()
        .map(|json| serde_json::to_string(json).unwrap_or_default());
    match (response.json, json_text, response.text) {
        (Some(json), Some(text), _) if text.chars().count() <= MAX_ANSWER_CHARS => CallAnswer {
            status: response.status,
            json: Some(json),
            text: None,
            cut: false,
        },
        (Some(_), Some(text), _) | (None, _, Some(text)) => {
            let cut = text.chars().count() > MAX_ANSWER_CHARS;
            CallAnswer {
                status: response.status,
                json: None,
                text: Some(text.chars().take(MAX_ANSWER_CHARS).collect()),
                cut,
            }
        }
        _ => CallAnswer {
            status: response.status,
            json: None,
            text: None,
            cut: false,
        },
    }
}

impl<Repo: ConnectionRepo, Roles: TeamRoles> ConnectionUseImpl<Repo, Roles> {
    /// `user`'s team, whatever their role on it.
    async fn team(&self, user: &MacroUserIdStr<'_>) -> Result<Uuid, ConnectionError> {
        Ok(self
            .roles
            .standing(user)
            .await
            .map_err(ConnectionError::Internal)?
            .ok_or(ConnectionError::NoTeam)?
            .team)
    }

    /// The connections of `user`'s team the AI may use.
    #[tracing::instrument(name = "custom_connections.ai_list", skip_all, fields(count), err)]
    pub async fn usable(
        &self,
        user: &MacroUserIdStr<'_>,
    ) -> Result<Vec<UsableConnection>, ConnectionError> {
        let team = self.team(user).await?;
        let connections: Vec<UsableConnection> = self
            .repo
            .list(team)
            .await
            .map_err(|error| {
                ConnectionError::Internal(rootcause::Report::new(error).into_dynamic())
            })?
            .iter()
            .filter(|stored| usable(stored))
            .filter_map(shown)
            .collect();
        tracing::Span::current().record("count", connections.len());
        Ok(connections)
    }

    /// Make one call through connection `request.connection` of `user`'s
    /// team, checked exactly as a worker's: a declared read, or a confirmed
    /// change that reaches no one and names no one.
    #[tracing::instrument(
        name = "custom_connections.ai_call",
        skip_all,
        fields(connection_id = %request.connection, method, status),
        err
    )]
    pub async fn call(
        &self,
        user: &MacroUserIdStr<'_>,
        request: FetchRequest,
    ) -> Result<CallAnswer, UseError> {
        let team = self.team(user).await?;
        // The worker path checks the team's own connection the same way;
        // a connection without a login or confirmed access is refused there.
        let prepared = self.fetch.prepare(team, request).await?;
        tracing::Span::current().record("method", tracing::field::display(prepared.method()));
        // A worker's change that names a person, or whose method and path
        // read like a send, passes do-not-contact and waits for that
        // person's approval; the AI has neither, so it does not make them.
        let send_named = crm::domain::dnd::outside::looks_like_send(&format!(
            "{} {}",
            prepared.method(),
            prepared.path()
        ));
        if prepared.names_people() || (send_named && !prepared.method().reads_only()) {
            return Err(UseError::NamesPeople);
        }
        let response = self.fetch.send(prepared).await?;
        tracing::Span::current().record("status", response.status);
        Ok(answer(response))
    }
}

/// The AI's use of a team's connections. Object-safe (`Arc<dyn>`) so the
/// tool context holds it only on a host that serves calls.
#[async_trait::async_trait]
pub trait ConnectionUse: Send + Sync + 'static {
    /// The connections of `user`'s team the AI may use.
    async fn usable(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> Result<Vec<UsableConnection>, ConnectionError>;

    /// Make one call through a connection of `user`'s team.
    async fn call(
        &self,
        user: &MacroUserIdStr<'static>,
        request: FetchRequest,
    ) -> Result<CallAnswer, UseError>;
}

#[async_trait::async_trait]
impl<Repo: ConnectionRepo, Roles: TeamRoles> ConnectionUse for ConnectionUseImpl<Repo, Roles> {
    async fn usable(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> Result<Vec<UsableConnection>, ConnectionError> {
        ConnectionUseImpl::usable(self, user).await
    }

    async fn call(
        &self,
        user: &MacroUserIdStr<'static>,
        request: FetchRequest,
    ) -> Result<CallAnswer, UseError> {
        ConnectionUseImpl::call(self, user, request).await
    }
}

/// The process's connection use, installed once at startup by the host that
/// makes the calls, and only when custom connections are for every member.
static INSTALLED: std::sync::OnceLock<Arc<dyn ConnectionUse>> = std::sync::OnceLock::new();

/// Install the process's connection use. A second install is ignored.
pub fn install(uses: Arc<dyn ConnectionUse>) {
    if INSTALLED.set(uses).is_err() {
        tracing::warn!("custom connection use was already installed; kept the first");
    }
}

/// The installed connection use, if any.
#[must_use]
pub fn installed() -> Option<&'static Arc<dyn ConnectionUse>> {
    INSTALLED.get()
}
