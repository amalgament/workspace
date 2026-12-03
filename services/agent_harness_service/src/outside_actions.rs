//! Outside actions (owner decision 2026-11-10): a tool call a session
//! makes to an app connected through our Composio or Pipedream account is
//! admitted by the authentication service before the egress proxy sends it,
//! and a charged one is finished after. Off unless `AMALGAMENT_OUTSIDE_ACTIONS`
//! is on.

#[cfg(test)]
mod test;

use std::sync::Arc;

use agent_egress::domain::{
    error::EgressError,
    ports::{OutsideActions, OutsideAdmit, OutsideOrigin},
};
use agent_session::domain::{
    model::{AgentSessionId, PrompterKind, SessionSource, TurnPrompter},
    ports::AgentSessionRepo,
};
use authentication_service_client::{
    AuthServiceClient,
    amalgament_outside_actions::{OutsideActionAdmission, OutsideActionDenial},
};
use macro_user_id::user_id::MacroUserIdStr;
use uuid::Uuid;

/// What the agent is told, so it can tell the person. Plain and specific:
/// nothing was sent, why, and what an owner can do.
/// An action that reaches other people (an email, an invite with guests, a
/// post), refused because the workspace has never bought credits.
pub const PURCHASE_REQUIRED: &str = "Nothing was sent. I can send and post for you once this workspace has added credits. You can still do it yourself in the app, and an owner can add credits at https://account.amalgament.com/billing.";
/// An action on the person's own mailbox, calendar or drive, refused because
/// today's free ones before a purchase are used up.
pub const SELF_ONLY_LIMIT: &str = "Nothing was changed. This workspace has used today's free changes to your own email, calendar and files. More start once it has added credits, or tomorrow (UTC). You can still do it yourself in the app, and an owner can add credits at https://account.amalgament.com/billing.";
pub const ACKNOWLEDGEMENT_REQUIRED: &str = "Nothing was sent. This workspace has used today's free actions in outside apps, and each one after that costs credits. An owner needs to approve that once at https://account.amalgament.com/billing.";
pub const DAILY_CAP: &str = "Nothing was sent. This workspace reached its daily limit of actions in outside apps. The limit resets at midnight UTC.";
pub const RUN_CAP: &str = "Nothing was sent. This run reached its limit of actions in outside apps. Start a new run to continue.";
pub const NO_CREDIT: &str = "Nothing was sent. This workspace is out of credits for actions in outside apps. An owner can add credits at https://account.amalgament.com/billing.";
pub const LIMIT_REACHED: &str = "Nothing was sent. This workspace has reached its monthly spending limit. An owner can raise it at https://account.amalgament.com/billing.";
pub const NOT_MEMBER: &str = "Nothing was sent. Your session for this workspace ended, or you are no longer a member of it. Sign in again to keep going.";
pub const SUPPORT_NO_BUDGET: &str = "Nothing was sent. Support access for this workspace has no budget for actions in outside apps.";
pub const UNATTENDED_AWAITS_APPROVAL: &str = "Nothing was sent. This routine's actions in outside apps are paused until an owner approves the price at https://account.amalgament.com/billing.";
pub const NOT_CHARGED_YET: &str = "Nothing was sent. This action is past today's free allowance, and charging for it isn't switched on yet. It resets at midnight UTC.";
pub const NOT_LINKED: &str =
    "Nothing was sent. Actions in outside apps are not available for this account.";

/// What a session's own record says about one of its calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionOrigin {
    /// No person is at the keyboard: a routine, an agent dispatched by an
    /// agent, or a turn a system event prompted.
    pub unattended: bool,
    /// The turn's action id, for the per-run limit.
    pub run: Option<Uuid>,
}

/// Unattended unless the session is a person's and a person prompted the
/// turn. A new kind of session is unattended until it is listed here.
pub fn origin_of(source: SessionSource, prompter: Option<&TurnPrompter>) -> SessionOrigin {
    let person_prompted = prompter.is_none_or(|prompter| prompter.kind == PrompterKind::User);
    SessionOrigin {
        unattended: !(source == SessionSource::User && person_prompted),
        run: prompter.map(|prompter| prompter.action_id.as_uuid()),
    }
}

