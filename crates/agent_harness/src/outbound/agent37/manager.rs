use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use agent_runtime_protocol::domain::ports::Transport;
use agent_runtime_protocol::domain::schema::v0::{ToRuntimeMessage, ToServerMessage};
use agent_session::domain::model::{AgentSessionId, SandboxSize};
use ai_billing::domain::sandbox_time::StopReason;
use dashmap::DashMap;
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use tracing::Instrument as _;

use super::client::{Agent37Client, Instance, InstanceStatus, MOUNT_PATH, NewInstance};
use super::errors::Agent37Error;
use super::metering::{Agent37Prices, billed_minutes};
use super::sizing::{Shape, disk_cap, shape_for_size};
use super::stops::{reap_idle_containers, stop_instance, stop_managed};
use super::workspace_archive::{self, WorkspaceArchives};
use super::types::{
    Agent37Settings, DeploymentTag, EgressAddresses, InstanceId, InstanceType, PoolDepth,
    SweepLimits,
};
use crate::domain::error::{HarnessError, Result};
use crate::domain::model::{SandboxEgress, SpawnContainer};
use crate::domain::pending::PendingCommands;
use crate::domain::ports::ContainerManager;
use crate::domain::sandbox::SandboxResizeEffect;
use crate::domain::sandbox_billing::{FundedStretch, SandboxMeter, StoppedDiskMode};
use crate::outbound::daytona::AnthropicApiKey;
use crate::outbound::managed_containers::ManagedContainers;
use crate::outbound::provision::{self, SESSION_LABEL};
use crate::outbound::sidecar::SidecarTransport;

#[cfg(test)]
mod test;

const LOG_FETCH_TIMEOUT: Duration = Duration::from_secs(15);
const EXEC_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a sandbox may sit with no traffic before it is stopped, which
/// also ends its billed time. Always on; a manager built
/// [`Agent37ContainerManager::with_idle_timeout`] uses its own.
pub(super) const IDLE_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Metadata key carrying the deployment that created an instance. With
/// [`SESSION_LABEL`] it is "our metadata": the sweeper and the recovery
/// lookup act only on instances that carry both.
pub(super) const DEPLOYMENT_LABEL: &str = "amalgament.deployment";

/// Metadata naming what an instance is, written at creation and never
/// changed: [`RUNNER_KIND`] or [`CODING_KIND`]. Deletion decides by it; an
/// instance made before it existed is told by its template.
pub(super) const KIND_LABEL: &str = "amalgament.kind";
pub(super) const RUNNER_KIND: &str = "runner";
pub(super) const CODING_KIND: &str = "coding";
pub(super) const NAME_PREFIX: &str = "amg-";

/// Where the repository is cloned and the agent works.
///
/// A subfolder of the mounted disk, not the mount itself: on agent37 VM
/// instances the mount is a fresh ext4 filesystem holding `lost+found`, and
/// `git clone` refuses a folder that is not empty.
pub(super) const REPO_DIR: &str = "/workspace/repo";

/// A template name without its revision: `amalgament-ocrunner` for
/// `amalgament-ocrunner@6`.
pub(super) fn template_base(template: &str) -> &str {
    template.split('@').next().unwrap_or(template).trim()
}

/// Hosts-file recipe that points the egress host's name at its addresses.
const EGRESS_HOSTS_SCRIPT: &str = include_str!("egress_hosts.sh");
const EGRESS_ADDRESSES_PLACEHOLDER: &str = "__EGRESS_ADDRESSES__";

/// What this process knows about one session's instance.
///
/// This is where the instance id is kept. The session row has no column for a
/// provider's sandbox id (Daytona never needed one: it looks a sandbox up by
/// label on every call), so the id lives here for the life of the process and
/// is found again after a restart, or on another replica, by listing
/// instances and matching metadata.
#[derive(Clone)]
pub(super) struct InstanceRecord {
    pub(super) id: InstanceId,
    /// What agent37 gave the instance, which metering charges from.
    shape: Option<Shape>,
    /// When the current running stretch began, if it is running.
    pub(super) running_since: Option<Instant>,
    /// The prepaid stretch paying for the running time, when billing is on.
    pub(super) stretch: Option<FundedStretch>,
}

/// One session's running time, as metering will need it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SandboxUsage {
    /// The CPU, memory and disk agent37 gave the instance.
    pub shape: Shape,
    /// How long the current running stretch has lasted.
    pub running_for: Duration,
    /// That stretch in the whole minutes agent37 bills.
    pub billed_minutes: u64,
    /// The provider cost of those minutes, in nano-dollars.
    pub cost_nanos: u64,
}

pub(super) struct Agent37ManagerState {
    pub(super) containers: ManagedContainers<InstanceId>,
    pub(super) directory: DashMap<AgentSessionId, InstanceRecord>,
    pub(super) shutdown: CancellationToken,
    shutdown_complete: CancellationToken,
    lifecycle: Mutex<ManagerLifecycle>,
    pub(super) tasks: TaskTracker,
    /// Sessions the harness has a command in flight for right now; consulted
    /// by the idle reaper so it never stops a sandbox a command is already
    /// on its way to.
    pub(super) pending: PendingCommands,
    /// Sandbox time billing, set once by [`Agent37ContainerManager::with_billing`].
    pub(super) meter: OnceLock<SandboxMeter>,
    /// The close switch of each instance's live sidecar transport.
    ///
    /// agent37's proxy keeps the harness's WebSocket open after the instance
    /// behind it stops, so nothing tells the session its runtime is gone: a
    /// prompt is written into the dead socket and waits for an answer
    /// forever. Every stop closes the transport through this switch, so the
    /// session sees it closed and its next prompt resumes the instance.
    wires: DashMap<InstanceId, CancellationToken>,
    /// Held while this process claims a pooled instance, and while the
    /// refill trims the pool, so nothing being claimed is deleted.
    pub(super) pool_claim: tokio::sync::Mutex<()>,
    /// Held through one refill round, so two rounds never create twice.
    pub(super) pool_fill: tokio::sync::Mutex<()>,
    /// Wakes the refill after a claim.
    pub(super) pool_refill: tokio::sync::Notify,
    /// How long an instance may sit with no traffic before it is stopped,
    /// when it is not [`IDLE_TIMEOUT`]. Set once, before anything runs.
    idle_timeout: OnceLock<Duration>,
    /// Set for opencode runners: an idle instance is deleted, not stopped.
    /// A stopped instance keeps billing its disk (owner rule, 2026-12-02: a
    /// sandbox bills only while someone is using it), and a runner holds
    /// nothing the chat needs to go on: its history is the session's frame
    /// log, which the in-process agent rebuilds from when the runner is gone.
    delete_when_idle: OnceLock<()>,
    /// One lock per session, held by a resume from before it funds until the
    /// instance is up, and by every delete of an idle or stopped instance
    /// from its last check to the delete. A delete can then never land on an
    /// instance a resume is starting.
    session_locks: DashMap<AgentSessionId, Arc<tokio::sync::Mutex<()>>>,
    /// Where an idle coding sandbox's workspace is saved before its instance
    /// is deleted, set once by [`Agent37ContainerManager::with_archives`].
    /// Unset, an idle coding sandbox is stopped and kept, as before.
    pub(super) archives: OnceLock<Arc<dyn WorkspaceArchives>>,
    /// Bounds the saves and restores in flight, each holding an archive in
    /// memory ([`workspace_archive::ARCHIVE_SLOTS`]).
    pub(super) archive_slots: tokio::sync::Semaphore,
}

