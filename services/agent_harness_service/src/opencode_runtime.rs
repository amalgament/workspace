//! Chat sessions on opencode: the in-process Macro agent's sessions whose
//! owner's `ai-runtime` flag says `opencode` run their turns in an opencode
//! runner, one agent37 instance per conversation, claimed when the session
//! is opened (the composer opening warms one) and stopped after
//! `AGENT37_RUNNER_IDLE_MINUTES` without a turn.
//!
//! The session is still the in-process bot's: [`crate::containers`] routes
//! it here only at attach, and falls back to `agent_inmem` for the attach
//! when the runner cannot be claimed twice (`agent_harness::domain::ai_runtime`).
//! What `agent_inmem` does around its loop is done on the ACP traffic by
//! [`OpencodeBridge`]; this module gives it what only the host can fetch:
//! the owner's memory per prompt and an Auto turn's model.
//!
//! Money and approvals are the sandbox's, unchanged:
//! - every model request opencode makes goes to the egress's metered
//!   `/model/v1/messages`, one funded run each, charged to the session owner
//!   and named with the running turn (`ModelPayer::turn`);
//! - the runner's time is sandbox time on the owner's credit bill
//!   (`SandboxMeter`, through the agent37 manager), at its own shape's rate;
//! - every workspace call goes through the egress `macro` server, where the
//!   same holds as the in-process gate apply (somebody else's turn, deletes,
//!   Ask first) and the cards are the same cards.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_egress::domain::ports::ToolApprovalStore as _;
use agent_egress::outbound::tool_approvals::PgToolApprovalStore;
use agent_harness::domain::ai_runtime::{
    AiRuntime, RunnerClaim, RuntimeRoute, RuntimeSetting, route_turn,
};
use agent_harness::domain::error::{HarnessError, Result};
use agent_harness::domain::model::SpawnContainer;
use agent_harness::domain::ports::ContainerManager;
use agent_harness::outbound::agent37::{Agent37Container, Agent37ContainerManager};
use agent_inmem::domain::auto_model::AutoModelSelector;
use agent_inmem::domain::opencode::bridge::{
    BridgeSession, FromRunner, OpencodeBridge, ToRunner, Turn, prompt_text,
};
use agent_inmem::domain::opencode::runner_config::{RunnerModel, RunnerModels, runner_config};
use agent_inmem::outbound::manager::SessionFacts;
use agent_runtime_protocol::domain::ports::{Transport, TransportError, TransportSender};
use agent_runtime_protocol::domain::schema::v0::{AcpMessage, ToRuntimeMessage, ToServerMessage};
use agent_session::domain::connection::RuntimeAttachment;
use agent_session::domain::model::AgentSessionId;
use agent_session::domain::session::{PersonWaits, RunawayGuard, TurnWatchdog};
use feature_flags::outbound::posthog::PostHogFeatureFlags;
use macro_user_id::user_id::MacroUserIdStr;
use memory::domain::MemoryService as _;
use memory::domain::service::MemoryServiceImpl;
use memory::outbound::pg_memory_repo::PgMemoryRepo;
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use tracing::Instrument as _;

#[cfg(test)]
mod test;

/// Whether `facts`' session may go to a runner at all. A routine draft (a
/// session nobody watches, `ReplyDelivery::Unseen`) never does: only the
/// in-process engine refuses what a draft may not do (sends, deletes, the
/// web, saving or running a routine; `agent_inmem`'s `unseen`).
fn may_run_on_runner(facts: &SessionFacts) -> bool {
    facts.delivery != agent_inmem::domain::engine::ReplyDelivery::Unseen
}

/// How long a prompt waits for the runner to accept the model it is
/// switched to. A switch not accepted in time fails the prompt; it is never
/// sent on the model the runner was on.
const MODEL_SWITCH_TIMEOUT: Duration = Duration::from_secs(10);

