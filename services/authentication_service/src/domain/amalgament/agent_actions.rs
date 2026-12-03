//! Agent actions over MCP charged to a linked platform organization's
//! credits (owner decision 2026-11-06). Reads are never admitted here. Before a write, the harness asks
//! [`TeamBridge::admit_agent_action`]: the organization's free daily
//! allowance covers write and bulk units first, and anything past it needs
//! the platform's credit check. Charged units are recorded and batched with
//! AI usage by the charge worker.

#[cfg(test)]
mod test;

use chrono::{NaiveDate, Utc};
use macro_auth::amalgament::PlatformOrgId;
use macro_user_id::user_id::MacroUserIdStr;
use uuid::Uuid;

use macro_auth::amalgament::PlatformRole;

use super::{
    BridgeError, PlatformMemberVerifier, TeamBridge, TeamMemberLinks,
    credits::{
        ActionUnits, CreditDecision, OutsideDecision, OutsideDenial, PlatformCreditDenial,
        PlatformCredits,
    },
};

/// What one action asks for, before the allowance.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ActionRequest {
    pub writes: i64,
    pub bulk_units: i64,
    pub import_units: i64,
}

/// The answer to an admission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentActionAdmission {
    /// The user is outside the bridge; nothing is metered.
    NotLinked,
    /// Go ahead. `action` is the recorded charge, to finish when the tool
    /// ends; `None` when the allowance covered it all.
    Allowed { action: Option<Uuid> },
    /// Refused; reads still work.
    Denied(PlatformCreditDenial),
}

/// Staff support writes one workspace may make a day before they are
/// refused: a backstop against a loop, not a charge.
pub const STAFF_WRITES_PER_DAY: i64 = 20_000;

/// The most units of each kind one action may ask for.
pub const MAX_UNITS_PER_ACTION: i64 = 1_000_000;

/// Where the allowance and charged actions are kept.
#[expect(
    async_fn_in_trait,
    reason = "internal port; implementations are owned by this service"
)]
pub trait AgentActionLedger: Send + Sync {
    /// Take up to `units` from `day`'s free allowance; returns how many were
    /// granted (0 when it is used up). Atomic per organization and day.
    async fn take_free(
        &self,
        org: PlatformOrgId,
        day: NaiveDate,
        units: i64,
        allowance: i64,
    ) -> Result<i64, BridgeError>;
    /// Count `units` staff writes for `day` when the day's total stays
    /// within `cap`; false (and nothing counted) past it. Atomic per
    /// organization and day. Never touches the free allowance.
    async fn take_staff(
        &self,
        org: PlatformOrgId,
        day: NaiveDate,
        units: i64,
        cap: i64,
    ) -> Result<bool, BridgeError>;

    /// Give back units taken by an admission that was then refused.
    async fn return_free(
        &self,
        org: PlatformOrgId,
        day: NaiveDate,
        units: i64,
    ) -> Result<(), BridgeError>;
    /// Record charged units. `settled` is false for an action whose tool has
    /// not finished: only settled actions are batched and charged.
    async fn record(
        &self,
        org: PlatformOrgId,
        user: &MacroUserIdStr<'static>,
        tool: &str,
        units: ActionUnits,
        settled: bool,
    ) -> Result<Uuid, BridgeError>;
    /// The tool finished: settle the action if it succeeded, delete it if
    /// not. Only the user who started it, and only before it is batched;
    /// false when no such action exists.
    async fn finish(
        &self,
        action: Uuid,
        user: &MacroUserIdStr<'static>,
        succeeded: bool,
    ) -> Result<bool, BridgeError>;
    /// Count one outside action against `day`'s cap and take a free one if
    /// any is left. Atomic per organization and day. Fails closed unless
    /// implemented.
    async fn take_outside(
        &self,
        _org: PlatformOrgId,
        _day: NaiveDate,
        _run: Option<Uuid>,
        _limits: OutsideLimits,
    ) -> Result<OutsideTake, BridgeError> {
        Err(BridgeError::Unavailable)
    }
    /// Give back a free outside action taken by an admission the platform
    /// then refused. The call still counts toward the daily cap.
    async fn return_outside_free(
        &self,
        _org: PlatformOrgId,
        _day: NaiveDate,
    ) -> Result<(), BridgeError> {
        Err(BridgeError::Unavailable)
    }
}

