//! The orphan sweeper: deletes agent37 instances whose session is gone.
//!
//! A stopped agent37 instance bills its disk for as long as it exists, and
//! agent37 has no free archive, so anything left behind costs money until it
//! is deleted. The session's end deletes its instance; this catches what that
//! missed.
//!
//! It is behind a small port of its own,
//! [`crate::domain::sandbox_sweep::SandboxSweeper`], rather than on
//! `ContainerManager`: the other providers have nothing to sweep, and the
//! port is two short traits where widening `ContainerManager` would touch
//! every implementation and its router.
//!
//! What it will and will not delete:
//!
//! - Only instances carrying both of our metadata keys: the session label and
//!   this deployment's tag. An instance without them, or with another
//!   deployment's tag, is never touched, whatever else is true of it.
//! - Only when the session is clearly gone. A session that exists, a session
//!   id that does not parse, an age agent37 did not report, and a check that
//!   failed all keep the instance.
//! - Never an instance younger than the configured minimum age, so a spawn in
//!   progress is not raced.
//! - At most the configured number per sweep. The rest wait for the next one.

use std::str::FromStr as _;

use agent_session::domain::model::AgentSessionId;

use super::manager::Agent37ContainerManager;
use crate::domain::error::{HarnessError, Result};
use crate::domain::sandbox_sweep::{LiveSessions, SandboxSweeper, SweepReport};
use crate::outbound::containers::HarnessContainers;
use crate::outbound::provision::SESSION_LABEL;

#[cfg(test)]
mod test;

/// How much of an unreadable id is logged.
const SHOWN_ID_LENGTH: usize = 64;

impl SandboxSweeper for Agent37ContainerManager {
    async fn sweep<Sessions: LiveSessions>(&self, live: &Sessions) -> Result<SweepReport> {
        self.sweep_at(live, chrono::Utc::now().timestamp()).await
    }
}

/// The provider switch sweeps when it holds agent37 and has nothing to do
/// otherwise: Daytona archives a stopped sandbox for free and local Docker
/// costs nothing.
impl SandboxSweeper for HarnessContainers {
    async fn sweep<Sessions: LiveSessions>(&self, live: &Sessions) -> Result<SweepReport> {
        match self {
            Self::Agent37(manager) => manager.sweep(live).await,
            Self::Daytona(_) | Self::Local(_) => Ok(SweepReport::default()),
        }
    }
}

impl Agent37ContainerManager {
    /// One sweep, with the clock passed in so a test can set it.
    #[tracing::instrument(name = "agent37.sweep", err, skip(self, live))]
    pub(super) async fn sweep_at<Sessions: LiveSessions>(
        &self,
        live: &Sessions,
        now_epoch_seconds: i64,
    ) -> Result<SweepReport> {
        let instances = self
            .client
            .list()
            .await
            .map_err(|error| HarnessError::Container(error.to_string()))?;
        let min_age = i64::try_from(self.sweep.min_age.as_secs()).unwrap_or(i64::MAX);
        let max_deletes = usize::try_from(self.sweep.max_deletes).unwrap_or(usize::MAX);
        let mut report = SweepReport {
            listed: instances.len(),
            ..SweepReport::default()
        };

        for instance in instances {
            // Not ours: no deployment tag, another deployment's, or no
            // session label. Never touched.
            if !self.is_ours(&instance) {
                continue;
            }
            let Some(label) = instance.metadata_str(SESSION_LABEL) else {
                continue;
            };
            report.ours += 1;

            let (Ok(session), Ok(id)) = (AgentSessionId::from_str(label), instance.instance_id())
            else {
                let shown: String = instance.id.chars().take(SHOWN_ID_LENGTH).collect();
                tracing::warn!(
                    instance = %shown,
                    "an instance with our metadata has an unreadable id or session; keeping it"
                );
                report.kept_unknown += 1;
                continue;
            };
            let Some(created) = instance.created else {
                report.kept_unknown += 1;
                continue;
            };
            let age_seconds = now_epoch_seconds.saturating_sub(created);
            if age_seconds < min_age {
                report.kept_young += 1;
                continue;
            }
            match live.is_live(session).await {
                Ok(true) => {
                    report.kept_live += 1;
                    continue;
                }
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!(
                        error = ?error,
                        instance_id = %id,
                        %session,
                        "could not tell whether the session exists; keeping its instance"
                    );
                    report.kept_unknown += 1;
                    continue;
                }
            }

            if report.deleted + report.failed >= max_deletes {
                report.deferred += 1;
                continue;
            }
            self.managed.containers.remove(&id);
            match self.client.delete(&id).await {
                Ok(()) => {
                    self.managed
                        .directory
                        .remove_if(&session, |_, record| record.id == id);
                    tracing::info!(
                        instance_id = %id,
                        %session,
                        age_seconds,
                        "deleted an orphaned instance"
                    );
                    report.deleted += 1;
                }
                Err(error) => {
                    tracing::error!(
                        error = ?error,
                        instance_id = %id,
                        %session,
                        "failed to delete an orphaned instance"
                    );
                    report.failed += 1;
                }
            }
        }

        tracing::info!(
            listed = report.listed,
            ours = report.ours,
            deleted = report.deleted,
            kept_live = report.kept_live,
            kept_young = report.kept_young,
            kept_unknown = report.kept_unknown,
            deferred = report.deferred,
            failed = report.failed,
            "agent37 sweep finished"
        );
        Ok(report)
    }
}
