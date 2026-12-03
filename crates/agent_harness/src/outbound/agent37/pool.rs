//! The warm pool: a few ready agent37 instances, so a coder session starts in
//! seconds instead of the minutes a create takes (image pull and kernel boot).
//!
//! How it works:
//!
//! - A pooled instance is created like a session's (same template, shape and
//!   network lock, checked the same way) but carries this deployment's tag and
//!   [`POOL_LABEL`] instead of a session label, and no session environment.
//!   It is kept running or stopped, as [`PoolDepth`] says.
//! - Everything that acts on sessions' instances (the idle reaper, the orphan
//!   sweeper, the stopped-disk sweep, billing's reconcile, recovery and
//!   teardown) selects by the session label, so none of them touches a pooled
//!   instance. Its time is platform cost: no stretch is open for it, and a
//!   session's stretch starts only when it claims one.
//! - A claim replaces the instance's name and metadata with the session's
//!   and stores the session's environment. agent37 applies a stored
//!   environment only on a start, so a claimed instance is always started
//!   after the edit: a stopped one directly, a running one after a stop.
//!   Stopped ones are claimed first for that reason.
//! - The pool is found by listing, not held in memory, so it survives a
//!   restart and is shared by every process of a deployment. A claim reads
//!   the metadata back after its edit: when two processes claim the same
//!   instance at once, the one whose session the stored metadata names keeps
//!   it and the other falls back to a create.
//! - A background loop refills the pool after every claim and every
//!   [`POOL_CHECK_INTERVAL`], and trims it when the depth was lowered.

use std::collections::BTreeMap;
use std::time::Duration;

use agent_session::domain::model::AgentSessionId;

use super::client::{Instance, InstanceStatus, NewInstance};
use super::errors::Agent37Error;
use super::manager::{Agent37ContainerManager, DEPLOYMENT_LABEL, NAME_PREFIX, REPO_DIR};
use super::sizing::Shape;
use super::types::{InstanceId, PoolDepth};
use crate::outbound::provision::{self, SESSION_LABEL};

/// Metadata key marking an instance as a ready pool member.
pub(super) const POOL_LABEL: &str = "amalgament.pool";
const POOL_READY: &str = "ready";

/// How often the pool is checked when nothing claims from it.
const POOL_CHECK_INTERVAL: Duration = Duration::from_secs(120);

/// How long a claimed running instance may take to stop.
const STOP_TIMEOUT: Duration = Duration::from_secs(120);

#[cfg(test)]
mod test;

impl Agent37ContainerManager {
    /// The metadata a pooled instance is created with: this deployment's tag
    /// and the pool label, never a session label.
    fn pool_metadata(&self) -> BTreeMap<String, String> {
        BTreeMap::from([
            (
                DEPLOYMENT_LABEL.to_owned(),
                self.deployment.as_str().to_owned(),
            ),
            (POOL_LABEL.to_owned(), POOL_READY.to_owned()),
        ])
    }

    /// Whether an instance is one of this deployment's unclaimed pool
    /// members.
    pub(super) fn is_pooled(&self, instance: &Instance) -> bool {
        self.is_ours(instance)
            && instance.metadata_str(POOL_LABEL) == Some(POOL_READY)
            && instance.metadata_str(SESSION_LABEL).is_none()
    }

    /// This deployment's unclaimed pool members.
    async fn pooled(&self) -> Result<Vec<(InstanceId, Instance)>, Agent37Error> {
        Ok(self
            .client
            .list()
            .await?
            .into_iter()
            .filter(|instance| self.is_pooled(instance))
            .filter_map(|instance| Some((instance.instance_id().ok()?, instance)))
            .collect())
    }

    /// Take a ready instance for `session`, or `None` when the pool is off,
    /// `shape` is not the pool's, or no member could be claimed.
    ///
    /// The instance comes back stopped, named and labelled for the session,
    /// with `env` stored; the caller starts it, and the start applies `env`.
    /// Every claim, hit or miss, wakes the refill.
    pub(super) async fn claim_pooled(
        &self,
        session: AgentSessionId,
        shape: Shape,
        env: &BTreeMap<String, String>,
    ) -> Option<(InstanceId, Instance)> {
        let pool_shape = self.pool_shape?;
        if self.pool.is_off() || pool_shape.cpu != shape.cpu || pool_shape.memory != shape.memory {
            return None;
        }
        let claimed = {
            let _claiming = self.managed.pool_claim.lock().await;
            self.claim_one(session, shape, env).await
        };
        self.managed.pool_refill.notify_one();
        tracing::info!(
            %session,
            hit = claimed.is_some(),
            "agent37 pool claim"
        );
        claimed
    }