#[derive(Default)]
struct ManagerLifecycle {
    shutting_down: bool,
}

impl Agent37ManagerState {
    fn new(pending: PendingCommands) -> Self {
        Self {
            containers: ManagedContainers::new(),
            directory: DashMap::new(),
            shutdown: CancellationToken::new(),
            shutdown_complete: CancellationToken::new(),
            lifecycle: Mutex::new(ManagerLifecycle::default()),
            tasks: TaskTracker::new(),
            pending,
            meter: OnceLock::new(),
            wires: DashMap::new(),
            pool_claim: tokio::sync::Mutex::new(()),
            pool_fill: tokio::sync::Mutex::new(()),
            pool_refill: tokio::sync::Notify::new(),
            idle_timeout: OnceLock::new(),
            delete_when_idle: OnceLock::new(),
            session_locks: DashMap::new(),
            archives: OnceLock::new(),
            archive_slots: tokio::sync::Semaphore::new(workspace_archive::ARCHIVE_SLOTS),
        }
    }

    /// Forget `session`'s lock once its instance is deleted, if only `held`
    /// (the caller's clone, still locked) and the map refer to it. A caller
    /// arriving after this makes a fresh lock and finds no instance.
    pub(super) fn release_session_lock(
        &self,
        session: AgentSessionId,
        held: &Arc<tokio::sync::Mutex<()>>,
    ) {
        self.session_locks.remove_if(&session, |_, lock| {
            Arc::ptr_eq(lock, held) && Arc::strong_count(lock) == 2
        });
    }

    /// How many sessions hold a lifecycle lock entry (tests only).
    #[cfg(test)]
    pub(super) fn session_lock_count(&self) -> usize {
        self.session_locks.len()
    }

    /// `session`'s lifecycle lock (see `session_locks`).
    pub(super) fn session_lock(&self, session: AgentSessionId) -> Arc<tokio::sync::Mutex<()>> {
        self.session_locks
            .entry(session)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    /// Whether an idle instance is deleted rather than stopped (runners).
    pub(super) fn deletes_when_idle(&self) -> bool {
        self.delete_when_idle.get().is_some()
    }

    /// How long an instance may sit with no traffic before it is stopped.
    pub(super) fn idle_timeout(&self) -> Duration {
        self.idle_timeout.get().copied().unwrap_or(IDLE_TIMEOUT)
    }

    /// A close switch for a transport about to be opened to `id`. One still
    /// held from an earlier connection to the same instance is closed: that
    /// connection is over.
    fn open_wire(&self, id: &InstanceId) -> CancellationToken {
        let close = CancellationToken::new();
        if let Some(earlier) = self.wires.insert(id.clone(), close.clone()) {
            earlier.cancel();
        }
        close
    }

    /// Close the live transport to `id`, if there is one. Called whenever
    /// the instance stops, for any reason.
    pub(super) fn close_wire(&self, id: &InstanceId) {
        if let Some((_, close)) = self.wires.remove(id) {
            close.cancel();
            tracing::info!(instance_id = %id, "sidecar transport closed: the instance stopped");
        }
    }

    fn register(&self, id: InstanceId, session: AgentSessionId) -> bool {
        let lifecycle = self
            .lifecycle
            .lock()
            .expect("manager state should not be poisoned");
        if lifecycle.shutting_down {
            return false;
        }
        self.containers.register(id, session);
        true
    }

    pub(super) fn cached(&self, session: AgentSessionId) -> Option<InstanceId> {
        self.directory.get(&session).map(|record| record.id.clone())
    }

    fn remember(&self, session: AgentSessionId, id: &InstanceId, instance: &Instance) {
        let running = (instance.status == InstanceStatus::Running).then(Instant::now);
        // A stretch already paying for this instance stays with it.
        let stretch = self
            .directory
            .get(&session)
            .filter(|record| record.id == *id)
            .and_then(|record| record.stretch);
        self.directory.insert(
            session,
            InstanceRecord {
                id: id.clone(),
                shape: instance.resources,
                running_since: running,
                stretch,
            },
        );
    }

    fn mark_running(&self, session: AgentSessionId) {
        if let Some(mut record) = self.directory.get_mut(&session)
            && record.running_since.is_none()
        {
            record.running_since = Some(Instant::now());
        }
    }

    /// The running stretch of the session `id` belongs to is over. Returns
    /// the prepaid stretch that paid for it, for settling.
    pub(super) fn mark_stopped(&self, id: &InstanceId) -> Option<FundedStretch> {
        self.close_wire(id);
        let session = self.containers.session_of(id)?;
        self.mark_session_stopped(session)
    }

    /// [`Self::mark_stopped`] by session.
    pub(super) fn mark_session_stopped(&self, session: AgentSessionId) -> Option<FundedStretch> {
        let mut record = self.directory.get_mut(&session)?;
        record.running_since = None;
        let stretch = record.stretch.take();
        let id = record.id.clone();
        drop(record);
        self.close_wire(&id);
        stretch
    }
}

/// Hands out agent37 sandboxes.
///
/// The same shape as the Daytona provider: it boots the same image, runs the
/// same readiness recipe, dials the same sidecar. Four things differ, and
/// each is in one place:
///
/// - every instance is created locked to an allow list, and the policy
///   agent37 stored is read back before anything runs in it
///   ([`Self::verify_policy`]);
/// - an instance is found by its id, kept in [`InstanceRecord`], and only
///   after a restart by listing and matching metadata ([`Self::recover`]);
/// - sizes map onto agent37's fixed shapes and a change is always a restart
///   (the `sizing` module);
/// - the session's end deletes the instance, because a stopped one still
///   bills its disk, and a sweeper deletes what was left behind (the
///   `sweeper` module).
#[derive(Clone)]
pub struct Agent37ContainerManager {
    pub(super) client: Agent37Client,
    allow_list: EgressAddresses,
    pub(super) deployment: DeploymentTag,
    instance_type: InstanceType,
    pub(super) prices: Agent37Prices,
    pub(super) sweep: SweepLimits,
    /// The settings' template without its revision (`name` of `name@6`), so
    /// [`Self::is_own_runner`] knows this manager's instances at any revision.
    template_base: Arc<str>,
    /// What the stopped-disk sweep does with an idle, saved sandbox.
    pub(super) stopped_disks: StoppedDiskMode,
    pub(super) managed: Arc<Agent37ManagerState>,
    /// How sandboxes reach models. Only metered egress access puts anything
    /// in the environment; a direct vendor key never does.
    model_access: AnthropicApiKey,
    /// How many ready instances the warm pool keeps (the `pool` module).
    pub(super) pool: PoolDepth,
    /// The shape pooled instances are created at: the default sandbox size
    /// on this instance type. `None` turns the pool off.
    pub(super) pool_shape: Option<Shape>,
    /// Set when this manager's instances are opencode runners.
    runner: Option<RunnerProfile>,
}

/// What makes a manager's instances opencode runners rather than coding
/// sandboxes: the opencode config each one starts with.
#[derive(Clone)]
pub struct RunnerProfile {
    /// The runner's whole opencode config, read at every spawn so it follows
    /// the model catalog.
    config: Arc<RunnerConfig>,
    /// The shape every runner is created at, whatever size its session
    /// names: a runner holds opencode and its sidecar, not a workspace.
    shape: Shape,
}

/// Writes a runner's opencode config.
type RunnerConfig =
    dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = String> + Send>> + Send + Sync;

/// A runner's shape unless configured: agent37's smallest fixed shape on
/// every type, 2 vCPU and 4 GB, with a small disk (opencode's own store).
pub const DEFAULT_RUNNER_SHAPE: Shape = Shape {
    cpu: 2,
    memory: 4,
    disk: RUNNER_DISK_GB,
};

/// A runner's disk, in GB: opencode's session store and its logs.
const RUNNER_DISK_GB: u32 = 4;

/// The runner shapes a deployment may choose, as `<vCPU>x<GB>`: the default,
/// and agent37's 1 vCPU / 1 GB, to be tried once a runner's memory under
/// load is measured (spike E.1 measured about 350 MB for the whole runner in
/// a 4 GB VM, idle).
pub const RUNNER_SHAPES: [(&str, Shape); 2] = [
    ("2x4", DEFAULT_RUNNER_SHAPE),
    (
        "1x1",
        Shape {
            cpu: 1,
            memory: 1,
            disk: RUNNER_DISK_GB,
        },
    ),
];

impl RunnerProfile {
    /// A profile whose opencode config `config` writes, at the default shape.
    pub fn new<F, Fut>(config: F) -> Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = String> + Send + 'static,
    {
        let config: Arc<RunnerConfig> = Arc::new(move || Box::pin(config()));
        Self {
            config,
            shape: DEFAULT_RUNNER_SHAPE,
        }
    }

