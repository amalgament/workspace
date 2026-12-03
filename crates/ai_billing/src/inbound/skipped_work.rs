//! `GET /ai/skipped`: what AI would have done for the viewer's organization
//! had it been able to pay, so the app can suggest adding credits.

use crate::domain::{AiAdmissionService, SkippedWorkLog};
use ai_usage::AiFeature;
use axum::{
    Json, Router,
    extract::{FromRef, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use chrono::{NaiveDate, Utc};
use macro_authorization::{
    MacroAuthorizationExtractor, MacroAuthorizationService, MacroAuthorizationState, UserOnly,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Arc};
use utoipa::{IntoParams, ToSchema};

/// Longest window a read may cover.
const MAX_DAYS: i64 = 90;
/// Window used when the request names none.
const DEFAULT_DAYS: i64 = 7;

/// Query for [`get_skipped_work_handler`].
#[derive(Debug, Deserialize, IntoParams)]
pub struct SkippedWorkQuery {
    /// First day counted (`YYYY-MM-DD`, UTC). Defaults to a week ago; at most
    /// 90 days back.
    pub since: Option<NaiveDate>,
}

/// What AI skipped for the viewer's organization.
#[derive(Debug, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct SkippedWorkResponse {
    /// Whether the organization can pay for AI now. When it can, `counts` is
    /// empty and the app shows nothing about skipped work.
    pub has_credits: bool,
    /// First day counted.
    pub since: NaiveDate,
    /// Skipped items per feature: the viewer's own, plus the team's calls,
    /// projections and duplicate checks. Features with none are left out.
    pub counts: BTreeMap<AiFeature, i64>,
}

/// Router state: where counts live, and the host's admission, which answers
/// whether the organization can pay now.
pub struct SkippedWorkRouterState<L, Auth> {
    /// Skipped-work counts.
    pub log: Arc<L>,
    /// The host's admission for new AI work.
    pub admission: Arc<dyn AiAdmissionService>,
    /// Authorization state for the request extractors.
    pub authorization_state: MacroAuthorizationState<Auth>,
}

impl<L, Auth> Clone for SkippedWorkRouterState<L, Auth> {
    fn clone(&self) -> Self {
        Self {
            log: self.log.clone(),
            admission: self.admission.clone(),
            authorization_state: self.authorization_state.clone(),
        }
    }
}

impl<L, Auth> FromRef<SkippedWorkRouterState<L, Auth>> for MacroAuthorizationState<Auth> {
    fn from_ref(state: &SkippedWorkRouterState<L, Auth>) -> Self {
        state.authorization_state.clone()
    }
}

/// Build the skipped-work router.
pub fn skipped_work_router<L, Auth, S>(state: SkippedWorkRouterState<L, Auth>) -> Router<S>
where
    L: SkippedWorkLog,
    Auth: MacroAuthorizationService,
    S: Send + Sync + Clone + 'static,
{
    Router::new()
        .route("/ai/skipped", get(get_skipped_work_handler::<L, Auth>))
        .with_state(state)
}

/// What AI skipped since a day for the viewer's organization, and whether it
/// can pay now.
#[utoipa::path(
    get,
    path = "/ai/skipped",
    operation_id = "get_skipped_ai_work",
    params(SkippedWorkQuery),
    responses(
        (status = 200, description = "Skipped AI work", body = SkippedWorkResponse),
        (status = 401, description = "Unauthorized"),
        (status = 500, description = "The counts could not be read"),
    ),
    tag = "ai_billing"
)]
#[tracing::instrument(skip_all, fields(user_id = %user.authorization.macro_user_id))]
pub async fn get_skipped_work_handler<L: SkippedWorkLog, Auth: MacroAuthorizationService>(
    State(state): State<SkippedWorkRouterState<L, Auth>>,
    user: MacroAuthorizationExtractor<Auth, UserOnly>,
    Query(query): Query<SkippedWorkQuery>,
) -> Response {
    let viewer = &user.authorization.macro_user_id;
    let today = Utc::now().date_naive();
    let since = query
        .since
        .unwrap_or(today - chrono::Duration::days(DEFAULT_DAYS))
        .clamp(today - chrono::Duration::days(MAX_DAYS), today);
    // Chat is work a person asks for, so this asks billing directly and
    // never counts as a skip itself. Only a refusal for money means no
    // credits; an outage shows nothing rather than a false prompt to pay.
    let has_credits = !state
        .admission
        .admit(viewer, AiFeature::Chat)
        .await
        .is_err_and(crate::AiAdmissionError::wants_payment);
    if has_credits {
        return Json(SkippedWorkResponse {
            has_credits,
            since,
            counts: BTreeMap::new(),
        })
        .into_response();
    }
    match state.log.counts(viewer, since).await {
        Ok(counts) => Json(SkippedWorkResponse {
            has_credits,
            since,
            counts,
        })
        .into_response(),
        Err(error) => {
            tracing::error!(error = ?error, "failed to read skipped AI work");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