/// What a person reads when the runner did not take the turn's model.
pub(crate) const MODEL_SWITCH_FAILED: &str =
    "The chosen model could not be started for this reply. Try again.";

/// JSON-RPC's internal-error code, for a prompt refused before it was sent.
const INTERNAL_ERROR: i64 = -32603;

/// The session's answer to `prompt` when its model switch failed: an error
/// for the prompt's own id, so the turn ends and the next one can run.
fn model_switch_failed(prompt: &Value) -> Value {
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": prompt.get("id").cloned().unwrap_or(Value::Null),
        "error": {
            "code": INTERNAL_ERROR,
            "message": MODEL_SWITCH_FAILED,
            "data": {"code": "model_switch_failed", "retriable": true},
        },
    })
}

/// The runner's models now: every picker model the metered proxy serves,
/// with its route's reviewed limits.
pub(crate) async fn runner_models() -> RunnerModels {
    let mut models = Vec::new();
    for &id in agent_inmem::domain::models::supported_models() {
        if id == agent_inmem::domain::models::AUTO_MODEL {
            continue;
        }
        let name = agent_inmem::domain::models::display_name(id);
        let limits = agent::vercel_route_limits(id).await;
        if let Some(model) = RunnerModel::new(id, &name, limits)
            && agent::model_offered(&format!("vercel/{}", model.wire_id))
        {
            models.push(model);
        }
    }
    RunnerModels::new(models)
}

/// The runner's opencode config now, as `OPENCODE_CONFIG_CONTENT` carries it.
pub(crate) async fn runner_config_text() -> String {
    runner_config(
        &runner_models().await,
        agent_inmem::domain::models::AUTO_MODEL,
    )
    .to_string()
}

/// The deployment's opencode runtime for chat sessions.
pub(crate) struct OpencodeRuntime {
    runner: Agent37ContainerManager,
    /// The public egress site a runner dials (`EXTERNAL_EGRESS_BASE_URL`), as
    /// a coding sandbox does: an in-process session's own egress base is the
    /// in-network address its in-process client uses, which agent37 cannot
    /// reach.
    egress_base_url: String,
    /// The host settings' switch, asked before the flag.
    setting: RuntimeSetting,
    flags: Option<PostHogFeatureFlags>,
    memory: Arc<dyn OwnerMemory>,
    auto: Arc<dyn AutoModelSelector>,
    /// The sessions this process attached to a runner, so teardown and the
    /// token read go to the runner and not to the in-process manager.
    on_runner: Mutex<HashSet<AgentSessionId>>,
    /// Stops a runner turn that makes no progress.
    watchdog: TurnWatchdog,
    /// Stops a runner turn that loops on tool calls.
    runaway: RunawayGuard,
}

impl OpencodeRuntime {
    /// A runtime over `runner` (an agent37 manager built `with_runner`),
    /// asking `setting`, then `flags`, which owners are on it.
    pub(crate) fn new(
        runner: Agent37ContainerManager,
        egress_base_url: String,
        setting: RuntimeSetting,
        flags: Option<PostHogFeatureFlags>,
        memory: Arc<dyn OwnerMemory>,
        auto: Arc<dyn AutoModelSelector>,
        watchdog: TurnWatchdog,
        runaway: RunawayGuard,
    ) -> Self {
        Self {
            runner,
            egress_base_url,
            setting,
            flags,
            memory,
            auto,
            on_runner: Mutex::new(HashSet::new()),
            watchdog,
            runaway,
        }
    }