    /// Create runners at the shape `name` ([`RUNNER_SHAPES`]); `None` for a
    /// name that is not one of them.
    #[must_use]
    pub fn with_shape(self, name: &str) -> Option<Self> {
        let shape = RUNNER_SHAPES
            .iter()
            .find_map(|(known, shape)| (*known == name.trim()).then_some(*shape))?;
        Some(Self { shape, ..self })
    }

    /// The shape runners are created at.
    #[must_use]
    pub fn shape(&self) -> Shape {
        self.shape
    }
}

/// Where opencode reads a config given inline (opencode 2.3.2 honours it
/// over its config file).
pub const OPENCODE_CONFIG_VARIABLE: &str = "OPENCODE_CONFIG_CONTENT";

/// A runner's boot: the working folder its sidecar starts in and opencode's
/// own store (`/workspace/.runner`, where the image's `XDG_*` point), both on
/// the instance's disk so a runner stopped for idleness starts again with
/// its conversation, owned by the image's `runner` user; then the sidecar,
/// returning once it answers.
const RUNNER_BOOT: &str = "bash -c 'mkdir -p /workspace/repo /workspace/.runner \
&& chown runner:runner /workspace/repo /workspace/.runner \
&& /etc/amalgament-runner/runner-entry.sh --background'";

impl Agent37ContainerManager {
    /// Build the manager from checked settings.
    ///
    /// Settings cannot exist without an allow list, so neither can a manager.
    pub fn new(
        settings: &Agent37Settings,
        pending: PendingCommands,
    ) -> std::result::Result<Self, Agent37Error> {
        let client = Agent37Client::new(settings)?;
        let managed = Arc::new(Agent37ManagerState::new(pending));
        managed
            .tasks
            .spawn(reap_idle_containers(client.clone(), managed.clone()));
        let pool_shape = if settings.pool.is_off() {
            None
        } else {
            shape_for_size(SandboxSize::Default, settings.instance_type).ok()
        };
        let manager = Self {
            client,
            allow_list: settings.allow_list.clone(),
            deployment: settings.deployment.clone(),
            instance_type: settings.instance_type,
            prices: settings.prices,
            sweep: settings.sweep,
            template_base: Arc::from(template_base(settings.template.as_str())),
            stopped_disks: settings.stopped_disks,
            managed,
            model_access: AnthropicApiKey::new(String::new()),
            pool: settings.pool,
            pool_shape,
            runner: None,
        };
        if manager.pool_shape.is_some() {
            manager
                .managed
                .tasks
                .spawn(super::pool::maintain_pool(manager.clone()));
        }
        Ok(manager)
    }

    /// How sandboxes reach models, as Daytona and local sandboxes are given
    /// it. With [`AnthropicApiKey::metered_egress`] a sandbox gets
    /// `ANTHROPIC_BASE_URL` (the egress's `/model/v1`) and `ANTHROPIC_API_KEY`
    /// (its session egress token). A direct key is never placed in an agent37
    /// sandbox: it adds nothing, and the sandbox has no model provider.
    #[must_use]
    pub fn with_model_access(mut self, model_access: AnthropicApiKey) -> Self {
        self.model_access = model_access;
        self
    }

    /// The running time of a session's instance, in the units metering
    /// charges in. `None` when this process has not seen the instance run.
    /// Charging goes through the stretch on the record (`billing` module);
    /// this is for logs.
    #[must_use]
    pub fn usage(&self, session: AgentSessionId) -> Option<SandboxUsage> {
        let record = self.managed.directory.get(&session)?.clone();
        let shape = record.shape?;
        let running_for = record.running_since?.elapsed();
        let billed_minutes = billed_minutes(running_for);
        Some(SandboxUsage {
            shape,
            running_for,
            billed_minutes,
            cost_nanos: self.prices.running_cost_nanos(shape, billed_minutes),
        })
    }

    /// Whether an instance carries this deployment's tag.
    pub(super) fn is_ours(&self, instance: &Instance) -> bool {
        instance.metadata_str(DEPLOYMENT_LABEL) == Some(self.deployment.as_str())
    }

    /// Whether `instance` is one of this manager's runners: ours, and booted
    /// from this manager's runner template at any revision. Always false for
    /// a coding-sandbox manager. The coding and runner managers share one
    /// deployment tag, so the template is what tells their instances apart.
    /// Whether this manager's instances are runners. Read from the state
    /// every clone shares: the billing loop runs on a clone taken by
    /// `with_billing`, and production calls that before `with_runner`
    /// (2026-12-02: the runner sweep never ran, because that clone's own
    /// `runner` field was still empty).
    pub(super) fn is_runner(&self) -> bool {
        self.managed.deletes_when_idle()
    }

