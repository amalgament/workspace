//! Outward actions with nobody present wait for the person's approval
//! (owner decision, 2026-11-25: a routine's or worker's email, event or
//! write that reaches people is held, not refused).
//!
//! A routine's step or a worker run has no chat to show a card in, so its
//! outward call is held (`crates/held_approvals`): the person whose account
//! sends it gets an inbox note linking to the approval page
//! (`/app/approvals/{id}`), and only they decide it there, in their own
//! signed-in session. The hold is bound to the person, the tool and the
//! call's canonical arguments (never the model's quoted confirmation), runs
//! once and expires.
//!
//! What runs on approval depends on the call:
//! - A confirmed email or event (`SendConfirmedEmail`,
//!   `CreateConfirmedCalendarEvent`) runs the moment the person approves it,
//!   through its [`HeldRunner`], since a routine's step does not run again
//!   on its own.
//! - Anything else (a worker's custom-connection write) runs when the same
//!   call is made again, once.
//!
//! Either way the single-use claim decides, so it runs at most once.
//! Installed once at startup; until then every such call is refused.

#[cfg(test)]
mod test;

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use chrono::SecondsFormat;
use held_approvals::domain::model::{HeldAction, HeldActionId};
use held_approvals::domain::ports::HeldActionStore;
use held_approvals::domain::service::{Admission, Ask, HeldActions, HeldError};
use macro_user_id::user_id::MacroUserIdStr;
use serde_json::Value;

use crate::public_mcp::held_deletes::{HeldDecisions, HeldNotices};

/// The web app's page for one held action.
const APPROVAL_PATH: &str = "app/approvals";

/// The confirmed email tool's registered name.
pub const SEND_CONFIRMED_EMAIL: &str = "SendConfirmedEmail";
/// The confirmed calendar tool's registered name.
pub const CREATE_CONFIRMED_CALENDAR_EVENT: &str = "CreateConfirmedCalendarEvent";

/// Told when no holds are installed.
pub const UNAVAILABLE: &str =
    "Nothing was sent: the person's approval could not be asked for here. Try again shortly.";

/// What an outward call with nobody present may do now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutwardAdmission {
    /// The person approved it: run it now, once (already claimed).
    Run,
    /// Waiting for the person; nothing ran. The text says so plainly.
    Waiting(String),
    /// The person declined it; nothing ran.
    Declined(String),
    /// The approval could not be set up; nothing ran.
    Unavailable(String),
}

/// One outward call to hold.
#[derive(Debug, Clone)]
pub struct OutwardAsk<'call> {
    /// Whose account sends it; only they decide it.
    pub user: &'call MacroUserIdStr<'static>,
    /// The tool, or a fixed label for a non-tool call.
    pub tool: &'call str,
    /// Its canonical arguments, as the page shows them.
    pub arguments: &'call Value,
    /// One sentence for the page and the inbox note.
    pub summary: String,
    /// Who asked ("Your routine", "Your app").
    pub requester: String,
    /// The unattended agent session that made the call (a routine's run, a
    /// routine draft), when an agent's native tool made it: the hold then
    /// runs it, as the session's tool, the moment its person approves it
    /// ([`HeldOutward::with_native_runner`]), since the turn that made it
    /// has ended by then.
    pub session: Option<agent_session::domain::model::AgentSessionId>,
}

/// The binding of a native call held for `session`: bound to the session,
/// so the same call from another session is another hold, and read back to
/// run it there.
fn native_binding(session: agent_session::domain::model::AgentSessionId) -> Value {
    serde_json::json!({ NATIVE_SESSION: session.as_uuid().to_string() })
}

/// The binding key naming the session a held native call runs in.
const NATIVE_SESSION: &str = "agentSession";

/// The session a held native call runs in, when `binding` names one.
fn native_session(binding: &Value) -> Option<&str> {
    binding[NATIVE_SESSION].as_str()
}