    /// Whether `facts`' session is meant to run on opencode: its owner's
    /// flag says so and the runner runs its model. A model the runner has
    /// no route for stays in process, with a log line, until it does.
    async fn wanted(&self, facts: &SessionFacts) -> Option<RunnerModels> {
        if !may_run_on_runner(facts) {
            tracing::info!(
                session = %facts.id,
                agent.runtime = "inmem",
                "a routine draft runs in process, whatever its owner's runtime"
            );
            return None;
        }
        let owner = facts.owner.as_user()?;
        let runtime = match self.setting.decides(&owner.to_string()) {
            Some(runtime) => runtime,
            None => match self.flags.as_ref() {
                Some(flags) => AiRuntime::for_owner(flags, owner).await,
                None => AiRuntime::Inmem,
            },
        };
        if runtime != AiRuntime::Opencode {
            return None;
        }
        let models = runner_models().await;
        if !OpencodeBridge::runs(&models, &facts.model) {
            tracing::warn!(
                session = %facts.id,
                model = %facts.model,
                "the session's model has no route on the opencode runner; it runs on agent_inmem"
            );
            return None;
        }
        Some(models)
    }

    /// Claim a runner for a session being opened, retrying once. `None`
    /// when the session is not meant for opencode or no runner came up:
    /// the caller attaches it in process.
    pub(crate) async fn claim(
        &self,
        command: &SpawnContainer,
        facts: &SessionFacts,
    ) -> Option<RuntimeAttachment<BridgeTransport<Agent37Container>>> {
        let Some(models) = self.wanted(facts).await else {
            self.release_hold(facts.id);
            return None;
        };
        let command = runner_command(command, &self.egress_base_url);
        let claim = Spawn {
            runner: &self.runner,
            command: &command,
        };
        self.attach(facts, models, route_turn(AiRuntime::Opencode, &claim).await)
    }

    /// The same for a session resumed after its runner stopped (idle, a
    /// restart): its stopped instance is started again, or a new one made.
    pub(crate) async fn reclaim(
        &self,
        facts: &SessionFacts,
    ) -> Option<RuntimeAttachment<BridgeTransport<Agent37Container>>> {
        let Some(models) = self.wanted(facts).await else {
            self.release_hold(facts.id);
            return None;
        };
        let claim = Resume {
            runner: &self.runner,
            session: facts.id,
        };
        self.attach(facts, models, route_turn(AiRuntime::Opencode, &claim).await)
    }

    fn attach(
        &self,
        facts: &SessionFacts,
        models: RunnerModels,
        route: RuntimeRoute<RuntimeAttachment<Agent37Container>>,
    ) -> Option<RuntimeAttachment<BridgeTransport<Agent37Container>>> {
        let RuntimeRoute::Opencode(attachment) = route else {
            // The runner could not be claimed. The session runs in process
            // this time; its old runner's hold goes first, so the token read
            // (`session_token`) and teardown go to the in-process agent, and
            // whatever runner instance it had is deleted, so it bills no more
            // compute or disk. A later attach claims a fresh one.
            self.release_hold(facts.id);
            drop(abandon_runner(&self.runner, facts.id));
            tracing::warn!(
                session = %facts.id,
                agent.runtime = "inmem_fallback",
                agent.model.chosen = %facts.model,
                telemetry_event = "ai_runtime_fallback",
                "opencode runner unavailable; chat session attached in process"
            );
            return None;
        };
        let Some(owner) = facts.owner.as_user().cloned() else {
            self.release_hold(facts.id);
            return None;
        };
        tracing::info!(session = %facts.id, agent.runtime = "opencode", "chat session attached to its opencode runner");
        self.lock().insert(facts.id);
        let bridge = OpencodeBridge::new(
            Arc::new(models),
            BridgeSession {
                session_id: facts.id.to_string(),
                model: facts.model.clone(),
                identity: facts
                    .identity
                    .as_ref()
                    .map(|identity| format!("{} (@{})", identity.name, identity.handle)),
                instructions: facts.instructions.clone(),
            },
        );
        let memory = Arc::clone(&self.memory);
        let auto = Arc::clone(&self.auto);
        let session = facts.id;
        let attachment = attachment
            .with_turn_watchdog(self.watchdog.clone())
            .with_runaway_guard(self.runaway);
        Some(attachment.map_transport(|inner| {
            BridgeTransport::new(inner, bridge, owner, memory, auto).for_session(session)
        }))
    }