    pub(super) fn is_own_runner(&self, instance: &Instance) -> bool {
        if !self.is_runner() || !self.is_ours(instance) {
            return false;
        }
        match instance.metadata_str(KIND_LABEL) {
            Some(kind) => kind == RUNNER_KIND,
            // Made before the kind label: its template decides.
            None => instance
                .template
                .as_deref()
                .is_some_and(|template| template_base(template) == self.template_base.as_ref()),
        }
    }

    pub(super) fn metadata(&self, session: AgentSessionId) -> BTreeMap<String, String> {
        BTreeMap::from([
            (SESSION_LABEL.to_owned(), session.to_string()),
            (
                DEPLOYMENT_LABEL.to_owned(),
                self.deployment.as_str().to_owned(),
            ),
            (
                KIND_LABEL.to_owned(),
                if self.is_runner() { RUNNER_KIND } else { CODING_KIND }.to_owned(),
            ),
        ])
    }

    /// Refuse a sandbox whose egress URL the address list would block: it
    /// would boot, fail to clone, and bill for the time it took to find out.
    ///
    /// A name is fine: the hosts-file entry written at boot points it at the
    /// egress addresses. An address must be one of them.
    fn egress_reachable(&self, egress: &SandboxEgress) -> std::result::Result<(), Agent37Error> {
        let Some(host) = url::Url::parse(&egress.base_url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned))
        else {
            return Err(Agent37Error::EgressHostNotAllowed {
                host: egress.base_url.clone(),
            });
        };
        match host.parse::<Ipv4Addr>() {
            Ok(address) if !self.allow_list.contains(address) => {
                Err(Agent37Error::EgressHostNotAllowed { host })
            }
            Ok(_) => Ok(()),
            Err(_) if is_plain_host_name(&host) => Ok(()),
            Err(_) => Err(Agent37Error::EgressHostNotAllowed { host }),
        }
    }

    /// The command run in an instance on every boot: the hosts-file entry for
    /// the egress host, then the shared readiness recipe, or for a runner
    /// ([`Self::with_runner`]) its own sidecar start: a runner has no
    /// repository to clone.
    fn boot_command(&self) -> String {
        let ready = if self.runner.is_some() {
            RUNNER_BOOT.to_owned()
        } else {
            provision::ensure_ready_command()
        };
        format!(
            "bash -c '{}' && {}",
            egress_hosts_script(&self.allow_list).replace('\'', r"'\''"),
            ready
        )
    }

    /// Make this manager's instances opencode runners (the
    /// `agent_harness/runner` image, whose template the settings name): each
    /// boots its own sidecar rather than cloning a repository, carries
    /// `profile`'s opencode config in its environment, and is stopped after
    /// `idle_timeout` with no traffic, which also ends its billed time.
    /// Billing, the policy lock, the sweeper and recovery are the same as a
    /// coding sandbox's.
    #[must_use]
    pub fn with_runner(mut self, profile: RunnerProfile, idle_timeout: Duration) -> Self {
        if self.managed.idle_timeout.set(idle_timeout).is_err() {
            tracing::warn!("the runner idle timeout was already set");
        }
        // Ignored when already set: the setting is the same either way.
        let _ = self.managed.delete_when_idle.set(());
        self.runner = Some(profile);
        self
    }

    /// Save an idle coding sandbox's workspace to `archives` and delete its
    /// instance, instead of stopping it (owner rule, 2026-12-02: a sandbox
    /// bills only while someone is using it). The next prompt rebuilds it
    /// from the archive ([`ContainerManager::restore`]). Not for runners,
    /// which keep nothing and are deleted when idle anyway.
    #[must_use]
    pub fn with_archives(self, archives: Arc<dyn WorkspaceArchives>) -> Self {
        if self.managed.archives.set(archives).is_err() {
            tracing::warn!("the workspace archive store was already set");
        }
        self
    }

    /// Drop `session`'s archive, now that an instance holds its state again
    /// or the session has ended. A failure is logged: the archive is only
    /// read when the session has no instance, so a leftover one is restored
    /// only if that instance is later deleted without a save.
    async fn drop_archive(&self, session: AgentSessionId) {
        if let Some(archives) = self.managed.archives.get() {
            let _ = archives.delete(session).await.inspect_err(|error| {
                tracing::warn!(error = ?error, %session, "could not drop a workspace archive");
            });
        }
    }

    /// Whether `instance` holds exactly the address list this manager sends.
    pub(super) fn check_policy(
        &self,
        id: &InstanceId,
        instance: &Instance,
    ) -> std::result::Result<(), Agent37Error> {
        let stored = instance.stored_policy();
        if stored.matches(&self.allow_list) {
            return Ok(());
        }
        Err(Agent37Error::PolicyMismatch {
            instance_id: id.to_string(),
            sent: self
                .allow_list
                .addresses()
                .iter()
                .map(Ipv4Addr::to_string)
                .collect::<Vec<_>>()
                .join(", "),
            stored: format!("{stored:?}"),
        })
    }

    /// The network lock, checked twice before a new instance is used: what
    /// the create answered, then what a fresh read says is stored. Either one
    /// differing from what was sent refuses the instance.
    #[tracing::instrument(name = "agent37.instance.verify_policy", err, skip(self, created))]
    pub(super) async fn verify_policy(
        &self,
        id: &InstanceId,
        created: &Instance,
    ) -> std::result::Result<Instance, Agent37Error> {
        self.check_policy(id, created)?;
        let read_back =
            self.client
                .get(id)
                .await?
                .ok_or_else(|| Agent37Error::InstanceMissing {
                    instance_id: id.to_string(),
                })?;
        self.check_policy(id, &read_back)?;
        if read_back.status == InstanceStatus::Running {
            return Ok(read_back);
        }
        self.client
            .wait_for_running(id, provision::ENSURE_TIMEOUT)
            .await
    }

    /// This deployment's instances tagged with `session`, newest first.
    async fn matching(
        &self,
        session: AgentSessionId,
    ) -> std::result::Result<Vec<(InstanceId, Instance)>, Agent37Error> {
        let wanted = session.to_string();
        let mut found = Vec::new();
        for instance in self.client.list().await? {
            if !self.is_ours(&instance)
                || instance.metadata_str(SESSION_LABEL) != Some(wanted.as_str())
            {
                continue;
            }
            match instance.instance_id() {
                Ok(id) => found.push((id, instance)),
                Err(error) => {
                    tracing::warn!(error = ?error, %session, "skipping an instance with an unusable id");
                }
            }
        }
        Ok(found)
    }

    /// The recovery path: find a session's instance by listing every instance
    /// and matching metadata, then remember its id.
    ///
    /// Used only when this process has no id for the session, which is after
    /// a restart or on a replica that did not create the instance.
    #[tracing::instrument(name = "agent37.instance.recover", err, skip(self))]
    async fn recover(
        &self,
        session: AgentSessionId,
    ) -> std::result::Result<Option<(InstanceId, Instance)>, Agent37Error> {
        let mut found = self.matching(session).await?;
        if found.len() > 1 {
            tracing::warn!(
                %session,
                count = found.len(),
                "more than one instance carries this session; using the newest"
            );
        }
        if found.is_empty() {
            return Ok(None);
        }
        let (id, instance) = found.swap_remove(0);
        self.managed.remember(session, &id, &instance);
        Ok(Some((id, instance)))
    }