/// What the ledger granted one outside action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutsideTake {
    /// Inside the free daily allowance. `used` is the day's free count with
    /// this one, net of any given back.
    Free { used: i64 },
    /// Past the allowance: charged.
    Charged,
    /// The organization's daily cap is reached; nothing was taken.
    CapReached,
    /// The run's cap is reached; nothing was taken.
    RunCapReached,
}

/// The answer to an outside-action admission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutsideAdmission {
    /// The user is outside the bridge; nothing is metered.
    NotLinked,
    /// Go ahead. `action` is the charge to finish when the call ends; `None`
    /// when it was free.
    Allowed {
        action: Option<Uuid>,
        acknowledged: bool,
    },
    /// Refused.
    Denied {
        reason: OutsideDenial,
        acknowledged: bool,
    },
}

/// Settings for outside actions (owner decision 2026-11-10): 50 free a day per
/// organization at launch, at most 2,000 a day, free or charged, and at most
/// 100 in one run. Before any purchase, only self-only ones run, 10 a day
/// (owner decision 2026-11-21).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutsideLimits {
    pub free_per_day: i64,
    /// Self-only outside actions allowed a day before the organization has
    /// ever bought credits. They take free slots, so they are counted by the
    /// day's free count: before a purchase nothing else is ever admitted
    /// into it.
    pub self_free_before_purchase: i64,
    pub daily_cap: i64,
    pub per_run_cap: i64,
    /// Listed staff's own daily cost cap, in micro-dollars.
    pub staff_cap_micros: i64,
}

/// One outside call, as the harness describes it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OutsideCall {
    /// The run it belongs to, for the per-run cap.
    pub run: Option<Uuid>,
    /// Unattended work: refused until an owner approves the price.
    pub require_acknowledgement: bool,
    /// An app in the most expensive tier: never free.
    pub premium: bool,
    /// Touches only the person's own data and contacts nobody
    /// (`ai_toolset::outside::reach`).
    pub self_only: bool,
}

/// Split a request into the part the allowance covers and the charged rest.
/// The allowance applies to writes first, then bulk units. Imports are free
/// and never admitted with units.
pub fn charged_after_allowance(request: ActionRequest, granted: i64) -> ActionUnits {
    let free_writes = granted.min(request.writes);
    let free_bulk = (granted - free_writes).min(request.bulk_units);
    ActionUnits {
        writes: request.writes - free_writes,
        bulk_units: request.bulk_units - free_bulk,
        import_units: request.import_units,
        outside_calls: 0,
        outside_premium_calls: 0,
    }
}