    /// Forget that `session` is on a runner: it is attaching in process.
    fn release_hold(&self, session: AgentSessionId) {
        if self.lock().remove(&session) {
            tracing::info!(%session, "chat session left its opencode runner for this attach");
        }
    }

    /// Whether this process attached `session` to a runner.
    pub(crate) fn holds(&self, session: AgentSessionId) -> bool {
        self.lock().contains(&session)
    }

    /// End `session`'s runner (the session is deleted).
    pub(crate) async fn teardown(&self, session: AgentSessionId) -> Result<()> {
        self.lock().remove(&session);
        self.runner.teardown(session).await
    }

    /// The egress token `session`'s runner holds.
    pub(crate) async fn session_token(&self, session: AgentSessionId) -> Result<Option<String>> {
        self.runner.session_token(session).await
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashSet<AgentSessionId>> {
        self.on_runner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Delete `session`'s runner instances in the background: the session fell
/// back to the in-process agent, and nothing else would stop an instance it
/// no longer holds (teardown on delete goes to the in-process agent).
pub(crate) fn abandon_runner<M>(runner: &M, session: AgentSessionId) -> tokio::task::JoinHandle<()>
where
    M: ContainerManager + Clone + Send + Sync + 'static,
{
    let runner = runner.clone();
    tokio::spawn(
        async move {
            match runner.teardown(session).await {
                Ok(()) => tracing::info!(%session, "deleted the runner a fallen-back chat left"),
                Err(error) => tracing::warn!(
                    ?error,
                    %session,
                    "could not delete the runner a fallen-back chat left; the sweep will"
                ),
            }
        }
        .instrument(
            tracing::info_span!("agent.runtime.abandon_runner", agent.session.id = %session),
        ),
    )
}

/// The runaway guard from `AI_TURN_MAX_TOOL_CALLS` (1 to 1000, unset 40) and
/// `AI_TURN_MAX_REPEATS` (1 to 100, unset 3).
pub(crate) fn runaway_guard(
    max_calls: Option<&str>,
    max_repeats: Option<&str>,
) -> anyhow::Result<RunawayGuard> {
    fn read<T: std::str::FromStr + PartialOrd>(
        name: &str,
        value: Option<&str>,
        default: T,
        range: std::ops::RangeInclusive<T>,
    ) -> anyhow::Result<T>
    where
        T: std::fmt::Display,
    {
        let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
            return Ok(default);
        };
        match value.parse::<T>() {
            Ok(parsed) if range.contains(&parsed) => Ok(parsed),
            _ => anyhow::bail!(
                "{name} must be a whole number from {} to {}",
                range.start(),
                range.end()
            ),
        }
    }
    Ok(RunawayGuard::new(
        read(
            "AI_TURN_MAX_TOOL_CALLS",
            max_calls,
            agent_session::domain::session::DEFAULT_MAX_TOOL_CALLS,
            1..=1000,
        )?,
        read(
            "AI_TURN_MAX_REPEATS",
            max_repeats,
            agent_session::domain::session::DEFAULT_MAX_REPEATS,
            1..=100,
        )?,
    ))
}

/// A runner turn's idle limit when `OPENCODE_TURN_IDLE_SECS` is unset.
pub(crate) const DEFAULT_TURN_IDLE_SECS: u64 = 300;

/// The shortest and longest `OPENCODE_TURN_IDLE_SECS` may be.
const TURN_IDLE_SECS: std::ops::RangeInclusive<u64> = 60..=3600;

/// `OPENCODE_TURN_IDLE_SECS`: unset is the default, else 60 to 3600.
pub(crate) fn turn_idle(value: Option<&str>) -> anyhow::Result<Duration> {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(Duration::from_secs(DEFAULT_TURN_IDLE_SECS));
    };
    match value.parse::<u64>() {
        Ok(secs) if TURN_IDLE_SECS.contains(&secs) => Ok(Duration::from_secs(secs)),
        _ => anyhow::bail!(
            "OPENCODE_TURN_IDLE_SECS must be a whole number from {} to {}",
            TURN_IDLE_SECS.start(),
            TURN_IDLE_SECS.end()
        ),
    }
}

/// The runner turn watchdog's pause: a tool call the egress holds for the
/// owner's approval, read from the approval rows every replica shares (the
/// runner's call can land on another replica than its session).
pub(crate) struct HeldApprovals(pub(crate) PgToolApprovalStore);

impl PersonWaits for HeldApprovals {
    fn waiting_on_person(
        &self,
        session: AgentSessionId,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        Box::pin(async move {
            match self.0.pending_for_session(session).await {
                Ok(pending) => !pending.is_empty(),
                // Unknown is waiting: an unreadable store must never stop a
                // turn a person may be deciding on.
                Err(error) => {
                    tracing::warn!(?error, %session, "could not read a session's held approvals; treating the turn as waiting");
                    true
                }
            }
        })
    }
}

/// `command` as a runner is spawned with: the same session token and
/// servers, dialled at the public egress site.
pub(crate) fn runner_command(command: &SpawnContainer, egress_base_url: &str) -> SpawnContainer {
    let mut command = command.clone();
    command.egress.base_url = egress_base_url.trim_end_matches('/').to_owned();
    command
}

/// A fresh runner for a session being opened.
struct Spawn<'a> {
    runner: &'a Agent37ContainerManager,
    command: &'a SpawnContainer,
}