    /// A session's instance id: the one this process holds, else recovered.
    async fn locate(
        &self,
        session: AgentSessionId,
    ) -> std::result::Result<Option<InstanceId>, Agent37Error> {
        if let Some(id) = self.managed.cached(session) {
            return Ok(Some(id));
        }
        Ok(self.recover(session).await?.map(|(id, _)| id))
    }

    /// A session's instance with its current state. An id this process holds
    /// for an instance agent37 no longer has is forgotten and recovered.
    async fn locate_instance(
        &self,
        session: AgentSessionId,
    ) -> std::result::Result<Option<(InstanceId, Instance)>, Agent37Error> {
        if let Some(id) = self.managed.cached(session) {
            if let Some(instance) = self.client.get(&id).await? {
                return Ok(Some((id, instance)));
            }
            self.managed.directory.remove(&session);
        }
        self.recover(session).await
    }

    #[tracing::instrument(
        name = "agent.container.boot",
        err,
        skip(self, id),
        fields(agent.container.provider = "agent37", agent.container.id = id.as_str())
    )]
    async fn bring_up(&self, id: &InstanceId) -> Result<Agent37Container> {
        let output = self
            .client
            .exec(id, &self.boot_command(), provision::ENSURE_TIMEOUT)
            .instrument(tracing::info_span!("agent.container.ensure_ready"))
            .await
            .map_err(unavailable)?;
        tracing::info!(instance_id = %id, %output, "readiness recipe finished");

        self.client
            .wait_for_ping(id, provision::SIDECAR_PORT, provision::PING_TIMEOUT)
            .await
            .map_err(unavailable)?;
        let socket = self
            .client
            .dial_sidecar(id, provision::SIDECAR_PORT)
            .instrument(tracing::info_span!("agent.container.websocket_connect"))
            .await
            .map_err(unavailable)?;
        if !self.managed.containers.activate(id, Instant::now()) {
            return Err(HarnessError::Container(
                "sandbox is no longer managed".to_owned(),
            ));
        }
        let managed = self.managed.clone();
        let observed = id.clone();
        let close = self.managed.open_wire(id);

        Ok(Agent37Container {
            id: id.clone(),
            client: self.client.clone(),
            managed: self.managed.clone(),
            closed: close.clone(),
            wire: SidecarTransport::connect_closable(
                socket,
                move || {
                    managed
                        .containers
                        .record_activity(&observed, Instant::now());
                },
                close,
            ),
        })
    }

    /// Attempt to stop every agent37 instance currently owned by this manager.
    ///
    /// Stops rather than deletes: the sessions are still there and resume
    /// after a restart. Returns the number that still failed to stop after a
    /// retry.
    pub async fn shutdown_all(&self) -> usize {
        let first_shutdown = {
            let mut lifecycle = self
                .managed
                .lifecycle
                .lock()
                .expect("manager state should not be poisoned");
            if lifecycle.shutting_down {
                false
            } else {
                lifecycle.shutting_down = true;
                self.managed.shutdown.cancel();
                self.managed.tasks.close();
                true
            }
        };

        if !first_shutdown {
            self.managed.shutdown_complete.cancelled().await;
            return self.stop_remaining("post-shutdown cleanup").await;
        }

        // The reaper may already own an idle stop. Let it finish and restore
        // its id on failure before taking the authoritative shutdown snapshot.
        self.managed.tasks.wait().await;

        let failures = self.stop_remaining("service shutdown").await;
        self.managed.shutdown_complete.cancel();
        failures
    }

    async fn stop_remaining(&self, reason: &'static str) -> usize {
        let owned = self.managed.containers.drain();
        // Sessions first: a stopped instance leaves the registry.
        let sessions: Vec<(InstanceId, Option<AgentSessionId>)> = owned
            .iter()
            .map(|id| (id.clone(), self.managed.containers.session_of(id)))
            .collect();
        let mut remaining = stop_managed(&self.client, owned, reason).await;
        if !remaining.is_empty() {
            remaining = stop_managed(&self.client, remaining, "shutdown retry").await;
        }
        // Settle what stopped; what did not stays open for the reconcile job.
        for (id, session) in sessions {
            if remaining.contains(&id) {
                continue;
            }
            let stretch = session.and_then(|session| self.managed.mark_session_stopped(session));
            self.end_stretch(stretch, StopReason::Shutdown).await;
        }
        let failures = remaining.len();
        for id in remaining {
            self.managed.containers.restore_failed_stop(
                id,
                Instant::now(),
                self.managed.idle_timeout(),
            );
        }
        failures
    }

    /// Delete an instance that never came up. The sidecar log is read first
    /// only when the instance passed the network check: nothing is run in an
    /// instance whose lock is in doubt.
    async fn discard(&self, id: &InstanceId, read_log: bool) -> bool {
        if read_log
            && let Ok(log) = self
                .client
                .exec(
                    id,
                    &format!("tail -50 {} 2>&1 || true", provision::SIDECAR_LOG),
                    LOG_FETCH_TIMEOUT,
                )
                .await
        {
            tracing::error!(instance_id = %id, sidecar_log = %log, "sidecar log");
        }

        match self.client.delete(id).await {
            Ok(()) => true,
            Err(error) => {
                tracing::error!(
                    error = ?error,
                    instance_id = %id,
                    "failed to delete an instance that never came up"
                );
                false
            }
        }
    }
}

impl ContainerManager for Agent37ContainerManager {
    type Transport = Agent37Container;

