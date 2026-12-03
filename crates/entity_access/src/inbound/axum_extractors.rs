//! Axum extractors for entity access control.
//!
//! These extractors validate that the requesting user has sufficient
//! access to the entity being accessed.

#[cfg(test)]
mod test;
#[cfg(test)]
mod test_support;

mod agent_session;
mod bot;
mod call;
mod channel;
mod chat;
mod database;
mod document;
mod entity_body;
mod entity_permission;
mod foreign_entity;
mod form;
mod history;
mod initiative;
mod own_grants;
mod pin;
mod principal;
mod project;
mod reminder;
mod scheduled_action;
mod team;
mod thread;

pub use agent_session::AgentSessionAccessLevelExtractor;
pub use call::{CallAccessLevelExtractor, CallWithChannelIdAccessLevelExtractor};
pub use channel::ChannelAccessLevelExtractor;
pub use chat::ChatAccessLevelExtractor;
pub use database::DatabaseAccessLevelExtractor;
pub use document::DocumentAccessExtractor;
pub use entity_body::EntityBodyAccessLevelExtractor;
pub use entity_permission::EntityPermissionExtractor;
pub use foreign_entity::ForeignEntityAccessLevelExtractor;
pub use form::FormAccessLevelExtractor;
pub use history::HistoryAccessExtractor;
pub use initiative::InitiativeAccessExtractor;
pub use own_grants::{
    AppAccessLevelExtractor, AppEntity, DashboardAccessLevelExtractor, DashboardEntity,
    OwnGrantsAccessLevelExtractor, OwnGrantsEntity, WorkerAccessLevelExtractor, WorkerEntity,
};
pub use pin::PinAccessLevelExtractor;
pub use principal::{message_sender_entity_access_receipt, principal_entity_access_receipt};
pub use project::{ProjectAccessLevelExtractor, ProjectBodyAccessLevelExtractorV2};
pub use reminder::ReminderAccessExtractor;
pub use scheduled_action::ScheduledActionAccessExtractor;
pub use team::{MacroUserTeamExtractorV2, OptionalMacroUserTeamExtractorV2, user_team_receipt};
pub use thread::ThreadAccessLevelExtractor;

use std::borrow::Cow;

use crate::domain::models::{AccessError, EntityType, SupportAccessAction};
use crate::domain::ports::EntityAccessService;
use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use macro_authorization::MacroAuthorizationRejection;
use model_error_response::ErrorResponse;

pub use crate::domain::models::RequiredPermission;

/// Error type for access extractors that can be returned as HTTP responses.
#[derive(Debug, thiserror::Error)]
pub enum ExtractorError {
    /// User does not have access to the requested resource.
    #[error("User does not have access to the requested resource")]
    Unauthorized,

    /// User credentials were rejected by the authorization service.
    #[error("{message}")]
    Authorization {
        /// HTTP status returned by the authorization extractor.
        status: StatusCode,
        /// Error message returned by the authorization extractor.
        message: Cow<'static, str>,
    },

    /// User does not have access with a specific message.
    #[error("{0}")]
    UnauthorizedWithMessage(&'static str),

    /// Bad request parameters.
    #[error("Bad request: {0}")]
    BadRequest(&'static str),

    /// Requested resource was not found.
    #[error("Not found: {0}")]
    NotFound(&'static str),

    /// Internal server error.
    #[error("Internal server error")]
    Internal,

    /// Database error.
    #[error("Database error")]
    Database,
}

impl From<AccessError> for ExtractorError {
    fn from(err: AccessError) -> Self {
        match err {
            AccessError::Unauthorized => ExtractorError::Unauthorized,
            AccessError::UnauthorizedWithMessage(msg) => {
                ExtractorError::UnauthorizedWithMessage(msg)
            }
            AccessError::BadRequest(msg) => ExtractorError::BadRequest(msg),
            AccessError::NotFound(msg) => ExtractorError::NotFound(msg),
            AccessError::Unavailable(_) => ExtractorError::Database,
            AccessError::Internal(_) => ExtractorError::Internal,
        }
    }
}

impl From<MacroAuthorizationRejection> for ExtractorError {
    fn from(MacroAuthorizationRejection { status, message }: MacroAuthorizationRejection) -> Self {
        Self::Authorization { status, message }
    }
}

impl IntoResponse for ExtractorError {
    fn into_response(self) -> Response {
        let (status, message) = match self {
            ExtractorError::Authorization { status, message } => (status, message),
            error @ (ExtractorError::Unauthorized | ExtractorError::UnauthorizedWithMessage(_)) => {
                (StatusCode::UNAUTHORIZED, error.to_string().into())
            }
            error @ ExtractorError::BadRequest(_) => {
                (StatusCode::BAD_REQUEST, error.to_string().into())
            }
            error @ ExtractorError::NotFound(_) => {
                (StatusCode::NOT_FOUND, error.to_string().into())
            }
            error @ (ExtractorError::Internal | ExtractorError::Database) => {
                (StatusCode::INTERNAL_SERVER_ERROR, error.to_string().into())
            }
        };

        (status, Json(ErrorResponse { message })).into_response()
    }
}

mod external_chat;
pub use external_chat::ExternalChatAccessLevelExtractor;

/// The method and path of the request an extractor is serving, for the
/// support audit: they say whether an owner-only request is a delete, a
/// permanent delete or a sharing change, and they carry ids, never names.
pub(super) struct RouteUse {
    method: axum::http::Method,
    path: String,
}

impl RouteUse {
    pub(super) fn of(method: &axum::http::Method, uri: &axum::http::Uri) -> Self {
        Self {
            method: method.clone(),
            path: uri.path().to_owned(),
        }
    }

    /// What an owner-only request to this route is.
    fn owner_action(&self) -> SupportAccessAction {
        let permanent = self.path.contains("permanent");
        let sharing = ["permission", "share", "access_level"]
            .iter()
            .any(|part| self.path.contains(part));
        if self.method == axum::http::Method::DELETE && permanent {
            SupportAccessAction::PermanentDelete
        } else if self.method == axum::http::Method::DELETE {
            SupportAccessAction::Delete
        } else if sharing {
            SupportAccessAction::Share
        } else {
            SupportAccessAction::OwnerChange
        }
    }
}

/// Tell the support audit what a route asked for once the caller's access
/// level is known: an edit, a delete, a permanent delete, a sharing change or
/// another owner-only change. Reads are already on record from the level
/// lookup itself. Call it before the permission check, so a refused request
/// is recorded too.
///
/// An action that cannot be recorded does not happen: a failure here is the
/// extractor's rejection.
pub(super) async fn note_support_access_use<T: RequiredPermission, Svc: EntityAccessService>(
    service: &Svc,
    user_id: Option<&macro_user_id::user_id::MacroUserIdStr<'static>>,
    entity_id: &str,
    entity_type: EntityType,
    route: &RouteUse,
) -> Result<(), ExtractorError> {
    let Some(user_id) = user_id else {
        return Ok(());
    };
    let action = match crate::domain::service::support_access_action::<T>() {
        SupportAccessAction::Read => return Ok(()),
        SupportAccessAction::OwnerChange => route.owner_action(),
        action => action,
    };
    let detail = format!("{} {}", route.method, route.path);
    // Whether the rule's level allows it is the route's own permission check
    // to enforce; this only makes sure it is on record first.
    service
        .support_access_use(user_id, entity_id, entity_type, action, Some(&detail))
        .await
        .map_err(ExtractorError::from)?;
    Ok(())
}