impl RunnerClaim for Spawn<'_> {
    type Runner = RuntimeAttachment<Agent37Container>;
    type Err = HarnessError;

    async fn claim(&self) -> std::result::Result<Self::Runner, Self::Err> {
        self.runner.spawn(self.command.clone()).await
    }
}

/// The runner of a session being resumed.
struct Resume<'a> {
    runner: &'a Agent37ContainerManager,
    session: AgentSessionId,
}

impl RunnerClaim for Resume<'_> {
    type Runner = RuntimeAttachment<Agent37Container>;
    type Err = HarnessError;

    async fn claim(&self) -> std::result::Result<Self::Runner, Self::Err> {
        self.runner.resume(self.session).await
    }
}

/// The owner's memory block, as `agent_inmem` reads it every turn: their
/// personal memory, the team profiles and the team's business memory.
/// Object safe (boxed futures) so a runtime holds one for every session.
pub(crate) trait OwnerMemory: Send + Sync {
    /// `owner`'s memory; `None` when there is none or it failed to load.
    fn memory<'a>(
        &'a self,
        owner: &'a MacroUserIdStr<'static>,
    ) -> Pin<Box<dyn Future<Output = Option<String>> + Send + 'a>>;
}

impl OwnerMemory for MemoryServiceImpl<PgMemoryRepo> {
    fn memory<'a>(
        &'a self,
        owner: &'a MacroUserIdStr<'static>,
    ) -> Pin<Box<dyn Future<Output = Option<String>> + Send + 'a>> {
        Box::pin(async move {
            match self.get_memory(owner.clone()).await {
                Ok(memory) => memory.map(|memory| memory.to_string()),
                Err(error) => {
                    tracing::warn!(error = ?error, "failed to fetch user memory; running without it");
                    None
                }
            }
        })
    }
}

/// What a prompt needs from the host: the owner's memory and, on Auto, the
/// turn's model.
struct TurnContext {
    owner: MacroUserIdStr<'static>,
    memory: Arc<dyn OwnerMemory>,
    auto: Arc<dyn AutoModelSelector>,
    /// The session, for the record of which engine and model ran each turn.
    session: Option<AgentSessionId>,
}

