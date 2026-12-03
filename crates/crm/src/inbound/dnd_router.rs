//! `/crm/do-not-contact`: where a team's contacts stand for do-not-contact,
//! and a person's own choice to change it (marking someone OK to contact, or
//! not). Changing it is a person's act: agents, API and MCP tokens and code
//! runs are refused, and every change is audited with who and when.

use std::{str::FromStr, sync::Arc};

use axum::{
    Json, Router,
    extract::{FromRef, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use chrono::{DateTime, Utc};
use macro_authorization::{
    CredentialOrigin, MacroAuthorizationExtractor, MacroAuthorizationService,
    MacroAuthorizationState, UserOnly,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::domain::dnd::{AddressKind, ContactChannel, DndError, DndRepo, DndState, normalize};

#[cfg(test)]
mod test;

/// Set by the code-mode runtime on every request a program makes.
const CODE_EXECUTION_HEADER: &str = "x-macro-code-execution";

/// The router's dependencies.
pub struct DndRouterState<R, Auth> {
    /// The do-not-contact store.
    pub repo: Arc<R>,
    /// Who is calling.
    pub authorization_state: MacroAuthorizationState<Auth>,
}

impl<R, Auth> Clone for DndRouterState<R, Auth> {
    fn clone(&self) -> Self {
        Self {
            repo: self.repo.clone(),
            authorization_state: self.authorization_state.clone(),
        }
    }
}

impl<R, Auth> FromRef<DndRouterState<R, Auth>> for MacroAuthorizationState<Auth> {
    fn from_ref(state: &DndRouterState<R, Auth>) -> Self {
        state.authorization_state.clone()
    }
}

/// The routes, to merge under `/crm`.
pub fn dnd_router<R: DndRepo, Auth: MacroAuthorizationService, S: Send + Sync + 'static>(
    state: DndRouterState<R, Auth>,
) -> Router<S> {
    Router::new()
        .route(
            "/do-not-contact",
            get(read_handler::<R, Auth>).put(set_handler::<R, Auth>),
        )
        .with_state(state)
}

/// Whether the caller is a person in their own session, not automation.
pub(crate) fn is_person(
    origin: CredentialOrigin,
    agent_attributed: bool,
    headers: &HeaderMap,
) -> bool {
    origin == CredentialOrigin::Session
        && !agent_attributed
        && !headers.contains_key(CODE_EXECUTION_HEADER)
}

/// The addresses to read.
#[derive(Debug, Deserialize, ToSchema, utoipa::IntoParams)]
pub struct ReadQuery {
    /// Email addresses, comma separated.
    #[serde(default)]
    pub emails: Option<String>,
    /// Phone numbers, comma separated.
    #[serde(default)]
    pub phones: Option<String>,
}

/// One address's state on one channel.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DndEntry {
    /// The team holding it.
    pub team_id: Uuid,
    /// The normalized address.
    pub address: String,
    /// `email` or `phone`.
    pub kind: String,
    /// `email`, `sms`, `call` or `whatsapp`.
    pub channel: String,
    /// `blocked`, `allowed` or `unknown` (unknown is not contacted).
    pub state: String,
    /// `person` or the import's source.
    pub source: String,
    /// When it last changed.
    pub updated_at: DateTime<Utc>,
}

/// A person's choice for one address on one channel.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetRequest {
    /// The team; may be left out when the person is on one team.
    #[serde(default)]
    pub team_id: Option<Uuid>,
    /// `email` or `phone`.
    pub kind: String,
    /// The address.
    pub address: String,
    /// `email`, `sms`, `call` or `whatsapp`.
    pub channel: String,
    /// `allowed` (OK to contact) or `blocked` (do not contact).
    pub state: String,
}

fn status(code: StatusCode, message: &str) -> Response {
    (code, Json(serde_json::json!({ "message": message }))).into_response()
}

