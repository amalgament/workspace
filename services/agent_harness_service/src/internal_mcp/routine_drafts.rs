//! `SubmitRoutineDraft`: how a routine draft's session hands its routine
//! back with direct tools. The draft is always the calling session's own,
//! read from the credential the request authenticated with, never from an
//! argument; the routine gets saving's checks, as `macro.routines.check`
//! gives a code-mode program, and nothing is saved.

use std::sync::Arc;

use agent_session::domain::model::AgentSession;
use ai_toolset::{
    AsyncTool, AsyncToolCollection, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations,
    ToolCallError, ToolResult,
};
use macro_user_id::user_id::MacroUserIdStr;
use scheduled_action::domain::models::{ActionConfiguration, CreatedItem, RoutineCheck};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use uuid::Uuid;

/// The tool's name on the internal server.
pub(crate) const SUBMIT_ROUTINE_DRAFT: &str = "SubmitRoutineDraft";

/// Where a draft's routine is checked and kept as its answer: the
/// scheduler, in this process.
#[async_trait::async_trait]
pub(crate) trait DraftSubmissions: Send + Sync {
    /// Check `routine` as `owner`'s and keep the check as `session`'s
    /// draft's answer, with what it `created`. Refused when `session` is not
    /// drafting a routine for `owner`.
    async fn submit(
        &self,
        owner: &MacroUserIdStr<'static>,
        session: Uuid,
        routine: ActionConfiguration,
        created: Vec<CreatedItem>,
    ) -> anyhow::Result<RoutineCheck>;
}

/// Whether `session` drafts a routine, so it is offered the tool: a hidden
/// background session its opener gave instructions, whose turns nobody
/// watches (`containers::reply_delivery`). The scheduler still checks that
/// it is a draft when it submits.
pub(crate) fn drafts_a_routine(session: &AgentSession) -> bool {
    session.is_background() && session.instructions.is_some()
}

/// The calling session and the scheduler it hands back to.
#[derive(Clone)]
pub(crate) struct DraftToolContext {
    pub(crate) drafts: Arc<dyn DraftSubmissions>,
    pub(crate) session: AgentSession,
}

pub(crate) fn toolset() -> AsyncToolCollection<DraftToolContext> {
    AsyncToolCollection::new().add_tool::<SubmitRoutineDraft, DraftToolContext>()
}

/// Hand the drafted routine back for its owner to review.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(
    title = "SubmitRoutineDraft",
    description = "Hand the routine you drafted back for its owner to review. It runs every check saving the routine would (its trigger, its steps, and a type-check of each code step against the SDK) and saves nothing. Returns `ok`, `problems` (why saving would fail, besides code) and `steps` (code steps that don't type-check, by their place among the steps, with the checker's errors). Every submission is kept as the draft's answer, the last passing one winning, so submit only the whole routine you mean to hand back; fix what it reports and submit the whole routine again. Once it returns `ok: true` you are done."
)]
pub(crate) struct SubmitRoutineDraft {
    /// The whole routine.
    routine: DraftedRoutine,
    /// What you created for the routine to use, such as the database it adds
    /// rows to, each as `{"entityType": "database", "entityId": "<id>"}`.
    /// Empty when you created nothing.
    #[serde(default)]
    created: Vec<CreatedForRoutine>,
}

/// A routine as the scheduler stores it.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DraftedRoutine {
    /// Short descriptive name.
    name: String,
    /// When it runs: `{"type": "cron", "schedule": "0 0 9 * * MON", "timezone": "America/New_York"}`
    /// (six fields, weekdays named), `{"type": "once", "at": "<RFC 3339>"}`,
    /// `{"type": "events", "filters": [{"events": ["channel.message_posted"], "ids": ["<channel id>"]}]}`
    /// (`ids` only to watch particular items; `tables` and `condition` where
    /// allowed), `{"type": "date_column", "database_id", "table_id", "column", "when"}`,
    /// or `{"type": "multiple", "triggers": [...]}`.
    #[schemars(with = "Map<String, Value>")]
    trigger: Value,
    /// What it does each run, in order: `code` steps
    /// (`{"type": "code", "title", "summary", "knobs", "sentence", "source"}`)
    /// and at most one Ask AI step (`{"type": "agent", "model", "instructions"}`).
    steps: Vec<Map<String, Value>>,
}

/// Something created for the routine to use.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreatedForRoutine {
    /// Its kind: `database`, `document`, `channel`, `project`, `task` and so on.
    entity_type: String,
    /// Its id.
    entity_id: String,
}

impl ToolAnnotated for SubmitRoutineDraft {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::additive("Submit routine draft");
}

fn refused(description: String) -> ToolCallError {
    ToolCallError {
        internal_error: anyhow::anyhow!(description.clone()),
        description,
    }
}

impl SubmitRoutineDraft {
    /// The routine as `macro.routines.check` sends it to the scheduler: an
    /// enabled agent routine of these steps. Rejected with serde's message,
    /// which names the field, as the check route rejects a body.
    fn configuration(&self) -> Result<ActionConfiguration, serde_json::Error> {
        serde_json::from_value(json!({
            "name": self.routine.name,
            "trigger": self.routine.trigger,
            "kind": "Agent",
            "task": { "steps": self.routine.steps },
            "enabled": true,
        }))
    }

    fn created(&self) -> Result<Vec<CreatedItem>, serde_json::Error> {
        self.created
            .iter()
            .map(|item| {
                serde_json::from_value(json!({
                    "entityType": item.entity_type,
                    "entityId": item.entity_id,
                }))
            })
            .collect()
    }
}

#[async_trait::async_trait]
impl AsyncTool<DraftToolContext> for SubmitRoutineDraft {
    type Output = Value;

    #[tracing::instrument(name = "routine.draft.submit", skip_all, fields(
        agent.session.id = %context.session.id,
        routine.check.ok = tracing::field::Empty,
    ), err)]
    async fn call(
        &self,
        context: ServiceContext<DraftToolContext>,
        _request: RequestContext,
    ) -> ToolResult<Value> {
        let routine = self
            .configuration()
            .map_err(|error| refused(format!("Invalid routine: {error}.")))?;
        let created = self
            .created()
            .map_err(|error| refused(format!("Invalid `created`: {error}.")))?;
        // The draft is the owner's: whoever prompted the turn, the session
        // drafts for the person who asked for the draft.
        let owner = context
            .session
            .owner_user()
            .map_err(|error| refused(error.to_string()))?;
        let check = context
            .drafts
            .submit(owner, context.session.id.as_uuid(), routine, created)
            .await
            .map_err(|error| {
                let not_drafting = matches!(
                    error.downcast_ref::<scheduled_action::domain::models::ActionPolicyError>(),
                    Some(scheduled_action::domain::models::ActionPolicyError::NotDrafting)
                );
                if not_drafting {
                    refused(
                        "This session is not drafting a routine, so nothing was handed back."
                            .to_owned(),
                    )
                } else {
                    refused(format!("The routine could not be checked: {error}"))
                }
            })?;
        tracing::Span::current().record("routine.check.ok", check.ok);
        // The verdict and its feedback; the routine as it would be stored
        // stays with the draft, which the model has no use for.
        Ok(json!({
            "ok": check.ok,
            "problems": check.problems,
            "steps": check.steps,
        }))
    }
}