impl TurnContext {
    async fn memory(&self) -> Option<String> {
        self.memory.memory(&self.owner).await
    }
}

/// A runner's transport with every ACP message passed through the bridge.
pub(crate) struct BridgeTransport<C> {
    inner: C,
    bridge: OpencodeBridge,
    context: Arc<TurnContext>,
}

impl<C> BridgeTransport<C> {
    /// `inner`, a runner's transport, through `bridge`, for `owner`'s session.
    pub(crate) fn new(
        inner: C,
        bridge: OpencodeBridge,
        owner: MacroUserIdStr<'static>,
        memory: Arc<dyn OwnerMemory>,
        auto: Arc<dyn AutoModelSelector>,
    ) -> Self {
        Self {
            inner,
            bridge,
            context: Arc::new(TurnContext {
                owner,
                memory,
                auto,
                session: None,
            }),
        }
    }

    /// Name `session` in the per-turn record of engine and model.
    #[must_use]
    pub(crate) fn for_session(mut self, session: AgentSessionId) -> Self {
        if let Some(context) = Arc::get_mut(&mut self.context) {
            context.session = Some(session);
        }
        self
    }
}

/// What both halves of one bridged transport share.
struct Shared {
    bridge: tokio::sync::Mutex<OpencodeBridge>,
    /// The bridge's own requests waiting for the runner's answer, by id.
    waiting: Mutex<HashMap<String, oneshot::Sender<bool>>>,
}

impl Shared {
    fn waiting(&self) -> std::sync::MutexGuard<'_, HashMap<String, oneshot::Sender<bool>>> {
        self.waiting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl<C> Transport<ToRuntimeMessage, ToServerMessage> for BridgeTransport<C>
where
    C: Transport<
            ToRuntimeMessage,
            ToServerMessage,
            Receiver = mpsc::UnboundedReceiver<ToServerMessage>,
        >,
{
    type Sender = BridgeSender<C::Sender>;
    type Receiver = mpsc::UnboundedReceiver<ToServerMessage>;

    /// The receiving side is pumped through the bridge on its own task,
    /// which ends when the runner's side closes (and so closes ours).
    fn split(self) -> (Self::Sender, Self::Receiver) {
        let (inner, mut from_runner) = self.inner.split();
        let (to_session, receiver) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared {
            bridge: tokio::sync::Mutex::new(self.bridge),
            waiting: Mutex::new(HashMap::new()),
        });
        let pump = Arc::clone(&shared);
        let session = to_session.clone();
        tokio::spawn(async move {
            while let Some(message) = from_runner.recv().await {
                let ToServerMessage::Acp(AcpMessage(raw)) = message else {
                    if session.send(message).is_err() {
                        return;
                    }
                    continue;
                };
                let forward = match serde_json::to_value(&raw) {
                    Ok(value) => match pump.bridge.lock().await.from_runner(value) {
                        FromRunner::Forward(value) => {
                            acp(value).unwrap_or(ToServerMessage::Acp(AcpMessage(raw)))
                        }
                        FromRunner::Internal { id, ok } => {
                            if let Some(waiter) = pump.waiting().remove(&id) {
                                let _ = waiter.send(ok);
                            }
                            continue;
                        }
                    },
                    Err(_) => ToServerMessage::Acp(AcpMessage(raw)),
                };
                if session.send(forward).is_err() {
                    return;
                }
            }
        });
        (
            BridgeSender {
                inner,
                shared,
                to_session,
                context: self.context,
            },
            receiver,
        )
    }
}

fn acp(value: Value) -> Option<ToServerMessage> {
    serde_json::from_value(value)
        .inspect_err(|error| tracing::warn!(error = %error, "a bridged runner message did not parse; passed as it came"))
        .ok()
        .map(|raw| ToServerMessage::Acp(AcpMessage(raw)))
}

