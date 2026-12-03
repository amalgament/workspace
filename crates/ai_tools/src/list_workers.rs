//! ListWorkers: the workers a person can open, through the same
//! `WorkerService::list` call as `GET /workers`. It lives here because it
//! only reads the list the workers service already scopes to its caller.

use ai_toolset::{
    AsyncTool, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations, ToolCallError,
    ToolResult,
};
use async_trait::async_trait;
use entity_access::domain::ports::EntityAccessService;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use workspace_workers::domain::models::{WorkerError, WorkerSummary};
use workspace_workers::domain::ports::WorkerService;
use workspace_workers::inbound::toolset::{RunOrigin, WorkersToolContext};

/// Most workers one list returns.
pub const MAX_LISTED_WORKERS: usize = 200;

/// List the workers the user can open.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "ListWorkers",
    description = "List the workers the user can open, most recently changed first: id, name, \
        owner, when it last changed and the user's access to it. Use ReadWorker for one \
        worker's code. With people, call a worker an app that runs on its own."
)]
pub struct ListWorkers {
    /// Keep only workers whose name contains this text, in any letter case.
    #[serde(default)]
    pub name_contains: Option<String>,
}

impl ToolAnnotated for ListWorkers {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::read_only("List workers");
}

/// One worker in a list.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListedWorker {
    /// The worker's id, for ReadWorker, EditWorker and RunWorker.
    pub worker_id: Uuid,
    /// Its name.
    pub name: String,
    /// The owner's user id.
    pub owner_id: String,
    /// When it last changed, as an ISO time.
    pub updated_at: String,
    /// The user's access: view, comment, edit or owner.
    pub access: String,
}

impl From<WorkerSummary> for ListedWorker {
    fn from(worker: WorkerSummary) -> Self {
        Self {
            worker_id: worker.id,
            name: worker.name,
            owner_id: worker.owner_id,
            updated_at: worker.updated_at.to_rfc3339(),
            access: worker.access.to_string(),
        }
    }
}

/// The workers a list call returns.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListedWorkers {
    /// The workers, most recently changed first.
    pub workers: Vec<ListedWorker>,
    /// How many matched; more than `workers` holds when the list was cut.
    pub total: usize,
}

/// What the model reads when the list fails. Listing takes no id and saves
/// nothing, so the only refusals it can meet are about the caller's team;
/// those are plain sentences. Anything else stays in the log.
fn list_failed(error: WorkerError) -> ToolCallError {
    let description = match &error {
        WorkerError::NoTeam | WorkerError::SupportSeat | WorkerError::Paused => error.to_string(),
        _ => "The list could not be read. Retry the call.".to_owned(),
    };
    ToolCallError {
        description,
        internal_error: anyhow::Error::new(error),
    }
}

#[async_trait]
impl<Service, EntityAccess, Origin> AsyncTool<WorkersToolContext<Service, EntityAccess, Origin>>
    for ListWorkers
where
    Service: WorkerService,
    EntityAccess: EntityAccessService,
    Origin: RunOrigin,
{
    type Output = ListedWorkers;

    #[tracing::instrument(skip_all, fields(user_id = ?request.user_id), err)]
    async fn call(
        &self,
        context: ServiceContext<WorkersToolContext<Service, EntityAccess, Origin>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        // The service keeps only what this user can open on their team.
        let workers = context
            .service
            .list(request.user_id)
            .await
            .map_err(list_failed)?;
        let wanted = self
            .name_contains
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_lowercase);
        let matching: Vec<ListedWorker> = workers
            .into_iter()
            .filter(|worker| {
                wanted
                    .as_ref()
                    .is_none_or(|text| worker.name.to_lowercase().contains(text))
            })
            .map(ListedWorker::from)
            .collect();
        let total = matching.len();
        Ok(ListedWorkers {
            workers: matching.into_iter().take(MAX_LISTED_WORKERS).collect(),
            total,
        })
    }
}
