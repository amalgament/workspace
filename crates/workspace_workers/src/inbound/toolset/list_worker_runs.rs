use ai_toolset::{
    AsyncTool, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations, ToolResult,
};
use async_trait::async_trait;
use entity_access::domain::ports::EntityAccessService;
use schemars::JsonSchema;
use serde::Deserialize;
use uuid::Uuid;

use super::{MAX_TOOL_RUN_TEXT, RunOrigin, ToolRun, WorkersToolContext, tool_error};
use crate::domain::ports::WorkerService;

/// Most runs one list returns.
pub const MAX_LISTED_RUNS: usize = 50;
/// Runs a list returns when no limit is given.
pub const DEFAULT_LISTED_RUNS: usize = 10;
/// Longest result, error or log text per run in a list.
const LISTED_RUN_TEXT: usize = 1024;

/// A worker's recent runs, or one run in full.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "ListWorkerRuns",
    description = "List a worker's runs the user may see, newest first: when, what started it, \
        the version and a link to its code, the status, and the result, error and logs cut short. Pass runId to read \
        one run with its full result, error and logs, such as before fixing a failure with \
        EditWorker."
)]
pub struct ListWorkerRuns {
    /// The worker's id.
    pub worker_id: Uuid,
    /// One run to read in full.
    #[serde(default)]
    pub run_id: Option<Uuid>,
    /// How many runs to list, 1 to 50; 10 when left out.
    #[serde(default)]
    pub limit: Option<usize>,
}

impl ToolAnnotated for ListWorkerRuns {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::read_only("List worker runs");
}

impl ListWorkerRuns {
    /// How many runs to list.
    pub(crate) fn limit(&self) -> usize {
        self.limit
            .unwrap_or(DEFAULT_LISTED_RUNS)
            .clamp(1, MAX_LISTED_RUNS)
    }
}

/// The runs a list call returns.
#[derive(Debug, Clone, serde::Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolRuns {
    /// The runs, newest first.
    pub runs: Vec<ToolRun>,
}

#[async_trait]
impl<Service, EntityAccess, Origin> AsyncTool<WorkersToolContext<Service, EntityAccess, Origin>>
    for ListWorkerRuns
where
    Service: WorkerService,
    EntityAccess: EntityAccessService,
    Origin: RunOrigin,
{
    type Output = ToolRuns;

    #[tracing::instrument(skip_all, fields(user_id = ?request.user_id, worker_id = %self.worker_id), err)]
    async fn call(
        &self,
        context: ServiceContext<WorkersToolContext<Service, EntityAccess, Origin>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        if let Some(run_id) = self.run_id {
            let run = context
                .runs
                .get_run(run_id, request.user_id)
                .await
                .map_err(tool_error)?;
            if run.worker_id != self.worker_id {
                return Err(tool_error(crate::domain::models::WorkerError::Invalid(
                    format!("run {run_id} is not a run of worker {}", self.worker_id),
                )));
            }
            let code_url = context.code_url(run.worker_id, run.version);
            return Ok(ToolRuns {
                runs: vec![ToolRun::cut(run, MAX_TOOL_RUN_TEXT, code_url)],
            });
        }
        let runs = context
            .runs
            .runs(self.worker_id, request.user_id)
            .await
            .map_err(tool_error)?;
        Ok(ToolRuns {
            runs: runs
                .into_iter()
                .take(self.limit())
                .map(|run| {
                    let code_url = context.code_url(run.worker_id, run.version);
                    ToolRun::cut(run, LISTED_RUN_TEXT, code_url)
                })
                .collect(),
        })
    }
}