/// The sending half of a [`BridgeTransport`].
pub(crate) struct BridgeSender<S> {
    inner: S,
    shared: Arc<Shared>,
    /// Where an answer the bridge gives itself goes.
    to_session: mpsc::UnboundedSender<ToServerMessage>,
    context: Arc<TurnContext>,
}

impl<S: TransportSender<ToRuntimeMessage>> TransportSender<ToRuntimeMessage> for BridgeSender<S> {
    async fn send(&self, message: ToRuntimeMessage) -> std::result::Result<(), TransportError> {
        let ToRuntimeMessage::Acp(AcpMessage(raw)) = message else {
            return self.inner.send(message).await;
        };
        let Ok(value) = serde_json::to_value(&raw) else {
            return self
                .inner
                .send(ToRuntimeMessage::Acp(AcpMessage(raw)))
                .await;
        };
        let prompted = prompt_text(&value).is_some();
        let (memory, auto_model) = match prompt_text(&value) {
            Some(text) => {
                let on_auto = self.shared.bridge.lock().await.on_auto();
                let auto = async {
                    if on_auto {
                        Some(self.context.auto.select(&self.context.owner, &text).await)
                    } else {
                        None
                    }
                };
                tokio::join!(self.context.memory(), auto)
            }
            None => (None, None),
        };
        let (decision, chosen) = {
            let mut bridge = self.shared.bridge.lock().await;
            let chosen = bridge.chosen_model().to_owned();
            let decision = bridge.to_runner(
                value,
                Turn {
                    memory: memory.as_deref(),
                    auto_model,
                },
            );
            (decision, chosen)
        };
        if prompted {
            // Which engine and which model ran the turn: on Auto the session
            // row keeps `auto`, and this is the only record of its choice.
            tracing::info!(
                agent.session.id = self.context.session.map(tracing::field::display),
                agent.runtime = "opencode",
                agent.model.chosen = %chosen,
                agent.model.resolved = auto_model.unwrap_or(chosen.as_str()),
                "agent turn routed"
            );
        }
        match decision {
            ToRunner::Answer(answer) => {
                let answer = acp_request(answer)?;
                self.to_session
                    .send(answer)
                    .map_err(|_| TransportError::Client("the session side is closed".to_owned()))
            }
            ToRunner::Send { before, message } => {
                for (id, request) in before {
                    let (answered, answer) = oneshot::channel();
                    self.shared.waiting().insert(id.clone(), answered);
                    self.inner.send(to_runtime(request)?).await?;
                    match tokio::time::timeout(MODEL_SWITCH_TIMEOUT, answer).await {
                        Ok(Ok(true)) => {}
                        outcome => {
                            self.shared.waiting().remove(&id);
                            // Never run the prompt on a model the person did
                            // not pick: it would be charged and answered as
                            // another model. Fail the turn, retriably.
                            tracing::warn!(
                                accepted = ?outcome.ok().and_then(Result::ok),
                                "the runner did not take the turn's model; the prompt is refused, not sent on the old model"
                            );
                            return self
                                .to_session
                                .send(acp_request(model_switch_failed(&message))?)
                                .map_err(|_| {
                                    TransportError::Client("the session side is closed".to_owned())
                                });
                        }
                    }
                }
                self.inner.send(to_runtime(message)?).await
            }
        }
    }
}

fn to_runtime(value: Value) -> std::result::Result<ToRuntimeMessage, TransportError> {
    serde_json::from_value(value)
        .map(|raw| ToRuntimeMessage::Acp(AcpMessage(raw)))
        .map_err(|error| {
            TransportError::Client(format!("a bridged message did not parse: {error}"))
        })
}

fn acp_request(value: Value) -> std::result::Result<ToServerMessage, TransportError> {
    serde_json::from_value(value)
        .map(|raw| ToServerMessage::Acp(AcpMessage(raw)))
        .map_err(|error| TransportError::Client(format!("a bridged answer did not parse: {error}")))
}