impl<V: PlatformCredits + PlatformMemberVerifier, R: TeamMemberLinks> TeamBridge<V, R> {
    /// Admit one agent action for `macro_user`. Fails closed: when the
    /// platform cannot be reached the error is returned and the harness
    /// refuses the write. The charged part is recorded before the credit
    /// check, so concurrent admissions see each other as pending.
    pub async fn admit_agent_action<L: AgentActionLedger>(
        &self,
        ledger: &L,
        macro_user: &MacroUserIdStr<'static>,
        tool: &str,
        request: ActionRequest,
        free_per_day: i64,
    ) -> Result<AgentActionAdmission, BridgeError> {
        // Imports are free however they happen (owner decision 2026-11-10),
        // so an admission that asks to charge one is refused.
        if request.import_units != 0
            || [request.writes, request.bulk_units]
                .iter()
                .any(|n| !(0..=MAX_UNITS_PER_ACTION).contains(n))
        {
            return Err(BridgeError::Unauthorized);
        }
        let (platform_user, platform_org) = match self.links.platform_identity_of(macro_user).await
        {
            Ok(Some(identity)) => identity,
            Ok(None) => return Ok(AgentActionAdmission::NotLinked),
            Err(BridgeError::NotFound) => {
                return Ok(AgentActionAdmission::Denied(
                    PlatformCreditDenial::NotMember,
                ));
            }
            Err(error) => return Err(error),
        };
        // A staff support seat's writes are never charged and never take the
        // organization's free writes (owner decision 2026-11-13), and are
        // counted only against a daily backstop. The platform is still asked,
        // on every write, whether support access stands: a client owner who
        // ends it stops the seat's next write, not the next sign-in.
        if self.links.is_support_seat(macro_user).await? {
            if self
                .verifier
                .current_role(platform_user, platform_org)
                .await?
                != Some(PlatformRole::Support)
            {
                return Ok(AgentActionAdmission::Denied(
                    PlatformCreditDenial::NotMember,
                ));
            }
            let day = Utc::now().date_naive();
            let units = request.writes + request.bulk_units;
            if units > 0
                && !ledger
                    .take_staff(platform_org, day, units, STAFF_WRITES_PER_DAY)
                    .await?
            {
                return Ok(AgentActionAdmission::Denied(
                    PlatformCreditDenial::StaffLimitReached,
                ));
            }
            return Ok(AgentActionAdmission::Allowed { action: None });
        }
        // Listed unlimited staff working as themselves (owner decision
        // 2026-11-13): asked of the platform on every write, never charged,
        // never from the organization's free writes; counted only against
        // the staff backstop.
        if self.verifier.is_staff(platform_user, platform_org).await? {
            let day = Utc::now().date_naive();
            let units = request.writes + request.bulk_units;
            if units > 0
                && !ledger
                    .take_staff(platform_org, day, units, STAFF_WRITES_PER_DAY)
                    .await?
            {
                return Ok(AgentActionAdmission::Denied(
                    PlatformCreditDenial::StaffLimitReached,
                ));
            }
            return Ok(AgentActionAdmission::Allowed { action: None });
        }
        // One day for the whole admission, so a refusal at midnight returns
        // its units to the day it took them from.
        let day = Utc::now().date_naive();
        let eligible = request.writes + request.bulk_units;
        let granted = if eligible > 0 {
            ledger
                .take_free(platform_org, day, eligible, free_per_day)
                .await?
        } else {
            0
        };
        let charged = charged_after_allowance(request, granted);
        if charged.is_empty() {
            return Ok(AgentActionAdmission::Allowed { action: None });
        }
        let action = match ledger
            .record(platform_org, macro_user, tool, charged, false)
            .await
        {
            Ok(action) => action,
            Err(error) => {
                ledger.return_free(platform_org, day, granted).await?;
                return Err(error);
            }
        };
        // The pending usage now includes this action and every other open
        // one. Under contention near the balance this can refuse an action
        // that would have fit; it never lets the balance be overrun.
        let decision = async {
            let pending = self.links.pending_usage(platform_org).await?;
            self.verifier
                .check_credit(
                    platform_user,
                    platform_org,
                    pending,
                    super::credits::CheckPurpose::AgentAction,
                )
                .await
        }
        .await;
        match decision {
            Ok(CreditDecision::Allowed) => Ok(AgentActionAdmission::Allowed {
                action: Some(action),
            }),
            // Support or listed staff the earlier checks missed: never
            // charged, so the open row is dropped and the free units return.
            Ok(CreditDecision::Unbilled) => {
                ledger.return_free(platform_org, day, granted).await?;
                ledger.finish(action, macro_user, false).await?;
                Ok(AgentActionAdmission::Allowed { action: None })
            }
            Ok(CreditDecision::Denied(reason)) => {
                // Free units first: an open row left behind is never charged.
                ledger.return_free(platform_org, day, granted).await?;
                ledger.finish(action, macro_user, false).await?;
                Ok(AgentActionAdmission::Denied(reason))
            }
            Err(error) => {
                ledger.return_free(platform_org, day, granted).await?;
                ledger.finish(action, macro_user, false).await?;
                Err(error)
            }
        }
    }