    fn sandbox_workspace(&self) -> &'static str {
        REPO_DIR
    }

    // `skip_all`: `SpawnContainer` carries the egress session token; nothing
    // secret-bearing may be Debug-recorded into the span.
    #[tracing::instrument(
        name = "agent.container.spawn",
        err,
        skip_all,
        fields(agent.container.provider = "agent37", session_id = %command.session_id)
    )]
    async fn spawn(
        &self,
        command: SpawnContainer,
    ) -> Result<agent_session::domain::connection::RuntimeAttachment<Agent37Container>> {
        self.spawn_with(command, None).await
    }

    /// A fresh instance for a session whose idle sandbox was saved and
    /// deleted: its archive is unpacked before the readiness recipe runs,
    /// so the repository is not cloned again and opencode resumes the same
    /// session. Never from the warm pool: a pooled instance may already be
    /// past readiness. The archive is dropped once the sandbox is up.
    #[tracing::instrument(
        name = "agent.container.restore",
        err,
        skip_all,
        fields(agent.container.provider = "agent37", session_id = %command.session_id)
    )]
    async fn restore(
        &self,
        command: SpawnContainer,
    ) -> Result<agent_session::domain::connection::RuntimeAttachment<Agent37Container>> {
        let session = command.session_id;
        let Some(archives) = self.managed.archives.get() else {
            return self.spawn(command).await;
        };
        let _slot = self
            .managed
            .archive_slots
            .acquire()
            .await
            .map_err(|_| HarnessError::Container("the archive slots are closed".to_owned()))?;
        let archive = archives
            .get(session)
            .await
            .map_err(|error| HarnessError::Container(error.to_string()))?
            .ok_or_else(|| {
                HarnessError::Container(format!("session {session} has no saved workspace"))
            })?;
        let attachment = self.spawn_with(command, Some(archive)).await?;
        self.drop_archive(session).await;
        Ok(attachment)
    }


    /// agent37 rebuilds the container on any resize, so a change between two
    /// different shapes is always a restart and never in place. A size with
    /// no shape on this instance type cannot be reached at all.
    fn resize_effect(&self, from: SandboxSize, to: SandboxSize) -> SandboxResizeEffect {
        if from == to {
            return SandboxResizeEffect::NoOp;
        }
        let Ok(next) = shape_for_size(to, self.instance_type) else {
            return SandboxResizeEffect::Unsupported;
        };
        match shape_for_size(from, self.instance_type) {
            Ok(current) if current.cpu == next.cpu && current.memory == next.memory => {
                SandboxResizeEffect::NoOp
            }
            _ => SandboxResizeEffect::Restart,
        }
    }

    #[tracing::instrument(err, skip(self))]
    async fn resize(&self, session: AgentSessionId, size: SandboxSize) -> Result<()> {
        let Some((id, instance)) = self.locate_instance(session).await.map_err(unavailable)? else {
            return Err(HarnessError::Container(format!(
                "session {session} has no sandbox to resize"
            )));
        };
        let target = shape_for_size(size, self.instance_type).map_err(unavailable)?;
        let current = instance.resources.ok_or_else(|| {
            HarnessError::Container("agent37 did not report resources for the sandbox".to_owned())
        })?;
        if current.cpu == target.cpu && current.memory == target.memory {
            return Ok(());
        }
        // Disk is never changed by a resize, and agent37 disks only grow, so
        // the instance keeps its disk. That must still fit the new shape.
        let cap = disk_cap(target.cpu, target.memory).unwrap_or(target.disk);
        if current.disk > cap {
            return Err(unavailable(Agent37Error::DiskCannotShrink {
                instance_id: id.to_string(),
                disk: current.disk,
                cap,
            }));
        }
        let next = Shape {
            cpu: target.cpu,
            memory: target.memory,
            disk: current.disk,
        };
        self.client.resize(&id, next).await.map_err(unavailable)?;
        // The domain closed the session before asking, and resumes after. A
        // running instance is waited back up here so that resume finds it
        // settled; a stopped one stays stopped until resume starts it.
        if instance.status == InstanceStatus::Running {
            self.client
                .wait_for_running(&id, provision::ENSURE_TIMEOUT)
                .await
                .map_err(unavailable)?;
        }
        if let Some(mut record) = self.managed.directory.get_mut(&session) {
            record.shape = Some(next);
        }
        self.reprice(session, &id, next, instance.status).await
    }

    #[tracing::instrument(err, skip(self))]
    async fn resume(
        &self,
        session: AgentSessionId,
    ) -> Result<agent_session::domain::connection::RuntimeAttachment<Agent37Container>> {
        // Held until the instance is up, so no delete lands mid-resume.
        let lock = self.managed.session_lock(session);
        let _resuming = lock.lock().await;
        let Some((id, instance)) = self.locate_instance(session).await.map_err(unavailable)? else {
            // Saved and deleted while idle: the caller rebuilds it with
            // `restore`, under a fresh egress token.
            if let Some(archives) = self.managed.archives.get()
                && archives
                    .exists(session)
                    .await
                    .map_err(|error| HarnessError::Container(error.to_string()))?
            {
                return Err(HarnessError::SandboxArchived(session));
            }
            return Err(HarnessError::Container(format!(
                "session {session} has no sandbox to resume"
            )));
        };
        // An instance created for a restore holds the session's state only
        // once its restore finished; until its archive is dropped, a resume
        // checks for the marker the restore leaves.
        let unconfirmed_restore = match self.managed.archives.get() {
            Some(archives) if instance.metadata_str(workspace_archive::RESTORE_LABEL).is_some() => {
                archives
                    .exists(session)
                    .await
                    .map_err(|error| HarnessError::Container(error.to_string()))?
            }
            _ => false,
        };
        // The policy is documented to survive a stop and a start. It is
        // checked again anyway: a session never gets an instance whose lock
        // is not the one we sent.
        if let Err(error) = self.check_policy(&id, &instance) {
            stop_instance(&self.client, &id, "network policy mismatch on resume").await;
            return Err(unavailable(error));
        }
        let stretch = self.fund_resume(session, &id, &instance).await?;
        // A failure below charges nothing for a stretch opened here; one
        // that was already running keeps what it ran.
        let failed = if stretch.is_some() {
            StopReason::Failed
        } else {
            StopReason::Idle
        };
        if stretch.is_some() {
            self.managed.attach_stretch(session, stretch);
        }
        if !self.managed.register(id.clone(), session) {
            if failed == StopReason::Failed {
                let stretch = self.managed.take_stretch(session);
                self.end_stretch(stretch, StopReason::Failed).await;
            }
            return Err(HarnessError::Container(
                "the container manager is shutting down".to_owned(),
            ));
        }
        if let Err(error) = self.ensure_running(&id, instance.status).await {
            self.managed.containers.remove(&id);
            if !stop_instance(&self.client, &id, "failed instance start").await {
                self.managed.containers.restore_failed_stop(
                    id,
                    Instant::now(),
                    self.managed.idle_timeout(),
                );
                return Err(unavailable(error));
            }
            let stretch = self.managed.mark_session_stopped(session);
            self.end_stretch(stretch, failed).await;
            return Err(unavailable(error));
        }
        self.managed.mark_running(session);
        if unconfirmed_restore {
            let finished = self
                .client
                .exec(&id, &workspace_archive::restored_check_command(), EXEC_TIMEOUT)
                .await
                .map(|output| output.trim() == "RESTORED");
            match finished {
                Ok(true) => {}
                Ok(false) => {
                    // Its restore never finished, and the archive still holds
                    // everything: this instance goes, the archive is restored
                    // into a new one.
                    tracing::warn!(instance_id = %id, %session, "unfinished restore found; restoring again");
                    self.managed.containers.remove(&id);
                    let stretch = self.managed.mark_session_stopped(session);
                    self.end_stretch(stretch, failed).await;
                    // Restored again only once this instance is gone: a second
                    // one beside it could later be recovered in its place.
                    if let Err(error) = self.client.delete(&id).await {
                        tracing::error!(error = ?error, instance_id = %id, "unfinished restore delete failed");
                        stop_instance(&self.client, &id, "unfinished restore").await;
                        return Err(unavailable(error));
                    }
                    self.managed.directory.remove(&session);
                    return Err(HarnessError::SandboxArchived(session));
                }
                Err(error) => {
                    self.managed.containers.remove(&id);
                    if stop_instance(&self.client, &id, "restore check failed").await {
                        let stretch = self.managed.mark_session_stopped(session);
                        self.end_stretch(stretch, failed).await;
                    }
                    return Err(unavailable(error));
                }
            }
        }
        match self.bring_up(&id).await {
            Ok(container) => {
                // The instance holds the session's state again; an archive
                // left by a save whose delete failed is stale from here on.
                self.drop_archive(session).await;
                Ok(container.into_attachment())
            }
            Err(error) => {
                self.managed.containers.remove(&id);
                if !stop_instance(&self.client, &id, "failed instance resume").await {
                    self.managed.containers.restore_failed_stop(
                        id,
                        Instant::now(),
                        self.managed.idle_timeout(),
                    );
                    return Err(error);
                }
                let stretch = self.managed.mark_session_stopped(session);
                self.end_stretch(stretch, failed).await;
                Err(error)
            }
        }
    }

    #[tracing::instrument(err, skip(self))]
    async fn session_token(&self, session: AgentSessionId) -> Result<Option<String>> {
        let Some(id) = self.locate(session).await.map_err(unavailable)? else {
            return Ok(None);
        };
        let output = self
            .client
            .exec(&id, &provision::session_token_command(), EXEC_TIMEOUT)
            .await
            .map_err(unavailable)?;
        Ok(provision::parse_session_token(&output))
    }

    /// Delete, not stop: this is the end of the session, and a stopped
    /// agent37 instance keeps billing its disk with no free archive.
    #[tracing::instrument(err, skip(self))]
    async fn teardown(&self, session: AgentSessionId) -> Result<()> {
        // Fenced like every other delete: never mid-resume.
        let lock = self.managed.session_lock(session);
        let held = lock.lock().await;
        // The id this process holds, else every instance tagged with the
        // session, so a duplicate left by an earlier failure goes too.
        let ids: Vec<InstanceId> = match self.managed.cached(session) {
            Some(id) => vec![id],
            None => self
                .matching(session)
                .await
                .map_err(unavailable)?
                .into_iter()
                .map(|(id, _)| id)
                .collect(),
        };
        if ids.is_empty() {
            // No instance; a sandbox saved while idle leaves only its archive.
            self.drop_archive(session).await;
            drop(held);
            self.managed.release_session_lock(session, &lock);
            return Ok(());
        }

        let usage = self.usage(session);
        for id in ids {
            // Drop it from the registry first, so the idle reaper cannot pick
            // it up half-deleted and log a spurious stop failure.
            self.managed.containers.remove(&id);
            self.client.delete(&id).await.map_err(unavailable)?;
            tracing::info!(
                instance_id = %id,
                %session,
                billed_minutes = usage.map(|usage| usage.billed_minutes),
                cost_nanos = usage.map(|usage| usage.cost_nanos),
                "instance deleted"
            );
        }
        let stretch = self.managed.take_stretch(session);
        self.end_stretch(stretch, StopReason::Deleted).await;
        self.managed.directory.remove(&session);
        self.drop_archive(session).await;
        drop(held);
        self.managed.release_session_lock(session, &lock);
        Ok(())
    }
}

