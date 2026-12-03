//! Deletes over MCP wait for the person's approval in the workspace (owner
//! decision 2026-11-25: a connected agent's delete is held, not refused).
//!
//! Deletes always ask first (owner decision 2026-11-19), and this server is
//! stateless, so it cannot ask in the middle of a call. Instead a delete is
//! held (`crates/held_approvals`): the person gets an inbox notice and an
//! approval page, the tool answers with the page's link, and the agent asks
//! again with the identical call once they approved it. The hold is bound to
//! the person, the tool, the call's canonical arguments and, for a
//! `QueryDatabase` row delete, the exact rows it removes; it runs once and
//! expires. An approved row delete removes exactly the approved rows or
//! nothing (`DatabasesSql::execute_approved_delete`).

#[cfg(test)]
mod test;

use std::sync::Arc;

use async_trait::async_trait;
use axum::{
    Json, Router,
    extract::{FromRef, Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use chrono::SecondsFormat;
use databases::domain::models::{DatabaseId, TableId, TableVersion};
use databases_sql::{DeletePreview, SqlRequest};
use held_approvals::domain::model::{HeldAction, HeldActionId};
use held_approvals::domain::ports::HeldActionStore;
use held_approvals::domain::service::{Admission, Ask, HeldActions, HeldError};
use macro_authorization::{
    MacroAuthorizationExtractor, MacroAuthorizationService, MacroAuthorizationState, UserOnly,
    is_program_run,
};
use macro_user_id::user_id::MacroUserIdStr;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

/// The outcome analytics record for a delete held, not run.
pub const HELD_FOR_APPROVAL: &str = "held for approval";

/// The tool whose deletes are bound to rows.
const QUERY_DATABASE: &str = "QueryDatabase";

/// The web app's page for one held action.
const APPROVAL_PATH: &str = "app/approvals";

/// What to do with one deleting call.
#[derive(Debug, Clone, PartialEq)]
pub enum DeleteAdmission {
    /// Approved: run the tool once, as called.
    RunTool,
    /// Approved, or nothing to approve: run the `QueryDatabase` delete for
    /// exactly these rows, or nothing.
    RunRows(Vec<Uuid>),
    /// Not run: answer with this text and these details.
    Answer {
        /// What the agent shows the person.
        text: String,
        /// For clients that read structure: status, link, id, expiry.
        details: Value,
    },
}

/// The rows a `QueryDatabase` delete would remove. Object safe: built at
/// startup over the SQL tools' context.
#[async_trait]
pub trait DeletePreviews: Send + Sync {
    /// The rows `request` deletes as `user`, or `None` when it names no rows
    /// (a schema delete). `Err` carries the text to show.
    async fn preview(
        &self,
        user: &MacroUserIdStr<'static>,
        request: SqlRequest,
    ) -> Result<Option<DeletePreview>, String>;
}

#[async_trait]
impl DeletePreviews for ai_tools::ToolDatabasesSqlToolContext {
    async fn preview(
        &self,
        user: &MacroUserIdStr<'static>,
        request: SqlRequest,
    ) -> Result<Option<DeletePreview>, String> {
        self.sql
            .preview_delete(self.viewer(user), request)
            .await
            .map_err(|error| format!("Nothing was deleted: {error}."))
    }
}

/// Tells the person a delete waits for them. Object safe: installed once.
#[async_trait]
pub trait HeldNotices: Send + Sync {
    /// Put `held` in its person's inbox, linking to `link`.
    async fn notify(&self, held: &HeldAction, link: &str);
}

/// [`HeldNotices`] through the notification ingress: an inbox note
/// (`agent_message`) whose link is the approval page.
pub struct IngressHeldNotices<Ingress>(pub Arc<Ingress>);

#[async_trait]
impl<Ingress> HeldNotices for IngressHeldNotices<Ingress>
where
    Ingress: notification::domain::service::NotificationIngress + Send + Sync + 'static,
{
    #[tracing::instrument(name = "mcp.held_delete.notify", skip_all, fields(held_action_id = %held.id))]
    async fn notify(&self, held: &HeldAction, link: &str) {
        let from = held
            .requester
            .clone()
            .unwrap_or_else(|| "A connected agent".to_owned());
        let request = notification::domain::models::SendNotificationRequestBuilder {
            notification_entity: model_entity::EntityType::User
                .with_entity_string(held.user.to_string()),
            secondary_notification_entity: None,
            notification: model_notifications::AgentMessageMetadata::new(
                &format!(
                    "{from} asks to delete: {}. Open to approve or decline.",
                    held.summary
                ),
                Some(link.to_owned()),
                Some(from.clone()),
            ),
            sender_id: None,
            recipient_ids: std::collections::HashSet::from([held.user.clone()]),
        }
        .into_request()
        .with_conn_gateway();
        let _ = self
            .0
            .send_notification(request)
            .await
            .inspect_err(|error| tracing::warn!(?error, "could not send a held delete's notice"));
    }
}

/// Held deletes for the public MCP server. Object safe, so the tool service
/// holds one without naming the store.
#[async_trait]
pub trait DeleteApprovals: Send + Sync {
    /// Decide one deleting call by `user`, from the client `requester`.
    async fn admit(
        &self,
        user: &MacroUserIdStr<'static>,
        tool: &str,
        arguments: &Value,
        requester: Option<String>,
    ) -> DeleteAdmission;
}

/// The person's side: read and decide their held actions.
#[async_trait]
pub trait HeldDecisions: Send + Sync {
    /// `user`'s held action `id`.
    async fn get(
        &self,
        id: HeldActionId,
        user: &MacroUserIdStr<'static>,
    ) -> Result<HeldAction, HeldError>;
    /// Approve or decline it.
    async fn decide(
        &self,
        id: HeldActionId,
        user: &MacroUserIdStr<'static>,
        approve: bool,
    ) -> Result<HeldAction, HeldError>;
}

/// [`DeleteApprovals`] and [`HeldDecisions`] over one store.
pub struct McpDeleteApprovals<Store> {
    held: HeldActions<Store>,
    previews: Arc<dyn DeletePreviews>,
    notices: Arc<dyn HeldNotices>,
    /// The web app's origin, for approval links.
    app_url: String,
}

impl<Store: HeldActionStore> McpDeleteApprovals<Store> {
    /// Over `store`, previewing rows with `previews` and telling people
    /// through `notices`; links point at `app_url`.
    pub fn new(
        store: Store,
        previews: Arc<dyn DeletePreviews>,
        notices: Arc<dyn HeldNotices>,
        app_url: &str,
    ) -> Self {
        Self {
            held: HeldActions::new(store),
            previews,
            notices,
            app_url: app_url.trim_end_matches('/').to_owned(),
        }
    }

    /// The approval page of `id`.
    pub fn link(&self, id: HeldActionId) -> String {
        format!("{}/{APPROVAL_PATH}/{id}", self.app_url)
    }

    /// What the hold binds and says, for this call.
    async fn binding(
        &self,
        user: &MacroUserIdStr<'static>,
        tool: &str,
        arguments: &Value,
    ) -> Result<Bound, String> {
        if tool != QUERY_DATABASE {
            let deletes = agent_egress::domain::approval::deletes(
                agent_egress::domain::approval::MACRO_SERVER_SLUG,
                tool,
                arguments,
            );
            return Ok(Bound::Call {
                binding: Value::Null,
                summary: if deletes {
                    format!("Run {tool} with the details shown, which deletes something.")
                } else {
                    format!("Run {tool} with the details shown, which reaches people outside the workspace.")
                },
            });
        }
        let request = sql_request(arguments)?;
        let sql = request.sql.clone();
        match self.previews.preview(user, request).await? {
            None => Ok(Bound::Call {
                binding: Value::Null,
                summary: format!("Run this on your databases, which deletes data: {sql}"),
            }),
            Some(preview) if preview.rows.is_empty() => Ok(Bound::NothingMatches),
            Some(preview) => {
                let mut rows: Vec<Uuid> = preview.rows.iter().map(|row| row.into_uuid()).collect();
                rows.sort_unstable();
                rows.dedup();
                let count = rows.len();
                let plural = if count == 1 { "" } else { "s" };
                Ok(Bound::Call {
                    binding: json!({ "table": preview.table_id, "rows": rows }),
                    summary: format!(
                        "Delete {count} row{plural} from {}: {sql}",
                        preview.table_name
                    ),
                })
            }
        }
    }
}

/// A call's binding, or that it deletes nothing now.
enum Bound {
    Call { binding: Value, summary: String },
    NothingMatches,
}

/// A `QueryDatabase` call's arguments as the SQL service takes them.
fn sql_request(arguments: &Value) -> Result<SqlRequest, String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Version {
        table_id: TableId,
        version: i64,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Query {
        sql: String,
        #[serde(default)]
        database_id: Option<DatabaseId>,
        #[serde(default)]
        base_versions: Option<Vec<Version>>,
    }
    let query: Query = serde_json::from_value(arguments.clone())
        .map_err(|error| format!("Nothing was deleted: the arguments do not read: {error}."))?;
    Ok(SqlRequest {
        sql: query.sql,
        scope: query.database_id,
        base_versions: query
            .base_versions
            .into_iter()
            .flatten()
            .map(|entry| (entry.table_id, TableVersion(entry.version)))
            .collect(),
    })
}

/// The rows an approved hold binds, if any.
fn bound_rows(held: &HeldAction) -> Option<Vec<Uuid>> {
    serde_json::from_value(held.binding.get("rows")?.clone()).ok()
}

fn expiry(held: &HeldAction) -> String {
    held.expires_at.to_rfc3339_opts(SecondsFormat::Secs, true)
}

#[async_trait]
impl<Store: HeldActionStore> DeleteApprovals for McpDeleteApprovals<Store> {
    #[tracing::instrument(name = "mcp.held_delete.admit", skip_all, fields(tool))]
    async fn admit(
        &self,
        user: &MacroUserIdStr<'static>,
        tool: &str,
        arguments: &Value,
        requester: Option<String>,
    ) -> DeleteAdmission {
        let (binding, summary) = match self.binding(user, tool, arguments).await {
            Ok(Bound::Call { binding, summary }) => (binding, summary),
            // Nothing to approve; run it bound to no rows, so a row that
            // starts matching in between is not deleted either.
            Ok(Bound::NothingMatches) => return DeleteAdmission::RunRows(Vec::new()),
            Err(text) => {
                return DeleteAdmission::Answer {
                    text,
                    details: json!({ "status": "not_run" }),
                };
            }
        };
        let admission = self
            .held
            .admit(Ask {
                user,
                tool,
                arguments,
                binding,
                summary,
                requester,
            })
            .await;
        match admission {
            Ok(Admission::Run(held)) => match bound_rows(&held) {
                Some(rows) => DeleteAdmission::RunRows(rows),
                None => DeleteAdmission::RunTool,
            },
            Ok(Admission::Waiting { held, new }) => {
                let link = self.link(held.id);
                // A new hold is announced once; a repeated call only answers.
                if new {
                    self.notices.notify(&held, &link).await;
                }
                DeleteAdmission::Answer {
                    text: format!(
                        "Nothing ran yet: this asks the person first. Ask them to \
                         approve it at {link} (it is also in their workspace inbox). Once they \
                         have, make exactly the same call again and it runs, once. The approval \
                         covers this call only ({}), and it expires at {}.",
                        held.summary,
                        expiry(&held)
                    ),
                    details: json!({
                        "status": "waiting_for_approval",
                        "approvalId": held.id,
                        "approvalUrl": link,
                        "expiresAt": expiry(&held),
                    }),
                }
            }
            Ok(Admission::Declined(held)) => DeleteAdmission::Answer {
                text: format!(
                    "The person declined this delete, so nothing was deleted. Do not ask again \
                     unless they tell you to ({}).",
                    held.summary
                ),
                details: json!({ "status": "declined", "approvalId": held.id }),
            },
            Err(error) => {
                tracing::error!(error = ?error, "could not hold a delete for approval");
                DeleteAdmission::Answer {
                    text: "Nothing was deleted: the approval could not be set up right now. \
                           Try again shortly."
                        .to_owned(),
                    details: json!({ "status": "not_run" }),
                }
            }
        }
    }
}

#[async_trait]
impl<Store: HeldActionStore> HeldDecisions for McpDeleteApprovals<Store> {
    async fn get(
        &self,
        id: HeldActionId,
        user: &MacroUserIdStr<'static>,
    ) -> Result<HeldAction, HeldError> {
        self.held.get(id, user).await
    }

    async fn decide(
        &self,
        id: HeldActionId,
        user: &MacroUserIdStr<'static>,
        approve: bool,
    ) -> Result<HeldAction, HeldError> {
        self.held.decide(id, user, approve).await
    }
}

/// The approval routes' state.
pub struct HeldActionRouterState<Auth> {
    decisions: Arc<dyn HeldDecisions>,
    authorization: MacroAuthorizationState<Auth>,
}

impl<Auth> Clone for HeldActionRouterState<Auth> {
    fn clone(&self) -> Self {
        Self {
            decisions: Arc::clone(&self.decisions),
            authorization: self.authorization.clone(),
        }
    }
}

impl<Auth> FromRef<HeldActionRouterState<Auth>> for MacroAuthorizationState<Auth> {
    fn from_ref(state: &HeldActionRouterState<Auth>) -> Self {
        state.authorization.clone()
    }
}

/// `GET /held-actions/{id}` (the card) and `POST /held-actions/{id}/decision`
/// (`{ "approve": bool }`). Mount at the root.
pub fn held_action_router<Auth, S>(
    decisions: Arc<dyn HeldDecisions>,
    authorization: MacroAuthorizationState<Auth>,
) -> Router<S>
where
    Auth: MacroAuthorizationService,
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/held-actions/{id}", get(get_held::<Auth>))
        .route("/held-actions/{id}/decision", post(decide_held::<Auth>))
        .with_state(HeldActionRouterState {
            decisions,
            authorization,
        })
}

/// The person's decision.
#[derive(Debug, Deserialize)]
pub struct Decision {
    /// Approve (true) or decline (false).
    pub approve: bool,
}

/// A held action route's refusal.
pub struct HeldApiError(StatusCode, &'static str);

impl IntoResponse for HeldApiError {
    fn into_response(self) -> Response {
        (self.0, self.1).into_response()
    }
}

impl From<HeldError> for HeldApiError {
    fn from(error: HeldError) -> Self {
        match error {
            HeldError::NotFound => Self(StatusCode::NOT_FOUND, "No such approval."),
            HeldError::NotPending => Self(
                StatusCode::CONFLICT,
                "This approval was already decided or has expired.",
            ),
            HeldError::Internal(report) => {
                tracing::error!(error = ?report, "held action route failed");
                Self(StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong.")
            }
        }
    }
}

fn held_id(id: &str) -> Result<HeldActionId, HeldApiError> {
    Uuid::parse_str(id)
        .map(HeldActionId)
        .map_err(|_| HeldApiError(StatusCode::NOT_FOUND, "No such approval."))
}

/// The caller's held action, for its card.
#[tracing::instrument(skip_all, err(Debug))]
async fn get_held<Auth: MacroAuthorizationService>(
    State(state): State<HeldActionRouterState<Auth>>,
    caller: MacroAuthorizationExtractor<Auth, UserOnly>,
    Path(id): Path<String>,
) -> Result<Json<HeldAction>, HeldApiError> {
    let held = state
        .decisions
        .get(held_id(&id)?, &caller.authorization.macro_user_id)
        .await?;
    Ok(Json(held))
}

/// Approve or decline. Only the person, in their own signed-in session: an
/// API key, a token or any program is refused, or an agent could approve
/// the delete it asked for.
#[tracing::instrument(skip_all, fields(approve = decision.approve), err(Debug))]
async fn decide_held<Auth: MacroAuthorizationService>(
    State(state): State<HeldActionRouterState<Auth>>,
    caller: MacroAuthorizationExtractor<Auth, UserOnly>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(decision): Json<Decision>,
) -> Result<Json<HeldAction>, HeldApiError> {
    if !caller.authorization.is_human_session()
        || is_program_run(caller.authorization.attribution(), &headers)
    {
        return Err(HeldApiError(
            StatusCode::FORBIDDEN,
            "Only the person can approve this, in the workspace.",
        ));
    }
    let held = state
        .decisions
        .decide(
            held_id(&id)?,
            &caller.authorization.macro_user_id,
            decision.approve,
        )
        .await?;
    Ok(Json(held))
}

impl std::fmt::Debug for HeldApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.0, self.1)
    }
}

impl std::fmt::Display for HeldApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.1)
    }
}