/// Reads a session's origin from the server's own record.
#[async_trait::async_trait]
pub trait SessionOrigins: Send + Sync {
    async fn origin(&self, session: AgentSessionId) -> anyhow::Result<SessionOrigin>;
}

#[async_trait::async_trait]
impl<Repo: AgentSessionRepo> SessionOrigins for Repo {
    async fn origin(&self, session: AgentSessionId) -> anyhow::Result<SessionOrigin> {
        let record = self.get(session).await?;
        let prompter = self.turn_prompter(session).await?;
        Ok(origin_of(record.source, prompter.as_ref()))
    }
}

/// Tells the worker tools whether a session's current turn has a person
/// behind it, from the same record the meter reads: a routine's session or
/// a turn no person prompted is unattended.
pub struct SessionTurns(pub Arc<dyn SessionOrigins>);

#[async_trait::async_trait]
impl workspace_workers::inbound::toolset::WorkerTurns for SessionTurns {
    async fn unattended(&self, session: &str) -> Result<bool, String> {
        let session = Uuid::parse_str(session).map_err(|error| error.to_string())?;
        self.0
            .origin(AgentSessionId::new_from_uuid(session))
            .await
            .map(|origin| origin.unattended)
            .map_err(|error| error.to_string())
    }
}

/// The same answer for the custom MCP server sharing tools: sharing a
/// server needs a person behind the turn.
#[async_trait::async_trait]
impl mcp_client::inbound::toolset::sharing::SessionTurns for SessionTurns {
    async fn unattended(&self, session: &str) -> Result<bool, String> {
        workspace_workers::inbound::toolset::WorkerTurns::unattended(self, session).await
    }
}

/// And for the egress proxy's shared custom servers, which run only while
/// a person is present. A record that cannot be read counts as unattended.
pub struct SessionAttendance(pub Arc<dyn SessionOrigins>);

#[async_trait::async_trait]
impl agent_egress::domain::ports::SessionAttendance for SessionAttendance {
    async fn unattended(&self, session: AgentSessionId) -> bool {
        self.0
            .origin(session)
            .await
            .map(|origin| origin.unattended)
            .inspect_err(|error| tracing::warn!(?error, "could not read a session's origin"))
            .unwrap_or(true)
    }
}

/// The meter over the authentication service.
pub struct AuthOutsideActions {
    client: Arc<AuthServiceClient>,
    sessions: Arc<dyn SessionOrigins>,
    /// Refuse a user with no platform link instead of running unmetered.
    require_link: bool,
}

impl AuthOutsideActions {
    pub fn new(
        client: Arc<AuthServiceClient>,
        sessions: Arc<dyn SessionOrigins>,
        require_link: bool,
    ) -> Self {
        Self {
            client,
            sessions,
            require_link,
        }
    }
}

/// The meter for the egress proxy, when `AMALGAMENT_OUTSIDE_ACTIONS` is on.
/// On without the authentication service key fails startup: metering that
/// cannot reach the service would refuse every call.
pub fn from_config(
    config: &crate::config::Config,
    sessions: Arc<dyn SessionOrigins>,
) -> anyhow::Result<Option<Arc<AuthOutsideActions>>> {
    if !config.amalgament_outside_actions {
        return Ok(None);
    }
    let Some(client) = config.auth_service_client()? else {
        anyhow::bail!("AMALGAMENT_OUTSIDE_ACTIONS is on without an authentication service key");
    };
    Ok(Some(Arc::new(AuthOutsideActions::new(
        client,
        sessions,
        config.amalgament_outside_require_link,
    ))))
}