impl Agent37ContainerManager {
    /// Create and boot an instance for `command`, unpacking `archive` into
    /// it before the readiness recipe when there is one.
    async fn spawn_with(
        &self,
        command: SpawnContainer,
        archive: Option<Vec<u8>>,
    ) -> Result<agent_session::domain::connection::RuntimeAttachment<Agent37Container>> {
        let SpawnContainer {
            session_id,
            size,
            egress,
            ..
        } = command;
        self.egress_reachable(&egress).map_err(unavailable)?;
        let shape = match &self.runner {
            Some(runner) => runner.shape(),
            None => shape_for_size(size, self.instance_type).map_err(unavailable)?,
        };
        // Paid for before it exists: the first slice is held now, and a
        // refusal (no credit, not billable) creates nothing.
        let mut stretch = self.fund_start(session_id, Some(shape)).await?;
        let mut env = sandbox_env(egress, &self.model_access);
        if let Some(runner) = &self.runner {
            env.insert(OPENCODE_CONFIG_VARIABLE.to_owned(), (runner.config)().await);
        }
        let asked_at = chrono::Utc::now();
        // A ready instance from the warm pool starts in seconds; a create
        // takes minutes. A miss, or the pool off, creates as before.
        let pooled = if archive.is_none() {
            self.claim_pooled(session_id, shape, &env).await
        } else {
            None
        };
        if let Some((id, instance)) = pooled {
            return self
                .start_pooled(session_id, id, instance, stretch, asked_at)
                .await;
        }
        let created = match self
            .client
            .create(NewInstance {
                name: instance_name(session_id),
                metadata: {
                    let mut metadata = self.metadata(session_id);
                    if archive.is_some() {
                        metadata.insert(
                            workspace_archive::RESTORE_LABEL.to_owned(),
                            "1".to_owned(),
                        );
                    }
                    metadata
                },
                env,
                shape,
            })
            .await
        {
            Ok(created) => created,
            Err(error) => {
                self.end_stretch(stretch, StopReason::Failed).await;
                return Err(unavailable(error));
            }
        };
        // An id that is not an id cannot be addressed, so it cannot be
        // deleted either. It carries our metadata, and the sweeper counts it
        // as unreadable rather than guessing.
        let id = match created.instance_id() {
            Ok(id) => id,
            Err(error) => {
                self.end_stretch(stretch, StopReason::Failed).await;
                return Err(unavailable(error));
            }
        };
        tracing::info!(instance_id = %id, session = %session_id, "instance created");
        self.stretch_started(&mut stretch, &id, asked_at).await;
        if !self.managed.register(id.clone(), session_id) {
            // Nothing will reattach to a session whose spawn failed, so this
            // deletes where Daytona stops.
            if !self.discard(&id, false).await {
                self.managed.containers.restore_failed_stop(
                    id,
                    Instant::now(),
                    self.managed.idle_timeout(),
                );
            }
            self.end_stretch(stretch, StopReason::Failed).await;
            return Err(HarnessError::Container(
                "the container manager is shutting down".to_owned(),
            ));
        }

        // The lock comes first. Until agent37 has confirmed the policy it
        // stored, nothing is run in the instance and no session gets it.
        let (outcome, locked) = match self.verify_policy(&id, &created).await {
            Ok(instance) => {
                if instance.mount_path.as_deref() != Some(MOUNT_PATH) {
                    tracing::warn!(
                        instance_id = %id,
                        mount_path = ?instance.mount_path,
                        "agent37 did not confirm the mount path; the image's home may be hidden"
                    );
                }
                self.managed.remember(session_id, &id, &instance);
                self.managed.attach_stretch(session_id, stretch.take());
                let restored = match &archive {
                    Some(archive) => workspace_archive::restore(&self.client, &id, archive)
                        .await
                        .map_err(|error| HarnessError::Container(error.to_string())),
                    None => Ok(()),
                };
                match restored {
                    Ok(()) => (self.bring_up(&id).await, true),
                    Err(error) => (Err(error), true),
                }
            }
            Err(error) => (Err(unavailable(error)), false),
        };

        match outcome {
            Ok(container) => Ok(container.into_attachment()),
            Err(error) => {
                self.managed.containers.remove(&id);
                let attached = self
                    .managed
                    .directory
                    .remove(&session_id)
                    .and_then(|(_, record)| record.stretch);
                if !self.discard(&id, locked).await {
                    self.managed.containers.restore_failed_stop(
                        id,
                        Instant::now(),
                        self.managed.idle_timeout(),
                    );
                }
                // It never came up: charged nothing.
                self.end_stretch(attached.or(stretch), StopReason::Failed)
                    .await;
                Err(error)
            }
        }
    }