    /// Admit one outside action for `macro_user`: a call a job or an agent
    /// makes to an app outside the workspace through our Composio or
    /// Pipedream account. Every call counts toward the organization's daily
    /// cap; inside the free allowance it needs only a past purchase, past it
    /// the platform also needs an owner's acknowledgement and room. Fails
    /// closed: an unreachable platform is an error and the caller refuses.
    pub async fn admit_outside_action<L: AgentActionLedger>(
        &self,
        ledger: &L,
        macro_user: &MacroUserIdStr<'static>,
        tool: &str,
        run: Option<Uuid>,
        require_acknowledgement: bool,
        premium: bool,
        limits: OutsideLimits,
    ) -> Result<OutsideAdmission, BridgeError> {
        self.admit_outside_action_reaching(
            ledger,
            macro_user,
            tool,
            OutsideCall {
                run,
                require_acknowledgement,
                premium,
                self_only: false,
            },
            limits,
        )
        .await
    }

    /// [`Self::admit_outside_action`] for a call that may be self-only
    /// (owner decision 2026-11-21). Before the organization has ever bought
    /// credits the platform refuses every outside action; a self-only call
    /// runs anyway while the day's free count, with it, is within
    /// [`OutsideLimits::self_free_before_purchase`]. Every other rule (the
    /// daily and per-run caps, support seats, staff, unattended approval)
    /// applies to it unchanged, and after a purchase it is like any other.
    pub async fn admit_outside_action_reaching<L: AgentActionLedger>(
        &self,
        ledger: &L,
        macro_user: &MacroUserIdStr<'static>,
        tool: &str,
        call: OutsideCall,
        limits: OutsideLimits,
    ) -> Result<OutsideAdmission, BridgeError> {
        let OutsideCall {
            run,
            require_acknowledgement,
            premium,
            self_only,
        } = call;
        let (platform_user, platform_org) = match self.links.platform_identity_of(macro_user).await
        {
            Ok(Some(identity)) => identity,
            Ok(None) => return Ok(OutsideAdmission::NotLinked),
            Err(BridgeError::NotFound) => {
                return Ok(OutsideAdmission::Denied {
                    reason: OutsideDenial::Credit(PlatformCreditDenial::NotMember),
                    acknowledged: false,
                });
            }
            Err(error) => return Err(error),
        };
        // A support seat's outside calls are unbilled and never count toward
        // the organization's daily cap or free calls.
        if self.links.is_support_seat(macro_user).await? {
            let pending = self.links.pending_usage(platform_org).await?;
            let decision = self
                .verifier
                .check_outside_action(platform_user, platform_org, pending, false, premium)
                .await?;
            return Ok(match decision.denial {
                None => OutsideAdmission::Allowed {
                    action: None,
                    acknowledged: decision.acknowledged,
                },
                Some(reason) => OutsideAdmission::Denied {
                    reason,
                    acknowledged: decision.acknowledged,
                },
            });
        }
        // Listed unlimited staff: unbilled, never against the organization's
        // free calls or cap, counted at our cost toward the staff daily cap.
        if self.verifier.is_staff(platform_user, platform_org).await? {
            // The cap check and the count are one step, so concurrent calls
            // just under the cap cannot all run.
            let cost = super::credits::STAFF_OUTSIDE_CALL_MICROS;
            if !self
                .staff_take_outside(platform_user, cost, limits.staff_cap_micros)
                .await?
            {
                return Ok(OutsideAdmission::Denied {
                    reason: OutsideDenial::Credit(PlatformCreditDenial::StaffLimitReached),
                    acknowledged: true,
                });
            }
            return Ok(OutsideAdmission::Allowed {
                action: None,
                acknowledged: true,
            });
        }
        let day = Utc::now().date_naive();
        // A premium call (an app in the most expensive tier) is never free
        // (owner decision 2026-11-10), so it takes no free slot.
        let limits = if premium {
            OutsideLimits {
                free_per_day: 0,
                ..limits
            }
        } else {
            limits
        };
        let take = ledger.take_outside(platform_org, day, run, limits).await?;
        let charged = match take {
            OutsideTake::CapReached => {
                return Ok(OutsideAdmission::Denied {
                    reason: OutsideDenial::DailyCapReached,
                    acknowledged: false,
                });
            }
            OutsideTake::RunCapReached => {
                return Ok(OutsideAdmission::Denied {
                    reason: OutsideDenial::RunCapReached,
                    acknowledged: false,
                });
            }
            OutsideTake::Free { .. } => false,
            OutsideTake::Charged => true,
        };
        // A charged call is recorded open before the check, so concurrent
        // admissions see each other as pending.
        let action = if charged {
            let units = if premium {
                ActionUnits {
                    outside_premium_calls: 1,
                    ..Default::default()
                }
            } else {
                ActionUnits {
                    outside_calls: 1,
                    ..Default::default()
                }
            };
            Some(
                ledger
                    .record(platform_org, macro_user, tool, units, false)
                    .await?,
            )
        } else {
            None
        };
        let decision = async {
            let pending = self.links.pending_usage(platform_org).await?;
            self.verifier
                .check_outside_action(platform_user, platform_org, pending, charged, premium)
                .await
        }
        .await
        .map(|decision| before_purchase(decision, self_only, take, premium, limits));
        let undo = async {
            if let Some(action) = action {
                ledger.finish(action, macro_user, false).await?;
            } else {
                ledger.return_outside_free(platform_org, day).await?;
            }
            Ok::<(), BridgeError>(())
        };
        match decision {
            // Unattended work (a routine, a trigger) makes no outside call,
            // free or charged, until an owner has approved the price
            // (decision 6, applied to all routines until the approval).
            Ok(decision)
                if require_acknowledgement
                    && !decision.acknowledged
                    && decision.denial.is_none() =>
            {
                undo.await?;
                Ok(OutsideAdmission::Denied {
                    reason: OutsideDenial::UnattendedAwaitsApproval,
                    acknowledged: false,
                })
            }
            Ok(decision) => match decision.denial {
                None => Ok(OutsideAdmission::Allowed {
                    action,
                    acknowledged: decision.acknowledged,
                }),
                Some(reason) => {
                    undo.await?;
                    Ok(OutsideAdmission::Denied {
                        reason,
                        acknowledged: decision.acknowledged,
                    })
                }
            },
            Err(error) => {
                undo.await?;
                Err(error)
            }
        }
    }