/// Whether a call is to an app in Composio's most expensive tier (owner
/// decision 2026-11-10: 3 credits each, no free allowance). `tool` is
/// `<app slug>:<tool>` for a connected app (egress and chat both send that),
/// where an app nobody could name is `?` and so the highest tier; a bare name
/// is one of our own tools, which reach only mail and calendar.
pub fn is_premium(tool: &str) -> bool {
    tool.split_once(':').is_some_and(|(app, _)| {
        import::domain::models::calls::call_price_micros(app)
            >= import::domain::models::calls::PREMIUM_PRICE_MICROS
    })
}

/// The meter's answer for one admission.
pub fn decide(admission: &OutsideActionAdmission, require_link: bool) -> OutsideAdmit {
    if !admission.linked {
        return if require_link {
            OutsideAdmit::Refuse(NOT_LINKED.to_owned())
        } else {
            OutsideAdmit::Run { action: None }
        };
    }
    if admission.allowed {
        return OutsideAdmit::Run {
            action: admission.action_id,
        };
    }
    let text = match admission.reason {
        Some(OutsideActionDenial::PurchaseRequired) => PURCHASE_REQUIRED,
        Some(OutsideActionDenial::SelfOnlyLimitReached) => SELF_ONLY_LIMIT,
        Some(OutsideActionDenial::AcknowledgementRequired) => ACKNOWLEDGEMENT_REQUIRED,
        Some(OutsideActionDenial::DailyCapReached) => DAILY_CAP,
        Some(OutsideActionDenial::RunCapReached) => RUN_CAP,
        Some(OutsideActionDenial::UnattendedAwaitsApproval) => UNATTENDED_AWAITS_APPROVAL,
        Some(OutsideActionDenial::NoCredit) | None => NO_CREDIT,
        Some(OutsideActionDenial::LimitReached) => LIMIT_REACHED,
        Some(OutsideActionDenial::NotMember) => NOT_MEMBER,
        Some(OutsideActionDenial::NotChargedYet) => NOT_CHARGED_YET,
        Some(OutsideActionDenial::SupportNoBudget) => SUPPORT_NO_BUDGET,
    };
    OutsideAdmit::Refuse(text.to_owned())
}

#[async_trait::async_trait]
impl OutsideActions for AuthOutsideActions {
    async fn admit(
        &self,
        user: &MacroUserIdStr<'static>,
        tool: &str,
        origin: OutsideOrigin,
        reach: ai_toolset::outside::Reach,
    ) -> Result<OutsideAdmit, EgressError> {
        // A person's call is attended; background work with no session is
        // not. Inside a session, its record decides; a record that cannot be
        // read refuses the call.
        let origin = match origin {
            OutsideOrigin::Person => SessionOrigin {
                unattended: false,
                run: None,
            },
            OutsideOrigin::Unattended => SessionOrigin {
                unattended: true,
                run: None,
            },
            OutsideOrigin::UnattendedRun(run) => SessionOrigin {
                unattended: true,
                run: Some(run),
            },
            OutsideOrigin::Session(session) => self
                .sessions
                .origin(session)
                .await
                .map_err(|error| EgressError::Internal(rootcause::report!("{error}").into()))?,
        };
        let admission = self
            .client
            .amalgament_admit_outside_action(
                user.as_ref(),
                tool,
                origin.run,
                origin.unattended,
                is_premium(tool),
                reach.is_self_only(),
            )
            .await
            .map_err(|error| EgressError::Internal(rootcause::report!("{error}").into()))?;
        Ok(decide(&admission, self.require_link))
    }

    async fn finish(&self, user: &MacroUserIdStr<'static>, action: Uuid, succeeded: bool) {
        if let Err(error) = self
            .client
            .amalgament_finish_agent_action(user.as_ref(), action, succeeded)
            .await
        {
            // Unsettled is never charged: a lost success is undercharged,
            // never overcharged.
            tracing::warn!(error = ?error, %action, succeeded, "finishing an outside action did not reach the service");
        }
    }
}