/// Holds outward calls nobody is present for. Object safe: installed
/// process wide.
#[async_trait]
pub trait OutwardHolds: Send + Sync {
    /// Hold `ask`, or answer for the same call held before.
    async fn admit(&self, ask: OutwardAsk<'_>) -> OutwardAdmission;
}

/// Runs a held call the moment its person approves it.
#[async_trait]
pub trait HeldRunner: Send + Sync {
    /// Run `held` (already claimed, so this is its one run). `Err` is why it
    /// failed, for the logs.
    async fn run(&self, held: &HeldAction) -> Result<(), String>;
}

/// Tells the person an outward call waits for them: an inbox note
/// (`agent_message`) linking to the approval page.
pub struct IngressOutwardNotices<Ingress>(pub Arc<Ingress>);

#[async_trait]
impl<Ingress> HeldNotices for IngressOutwardNotices<Ingress>
where
    Ingress: notification::domain::service::NotificationIngress + Send + Sync + 'static,
{
    #[tracing::instrument(name = "outward_hold.notify", skip_all, fields(held_action_id = %held.id))]
    async fn notify(&self, held: &HeldAction, link: &str) {
        let from = held
            .requester
            .clone()
            .unwrap_or_else(|| "Your routine".to_owned());
        let request = notification::domain::models::SendNotificationRequestBuilder {
            notification_entity: model_entity::EntityType::User
                .with_entity_string(held.user.to_string()),
            secondary_notification_entity: None,
            notification: model_notifications::AgentMessageMetadata::new(
                &notice_text(&from, &held.summary),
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
            .inspect_err(|error| tracing::warn!(?error, "could not send a held send's notice"));
    }
}

/// The inbox note's text.
fn notice_text(from: &str, summary: &str) -> String {
    format!("{from} is waiting for your approval: {summary}. Open to approve or decline.")
}

/// [`OutwardHolds`] and [`HeldDecisions`] over one store. It decides every
/// held action of the person (held deletes too, which share the table) and
/// runs the calls that have a [`HeldRunner`] once approved.
pub struct HeldOutward<Store> {
    held: HeldActions<Store>,
    notices: Arc<dyn HeldNotices>,
    /// The web app's origin, for approval links.
    app_url: String,
    /// What runs on approval, by tool; set once at startup.
    runners: OnceLock<HashMap<String, Arc<dyn HeldRunner>>>,
    /// What runs a held native call of an unattended session on approval;
    /// set once at startup.
    native: OnceLock<Arc<dyn HeldRunner>>,
}

impl<Store: HeldActionStore> HeldOutward<Store> {
    /// Over `store`, telling people through `notices`; links point at
    /// `app_url`.
    pub fn new(store: Store, notices: Arc<dyn HeldNotices>, app_url: &str) -> Self {
        Self {
            held: HeldActions::new(store),
            notices,
            app_url: app_url.trim_end_matches('/').to_owned(),
            runners: OnceLock::new(),
            native: OnceLock::new(),
        }
    }

    /// Run a held native call of an unattended session (one held with its
    /// `session`) with `runner` as soon as it is approved. A second call is
    /// ignored.
    pub fn with_native_runner(&self, runner: Arc<dyn HeldRunner>) {
        if self.native.set(runner).is_err() {
            tracing::warn!("the held native runner was installed twice; keeping the first");
        }
    }

    /// Run these tools' holds as soon as they are approved. A second call is
    /// ignored.
    pub fn with_runners(&self, runners: HashMap<String, Arc<dyn HeldRunner>>) {
        if self.runners.set(runners).is_err() {
            tracing::warn!("held runners were installed twice; keeping the first");
        }
    }

    /// The approval page of `id`.
    pub fn link(&self, id: HeldActionId) -> String {
        format!("{}/{APPROVAL_PATH}/{id}", self.app_url)
    }

    fn runner(&self, tool: &str) -> Option<&Arc<dyn HeldRunner>> {
        self.runners.get().and_then(|runners| runners.get(tool))
    }

    /// What runs `held` once it is approved: for a call an unattended
    /// session made, the native runner, which runs it in that session (its
    /// agent, usage and billing), a confirmed send included; else its tool's
    /// own runner.
    fn runner_for(&self, tool: &str, binding: &Value) -> Option<&Arc<dyn HeldRunner>> {
        if native_session(binding).is_some() {
            return self.native.get();
        }
        self.runner(tool)
    }

    /// Hold `ask` until `until` (a call that runs at a set time, such as a
    /// scheduled post), or answer for the same call held before; a new hold
    /// sends its person the inbox note. An approved answer is used up here,
    /// so the caller runs it once.
    pub async fn hold_until(
        &self,
        ask: OutwardAsk<'_>,
        until: chrono::DateTime<chrono::Utc>,
    ) -> Result<Admission, HeldError> {
        let admission = self
            .held
            .admit_until(
                Ask {
                    user: ask.user,
                    tool: ask.tool,
                    arguments: ask.arguments,
                    binding: Value::Null,
                    summary: ask.summary,
                    requester: Some(ask.requester),
                },
                until,
            )
            .await?;
        if let Admission::Waiting { held, new: true } = &admission {
            self.notices.notify(held, &self.link(held.id)).await;
        }
        Ok(admission)
    }
}

#[async_trait]
impl<Store: HeldActionStore> OutwardHolds for HeldOutward<Store> {
    #[tracing::instrument(name = "outward_hold.admit", skip_all, fields(tool = ask.tool))]
    async fn admit(&self, ask: OutwardAsk<'_>) -> OutwardAdmission {
        let binding = ask.session.map_or(Value::Null, native_binding);
        let runs_on_approval = self.runner_for(ask.tool, &binding).is_some();
        let admission = self
            .held
            .admit(Ask {
                user: ask.user,
                tool: ask.tool,
                arguments: ask.arguments,
                binding,
                summary: ask.summary,
                requester: Some(ask.requester),
            })
            .await;
        match admission {
            Ok(Admission::Run(_)) => OutwardAdmission::Run,
            Ok(Admission::Waiting { held, new }) => {
                let link = self.link(held.id);
                if new {
                    self.notices.notify(&held, &link).await;
                }
                let expires = held.expires_at.to_rfc3339_opts(SecondsFormat::Secs, true);
                // An unattended agent's call: its turn goes on without it,
                // and it runs after the turn, once approved.
                if native_session(&held.binding).is_some() {
                    return OutwardAdmission::Waiting(format!(
                        "Waiting for the person's approval: nothing ran. This ({}) needs their \
                         approval first, at {link} (it is also in their inbox), and it runs \
                         once, the moment they approve it, after this turn too. Do not call it \
                         again or try it another way: finish the rest of the work, then say \
                         what is waiting for their approval. The approval expires at {expires}.",
                        held.summary
                    ));
                }
                let then = if runs_on_approval {
                    "It goes out once, the moment they approve it."
                } else {
                    "Once they approve it, run this again and it goes out, once."
                };
                OutwardAdmission::Waiting(format!(
                    "Waiting for your approval: nothing was sent yet. This ({}) reaches people \
                     outside the workspace, so the person whose account sends it approves it \
                     first, at {link} (it is also in their inbox). {then} The approval covers this exact \
                     call only and expires at {expires}.",
                    held.summary
                ))
            }
            Ok(Admission::Declined(held)) => OutwardAdmission::Declined(format!(
                "Nothing was sent: the person declined this ({}). Do not ask again unless they \
                 tell you to.",
                held.summary
            )),
            Err(error) => {
                tracing::error!(error = ?error, "could not hold an outward call for approval");
                OutwardAdmission::Unavailable(UNAVAILABLE.to_owned())
            }
        }
    }
}

#[async_trait]
impl<Store: HeldActionStore> HeldDecisions for HeldOutward<Store> {
    async fn get(
        &self,
        id: HeldActionId,
        user: &MacroUserIdStr<'static>,
    ) -> Result<HeldAction, HeldError> {
        self.held.get(id, user).await
    }

    #[tracing::instrument(name = "outward_hold.decide", skip_all, fields(held_action_id = %id, approve))]
    async fn decide(
        &self,
        id: HeldActionId,
        user: &MacroUserIdStr<'static>,
        approve: bool,
    ) -> Result<HeldAction, HeldError> {
        let held = self.held.decide(id, user, approve).await?;
        let Some(runner) = approve
            .then(|| self.runner_for(&held.tool, &held.binding))
            .flatten()
        else {
            return Ok(held);
        };
        // Claim it as a rerun would, so it runs once whoever gets there
        // first; a rerun that claimed it already sent it.
        match self
            .held
            .admit(Ask {
                user,
                tool: &held.tool,
                arguments: &held.arguments,
                binding: held.binding.clone(),
                summary: held.summary.clone(),
                requester: held.requester.clone(),
            })
            .await?
        {
            Admission::Run(claimed) => {
                if let Err(error) = runner.run(&claimed).await {
                    tracing::warn!(%error, "an approved held send did not go out");
                    return Err(HeldError::Internal(
                        rootcause::Report::new(RunFailed(error)).into_dynamic(),
                    ));
                }
            }
            other => tracing::info!(?other, "an approved held send was already claimed"),
        }
        Ok(held)
    }
}

/// An approved call that failed when it ran.
#[derive(Debug, thiserror::Error)]
#[error("the approved call did not run: {0}")]
struct RunFailed(String);

static HOLDS: OnceLock<Arc<dyn OutwardHolds>> = OnceLock::new();

/// Install the process's holds; a second install is ignored.
pub fn install(holds: Arc<dyn OutwardHolds>) {
    if HOLDS.set(holds).is_err() {
        tracing::warn!("outward holds were installed twice; keeping the first");
    }
}

/// The installed holds, if any.
pub fn installed() -> Option<&'static Arc<dyn OutwardHolds>> {
    HOLDS.get()
}

/// What a held confirmed call is run with in place of the model's quote,
/// which the tool requires and which decides nothing: the person approved it
/// on its page.
pub const APPROVED_ON_PAGE: &str = "Approved by the person on its approval page.";

/// Runs a held confirmed tool (`SendConfirmedEmail`,
/// `CreateConfirmedCalendarEvent`) as its person once they approved it, as
/// a person's own call: through the process's outside-action meter, with
/// [`ai_toolset::RequestContext::person_approved`] set.
pub struct ConfirmedToolRunner<Tool, Context> {
    context: Context,
    name: &'static str,
    tool: std::marker::PhantomData<fn() -> Tool>,
}

impl<Tool, Context> ConfirmedToolRunner<Tool, Context> {
    /// Runs `Tool`, registered as `name`, over `context`.
    pub fn new(context: Context, name: &'static str) -> Self {
        Self {
            context,
            name,
            tool: std::marker::PhantomData,
        }
    }
}

#[async_trait]
impl<Tool, Context> HeldRunner for ConfirmedToolRunner<Tool, Context>
where
    Tool: ai_toolset::AsyncTool<Context> + serde::de::DeserializeOwned + Send + Sync,
    Tool::Output: Send,
    Context: Clone + Send + Sync + 'static,
{
    #[tracing::instrument(name = "outward_hold.run", skip_all, fields(tool = self.name, held_action_id = %held.id), err)]
    async fn run(&self, held: &HeldAction) -> Result<(), String> {
        let mut arguments = held.arguments.clone();
        if let Some(object) = arguments.as_object_mut() {
            object.insert(
                crate::confirmed_approvals::USER_CONFIRMATION.to_owned(),
                Value::String(APPROVED_ON_PAGE.to_owned()),
            );
        }
        let tool: Tool = serde_json::from_value(arguments.clone())
            .map_err(|error| format!("the held arguments do not read: {error}"))?;
        ai_toolset::outside::metered_outside(
            ai_toolset::outside::meter(),
            &held.user,
            ai_toolset::outside::CallOrigin::Person,
            self.name,
            &arguments,
            tool.call(
                ai_toolset::ServiceContext(self.context.clone()),
                ai_toolset::RequestContext::new(held.user.clone()).with_person_approved(true),
            ),
        )
        .await
        .map(|_| ())
        .map_err(|error| error.description)
    }
}

/// The held label of a worker's custom-connection change that names a
/// person; its arguments are the exact call (host, method, path, fields).
pub const CUSTOM_CONNECTION_WRITE: &str = "CustomConnectionWrite";

/// A worker's custom-connection changes that name a person, held through
/// the installed [`OutwardHolds`]. Such a change goes out when the same call
/// runs again after its person approved it, once.
pub struct WorkerPersonWrites;

#[async_trait]
impl workspace_workers::domain::run::ports::PersonWriteHolds for WorkerPersonWrites {
    async fn admit(
        &self,
        write: &workspace_workers::domain::run::ports::PersonWrite,
    ) -> workspace_workers::domain::run::ports::PersonWriteVerdict {
        use workspace_workers::domain::run::ports::{NO_PERSON_WRITE_HOLDS, PersonWriteVerdict};
        let Some(holds) = installed() else {
            return PersonWriteVerdict::NotSent(NO_PERSON_WRITE_HOLDS.to_owned());
        };
        match holds
            .admit(OutwardAsk {
                user: &write.user,
                tool: CUSTOM_CONNECTION_WRITE,
                arguments: &write.call,
                summary: write.summary.clone(),
                requester: WORKER_REQUESTER.to_owned(),
                session: None,
            })
            .await
        {
            OutwardAdmission::Run => PersonWriteVerdict::Send,
            OutwardAdmission::Waiting(text)
            | OutwardAdmission::Declined(text)
            | OutwardAdmission::Unavailable(text) => PersonWriteVerdict::NotSent(text),
        }
    }
}

/// Who the inbox note says asks, for a worker's change.
const WORKER_REQUESTER: &str = "Your app";

/// Who the inbox note says asks, for an unattended agent's call.
const AGENT_REQUESTER: &str = "Your agent";

/// The in-process gate's [`UnattendedHolds`] over the process's
/// [`OutwardHolds`]: a call that needs a person, made in a turn nobody
/// attends (a routine's run, a routine draft), is held for them past the
/// turn, bound to its session, and runs once on approval
/// ([`HeldOutward::with_native_runner`]).
///
/// [`UnattendedHolds`]: agent_inmem::domain::tool_gate::UnattendedHolds
pub struct UnattendedNativeHolds(pub Arc<dyn OutwardHolds>);

impl agent_inmem::domain::tool_gate::UnattendedHolds for UnattendedNativeHolds {
    fn hold<'a>(
        &'a self,
        call: agent_inmem::domain::tool_gate::UnattendedCall<'a>,
    ) -> std::pin::Pin<
        Box<
            dyn Future<Output = agent_inmem::domain::tool_gate::UnattendedVerdict> + Send + 'a,
        >,
    > {
        use agent_inmem::domain::tool_gate::UnattendedVerdict;
        Box::pin(async move {
            match self
                .0
                .admit(OutwardAsk {
                    user: call.user,
                    tool: call.tool,
                    arguments: call.arguments,
                    summary: format!("{} from a run nobody watched", call.tool),
                    requester: AGENT_REQUESTER.to_owned(),
                    session: Some(call.session),
                })
                .await
            {
                OutwardAdmission::Run => UnattendedVerdict::Run,
                OutwardAdmission::Waiting(text)
                | OutwardAdmission::Declined(text)
                | OutwardAdmission::Unavailable(text) => UnattendedVerdict::NotRun(text),
            }
        })
    }
}

/// Tells a held native call's person how it went once it ran.
#[async_trait]
pub trait HeldOutcomes: Send + Sync {
    /// `held` ran: `Ok` with nothing more, or `Err` with why it failed.
    async fn ran(&self, held: &HeldAction, outcome: &Result<(), String>);
}

#[async_trait]
impl<Ingress> HeldOutcomes for IngressOutwardNotices<Ingress>
where
    Ingress: notification::domain::service::NotificationIngress + Send + Sync + 'static,
{
    #[tracing::instrument(name = "outward_hold.outcome", skip_all, fields(held_action_id = %held.id))]
    async fn ran(&self, held: &HeldAction, outcome: &Result<(), String>) {
        let from = held
            .requester
            .clone()
            .unwrap_or_else(|| AGENT_REQUESTER.to_owned());
        let text = match outcome {
            Ok(()) => format!("Done: {} ran once, as you approved.", held.summary),
            Err(error) => format!(
                "{} did not complete after you approved it: {error}",
                held.summary
            ),
        };
        let request = notification::domain::models::SendNotificationRequestBuilder {
            notification_entity: model_entity::EntityType::User
                .with_entity_string(held.user.to_string()),
            secondary_notification_entity: None,
            notification: model_notifications::AgentMessageMetadata::new(
                &text,
                None,
                Some(from),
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
            .inspect_err(|error| tracing::warn!(?error, "could not send a held call's outcome"));
    }
}

/// The session a held native call was made in, read back when its person
/// approves it: who it runs as and bills, and the agent it is attributed to,
/// exactly as the session's own turns run its tools.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldSessionScope {
    /// The session.
    pub session: agent_session::domain::model::AgentSessionId,
    /// Its owner, who approved the call; it runs as them and bills them.
    pub owner: MacroUserIdStr<'static>,
    /// The session's agent, whose writes these are.
    pub agent: bot_id::BotId,
    /// The agent's display name.
    pub agent_name: String,
    /// What the call's usage is metered as (the session's billing).
    pub feature: ai_usage::AiFeature,
}

/// Reads back the session a held native call was made in.
#[async_trait]
pub trait HeldSessions: Send + Sync {
    /// The scope `held` runs in, or why it may not run now.
    async fn scope(&self, held: &HeldAction) -> Result<HeldSessionScope, String>;
}

/// What a held call is told when the session that made it is gone.
pub const SESSION_GONE: &str = "Nothing ran: the session that asked for this no longer exists.";
/// What a held call is told when its session was archived.
pub const SESSION_ARCHIVED: &str = "Nothing ran: the session that asked for this was archived.";
/// What a held call is told when its approver is not its session's owner.
pub const NOT_SESSION_OWNER: &str =
    "Nothing ran: only the owner of the session that asked for this can approve it.";
/// What a held call is told when its session cannot be read.
pub const SESSION_UNREADABLE: &str =
    "Nothing ran: the session that asked for this could not be read. Approve it again shortly.";

/// [`HeldSessions`] over the session repository: the session must still
/// exist, be active and be owned by the person who approved the call.
pub struct RepoHeldSessions<Repo>(pub Repo);

#[async_trait]
impl<Repo> HeldSessions for RepoHeldSessions<Repo>
where
    Repo: agent_session::domain::ports::AgentSessionRepo + Send + Sync,
{
    async fn scope(&self, held: &HeldAction) -> Result<HeldSessionScope, String> {
        let session = native_session(&held.binding)
            .and_then(|id| uuid::Uuid::parse_str(id).ok())
            .map(agent_session::domain::model::AgentSessionId::new_from_uuid)
            .ok_or_else(|| SESSION_GONE.to_owned())?;
        let row = self
            .0
            .find(session)
            .await
            .map_err(|error| {
                tracing::warn!(?error, "could not read a held call's session");
                SESSION_UNREADABLE.to_owned()
            })?
            .ok_or_else(|| SESSION_GONE.to_owned())?;
        if row.is_archived() {
            return Err(SESSION_ARCHIVED.to_owned());
        }
        if row.owner_id.as_user() != Some(&held.user) {
            return Err(NOT_SESSION_OWNER.to_owned());
        }
        let agent = self.0.session_bot(row.bot_id).await.map_err(|error| {
            tracing::warn!(?error, "could not read a held call's agent");
            SESSION_UNREADABLE.to_owned()
        })?;
        let billing = self.0.billing(session).await.map_err(|error| {
            tracing::warn!(?error, "could not read a held call's billing");
            SESSION_UNREADABLE.to_owned()
        })?;
        Ok(HeldSessionScope {
            session,
            owner: held.user.clone(),
            agent: agent.id,
            agent_name: agent.name,
            feature: agent_inmem::domain::admission::session_feature(billing),
        })
    }
}

/// `base` scoped to `scope` as the in-process engine scopes a session's
/// tools (`rig_engine`): usage metered as the session's feature for its
/// owner and recorded against the session, writes attributed to its agent.
fn session_context(
    base: &ai_tools::ToolServiceContext,
    scope: &HeldSessionScope,
) -> ai_tools::ToolServiceContext {
    let mut context = base.clone();
    context.usage_context = ai_usage::UsageContext::new(scope.feature, scope.owner.clone())
        .with_agent_session(Some(scope.session.as_uuid()));
    context.recorder = ai_usage::for_agent_session(base.recorder.clone(), scope.session.as_uuid());
    context
        .with_actor(scope.agent)
        .with_actor_name(&scope.agent_name)
}

/// Runs a held native call of an unattended session the moment its person
/// approves it, after the turn that made it: the session's own tool (a user
/// tool such as `SendEmail`, or a confirmed send, included), in that
/// session's scope ([`HeldSessions`]: its agent, usage and billing, read
/// back and checked first), as its owner, approved by them. A session that
/// is gone, archived or no longer theirs runs nothing. Its outcome goes to
/// the person's inbox.
pub struct NativeToolRunner {
    tools: Arc<ai_tools::AiToolSet>,
    context: ai_tools::ToolServiceContext,
    sessions: Arc<dyn HeldSessions>,
    outcomes: Arc<dyn HeldOutcomes>,
}

impl NativeToolRunner {
    /// Runs the agent session's `tools` over `context`, scoped to each
    /// call's session through `sessions`, telling people how it went
    /// through `outcomes`.
    pub fn new(
        tools: Arc<ai_tools::AiToolSet>,
        context: ai_tools::ToolServiceContext,
        sessions: Arc<dyn HeldSessions>,
        outcomes: Arc<dyn HeldOutcomes>,
    ) -> Self {
        Self {
            tools,
            context,
            sessions,
            outcomes,
        }
    }
}

#[async_trait]
impl HeldRunner for NativeToolRunner {
    #[tracing::instrument(name = "outward_hold.run_native", skip_all, fields(tool = %held.tool, held_action_id = %held.id), err)]
    async fn run(&self, held: &HeldAction) -> Result<(), String> {
        use ai_toolset::ToolSet as _;
        let scope = match self.sessions.scope(held).await {
            Ok(scope) => scope,
            Err(reason) => {
                let refused = Err(reason);
                self.outcomes.ran(held, &refused).await;
                return refused;
            }
        };
        let context = session_context(&self.context, &scope);
        let request = ai_toolset::RequestContext::new(scope.owner.clone())
            .with_person_approved(true)
            .with_session(Some(scope.session.to_string()));
        let outcome = if self.tools.user_tools.contains_key(&held.tool) {
            match self
                .tools
                .try_user_tool_call(context, request, &held.tool, &held.arguments)
                .await
            {
                Ok(Ok(_)) => Ok(()),
                Ok(Err(error)) => Err(error.description),
                Err(error) => Err(error.to_string()),
            }
        } else {
            match self
                .tools
                .try_tool_call(context, request, &held.tool, &held.arguments)
                .await
            {
                Ok(Ok(_)) => Ok(()),
                Ok(Err(error)) => Err(error.description),
                Err(error) => Err(error.to_string()),
            }
        };
        self.outcomes.ran(held, &outcome).await;
        outcome
    }
}