    /// Start a pooled instance just claimed for `session` and bring it up.
    ///
    /// It comes stopped from the claim, with the session's name, metadata
    /// and environment stored; the start applies the environment. The
    /// session's stretch starts here, when it is asked to start: the time the
    /// instance spent in the pool was never the session's. A failure deletes
    /// it, as a failed create does, and charges nothing.
    async fn start_pooled(
        &self,
        session: AgentSessionId,
        id: InstanceId,
        instance: Instance,
        mut stretch: Option<FundedStretch>,
        asked_at: chrono::DateTime<chrono::Utc>,
    ) -> Result<agent_session::domain::connection::RuntimeAttachment<Agent37Container>> {
        tracing::info!(instance_id = %id, %session, "pooled instance claimed");
        self.stretch_started(&mut stretch, &id, asked_at).await;
        if !self.managed.register(id.clone(), session) {
            if !self.discard(&id, false).await {
                self.managed.containers.restore_failed_stop(
                    id,
                    Instant::now(),
                    self.managed.idle_timeout(),
                );
            }
            self.end_stretch(stretch, StopReason::Failed).await;
            return Err(HarnessError::Container(
                "the container manager is shutting down".to_owned(),
            ));
        }
        self.managed.remember(session, &id, &instance);
        self.managed.attach_stretch(session, stretch.take());
        let outcome = match self.ensure_running(&id, InstanceStatus::Stopped).await {
            Ok(()) => {
                self.managed.mark_running(session);
                self.bring_up(&id).await
            }
            Err(error) => Err(unavailable(error)),
        };
        match outcome {
            Ok(container) => Ok(container.into_attachment()),
            Err(error) => {
                self.managed.containers.remove(&id);
                let attached = self
                    .managed
                    .directory
                    .remove(&session)
                    .and_then(|(_, record)| record.stretch);
                if !self.discard(&id, true).await {
                    self.managed.containers.restore_failed_stop(
                        id,
                        Instant::now(),
                        self.managed.idle_timeout(),
                    );
                }
                self.end_stretch(attached.or(stretch), StopReason::Failed)
                    .await;
                Err(error)
            }
        }
    }

    /// Bring an instance to `running` from whatever state it is in.
    async fn ensure_running(
        &self,
        id: &InstanceId,
        status: InstanceStatus,
    ) -> std::result::Result<(), Agent37Error> {
        match status {
            InstanceStatus::Running => return Ok(()),
            InstanceStatus::Stopped | InstanceStatus::Sleeping => self.client.start(id).await?,
            // In between states settle on their own, and a failed one is
            // reported by the wait.
            InstanceStatus::Error | InstanceStatus::Failed | InstanceStatus::Other => {}
        }
        self.client
            .wait_for_running(id, provision::ENSURE_TIMEOUT)
            .await
            .map(|_| ())
    }
}

/// One agent37 instance and the live protocol connection to its sidecar.
pub struct Agent37Container {
    id: InstanceId,
    client: Agent37Client,
    managed: Arc<Agent37ManagerState>,
    /// Cancelled when the transport ends, including when the instance stops.
    closed: CancellationToken,
    wire: SidecarTransport,
}

impl Agent37Container {
    /// The container as a session attachment that knows when its transport
    /// is gone, so a command waiting on a reply fails then instead of only
    /// at its own timeout.
    fn into_attachment(self) -> agent_session::domain::connection::RuntimeAttachment<Self> {
        let closed = self.closed.clone();
        agent_session::domain::connection::RuntimeAttachment::solo(self).with_closed(closed)
    }
}

impl Agent37Container {
    /// Delete the instance, logging a provider failure rather than masking the run result.
    pub async fn release(&self) {
        let session = self.managed.containers.session_of(&self.id);
        if !self.managed.containers.remove(&self.id) {
            return;
        }
        if let Err(error) = self.client.delete(&self.id).await {
            tracing::error!(error = ?error, instance_id = %self.id, "instance delete failed");
            self.managed.containers.restore_failed_stop(
                self.id.clone(),
                Instant::now(),
                self.managed.idle_timeout(),
            );
            return;
        }
        let stretch = session.and_then(|session| self.managed.mark_session_stopped(session));
        super::billing::end_stretch_in(&self.managed, stretch, StopReason::Deleted).await;
    }
}

impl Transport<ToRuntimeMessage, ToServerMessage> for Agent37Container {
    type Sender = crate::outbound::sidecar::SidecarSender;
    type Receiver = tokio::sync::mpsc::UnboundedReceiver<ToServerMessage>;

    /// The instance itself is not carried into the halves: nothing reattaches
    /// to a container object once its session has it, and ending a sandbox
    /// goes through the manager by session id.
    fn split(self) -> (Self::Sender, Self::Receiver) {
        self.wire.split()
    }
}

/// The instance name for a session. agent37 allows 60 characters.
pub(super) fn instance_name(session: AgentSessionId) -> String {
    format!("{NAME_PREFIX}{session}")
}

/// What goes into the sandbox: the egress URL, the session token, the
/// folder the repository is cloned into and the agent works in, and, with
/// metered model access, the metered model route and the session token again
/// as the Anthropic key. Nothing else.
///
/// No vendor key and never the workspace key. A sandbox runs model-written
/// code as root, so anything placed here has been handed to the model. The
/// client refuses a create whose environment holds the workspace key.
fn sandbox_env(egress: SandboxEgress, model_access: &AnthropicApiKey) -> BTreeMap<String, String> {
    let mut env: BTreeMap<String, String> = model_access
        .metered_sandbox_environment(&egress)
        .into_iter()
        .collect();
    env.extend(egress.environment());
    env.insert(
        provision::WORKSPACE_VARIABLE.to_owned(),
        REPO_DIR.to_owned(),
    );
    env
}

/// The hosts-file recipe with the egress addresses filled in. The addresses
/// are checked literals, so they are safe to splice into the script.
pub(super) fn egress_hosts_script(addresses: &EgressAddresses) -> String {
    let addresses = addresses
        .addresses()
        .iter()
        .map(Ipv4Addr::to_string)
        .collect::<Vec<_>>()
        .join(" ");
    EGRESS_HOSTS_SCRIPT.replace(EGRESS_ADDRESSES_PLACEHOLDER, &addresses)
}

/// A DNS name safe to write into a hosts file and a shell command: lowercase
/// letters, digits, dots and hyphens, with at least one dot.
fn is_plain_host_name(host: &str) -> bool {
    host.contains('.')
        && host.split('.').all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        })
}

fn unavailable(error: Agent37Error) -> HarnessError {
    HarnessError::Container(error.to_string())
}
