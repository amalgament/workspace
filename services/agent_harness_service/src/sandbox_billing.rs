//! Sandbox time on the platform credit bill: the harness's
//! [`SandboxBilling`] port over `ai_billing`'s platform holds, paid by the
//! session's owner exactly as that owner's sandbox model calls are
//! (`sandbox_model_proxy.rs`). A non-billable session, or one no user owns,
//! is refused, as its model calls are.

use std::sync::Arc;

use agent_harness::domain::sandbox_billing::SandboxBilling;
use agent_session::domain::model::{AgentSessionId, session_owner_user};
use agent_session::domain::ports::AgentSessionRepo;
use ai_billing::domain::sandbox_time::{
    SandboxFundingError, SessionActivity, StopReason, StretchRecord,
};
use ai_billing::outbound::pg_sandbox_funding::{NewStretch, PgSandboxFunding};
use chrono::{DateTime, Utc};
use macro_uuid::Uuid;

/// Sandbox stretches funded from the session owner's organization.
pub(crate) struct PlatformSandboxBilling<Sessions> {
    sessions: Sessions,
    funding: PgSandboxFunding,
}

/// The billing agent37 sandboxes run on: `None` unless AI is prepaid for
/// every feature, where every cost comes out of credits. There it needs the
/// authentication service client, as funded model calls do, and startup
/// fails without it.
pub(crate) fn from_config<Sessions: AgentSessionRepo>(
    prepaid_every_feature: bool,
    auth: Option<Arc<authentication_service_client::AuthServiceClient>>,
    pool: &sqlx::PgPool,
    sessions: Sessions,
) -> anyhow::Result<Option<Arc<dyn SandboxBilling>>> {
    if !prepaid_every_feature {
        return Ok(None);
    }
    let auth = auth.ok_or_else(|| {
        anyhow::anyhow!(
            "agent37 sandboxes under prepaid AI need the authentication service client to charge sandbox time"
        )
    })?;
    Ok(Some(Arc::new(PlatformSandboxBilling {
        sessions,
        funding: PgSandboxFunding::new(pool.clone(), auth),
    })))
}

fn internal(error: impl std::fmt::Display) -> SandboxFundingError {
    SandboxFundingError::Internal(rootcause::report!("{error}"))
}

#[async_trait::async_trait]
impl<Sessions: AgentSessionRepo> SandboxBilling for PlatformSandboxBilling<Sessions> {
    async fn open(
        &self,
        session: AgentSessionId,
        run_id: Uuid,
        minute_cost_nanos: u64,
        slice_minutes: u64,
        at: DateTime<Utc>,
    ) -> Result<(), SandboxFundingError> {
        // The payer comes from the session row, never from the sandbox.
        let row = self.sessions.get(session).await.map_err(internal)?;
        let billing = self.sessions.billing(session).await.map_err(internal)?;
        if !billing.is_billable() {
            return Err(SandboxFundingError::NotBillable);
        }
        let owner =
            session_owner_user(&row.owner_id).map_err(|_| SandboxFundingError::NotBillable)?;
        self.funding
            .open(NewStretch {
                run_id,
                session_id: session.as_uuid(),
                user: &owner,
                minute_cost_nanos,
                slice_minutes,
                at,
            })
            .await
    }

    async fn started(
        &self,
        run_id: Uuid,
        instance_id: &str,
        at: DateTime<Utc>,
    ) -> Result<(), SandboxFundingError> {
        self.funding.started(run_id, instance_id, at).await
    }

    async fn extend(&self, run_id: Uuid, slice_minutes: u64) -> Result<(), SandboxFundingError> {
        self.funding.extend(run_id, slice_minutes).await
    }

    async fn alive(&self, run_ids: &[Uuid], at: DateTime<Utc>) -> Result<(), SandboxFundingError> {
        self.funding.alive(run_ids, at).await
    }

    async fn stop(
        &self,
        run_id: Uuid,
        at: DateTime<Utc>,
        reason: StopReason,
        billed_minutes: u64,
    ) -> Result<(), SandboxFundingError> {
        self.funding.stop(run_id, at, reason, billed_minutes).await
    }

    async fn settle(&self, run_id: Uuid) -> Result<u64, SandboxFundingError> {
        self.funding.settle(run_id).await
    }

    async fn open_stretch(
        &self,
        session: AgentSessionId,
    ) -> Result<Option<StretchRecord>, SandboxFundingError> {
        self.funding.open_stretch(session.as_uuid()).await
    }

    async fn unsettled(
        &self,
        alive_before: DateTime<Utc>,
        limit: u16,
    ) -> Result<Vec<StretchRecord>, SandboxFundingError> {
        self.funding.unsettled(alive_before, limit).await
    }

    async fn record_work(&self, run_id: Uuid, saved: bool) -> Result<(), SandboxFundingError> {
        self.funding.record_work(run_id, saved).await
    }

    async fn session_activity(
        &self,
        sessions: &[AgentSessionId],
    ) -> Result<Vec<SessionActivity>, SandboxFundingError> {
        let ids: Vec<Uuid> = sessions.iter().map(AgentSessionId::as_uuid).collect();
        self.funding.session_activity(&ids).await
    }
}