fn failed(error: DndError) -> Response {
    match error {
        DndError::NotAMember => status(StatusCode::FORBIDDEN, "You are not on that team."),
        DndError::NeedsAdmin => status(StatusCode::FORBIDDEN, &error.to_string()),
        DndError::NoPublicUrl => status(StatusCode::SERVICE_UNAVAILABLE, &error.to_string()),
        DndError::BadAddress(_) => status(StatusCode::BAD_REQUEST, &error.to_string()),
        DndError::Storage(error) => {
            tracing::error!(error = ?error, "do-not-contact storage failed");
            status(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Something went wrong. Try again.",
            )
        }
    }
}

/// Where the caller's teams hold these addresses, every channel.
#[utoipa::path(
    get,
    path = "/crm/do-not-contact",
    operation_id = "read_do_not_contact",
    params(ReadQuery),
    responses((status = 200, body = Vec<DndEntry>)),
    tag = "crm"
)]
#[tracing::instrument(skip_all)]
pub async fn read_handler<R: DndRepo, Auth: MacroAuthorizationService>(
    State(state): State<DndRouterState<R, Auth>>,
    auth: MacroAuthorizationExtractor<Auth, UserOnly>,
    Query(query): Query<ReadQuery>,
) -> Response {
    let split = |list: &Option<String>, kind| -> Vec<(AddressKind, String)> {
        list.iter()
            .flat_map(|list| list.split(','))
            .filter_map(|raw| normalize(kind, raw).map(|address| (kind, address)))
            .collect()
    };
    let mut addresses = split(&query.emails, AddressKind::Email);
    addresses.extend(split(&query.phones, AddressKind::Phone));
    let teams = match state.repo.teams_of(&auth.authorization.macro_user_id).await {
        Ok(teams) => teams,
        Err(error) => return failed(error),
    };
    let mut entries = Vec::new();
    for team in teams {
        match state.repo.states(team, &addresses).await {
            Ok(states) => entries.extend(states.into_iter().map(|stored| DndEntry {
                team_id: team,
                address: stored.address,
                kind: stored.kind.as_ref().to_owned(),
                channel: stored.channel.as_ref().to_owned(),
                state: stored.state.as_ref().to_owned(),
                source: stored.source,
                updated_at: stored.updated_at,
            })),
            Err(error) => return failed(error),
        }
    }
    Json(entries).into_response()
}

/// A person marks an address OK to contact, or do not contact, on one
/// channel. Only a person in their own session; audited.
#[utoipa::path(
    put,
    path = "/crm/do-not-contact",
    operation_id = "set_do_not_contact",
    request_body = SetRequest,
    responses(
        (status = 204),
        (status = 400, description = "Not a valid address, channel or state"),
        (status = 403, description = "Not a person in their own session, or not on the team")
    ),
    tag = "crm"
)]
#[tracing::instrument(skip_all)]
pub async fn set_handler<R: DndRepo, Auth: MacroAuthorizationService>(
    State(state): State<DndRouterState<R, Auth>>,
    auth: MacroAuthorizationExtractor<Auth, UserOnly>,
    headers: HeaderMap,
    Json(request): Json<SetRequest>,
) -> Response {
    let person = &auth.authorization;
    if !is_person(person.origin.clone(), person.agent_id.is_some(), &headers) {
        return status(
            StatusCode::FORBIDDEN,
            "Only you can change whether someone may be contacted, signed in to the workspace.",
        );
    }
    let (Ok(kind), Ok(channel)) = (
        AddressKind::from_str(&request.kind),
        ContactChannel::from_str(&request.channel),
    ) else {
        return status(StatusCode::BAD_REQUEST, "Unknown address kind or channel.");
    };
    let state_choice = match DndState::from_str(&request.state) {
        Ok(choice @ (DndState::Allowed | DndState::Blocked)) => choice,
        _ => return status(StatusCode::BAD_REQUEST, "Choose allowed or blocked."),
    };
    let team = match request.team_id {
        Some(team) => team,
        None => match state.repo.teams_of(&person.macro_user_id).await {
            Ok(teams) if teams.len() == 1 => teams[0],
            Ok(_) => return status(StatusCode::BAD_REQUEST, "Name the team."),
            Err(error) => return failed(error),
        },
    };
    match state
        .repo
        .set_by_person(
            team,
            &person.macro_user_id,
            kind,
            &request.address,
            channel,
            state_choice,
        )
        .await
    {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => failed(error),
    }
}
