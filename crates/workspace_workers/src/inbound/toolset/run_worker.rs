use ai_toolset::{
    AsyncTool, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations, ToolResult,
};
use async_trait::async_trait;
use entity_access::domain::models::ViewAccessLevel;
use entity_access::domain::ports::EntityAccessService;
use schemars::JsonSchema;
use serde::Deserialize;
use uuid::Uuid;

use super::{MAX_TOOL_RUN_TEXT, RunOrigin, ToolRun, WorkersToolContext, attended, tool_error};
use crate::domain::models::WorkerError;
use crate::domain::ports::WorkerService;
use bot_id::BotId;

use crate::domain::run::models::{RunAs, RunProgram, StartRun};

/// Run a worker's current version as the user and wait for it.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "RunWorker",
    description = "Run a worker's current version now, as the user, and wait up to 30 seconds \
        for it. Its writes are real: they change the user's data like any other edit. Returns \
        the run: status succeeded with what main returned, or failed, timed_out or refused with \
        the reason, plus its logs. A run refused because the user has not allowed this version \
        means they must open it in the workspace and choose Allow; this tool cannot allow it. \
        In a routine's session or any turn no person prompted, only a version a person \
        approved to run on its own runs. Every run, refused ones included, is kept in the run \
        history (ListWorkerRuns); each run names its version and links to that version's code."
)]
pub struct RunWorker {
    /// The worker's id.
    pub worker_id: Uuid,
    /// Passed to `main` as `input`; null when left out.
    #[serde(default)]
    pub input: serde_json::Value,
}

impl ToolAnnotated for RunWorker {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::destructive("Run worker").without_idempotent();
}

impl RunWorker {
    /// The run this call asks for, by `Origin`'s trigger, never deeper than
    /// a person's own run.
    /// `version` is the one this call checked, if it checked one; the run
    /// is refused when that is no longer current.
    /// `agent` is the agent calling the tool, whose writes the run makes.
    pub(crate) fn start<Origin: RunOrigin>(&self, agent: BotId, version: Option<i32>) -> StartRun {
        StartRun {
            input: self.input.clone(),
            program: RunProgram {
                agent: Some(agent),
                routine_id: None,
            },
            trigger: Origin::TRIGGER,
            depth: 0,
            version,
        }
    }
}

#[async_trait]
impl<Service, EntityAccess, Origin> AsyncTool<WorkersToolContext<Service, EntityAccess, Origin>>
    for RunWorker
where
    Service: WorkerService,
    EntityAccess: EntityAccessService,
    Origin: RunOrigin,
{
    type Output = ToolRun;

    #[tracing::instrument(skip_all, fields(user_id = ?request.user_id, worker_id = %self.worker_id), err)]
    async fn call(
        &self,
        context: ServiceContext<WorkersToolContext<Service, EntityAccess, Origin>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        // With nobody at the keyboard (a routine's session, a turn no person
        // prompted, background work), only a version a person approved to
        // run on its own may run, exactly as for a routine's own run.
        let mut checked = None;
        if !attended(context.turns.as_ref(), &request).await {
            // A support seat runs only in its own person's turn, never from
            // a routine or a turn nobody prompted, approved or not.
            if context
                .service
                .support_seat(request.user_id.clone())
                .await
                .map_err(tool_error)?
            {
                return Err(support_seat_unattended());
            }
            let receipt = context
                .receipt::<ViewAccessLevel>(&request.user_id, self.worker_id, "run")
                .await?;
            let worker = context.service.get(receipt).await.map_err(tool_error)?;
            if !worker.approved_unattended {
                return Err(not_approved(self.worker_id, worker.version));
            }
            // Run exactly the approved version: an edit landing in between
            // is refused as stale, never run in its place.
            checked = Some(worker.version);
        }
        // The run service checks access itself: no grant reads as not found.
        let run = context
            .runs
            .run(
                self.worker_id,
                RunAs::Caller(request.user_id),
                self.start::<Origin>(context.actor, checked),
            )
            .await
            .map_err(run_error)?;
        let code_url = context.code_url(run.worker_id, run.version);
        Ok(ToolRun::cut(run, MAX_TOOL_RUN_TEXT, code_url))
    }
}

/// Why an unattended turn may not run this version.
pub(crate) fn not_approved(worker_id: Uuid, version: i32) -> ai_toolset::ToolCallError {
    ai_toolset::ToolCallError {
        description: format!(
            "Nothing ran. This turn has no person behind it, so it may only run a version a \
             person approved to run on its own, and version {version} of worker {worker_id} is \
             not approved. A person must open it in the workspace and choose Allow; you cannot \
             approve it."
        ),
        internal_error: anyhow::Error::new(WorkerError::Undeclared(
            "unattended run of an unapproved version".to_owned(),
        )),
    }
}

/// Why a support seat's unattended turn may not run anything.
pub(crate) fn support_seat_unattended() -> ai_toolset::ToolCallError {
    ai_toolset::ToolCallError {
        description: "Nothing ran. A support seat may run an app only in its own turn, never \
            from a routine or a turn no person prompted."
            .to_owned(),
        internal_error: anyhow::Error::new(WorkerError::SupportSeat),
    }
}

/// The text the model reads for a refused run; a version that changed while
/// it was starting is said plainly.
pub(crate) fn run_error(error: WorkerError) -> ai_toolset::ToolCallError {
    match error {
        WorkerError::Stale { .. } => ai_toolset::ToolCallError {
            description: STARTED_STALE.to_owned(),
            internal_error: anyhow::Error::new(error),
        },
        other => tool_error(other),
    }
}

/// What the model is told when the checked version moved on.
pub const STARTED_STALE: &str =
    "This changed while it was starting. Run it again to use the latest version.";