    async fn claim_one(
        &self,
        session: AgentSessionId,
        shape: Shape,
        env: &BTreeMap<String, String>,
    ) -> Option<(InstanceId, Instance)> {
        let mut candidates = match self.pooled().await {
            Ok(candidates) => candidates,
            Err(error) => {
                tracing::warn!(error = ?error, "agent37 pool unreadable; creating instead");
                return None;
            }
        };
        // Stopped first: either way the claim ends in a start, and a running
        // member must be stopped before it.
        candidates.sort_by_key(|(_, instance)| instance.status == InstanceStatus::Running);
        for (id, instance) in candidates {
            let fits = instance
                .resources
                .is_some_and(|given| given.cpu == shape.cpu && given.memory == shape.memory);
            if !fits
                || !matches!(
                    instance.status,
                    InstanceStatus::Running | InstanceStatus::Stopped
                )
            {
                continue;
            }
            // The same lock a session's own instance is held to.
            if let Err(error) = self.check_policy(&id, &instance) {
                tracing::error!(error = ?error, instance_id = %id, "pooled instance has the wrong network lock; deleting it");
                self.delete_pooled(&id).await;
                continue;
            }
            match self.hand_over(session, &id, instance.status, env).await {
                Ok(claimed) => return Some((id, claimed)),
                Err(Agent37Error::PoolClaimLost { .. }) => {
                    tracing::info!(instance_id = %id, %session, "pooled instance taken by another claim");
                }
                Err(error) => {
                    // It may carry the session's label now. A session's
                    // teardown deletes every instance labelled with it, and
                    // the orphan sweeper the rest; delete it now anyway.
                    tracing::warn!(error = ?error, instance_id = %id, %session, "pooled instance claim failed; deleting it");
                    self.delete_pooled(&id).await;
                }
            }
        }
        None
    }

    /// Relabel `id` for `session`, store its environment, and leave it
    /// stopped, so the caller's start applies the environment.
    async fn hand_over(
        &self,
        session: AgentSessionId,
        id: &InstanceId,
        status: InstanceStatus,
        env: &BTreeMap<String, String>,
    ) -> Result<Instance, Agent37Error> {
        self.client
            .edit(id, &super::manager::instance_name(session), &self.metadata(session), env)
            .await?;
        let read = self
            .client
            .get(id)
            .await?
            .ok_or_else(|| Agent37Error::InstanceMissing {
                instance_id: id.to_string(),
            })?;
        let ours = session.to_string();
        if read.metadata_str(SESSION_LABEL) != Some(ours.as_str()) {
            return Err(Agent37Error::PoolClaimLost {
                instance_id: id.to_string(),
            });
        }
        if status == InstanceStatus::Running {
            self.client.stop(id).await?;
            self.client.wait_for_stopped(id, STOP_TIMEOUT).await?;
        }
        Ok(Instance {
            status: InstanceStatus::Stopped,
            ..read
        })
    }

    async fn delete_pooled(&self, id: &InstanceId) {
        if let Err(error) = self.client.delete(id).await {
            tracing::error!(error = ?error, instance_id = %id, "failed to delete a pooled instance");
        }
    }

