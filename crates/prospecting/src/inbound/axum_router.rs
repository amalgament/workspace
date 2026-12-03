//! `/prospecting` routes for the Prospecting app's screens and the SDK: the
//! same use cases the tools call, as the signed-in person.

use std::sync::Arc;

use axum::{
    Json, Router,
    extract::{FromRef, Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use macro_authorization::{
    MacroAuthorizationExtractor, MacroAuthorizationService, MacroAuthorizationState, UserOnly,
};
use macro_uuid::Uuid;
use serde::{Deserialize, Serialize};

use crate::domain::models::{
    CompanyQuery, ListId, LocalQuery, PeopleQuery, PipelineChoice, ProspectingError, Recipe,
};
use crate::domain::service::ProspectingApi;

/// Router state.
pub struct ProspectingRouterState<Auth> {
    /// The prospecting service.
    pub service: Arc<dyn ProspectingApi>,
    /// Authorization state for the request extractors.
    pub authorization_state: MacroAuthorizationState<Auth>,
}

impl<Auth> Clone for ProspectingRouterState<Auth> {
    fn clone(&self) -> Self {
        Self {
            service: self.service.clone(),
            authorization_state: self.authorization_state.clone(),
        }
    }
}

impl<Auth> FromRef<ProspectingRouterState<Auth>> for MacroAuthorizationState<Auth> {
    fn from_ref(state: &ProspectingRouterState<Auth>) -> Self {
        state.authorization_state.clone()
    }
}

/// The `/prospecting` routes.
pub fn prospecting_router<Auth, S>(state: ProspectingRouterState<Auth>) -> Router<S>
where
    Auth: MacroAuthorizationService,
    S: Send + Sync + Clone + 'static,
{
    Router::new()
        .route("/prospecting/status", get(status::<Auth>))
        .route("/prospecting/lists", get(lists::<Auth>).post(find::<Auth>))
        .route("/prospecting/lists/{id}/rows", get(rows::<Auth>))
        .route("/prospecting/lists/{id}/refresh", post(refresh::<Auth>))
        .route("/prospecting/lists/{id}/emails", post(emails::<Auth>))
        .route("/prospecting/lists/{id}/crm", post(crm::<Auth>))
        .route("/prospecting/lists/{id}/export", post(export::<Auth>))
        .route("/prospecting/runs", get(runs::<Auth>))
        .route("/prospecting/limits", get(limits::<Auth>))
        .route("/prospecting/estimate", post(estimate::<Auth>))
        .with_state(state)
}

type User<Auth> = MacroAuthorizationExtractor<Auth, UserOnly>;

fn failure(error: &ProspectingError) -> Response {
    let (status, code) = match error {
        ProspectingError::NotConfigured => (StatusCode::SERVICE_UNAVAILABLE, "not_available"),
        ProspectingError::NotFound => (StatusCode::NOT_FOUND, "not_found"),
        ProspectingError::Invalid(_) => (StatusCode::UNPROCESSABLE_ENTITY, "invalid"),
        ProspectingError::NotBillable => (StatusCode::PAYMENT_REQUIRED, "not_billable"),
        ProspectingError::RunInProgress => (StatusCode::CONFLICT, "run_running"),
        ProspectingError::Internal(report) => {
            tracing::error!(error = ?report, "prospecting failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal")
        }
    };
    let message = match error {
        ProspectingError::Internal(_) => "Prospecting failed; try again shortly.".to_owned(),
        other => other.to_string(),
    };
    (
        status,
        Json(serde_json::json!({ "code": code, "message": message })),
    )
        .into_response()
}

fn respond<T: Serialize>(result: Result<T, ProspectingError>) -> Response {
    match result {
        Ok(body) => Json(body).into_response(),
        Err(error) => failure(&error),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Status {
    available: bool,
}

async fn status<Auth: MacroAuthorizationService>(
    State(state): State<ProspectingRouterState<Auth>>,
    _user: User<Auth>,
) -> Response {
    Json(Status {
        available: state.service.available(),
    })
    .into_response()
}

async fn lists<Auth: MacroAuthorizationService>(
    State(state): State<ProspectingRouterState<Auth>>,
    user: User<Auth>,
) -> Response {
    let result = async {
        let caller = state
            .service
            .caller(user.authorization.macro_user_id)
            .await?;
        state.service.lists(&caller).await
    }
    .await;
    respond(result)
}

/// A new list: its name and search.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FindRequest {
    name: String,
    /// Names the run, so a retried request never runs or pays twice.
    run_id: Option<Uuid>,
    #[serde(flatten)]
    search: Search,
}

/// A run of a list: its id, so a retried request never runs or pays twice.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunRequest {
    run_id: Option<Uuid>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Search {
    Companies {
        #[serde(flatten)]
        query: CompanyQuery,
        rows: Option<u16>,
    },
    LocalBusinesses {
        #[serde(flatten)]
        query: LocalQuery,
    },
    People {
        #[serde(flatten)]
        query: PeopleQuery,
        rows: Option<u16>,
    },
}

impl From<Search> for Recipe {
    fn from(search: Search) -> Self {
        match search {
            Search::Companies { query, rows } => Self::Companies {
                query,
                rows: rows.unwrap_or(0),
            },
            Search::LocalBusinesses { query } => Self::LocalBusinesses { query },
            Search::People { query, rows } => Self::People {
                query,
                rows: rows.unwrap_or(0),
            },
        }
    }
}

async fn find<Auth: MacroAuthorizationService>(
    State(state): State<ProspectingRouterState<Auth>>,
    user: User<Auth>,
    Json(request): Json<FindRequest>,
) -> Response {
    let result = async {
        let caller = state
            .service
            .caller(user.authorization.macro_user_id)
            .await?;
        state
            .service
            .find(
                &caller,
                &request.name,
                request.search.into(),
                request.run_id,
            )
            .await
    }
    .await;
    respond(result)
}

#[derive(Deserialize)]
struct RowsQuery {
    after: Option<Uuid>,
    limit: Option<u16>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RowsBody {
    list: crate::domain::models::ProspectList,
    rows: Vec<RowBody>,
    next: Option<Uuid>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RowBody {
    row_id: Uuid,
    fields: crate::domain::models::Prospect,
}

async fn rows<Auth: MacroAuthorizationService>(
    State(state): State<ProspectingRouterState<Auth>>,
    user: User<Auth>,
    Path(id): Path<Uuid>,
    Query(query): Query<RowsQuery>,
) -> Response {
    let result = async {
        let caller = state
            .service
            .caller(user.authorization.macro_user_id)
            .await?;
        let (list, page) = state
            .service
            .rows(&caller, ListId(id), query.after, query.limit.unwrap_or(50))
            .await?;
        Ok(RowsBody {
            list,
            rows: page
                .rows
                .into_iter()
                .map(|row| RowBody {
                    row_id: row.row_id,
                    fields: row.prospect,
                })
                .collect(),
            next: page.next,
        })
    }
    .await;
    respond(result)
}

async fn refresh<Auth: MacroAuthorizationService>(
    State(state): State<ProspectingRouterState<Auth>>,
    user: User<Auth>,
    Path(id): Path<Uuid>,
    Json(request): Json<RunRequest>,
) -> Response {
    let result = async {
        let caller = state
            .service
            .caller(user.authorization.macro_user_id)
            .await?;
        state
            .service
            .refresh(&caller, ListId(id), request.run_id)
            .await
    }
    .await;
    respond(result)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EmailsRequest {
    max_people: Option<u16>,
    run_id: Option<Uuid>,
}

async fn emails<Auth: MacroAuthorizationService>(
    State(state): State<ProspectingRouterState<Auth>>,
    user: User<Auth>,
    Path(id): Path<Uuid>,
    Json(request): Json<EmailsRequest>,
) -> Response {
    let result = async {
        let caller = state
            .service
            .caller(user.authorization.macro_user_id)
            .await?;
        state
            .service
            .enrich_emails(
                &caller,
                ListId(id),
                request.max_people.unwrap_or(100),
                request.run_id,
            )
            .await
    }
    .await;
    respond(result)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CrmRequest {
    pipeline: Option<PipelineChoice>,
    stage: Option<String>,
}

async fn crm<Auth: MacroAuthorizationService>(
    State(state): State<ProspectingRouterState<Auth>>,
    user: User<Auth>,
    Path(id): Path<Uuid>,
    Json(request): Json<CrmRequest>,
) -> Response {
    let result = async {
        let caller = state
            .service
            .caller(user.authorization.macro_user_id)
            .await?;
        state
            .service
            .send_to_crm(&caller, ListId(id), request.pipeline, request.stage)
            .await
    }
    .await;
    respond(result)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Exported {
    document_id: Uuid,
}

async fn export<Auth: MacroAuthorizationService>(
    State(state): State<ProspectingRouterState<Auth>>,
    user: User<Auth>,
    Path(id): Path<Uuid>,
) -> Response {
    let result = async {
        let caller = state
            .service
            .caller(user.authorization.macro_user_id)
            .await?;
        state
            .service
            .export_csv(&caller, ListId(id))
            .await
            .map(|document_id| Exported { document_id })
    }
    .await;
    respond(result)
}

#[derive(Deserialize)]
struct RunsQuery {
    list: Option<Uuid>,
}

async fn runs<Auth: MacroAuthorizationService>(
    State(state): State<ProspectingRouterState<Auth>>,
    user: User<Auth>,
    Query(query): Query<RunsQuery>,
) -> Response {
    let result = async {
        let caller = state
            .service
            .caller(user.authorization.macro_user_id)
            .await?;
        state.service.runs(&caller, query.list.map(ListId)).await
    }
    .await;
    respond(result)
}

async fn limits<Auth: MacroAuthorizationService>(
    State(state): State<ProspectingRouterState<Auth>>,
    user: User<Auth>,
) -> Response {
    let result = async {
        let caller = state
            .service
            .caller(user.authorization.macro_user_id)
            .await?;
        state.service.limits(&caller).await
    }
    .await;
    respond(result)
}

/// A search to price, in the same shape a new list sends (its name unused).
#[derive(Deserialize)]
struct EstimateRequest {
    #[serde(flatten)]
    search: Search,
}

async fn estimate<Auth: MacroAuthorizationService>(
    State(state): State<ProspectingRouterState<Auth>>,
    _user: User<Auth>,
    Json(request): Json<EstimateRequest>,
) -> Response {
    respond(state.service.estimate(request.search.into()))
}