    /// The harness reports how an admitted action's tool ended.
    pub async fn finish_agent_action<L: AgentActionLedger>(
        &self,
        ledger: &L,
        macro_user: &MacroUserIdStr<'static>,
        action: Uuid,
        succeeded: bool,
    ) -> Result<bool, BridgeError> {
        ledger.finish(action, macro_user, succeeded).await
    }
}

/// A self-only call the platform refused only for want of a purchase runs
/// while the day's free count, with it, is within the allowance before a
/// purchase. The platform asks nothing else of a free call (membership,
/// staff and support are answered before the purchase), so nothing else is
/// skipped. A premium call is never free, so it stays refused.
fn before_purchase(
    decision: OutsideDecision,
    self_only: bool,
    take: OutsideTake,
    premium: bool,
    limits: OutsideLimits,
) -> OutsideDecision {
    if !self_only || decision.denial != Some(OutsideDenial::PurchaseRequired) || premium {
        return decision;
    }
    let denial = match take {
        OutsideTake::Free { used } if used <= limits.self_free_before_purchase => None,
        _ => Some(OutsideDenial::SelfOnlyLimitReached),
    };
    OutsideDecision {
        acknowledged: decision.acknowledged,
        denial,
    }
}

impl From<AgentActionAdmission>
    for authentication_service_client::amalgament_agent_actions::AgentActionAdmission
{
    fn from(admission: AgentActionAdmission) -> Self {
        use authentication_service_client::amalgament_agent_actions::AgentActionAdmission as Wire;
        match admission {
            AgentActionAdmission::NotLinked => Wire::NotLinked,
            AgentActionAdmission::Allowed { action } => Wire::Allowed { action },
            AgentActionAdmission::Denied(reason) => Wire::Denied(reason),
        }
    }
}
