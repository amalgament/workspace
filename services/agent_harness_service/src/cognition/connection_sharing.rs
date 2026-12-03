//! Shared connections' host pieces: whether the platform answers someone's
//! membership as support (cached briefly, never on error), and the 30-day
//! retention sweep of the use log. See `crates/pipedream_mcp/SECURITY.md`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use authentication_service_client::AuthServiceClient;
use macro_user_id::user_id::MacroUserIdStr;
use pipedream_mcp::domain::ports::{ConnectionShares, SupportRoles};
use tokio::time::Instant;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

#[cfg(test)]
mod test;

/// How long the platform's answer is reused.
const SUPPORT_ANSWER_TTL: Duration = Duration::from_secs(60);

/// How often old use records are swept.
const RETENTION_SWEEP_PERIOD: Duration = Duration::from_secs(6 * 60 * 60);

/// Routines' owners from the routines store, so a routine run's draft in a
/// teammate's mailbox is refused unless its routine exists and is the
/// caller's (`pipedream_mcp::domain::ports::RoutineOwners`).
pub(crate) struct StoredRoutineOwners<R>(pub(crate) Arc<R>);

#[async_trait::async_trait]
impl<R> pipedream_mcp::domain::ports::RoutineOwners for StoredRoutineOwners<R>
where
    R: scheduled_action::domain::ports::ScheduledActionRepo,
{
    async fn owner_of(
        &self,
        routine_id: uuid::Uuid,
    ) -> anyhow::Result<Option<MacroUserIdStr<'static>>> {
        let Some(routine) = self.0.get_action(&routine_id).await? else {
            return Ok(None);
        };
        // A routine owned by anything but a person has no person to match.
        Ok(routine.owner_user().ok().cloned())
    }
}

/// The authentication service's answer (`/internal/amalgament/role/support-check`).
pub(crate) struct PlatformSupportRoles {
    client: Arc<AuthServiceClient>,
}

impl PlatformSupportRoles {
    pub(crate) fn new(client: Arc<AuthServiceClient>) -> Self {
        Self { client }
    }
}

#[async_trait::async_trait]
impl SupportRoles for PlatformSupportRoles {
    async fn is_support(&self, user: &MacroUserIdStr<'static>) -> anyhow::Result<bool> {
        Ok(self.client.amalgament_support_check(user.as_ref()).await?)
    }
}

/// `inner`'s answers, reused for [`SUPPORT_ANSWER_TTL`]. Errors are not
/// kept, so the next call asks again (and sharing refuses meanwhile).
pub(crate) struct CachedSupportRoles {
    inner: Arc<dyn SupportRoles>,
    answers: Mutex<HashMap<String, (bool, Instant)>>,
}

impl CachedSupportRoles {
    pub(crate) fn new(inner: Arc<dyn SupportRoles>) -> Self {
        Self {
            inner,
            answers: Mutex::new(HashMap::new()),
        }
    }
}

#[async_trait::async_trait]
impl SupportRoles for CachedSupportRoles {
    async fn is_support(&self, user: &MacroUserIdStr<'static>) -> anyhow::Result<bool> {
        let now = Instant::now();
        {
            let mut answers = self
                .answers
                .lock()
                .map_err(|_| anyhow::anyhow!("support answer cache is poisoned"))?;
            answers.retain(|_, (_, until)| *until > now);
            if let Some((support, _)) = answers.get(user.as_ref()) {
                return Ok(*support);
            }
        }
        let support = self.inner.is_support(user).await?;
        self.answers
            .lock()
            .map_err(|_| anyhow::anyhow!("support answer cache is poisoned"))?
            .insert(user.to_string(), (support, now + SUPPORT_ANSWER_TTL));
        Ok(support)
    }
}

/// Whether someone's platform membership is support, cached for a minute:
/// the platform's answer where there is a platform, nobody otherwise.
/// Sharing refuses when the platform cannot be asked.
pub fn support_roles(client: Option<Arc<AuthServiceClient>>) -> Arc<dyn SupportRoles> {
    match client {
        Some(client) => Arc::new(CachedSupportRoles::new(Arc::new(
            PlatformSupportRoles::new(client),
        ))),
        None => Arc::new(pipedream_mcp::domain::ports::NoSupportRoles),
    }
}

/// Sweep shared custom MCP server use records older than the retention
/// period every few hours, until `cancellation`.
pub(crate) fn start_server_share_retention<S: mcp_client::domain::ports::ServerShares>(
    store: Arc<S>,
    cancellation: CancellationToken,
    tasks: TaskTracker,
) {
    tasks.spawn(async move {
        let mut interval = tokio::time::interval(RETENTION_SWEEP_PERIOD);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => break,
                _ = interval.tick() => {
                    match mcp_client::domain::service::sharing::prune_share_uses(
                        store.as_ref(),
                        chrono::Utc::now(),
                    )
                    .await
                    {
                        Ok(deleted) => tracing::info!(deleted, "shared MCP server use log pruned"),
                        Err(error) => tracing::error!(error = ?error, "shared MCP server use log prune failed"),
                    }
                }
            }
        }
    });
}

/// Sweep use records older than the retention period every few hours,
/// until `cancellation`.
pub(crate) fn start_retention<S: ConnectionShares>(
    store: Arc<S>,
    cancellation: CancellationToken,
    tasks: TaskTracker,
) {
    tasks.spawn(async move {
        let mut interval = tokio::time::interval(RETENTION_SWEEP_PERIOD);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => break,
                _ = interval.tick() => {
                    match pipedream_mcp::domain::service::sharing::prune_share_uses(
                        store.as_ref(),
                        chrono::Utc::now(),
                    )
                    .await
                    {
                        Ok(deleted) => tracing::info!(deleted, "shared connection use log pruned"),
                        Err(error) => tracing::error!(error = ?error, "shared connection use log prune failed"),
                    }
                }
            }
        }
    });
}