/// The same meter for native tools that write to an outside app, run in
/// this process (`ai_toolset::outside`).
impl ai_toolset::outside::OutsideActionMeter for AuthOutsideActions {
    fn admit<'a>(
        &'a self,
        user: &'a MacroUserIdStr<'static>,
        tool: &'a str,
        origin: ai_toolset::outside::CallOrigin<'a>,
        reach: ai_toolset::outside::Reach,
    ) -> ai_toolset::outside::MeterFuture<'a, Result<ai_toolset::outside::OutsideGate, ()>> {
        Box::pin(async move {
            let origin = match origin {
                // The session is the server's own id, set where the session runs.
                ai_toolset::outside::CallOrigin::Session(session) => match Uuid::parse_str(session)
                {
                    Ok(session) => OutsideOrigin::Session(AgentSessionId::new_from_uuid(session)),
                    Err(error) => {
                        tracing::error!(error = ?error, "a request carried a session that is not a uuid");
                        return Err(());
                    }
                },
                ai_toolset::outside::CallOrigin::Person => OutsideOrigin::Person,
                ai_toolset::outside::CallOrigin::Unattended => OutsideOrigin::Unattended,
                ai_toolset::outside::CallOrigin::UnattendedRun(run) => match Uuid::parse_str(run) {
                    Ok(run) => OutsideOrigin::UnattendedRun(run),
                    Err(_) => return Err(()),
                },
            };
            let admitted = OutsideActions::admit(self, user, tool, origin, reach)
                .await
                .map_err(
                    |error| tracing::warn!(error = ?error, "outside action admission unavailable"),
                )?;
            Ok(match admitted {
                OutsideAdmit::Run { action } => ai_toolset::outside::OutsideGate::Run {
                    charge: action
                        .map(|action| ai_toolset::outside::OutsideCharge(action.to_string())),
                },
                OutsideAdmit::Refuse(text) => ai_toolset::outside::OutsideGate::Refuse(text),
            })
        })
    }

    fn finish<'a>(
        &'a self,
        user: &'a MacroUserIdStr<'static>,
        charge: ai_toolset::outside::OutsideCharge,
        succeeded: bool,
    ) -> ai_toolset::outside::MeterFuture<'a, ()> {
        Box::pin(async move {
            match Uuid::parse_str(&charge.0) {
                Ok(action) => OutsideActions::finish(self, user, action, succeeded).await,
                // Only this meter mints charges; one it cannot read is never
                // settled, so never charged.
                Err(error) => tracing::error!(error = ?error, "an outside charge is not a uuid"),
            }
        })
    }
}

/// The same meter for `worker.fetch` through a custom connection: each call
/// is an outside action of the run's person, counted against the run's
/// limit, attended or not as the run's trigger says. The call goes direct
/// to the API (no Composio or Pipedream cost), so it is never the premium
/// tier, and never self-only: a custom connection's request is not one we
/// can classify.
#[async_trait::async_trait]
impl workspace_workers::domain::run::ports::WorkerOutsideMeter for AuthOutsideActions {
    async fn admit(
        &self,
        call: &workspace_workers::domain::run::models::OutsideCall,
    ) -> Result<workspace_workers::domain::run::models::OutsideGate, rootcause::Report> {
        use workspace_workers::domain::run::models::OutsideGate;
        let admission = self
            .client
            .amalgament_admit_outside_action(
                call.user.as_ref(),
                &call.tool,
                Some(call.run_id),
                call.unattended,
                false,
                // A custom connection's call is never known to be self-only.
                false,
            )
            .await
            .map_err(|error| rootcause::report!("{error}").into_dynamic())?;
        Ok(match decide(&admission, self.require_link) {
            OutsideAdmit::Run { action } => OutsideGate::Run { charge: action },
            OutsideAdmit::Refuse(text) => OutsideGate::Refuse(text),
        })
    }

    async fn finish(&self, user: &MacroUserIdStr<'static>, charge: Uuid, succeeded: bool) {
        OutsideActions::finish(self, user, charge, succeeded).await;
    }
}