    /// Bring the pool to its depth: trim what is over it, then create what
    /// is missing. One round at a time per process.
    #[tracing::instrument(
        name = "agent37.pool.refill",
        skip(self),
        fields(running = tracing::field::Empty, stopped = tracing::field::Empty, created = tracing::field::Empty)
    )]
    pub(super) async fn refill_pool(&self) {
        let Some(shape) = self.pool_shape else {
            return;
        };
        let _filling = self.managed.pool_fill.lock().await;
        let depth = self.pool;
        let (running, stopped) = {
            // Trim under the claim lock, so nothing being claimed is deleted.
            let _claiming = self.managed.pool_claim.lock().await;
            match self.pooled().await {
                Ok(pooled) => self.trim(pooled, depth).await,
                Err(error) => {
                    tracing::warn!(error = ?error, "agent37 pool unreadable; refill skipped");
                    return;
                }
            }
        };
        let span = tracing::Span::current();
        span.record("running", running);
        span.record("stopped", stopped);
        let mut created = 0_u32;
        for keep_running in std::iter::repeat_n(true, usize::from(depth.running.saturating_sub(running)))
            .chain(std::iter::repeat_n(false, usize::from(depth.stopped.saturating_sub(stopped))))
        {
            if self.managed.shutdown.is_cancelled() {
                break;
            }
            match self.create_pooled(shape, keep_running).await {
                Ok(()) => created += 1,
                Err(error) => {
                    tracing::warn!(error = ?error, keep_running, "agent37 pool create failed; retrying next round");
                    break;
                }
            }
        }
        span.record("created", created);
    }

    /// Stop or delete members over the depth; delete failed ones. Returns
    /// how many are left running and stopped.
    async fn trim(&self, pooled: Vec<(InstanceId, Instance)>, depth: PoolDepth) -> (u8, u8) {
        let mut running = Vec::new();
        let mut stopped = Vec::new();
        for (id, instance) in pooled {
            match instance.status {
                InstanceStatus::Running => running.push(id),
                InstanceStatus::Stopped => stopped.push(id),
                InstanceStatus::Error | InstanceStatus::Failed => self.delete_pooled(&id).await,
                // Moving between states; counted next round.
                InstanceStatus::Sleeping | InstanceStatus::Other => {}
            }
        }
        while running.len() > usize::from(depth.running) {
            let Some(id) = running.pop() else { break };
            if stopped.len() < usize::from(depth.stopped) && self.client.stop(&id).await.is_ok() {
                stopped.push(id);
            } else {
                self.delete_pooled(&id).await;
            }
        }
        while stopped.len() > usize::from(depth.stopped) {
            let Some(id) = stopped.pop() else { break };
            self.delete_pooled(&id).await;
        }
        (
            u8::try_from(running.len()).unwrap_or(u8::MAX),
            u8::try_from(stopped.len()).unwrap_or(u8::MAX),
        )
    }

    /// Create one pool member, check its network lock as a session's
    /// instance is checked, and stop it unless it is to stay running.
    async fn create_pooled(&self, shape: Shape, keep_running: bool) -> Result<(), Agent37Error> {
        let created = self
            .client
            .create(NewInstance {
                name: format!("{NAME_PREFIX}pool-{}", macro_uuid::generate_uuid_v7().simple()),
                metadata: self.pool_metadata(),
                env: BTreeMap::from([(
                    provision::WORKSPACE_VARIABLE.to_owned(),
                    REPO_DIR.to_owned(),
                )]),
                shape,
            })
            .await?;
        let id = created.instance_id()?;
        if let Err(error) = self.verify_policy(&id, &created).await {
            self.delete_pooled(&id).await;
            return Err(error);
        }
        if !keep_running {
            // A stop that fails leaves one running over the depth, which the
            // next round's trim stops or deletes.
            self.client.stop(&id).await?;
        }
        tracing::info!(instance_id = %id, keep_running, "agent37 pool member ready");
        Ok(())
    }
}

/// The pool's background loop: one refill round now, then one after each
/// claim or every [`POOL_CHECK_INTERVAL`], until the manager shuts down.
pub(super) async fn maintain_pool(manager: Agent37ContainerManager) {
    loop {
        // A shutdown does not wait out a create in progress. A member it
        // leaves behind carries the pool label, so the next process counts
        // it, and trims it if it is over the depth.
        tokio::select! {
            () = manager.managed.shutdown.cancelled() => return,
            () = manager.refill_pool() => {}
        }
        tokio::select! {
            () = manager.managed.shutdown.cancelled() => return,
            () = manager.managed.pool_refill.notified() => {}
            () = tokio::time::sleep(POOL_CHECK_INTERVAL) => {}
        }
    }
}
