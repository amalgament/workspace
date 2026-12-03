use std::sync::Mutex;

use chrono::NaiveDate;
use macro_auth::amalgament::{PlatformOrgId, PlatformUserId};
use macro_user_id::user_id::MacroUserIdStr;
use uuid::Uuid;

use super::*;
use crate::domain::amalgament::{
    CurrentPlatformMember, LinkedTeamMember, PlatformMemberVerifier,
    credits::{ChargeBatch, OutsideDecision, PendingUsage},
};

fn org() -> PlatformOrgId {
    PlatformOrgId::new(Uuid::from_u128(0xaaaa)).unwrap()
}

fn user() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from("macro|agent@example.com".to_owned()).unwrap()
}

struct Links {
    linked: bool,
    support_seat: bool,
    /// Listed staff's cost today and outside cost added, in micro-dollars.
    staff_spent: std::sync::Mutex<i64>,
}

impl TeamMemberLinks for Links {
    async fn staff_cost_today(
        &self,
        _platform_user: PlatformUserId,
        _day: chrono::NaiveDate,
    ) -> Result<i64, BridgeError> {
        Ok(*self.staff_spent.lock().unwrap())
    }

    async fn take_staff_outside_cost(
        &self,
        _platform_user: PlatformUserId,
        _day: chrono::NaiveDate,
        micros: i64,
        cap_micros: i64,
    ) -> Result<bool, BridgeError> {
        let mut spent = self.staff_spent.lock().unwrap();
        if spent.saturating_add(micros) > cap_micros {
            return Ok(false);
        }
        *spent += micros;
        Ok(true)
    }

    async fn mark_staff_alerted(
        &self,
        _platform_user: PlatformUserId,
        _day: chrono::NaiveDate,
    ) -> Result<bool, BridgeError> {
        Ok(false)
    }

    async fn is_support_seat(
        &self,
        _macro_user: &MacroUserIdStr<'static>,
    ) -> Result<bool, BridgeError> {
        Ok(self.support_seat)
    }

    async fn platform_user_of(
        &self,
        _macro_user: &MacroUserIdStr<'static>,
    ) -> Result<Option<PlatformUserId>, BridgeError> {
        Ok(self
            .linked
            .then(|| PlatformUserId::new(Uuid::from_u128(0xbbbb)).unwrap()))
    }

    async fn linked_member(
        &self,
        _platform_user: PlatformUserId,
        _platform_org: PlatformOrgId,
    ) -> Result<Option<LinkedTeamMember>, BridgeError> {
        Ok(None)
    }
    async fn platform_identity_of(
        &self,
        _macro_user: &MacroUserIdStr<'static>,
    ) -> Result<Option<(PlatformUserId, PlatformOrgId)>, BridgeError> {
        Ok(self
            .linked
            .then(|| (PlatformUserId::new(Uuid::from_u128(0xbbbb)).unwrap(), org())))
    }
    async fn pending_usage(
        &self,
        _platform_org: PlatformOrgId,
    ) -> Result<PendingUsage, BridgeError> {
        Ok(PendingUsage::default())
    }
}

/// Answers every check with `decision`, and keeps the pending usage it saw.
struct Credits {
    decision: Result<CreditDecision, BridgeError>,
    seen: Mutex<Vec<PendingUsage>>,
    /// The answer to every outside-action check, and the `charged` flags seen.
    outside: Result<OutsideDecision, BridgeError>,
    outside_seen: Mutex<Vec<bool>>,
    /// The platform's answer for a person's current role.
    role: Option<macro_auth::amalgament::PlatformRole>,
    /// Whether the platform lists the person as unlimited staff.
    staff: bool,
}

impl PlatformCredits for Credits {
    async fn check_credit(
        &self,
        _platform_user: PlatformUserId,
        _platform_org: PlatformOrgId,
        pending: PendingUsage,
        purpose: crate::domain::amalgament::credits::CheckPurpose,
    ) -> Result<CreditDecision, BridgeError> {
        // A prepaid platform refuses AI checks but still admits agent actions.
        assert_eq!(
            purpose,
            crate::domain::amalgament::credits::CheckPurpose::AgentAction
        );
        self.seen.lock().unwrap().push(pending);
        self.decision
    }
    async fn charge_batch(
        &self,
        _batch: &ChargeBatch,
    ) -> Result<i64, crate::domain::amalgament::credits::ChargeFailure> {
        Ok(0)
    }
    async fn check_outside_action(
        &self,
        _platform_user: PlatformUserId,
        _platform_org: PlatformOrgId,
        _pending: PendingUsage,
        charged: bool,
        _premium: bool,
    ) -> Result<OutsideDecision, BridgeError> {
        self.outside_seen.lock().unwrap().push(charged);
        self.outside
    }
    async fn is_staff(
        &self,
        _platform_user: PlatformUserId,
        _platform_org: PlatformOrgId,
    ) -> Result<bool, BridgeError> {
        Ok(self.staff)
    }
}

impl PlatformMemberVerifier for Credits {
    async fn verify_current(
        &self,
        _assertion: &str,
        _requested_org: Uuid,
    ) -> Result<Option<CurrentPlatformMember>, BridgeError> {
        Ok(None)
    }
    async fn current_role(
        &self,
        _platform_user: PlatformUserId,
        _platform_org: PlatformOrgId,
    ) -> Result<Option<macro_auth::amalgament::PlatformRole>, BridgeError> {
        Ok(self.role)
    }
}

#[derive(Default)]
struct Ledger {
    free_used: Mutex<i64>,
    /// Staff support writes counted today.
    staff_writes: Mutex<i64>,
    /// Outside actions counted today, and free ones used.
    outside_calls: Mutex<i64>,
    outside_free: Mutex<i64>,
    run_calls: Mutex<i64>,
    /// Open or settled actions: (units, settled).
    recorded: Mutex<Vec<(ActionUnits, bool)>>,
}

impl Ledger {
    fn units(&self) -> Vec<ActionUnits> {
        self.recorded
            .lock()
            .unwrap()
            .iter()
            .map(|(units, _)| *units)
            .collect()
    }
}

impl AgentActionLedger for Ledger {
    async fn take_free(
        &self,
        _org: PlatformOrgId,
        _day: NaiveDate,
        units: i64,
        allowance: i64,
    ) -> Result<i64, BridgeError> {
        let mut used = self.free_used.lock().unwrap();
        let granted = units.min(allowance - *used).max(0);
        *used += granted;
        Ok(granted)
    }
    async fn take_staff(
        &self,
        _org: PlatformOrgId,
        _day: NaiveDate,
        units: i64,
        cap: i64,
    ) -> Result<bool, BridgeError> {
        let mut staff = self.staff_writes.lock().unwrap();
        if *staff + units > cap {
            return Ok(false);
        }
        *staff += units;
        Ok(true)
    }
    async fn return_free(
        &self,
        _org: PlatformOrgId,
        _day: NaiveDate,
        units: i64,
    ) -> Result<(), BridgeError> {
        *self.free_used.lock().unwrap() -= units;
        Ok(())
    }
    async fn record(
        &self,
        _org: PlatformOrgId,
        _user: &MacroUserIdStr<'static>,
        _tool: &str,
        units: ActionUnits,
        settled: bool,
    ) -> Result<Uuid, BridgeError> {
        let mut recorded = self.recorded.lock().unwrap();
        recorded.push((units, settled));
        Ok(Uuid::from_u128(recorded.len() as u128))
    }
    async fn finish(
        &self,
        action: Uuid,
        _user: &MacroUserIdStr<'static>,
        succeeded: bool,
    ) -> Result<bool, BridgeError> {
        let mut recorded = self.recorded.lock().unwrap();
        let index = action.as_u128() as usize - 1;
        if succeeded {
            recorded[index].1 = true;
        } else {
            recorded[index].0 = ActionUnits::default();
        }
        Ok(true)
    }
    async fn take_outside(
        &self,
        _org: PlatformOrgId,
        _day: NaiveDate,
        run: Option<Uuid>,
        limits: OutsideLimits,
    ) -> Result<OutsideTake, BridgeError> {
        let mut calls = self.outside_calls.lock().unwrap();
        if *calls >= limits.daily_cap {
            return Ok(OutsideTake::CapReached);
        }
        if run.is_some() {
            let mut run_calls = self.run_calls.lock().unwrap();
            if *run_calls >= limits.per_run_cap {
                return Ok(OutsideTake::RunCapReached);
            }
            *run_calls += 1;
        }
        let allowance = limits.free_per_day;
        *calls += 1;
        let mut free = self.outside_free.lock().unwrap();
        if *free < allowance {
            *free += 1;
            Ok(OutsideTake::Free { used: *free })
        } else {
            Ok(OutsideTake::Charged)
        }
    }
    async fn return_outside_free(
        &self,
        _org: PlatformOrgId,
        _day: NaiveDate,
    ) -> Result<(), BridgeError> {
        *self.outside_free.lock().unwrap() -= 1;
        Ok(())
    }
}

fn bridge(
    decision: Result<CreditDecision, BridgeError>,
    linked: bool,
) -> TeamBridge<Credits, Links> {
    TeamBridge::new(
        Credits {
            decision,
            seen: Mutex::new(Vec::new()),
            outside: Ok(OutsideDecision {
                acknowledged: true,
                denial: None,
            }),
            outside_seen: Mutex::new(Vec::new()),
            role: Some(macro_auth::amalgament::PlatformRole::Support),
            staff: false,
        },
        Links {
            linked,
            support_seat: false,
            staff_spent: std::sync::Mutex::new(0),
        },
    )
}

fn outside_bridge(outside: Result<OutsideDecision, BridgeError>) -> TeamBridge<Credits, Links> {
    let mut bridge = bridge(Ok(CreditDecision::Allowed), true);
    bridge.verifier.outside = outside;
    bridge
}

/// A staff support seat: agent and outside actions are answered by the
/// platform and never take from, or record against, the organization.
#[tokio::test]
async fn a_support_seat_takes_nothing_from_the_organization() {
    let mut bridge = bridge(Ok(CreditDecision::Allowed), true);
    bridge.links.support_seat = true;
    let ledger = Ledger::default();
    let admitted = bridge
        .admit_agent_action(
            &ledger,
            &user(),
            "write",
            ActionRequest {
                writes: 5,
                bulk_units: 0,
                import_units: 0,
            },
            0,
        )
        .await
        .unwrap();
    assert!(matches!(
        admitted,
        AgentActionAdmission::Allowed { action: None }
    ));
    // Counted as staff, and the platform was never asked about the write.
    assert_eq!(*ledger.staff_writes.lock().unwrap(), 5);
    assert!(bridge.verifier.seen.lock().unwrap().is_empty());
    let outside = bridge
        .admit_outside_action(&ledger, &user(), "gmail", None, false, true, LIMITS)
        .await
        .unwrap();
    assert!(matches!(
        outside,
        OutsideAdmission::Allowed { action: None, .. }
    ));
    // Nothing recorded, no free units or calls taken from the organization.
    assert!(ledger.recorded.lock().unwrap().is_empty());
    assert_eq!(*ledger.free_used.lock().unwrap(), 0);
    assert_eq!(*ledger.outside_calls.lock().unwrap(), 0);
    assert_eq!(*ledger.outside_free.lock().unwrap(), 0);
    // The platform was still asked, uncharged.
    assert_eq!(
        bridge.verifier.outside_seen.lock().unwrap().clone(),
        vec![false]
    );
}

fn writes(writes: i64) -> ActionRequest {
    ActionRequest {
        writes,
        bulk_units: 0,
        import_units: 0,
    }
}

/// A staff write leaves the client's free writes alone, a member's write
/// still takes from them, and staff writes stop at the daily backstop.
#[tokio::test]
async fn staff_writes_are_exempt_up_to_a_daily_backstop() {
    let ledger = Ledger::default();
    let member = bridge(Ok(CreditDecision::Allowed), true);
    let mut staff = bridge(
        Ok(CreditDecision::Denied(PlatformCreditDenial::NotChargedYet)),
        true,
    );
    staff.links.support_seat = true;

    // The platform refusing charged actions does not touch staff writes.
    assert!(matches!(
        staff
            .admit_agent_action(&ledger, &user(), "write", writes(3), 100)
            .await
            .unwrap(),
        AgentActionAdmission::Allowed { action: None }
    ));
    assert_eq!(*ledger.free_used.lock().unwrap(), 0);
    assert!(matches!(
        member
            .admit_agent_action(&ledger, &user(), "write", writes(2), 100)
            .await
            .unwrap(),
        AgentActionAdmission::Allowed { action: None }
    ));
    assert_eq!(*ledger.free_used.lock().unwrap(), 2);

    *ledger.staff_writes.lock().unwrap() = STAFF_WRITES_PER_DAY - 1;
    assert!(matches!(
        staff
            .admit_agent_action(&ledger, &user(), "write", writes(2), 100)
            .await
            .unwrap(),
        AgentActionAdmission::Denied(PlatformCreditDenial::StaffLimitReached)
    ));
    assert_eq!(
        *ledger.staff_writes.lock().unwrap(),
        STAFF_WRITES_PER_DAY - 1
    );
    assert_eq!(*ledger.free_used.lock().unwrap(), 2);
}

const LIMITS: OutsideLimits = OutsideLimits {
    free_per_day: 2,
    self_free_before_purchase: 1,
    daily_cap: 3,
    per_run_cap: 10,
    staff_cap_micros: 100_000_000,
};

#[tokio::test]
async fn outside_actions_are_free_up_to_the_allowance_then_charged_then_capped() {
    let bridge = outside_bridge(Ok(OutsideDecision {
        acknowledged: true,
        denial: None,
    }));
    let ledger = Ledger::default();
    for _ in 0..2 {
        assert_eq!(
            bridge
                .admit_outside_action(
                    &ledger,
                    &user(),
                    "GMAIL_SEND_EMAIL",
                    None,
                    false,
                    false,
                    LIMITS
                )
                .await
                .unwrap(),
            OutsideAdmission::Allowed {
                action: None,
                acknowledged: true
            }
        );
    }
    // The third is charged: recorded open before the check, as one outside call.
    assert_eq!(
        bridge
            .admit_outside_action(
                &ledger,
                &user(),
                "GMAIL_SEND_EMAIL",
                None,
                false,
                false,
                LIMITS
            )
            .await
            .unwrap(),
        OutsideAdmission::Allowed {
            action: Some(Uuid::from_u128(1)),
            acknowledged: true
        }
    );
    assert_eq!(
        ledger.recorded.lock().unwrap().as_slice(),
        [(
            ActionUnits {
                outside_calls: 1,
                ..Default::default()
            },
            false
        )]
    );
    // Even free calls ask the platform (a past purchase is required).
    assert_eq!(
        bridge.verifier.outside_seen.lock().unwrap().as_slice(),
        [false, false, true]
    );
    // The fourth reaches the daily cap and never asks the platform.
    assert_eq!(
        bridge
            .admit_outside_action(
                &ledger,
                &user(),
                "GMAIL_SEND_EMAIL",
                None,
                false,
                false,
                LIMITS
            )
            .await
            .unwrap(),
        OutsideAdmission::Denied {
            reason: OutsideDenial::DailyCapReached,
            acknowledged: false
        }
    );
    assert_eq!(bridge.verifier.outside_seen.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn a_refused_outside_action_gives_back_what_it_took_but_still_counts_toward_the_cap() {
    let bridge = outside_bridge(Ok(OutsideDecision {
        acknowledged: false,
        denial: Some(OutsideDenial::PurchaseRequired),
    }));
    let ledger = Ledger::default();
    assert_eq!(
        bridge
            .admit_outside_action(
                &ledger,
                &user(),
                "SLACK_SEND_MESSAGE",
                None,
                false,
                false,
                LIMITS
            )
            .await
            .unwrap(),
        OutsideAdmission::Denied {
            reason: OutsideDenial::PurchaseRequired,
            acknowledged: false
        }
    );
    assert_eq!(*ledger.outside_free.lock().unwrap(), 0);
    assert_eq!(*ledger.outside_calls.lock().unwrap(), 1);

    // Past the allowance and refused: the open charge is deleted, never charged.
    let bridge = outside_bridge(Ok(OutsideDecision {
        acknowledged: false,
        denial: Some(OutsideDenial::AcknowledgementRequired),
    }));
    let ledger = Ledger::default();
    *ledger.outside_free.lock().unwrap() = LIMITS.free_per_day;
    assert_eq!(
        bridge
            .admit_outside_action(
                &ledger,
                &user(),
                "SLACK_SEND_MESSAGE",
                None,
                false,
                false,
                LIMITS
            )
            .await
            .unwrap(),
        OutsideAdmission::Denied {
            reason: OutsideDenial::AcknowledgementRequired,
            acknowledged: false
        }
    );
    assert_eq!(ledger.units(), [ActionUnits::default()]);
}

#[tokio::test]
async fn an_unreachable_platform_refuses_outside_actions_and_undoes_them() {
    let bridge = outside_bridge(Err(BridgeError::Unavailable));
    let ledger = Ledger::default();
    assert!(
        bridge
            .admit_outside_action(
                &ledger,
                &user(),
                "GMAIL_SEND_EMAIL",
                None,
                false,
                false,
                LIMITS
            )
            .await
            .is_err()
    );
    assert_eq!(*ledger.outside_free.lock().unwrap(), 0);
    *ledger.outside_free.lock().unwrap() = LIMITS.free_per_day;
    assert!(
        bridge
            .admit_outside_action(
                &ledger,
                &user(),
                "GMAIL_SEND_EMAIL",
                None,
                false,
                false,
                LIMITS
            )
            .await
            .is_err()
    );
    assert_eq!(ledger.units(), [ActionUnits::default()]);
}

#[tokio::test]
async fn an_unlinked_user_makes_unmetered_outside_actions() {
    let bridge = bridge(Ok(CreditDecision::Allowed), false);
    let ledger = Ledger::default();
    assert_eq!(
        bridge
            .admit_outside_action(
                &ledger,
                &user(),
                "GMAIL_SEND_EMAIL",
                None,
                false,
                false,
                LIMITS
            )
            .await
            .unwrap(),
        OutsideAdmission::NotLinked
    );
    assert_eq!(*ledger.outside_calls.lock().unwrap(), 0);
}

const WRITE: ActionRequest = ActionRequest {
    writes: 1,
    bulk_units: 0,
    import_units: 0,
};

#[test]
fn the_allowance_covers_writes_then_bulk() {
    let request = ActionRequest {
        writes: 2,
        bulk_units: 3,
        import_units: 0,
    };
    assert_eq!(
        charged_after_allowance(request, 4),
        ActionUnits {
            writes: 0,
            bulk_units: 1,
            import_units: 0,
            outside_calls: 0,
            outside_premium_calls: 0,
        }
    );
    assert_eq!(
        charged_after_allowance(request, 0),
        ActionUnits {
            writes: 2,
            bulk_units: 3,
            import_units: 0,
            outside_calls: 0,
            outside_premium_calls: 0,
        }
    );
}

#[tokio::test]
async fn writes_inside_the_allowance_are_free_and_never_ask_the_platform() {
    let bridge = bridge(Err(BridgeError::Unavailable), true);
    let ledger = Ledger::default();
    for _ in 0..3 {
        assert_eq!(
            bridge
                .admit_agent_action(&ledger, &user(), "CreateDocument", WRITE, 3)
                .await
                .unwrap(),
            AgentActionAdmission::Allowed { action: None }
        );
    }
    assert!(bridge.verifier.seen.lock().unwrap().is_empty());
    assert!(ledger.units().is_empty());
}

#[tokio::test]
async fn past_the_allowance_a_write_is_checked_and_recorded() {
    let bridge = bridge(Ok(CreditDecision::Allowed), true);
    let ledger = Ledger::default();
    bridge
        .admit_agent_action(&ledger, &user(), "CreateDocument", WRITE, 1)
        .await
        .unwrap();
    let second = bridge
        .admit_agent_action(&ledger, &user(), "CreateDocument", WRITE, 1)
        .await
        .unwrap();
    assert_eq!(
        second,
        AgentActionAdmission::Allowed {
            action: Some(Uuid::from_u128(1))
        }
    );
    // Recorded open, before the check, so concurrent admissions see it.
    assert_eq!(
        ledger.recorded.lock().unwrap().as_slice(),
        [(
            ActionUnits {
                writes: 1,
                bulk_units: 0,
                import_units: 0,
                outside_calls: 0,
                outside_premium_calls: 0,
            },
            false
        )]
    );
}

#[tokio::test]
async fn a_refusal_returns_the_free_units_it_took_and_records_nothing() {
    let bridge = bridge(
        Ok(CreditDecision::Denied(PlatformCreditDenial::NoCredit)),
        true,
    );
    let ledger = Ledger::default();
    // One unit left in the allowance, a request for two: refused as a whole.
    *ledger.free_used.lock().unwrap() = 9;
    let request = ActionRequest {
        writes: 2,
        ..Default::default()
    };
    assert_eq!(
        bridge
            .admit_agent_action(&ledger, &user(), "EditDocument", request, 10)
            .await
            .unwrap(),
        AgentActionAdmission::Denied(PlatformCreditDenial::NoCredit)
    );
    assert_eq!(*ledger.free_used.lock().unwrap(), 9);
    // The open action was deleted again.
    assert_eq!(ledger.units(), [ActionUnits::default()]);
}

#[tokio::test]
async fn an_unreachable_platform_refuses_charged_work() {
    let bridge = bridge(Err(BridgeError::Unavailable), true);
    let ledger = Ledger::default();
    assert!(
        bridge
            .admit_agent_action(&ledger, &user(), "CreateDocument", WRITE, 0)
            .await
            .is_err()
    );
    assert_eq!(ledger.units(), [ActionUnits::default()]);
}

#[tokio::test]
async fn an_unlinked_user_is_not_metered() {
    let bridge = bridge(Err(BridgeError::Unavailable), false);
    let ledger = Ledger::default();
    assert_eq!(
        bridge
            .admit_agent_action(&ledger, &user(), "CreateDocument", WRITE, 0)
            .await
            .unwrap(),
        AgentActionAdmission::NotLinked
    );
}

#[tokio::test]
async fn an_admission_that_asks_to_charge_an_import_is_refused() {
    // Owner decision 2026-11-10: imports are free however they happen.
    let bridge = bridge(Ok(CreditDecision::Allowed), true);
    let ledger = Ledger::default();
    let request = ActionRequest {
        import_units: 1,
        ..Default::default()
    };
    assert!(matches!(
        bridge
            .admit_agent_action(&ledger, &user(), "ImportFromNotion", request, 100)
            .await,
        Err(BridgeError::Unauthorized)
    ));
    assert_eq!(*ledger.free_used.lock().unwrap(), 0);
    assert!(ledger.units().is_empty());
    assert!(bridge.verifier.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn out_of_range_units_are_refused_before_anything_is_taken() {
    let bridge = bridge(Ok(CreditDecision::Allowed), true);
    let ledger = Ledger::default();
    let request = ActionRequest {
        writes: MAX_UNITS_PER_ACTION + 1,
        ..Default::default()
    };
    assert!(
        bridge
            .admit_agent_action(&ledger, &user(), "CreateDocument", request, 100)
            .await
            .is_err()
    );
    assert_eq!(*ledger.free_used.lock().unwrap(), 0);
    let negative = ActionRequest {
        writes: -1,
        ..Default::default()
    };
    assert!(
        bridge
            .admit_agent_action(&ledger, &user(), "CreateDocument", negative, 100)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn one_run_stops_at_its_cap_and_never_asks_the_platform_past_it() {
    let bridge = outside_bridge(Ok(OutsideDecision {
        acknowledged: true,
        denial: None,
    }));
    let ledger = Ledger::default();
    let limits = OutsideLimits {
        free_per_day: 50,
        self_free_before_purchase: 10,
        daily_cap: 2_000,
        per_run_cap: 2,
        staff_cap_micros: 100_000_000,
    };
    let run = Some(Uuid::from_u128(7));
    for _ in 0..2 {
        assert!(matches!(
            bridge
                .admit_outside_action(
                    &ledger,
                    &user(),
                    "GMAIL_SEND_EMAIL",
                    run,
                    false,
                    false,
                    limits
                )
                .await
                .unwrap(),
            OutsideAdmission::Allowed { .. }
        ));
    }
    assert_eq!(
        bridge
            .admit_outside_action(
                &ledger,
                &user(),
                "GMAIL_SEND_EMAIL",
                run,
                false,
                false,
                limits
            )
            .await
            .unwrap(),
        OutsideAdmission::Denied {
            reason: OutsideDenial::RunCapReached,
            acknowledged: false
        }
    );
    assert_eq!(bridge.verifier.outside_seen.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn unattended_work_waits_for_the_owners_approval_free_or_charged() {
    let ledger = Ledger::default();
    let unapproved = outside_bridge(Ok(OutsideDecision {
        acknowledged: false,
        denial: None,
    }));
    assert_eq!(
        unapproved
            .admit_outside_action(
                &ledger,
                &user(),
                "GMAIL_SEND_EMAIL",
                None,
                true,
                false,
                LIMITS
            )
            .await
            .unwrap(),
        OutsideAdmission::Denied {
            reason: OutsideDenial::UnattendedAwaitsApproval,
            acknowledged: false
        }
    );
    // The free unit it took is given back.
    assert_eq!(*ledger.outside_free.lock().unwrap(), 0);
    // A person's own agent is not held back.
    assert!(matches!(
        unapproved
            .admit_outside_action(
                &ledger,
                &user(),
                "GMAIL_SEND_EMAIL",
                None,
                false,
                false,
                LIMITS
            )
            .await
            .unwrap(),
        OutsideAdmission::Allowed { .. }
    ));
    // Once approved, unattended work goes ahead.
    let approved = outside_bridge(Ok(OutsideDecision {
        acknowledged: true,
        denial: None,
    }));
    assert!(matches!(
        approved
            .admit_outside_action(
                &ledger,
                &user(),
                "GMAIL_SEND_EMAIL",
                None,
                true,
                false,
                LIMITS
            )
            .await
            .unwrap(),
        OutsideAdmission::Allowed { .. }
    ));
}

/// Answers whether the organization has bought credits, and records the
/// organizations import limit alerts named.
struct Purchases(Result<bool, BridgeError>, Mutex<Vec<Option<PlatformOrgId>>>);

impl PlatformCredits for Purchases {
    async fn check_credit(
        &self,
        _platform_user: PlatformUserId,
        _platform_org: PlatformOrgId,
        _pending: PendingUsage,
        _purpose: crate::domain::amalgament::credits::CheckPurpose,
    ) -> Result<CreditDecision, BridgeError> {
        Err(BridgeError::Unavailable)
    }
    async fn charge_batch(
        &self,
        _batch: &ChargeBatch,
    ) -> Result<i64, crate::domain::amalgament::credits::ChargeFailure> {
        Ok(0)
    }
    async fn has_purchased(
        &self,
        _platform_user: PlatformUserId,
        _platform_org: PlatformOrgId,
    ) -> Result<bool, BridgeError> {
        self.0
    }
    async fn alert_import_limit(
        &self,
        member: Option<(PlatformUserId, PlatformOrgId)>,
        _alert: &crate::domain::amalgament::credits::ImportLimitAlert,
    ) -> Result<bool, BridgeError> {
        self.1.lock().unwrap().push(member.map(|(_, org)| org));
        Ok(true)
    }
}

impl PlatformMemberVerifier for Purchases {
    async fn verify_current(
        &self,
        _assertion: &str,
        _requested_org: Uuid,
    ) -> Result<Option<CurrentPlatformMember>, BridgeError> {
        Ok(None)
    }
    async fn current_role(
        &self,
        _platform_user: PlatformUserId,
        _platform_org: PlatformOrgId,
    ) -> Result<Option<macro_auth::amalgament::PlatformRole>, BridgeError> {
        Ok(None)
    }
}

/// The import check: a purchase lifts the free allowance; no link is outside
/// it; a former member keeps it; an outage is an error, never a purchase.
#[tokio::test]
async fn the_import_check_reads_a_purchase_and_keeps_the_allowance_otherwise() {
    use authentication_service_client::amalgament_credits::PlatformImportCheck;
    let check = |answer, linked| async move {
        TeamBridge::new(
            Purchases(answer, Mutex::new(Vec::new())),
            Links {
                linked,
                support_seat: false,
                staff_spent: Mutex::new(0),
            },
        )
        .import_check(&user())
        .await
    };
    assert_eq!(
        check(Ok(true), true).await.unwrap(),
        PlatformImportCheck::Purchased
    );
    assert_eq!(
        check(Ok(false), true).await.unwrap(),
        PlatformImportCheck::NotPurchased
    );
    assert_eq!(
        check(Ok(true), false).await.unwrap(),
        PlatformImportCheck::NotLinked
    );
    assert_eq!(
        check(Err(BridgeError::NotFound), true).await.unwrap(),
        PlatformImportCheck::NotPurchased
    );
    assert_eq!(
        check(Err(BridgeError::Unavailable), true)
            .await
            .unwrap_err(),
        BridgeError::Unavailable
    );
}

/// An import limit alert names the person's platform organization; a person
/// outside the bridge sends nothing; the all-organizations tripwire names none.
#[tokio::test]
async fn an_import_limit_alert_names_the_platform_organization() {
    use crate::domain::amalgament::credits::ImportLimitAlert;
    let alert = |limit: &'static str, app: Option<&str>| ImportLimitAlert {
        limit,
        app: app.map(str::to_owned),
        calls: None,
    };
    let linked = TeamBridge::new(
        Purchases(Ok(true), Mutex::new(Vec::new())),
        Links {
            linked: true,
            support_seat: false,
            staff_spent: std::sync::Mutex::new(0),
        },
    );
    assert!(
        linked
            .alert_import_limit(Some(&user()), &alert("starts", Some("asana")))
            .await
            .unwrap()
    );
    assert!(
        linked
            .alert_import_limit(None, &alert("all_orgs_day", None))
            .await
            .unwrap()
    );
    assert_eq!(*linked.verifier.1.lock().unwrap(), vec![Some(org()), None]);

    let outside = TeamBridge::new(
        Purchases(Ok(true), Mutex::new(Vec::new())),
        Links {
            linked: false,
            support_seat: false,
            staff_spent: std::sync::Mutex::new(0),
        },
    );
    assert!(
        !outside
            .alert_import_limit(Some(&user()), &alert("starts", Some("asana")))
            .await
            .unwrap()
    );
    assert!(outside.verifier.1.lock().unwrap().is_empty());
}

/// A call to an app in the most expensive tier is never free: it takes no
/// free slot, is recorded as a premium unit, and the platform is told so.
#[tokio::test]
async fn a_premium_call_is_never_free_and_is_priced_on_its_own() {
    let bridge = outside_bridge(Ok(OutsideDecision {
        acknowledged: true,
        denial: None,
    }));
    let ledger = Ledger::default();
    let admitted = bridge
        .admit_outside_action(
            &ledger,
            &user(),
            "salesforce:SALESFORCE_CREATE_LEAD",
            None,
            false,
            true,
            LIMITS,
        )
        .await
        .unwrap();
    assert!(matches!(
        admitted,
        OutsideAdmission::Allowed {
            action: Some(_),
            ..
        }
    ));
    assert_eq!(*ledger.outside_free.lock().unwrap(), 0);
    let recorded = ledger.recorded.lock().unwrap();
    assert_eq!(
        recorded.last().map(|(units, _)| *units),
        Some(ActionUnits {
            outside_premium_calls: 1,
            ..Default::default()
        })
    );
    assert_eq!(
        bridge.verifier.outside_seen.lock().unwrap().last(),
        Some(&true)
    );
}

/// A seat whose support access the client ended is refused on its next
/// write, with nothing counted; one still in support is admitted.
#[tokio::test]
async fn a_seat_whose_support_access_ended_is_refused_at_once() {
    use macro_auth::amalgament::PlatformRole;
    for role in [None, Some(PlatformRole::Member)] {
        let mut staff = bridge(Ok(CreditDecision::Allowed), true);
        staff.links.support_seat = true;
        staff.verifier.role = role;
        let ledger = Ledger::default();
        assert!(matches!(
            staff
                .admit_agent_action(&ledger, &user(), "write", writes(1), 100)
                .await
                .unwrap(),
            AgentActionAdmission::Denied(PlatformCreditDenial::NotMember)
        ));
        assert_eq!(*ledger.staff_writes.lock().unwrap(), 0);
        assert_eq!(*ledger.free_used.lock().unwrap(), 0);
    }
    let mut staff = bridge(Ok(CreditDecision::Allowed), true);
    staff.links.support_seat = true;
    let ledger = Ledger::default();
    assert!(matches!(
        staff
            .admit_agent_action(&ledger, &user(), "write", writes(1), 100)
            .await
            .unwrap(),
        AgentActionAdmission::Allowed { action: None }
    ));
    assert_eq!(*ledger.staff_writes.lock().unwrap(), 1);
}

/// Listed unlimited staff working as themselves: writes never charged and
/// never from the organization's free writes; a member who is not listed is
/// unchanged.
#[tokio::test]
async fn listed_staff_writes_are_never_charged_or_counted_as_the_clients() {
    let ledger = Ledger::default();
    let mut staff = bridge(
        Ok(CreditDecision::Denied(PlatformCreditDenial::NotChargedYet)),
        true,
    );
    staff.verifier.staff = true;
    assert!(matches!(
        staff
            .admit_agent_action(&ledger, &user(), "write", writes(3), 100)
            .await
            .unwrap(),
        AgentActionAdmission::Allowed { action: None }
    ));
    assert_eq!(*ledger.staff_writes.lock().unwrap(), 3);
    assert_eq!(*ledger.free_used.lock().unwrap(), 0);
    assert!(ledger.recorded.lock().unwrap().is_empty());
    assert!(staff.verifier.seen.lock().unwrap().is_empty());

    let member = bridge(Ok(CreditDecision::Allowed), true);
    member
        .admit_agent_action(&ledger, &user(), "write", writes(2), 100)
        .await
        .unwrap();
    assert_eq!(*ledger.free_used.lock().unwrap(), 2);
}

/// Listed staff's outside calls are unbilled and counted at our cost toward
/// the staff daily cap, which stops them.
#[tokio::test]
async fn listed_staff_outside_calls_are_unbilled_up_to_the_staff_cap() {
    let ledger = Ledger::default();
    let mut staff = outside_bridge(Ok(OutsideDecision {
        acknowledged: false,
        denial: Some(OutsideDenial::Credit(PlatformCreditDenial::NoCredit)),
    }));
    staff.verifier.staff = true;
    let person = user();
    let call = || {
        staff.admit_outside_action(
            &ledger,
            &person,
            "GMAIL_SEND_EMAIL",
            None,
            true,
            false,
            LIMITS,
        )
    };
    assert!(matches!(
        call().await.unwrap(),
        OutsideAdmission::Allowed { action: None, .. }
    ));
    assert_eq!(
        *staff.links.staff_spent.lock().unwrap(),
        super::super::credits::STAFF_OUTSIDE_CALL_MICROS
    );
    assert_eq!(*ledger.outside_calls.lock().unwrap(), 0);
    assert!(staff.verifier.outside_seen.lock().unwrap().is_empty());

    *staff.links.staff_spent.lock().unwrap() = LIMITS.staff_cap_micros;
    assert!(matches!(
        call().await.unwrap(),
        OutsideAdmission::Denied {
            reason: OutsideDenial::Credit(PlatformCreditDenial::StaffLimitReached),
            ..
        }
    ));
}

// Self-only outside actions (owner decision 2026-11-21): before a purchase
// only they run, up to the allowance; after one they count like any other.

const SPLIT_LIMITS: OutsideLimits = OutsideLimits {
    free_per_day: 50,
    self_free_before_purchase: 10,
    daily_cap: 2000,
    per_run_cap: 100,
    staff_cap_micros: 100_000_000,
};

/// The platform before any purchase: every outside action is refused for
/// want of one, with the owner's acknowledgement reported as it stands.
fn before_any_purchase(acknowledged: bool) -> TeamBridge<Credits, Links> {
    outside_bridge(Ok(OutsideDecision {
        acknowledged,
        denial: Some(OutsideDenial::PurchaseRequired),
    }))
}

fn call(self_only: bool) -> OutsideCall {
    OutsideCall {
        self_only,
        ..OutsideCall::default()
    }
}

async fn admit_split(
    bridge: &TeamBridge<Credits, Links>,
    ledger: &Ledger,
    tool: &str,
    call: OutsideCall,
    limits: OutsideLimits,
) -> OutsideAdmission {
    bridge
        .admit_outside_action_reaching(ledger, &user(), tool, call, limits)
        .await
        .unwrap()
}

#[tokio::test]
async fn before_a_purchase_ten_self_only_actions_run_and_the_eleventh_is_refused() {
    let bridge = before_any_purchase(false);
    let ledger = Ledger::default();
    for n in 0..10 {
        assert_eq!(
            admit_split(
                &bridge,
                &ledger,
                "UpdateThreadLabels",
                call(true),
                SPLIT_LIMITS
            )
            .await,
            OutsideAdmission::Allowed {
                action: None,
                acknowledged: false
            },
            "self-only action {n}"
        );
    }
    assert_eq!(
        admit_split(
            &bridge,
            &ledger,
            "UpdateThreadLabels",
            call(true),
            SPLIT_LIMITS
        )
        .await,
        OutsideAdmission::Denied {
            reason: OutsideDenial::SelfOnlyLimitReached,
            acknowledged: false
        }
    );
    // Free, never charged, and the refused one gave its slot back.
    assert!(ledger.recorded.lock().unwrap().is_empty());
    assert_eq!(*ledger.outside_free.lock().unwrap(), 10);
    assert_eq!(*ledger.outside_calls.lock().unwrap(), 11);
    // Each one still asked the platform, as a free call.
    assert_eq!(
        bridge.verifier.outside_seen.lock().unwrap().as_slice(),
        [false; 11]
    );
}

#[tokio::test]
async fn before_a_purchase_anything_that_reaches_others_is_refused() {
    // Sending email, an event with guests, a connected app's unknown write:
    // the harness sends them all as not self-only.
    for tool in [
        "SendEmail",
        "CreateCalendarEvent",
        "gmail:GMAIL_SEND_EMAIL",
        "someapp:SOMEAPP_DO_THING",
    ] {
        let bridge = before_any_purchase(true);
        let ledger = Ledger::default();
        assert_eq!(
            admit_split(&bridge, &ledger, tool, call(false), SPLIT_LIMITS).await,
            OutsideAdmission::Denied {
                reason: OutsideDenial::PurchaseRequired,
                acknowledged: true
            },
            "{tool}"
        );
        assert_eq!(*ledger.outside_free.lock().unwrap(), 0, "{tool}");
    }
    // Refusing them takes nothing from the self-only allowance.
    let bridge = before_any_purchase(false);
    let ledger = Ledger::default();
    for _ in 0..5 {
        admit_split(&bridge, &ledger, "SendEmail", call(false), SPLIT_LIMITS).await;
    }
    for _ in 0..10 {
        assert!(matches!(
            admit_split(
                &bridge,
                &ledger,
                "UpdateThreadLabels",
                call(true),
                SPLIT_LIMITS
            )
            .await,
            OutsideAdmission::Allowed { action: None, .. }
        ));
    }
}

#[tokio::test]
async fn before_a_purchase_a_premium_self_only_call_is_still_refused() {
    let bridge = before_any_purchase(true);
    let ledger = Ledger::default();
    let premium = OutsideCall {
        premium: true,
        ..call(true)
    };
    assert_eq!(
        admit_split(
            &bridge,
            &ledger,
            "googledocs:GOOGLEDOCS_CREATE_DOCUMENT",
            premium,
            SPLIT_LIMITS
        )
        .await,
        OutsideAdmission::Denied {
            reason: OutsideDenial::PurchaseRequired,
            acknowledged: true
        }
    );
    // Its open charge was dropped, never charged.
    assert_eq!(ledger.units(), [ActionUnits::default()]);
}

#[tokio::test]
async fn after_a_purchase_self_only_actions_count_like_any_other() {
    let bridge = outside_bridge(Ok(OutsideDecision {
        acknowledged: true,
        denial: None,
    }));
    let ledger = Ledger::default();
    // LIMITS: 2 free, then charged, then the daily cap of 3; the
    // before-purchase allowance of 1 plays no part.
    for (n, expected) in [
        OutsideAdmission::Allowed {
            action: None,
            acknowledged: true,
        },
        OutsideAdmission::Allowed {
            action: None,
            acknowledged: true,
        },
        OutsideAdmission::Allowed {
            action: Some(Uuid::from_u128(1)),
            acknowledged: true,
        },
        OutsideAdmission::Denied {
            reason: OutsideDenial::DailyCapReached,
            acknowledged: false,
        },
    ]
    .into_iter()
    .enumerate()
    {
        let self_only = n % 2 == 0;
        assert_eq!(
            admit_split(
                &bridge,
                &ledger,
                "UpdateThreadLabels",
                call(self_only),
                LIMITS
            )
            .await,
            expected,
            "call {n}"
        );
    }
    // Past the allowance a refusal is the platform's, as before.
    let bridge = outside_bridge(Ok(OutsideDecision {
        acknowledged: false,
        denial: Some(OutsideDenial::AcknowledgementRequired),
    }));
    let ledger = Ledger::default();
    *ledger.outside_free.lock().unwrap() = LIMITS.free_per_day;
    assert_eq!(
        admit_split(&bridge, &ledger, "UpdateThreadLabels", call(true), LIMITS).await,
        OutsideAdmission::Denied {
            reason: OutsideDenial::AcknowledgementRequired,
            acknowledged: false
        }
    );
}

#[tokio::test]
async fn self_only_actions_before_a_purchase_still_hit_the_daily_and_run_caps() {
    let bridge = before_any_purchase(false);
    let ledger = Ledger::default();
    let tight = OutsideLimits {
        daily_cap: 3,
        ..SPLIT_LIMITS
    };
    for _ in 0..3 {
        assert!(matches!(
            admit_split(&bridge, &ledger, "UpdateThreadLabels", call(true), tight).await,
            OutsideAdmission::Allowed { .. }
        ));
    }
    assert_eq!(
        admit_split(&bridge, &ledger, "UpdateThreadLabels", call(true), tight).await,
        OutsideAdmission::Denied {
            reason: OutsideDenial::DailyCapReached,
            acknowledged: false
        }
    );

    let bridge = before_any_purchase(false);
    let ledger = Ledger::default();
    let one_run = OutsideCall {
        run: Some(Uuid::from_u128(77)),
        ..call(true)
    };
    let tight = OutsideLimits {
        per_run_cap: 2,
        ..SPLIT_LIMITS
    };
    for _ in 0..2 {
        assert!(matches!(
            admit_split(&bridge, &ledger, "UpdateThreadLabels", one_run, tight).await,
            OutsideAdmission::Allowed { .. }
        ));
    }
    assert_eq!(
        admit_split(&bridge, &ledger, "UpdateThreadLabels", one_run, tight).await,
        OutsideAdmission::Denied {
            reason: OutsideDenial::RunCapReached,
            acknowledged: false
        }
    );
}

#[tokio::test]
async fn a_routine_follows_the_same_split_once_an_owner_has_approved_the_price() {
    let unattended = |self_only| OutsideCall {
        require_acknowledgement: true,
        ..call(self_only)
    };
    // Not yet approved: a routine makes no outside call, self-only or not.
    let bridge = before_any_purchase(false);
    let ledger = Ledger::default();
    assert_eq!(
        admit_split(
            &bridge,
            &ledger,
            "UpdateThreadLabels",
            unattended(true),
            SPLIT_LIMITS
        )
        .await,
        OutsideAdmission::Denied {
            reason: OutsideDenial::UnattendedAwaitsApproval,
            acknowledged: false
        }
    );
    assert_eq!(*ledger.outside_free.lock().unwrap(), 0);
    // Approved: self-only runs up to the allowance, reaching others does not.
    let bridge = before_any_purchase(true);
    let ledger = Ledger::default();
    for _ in 0..10 {
        assert_eq!(
            admit_split(
                &bridge,
                &ledger,
                "UpdateThreadLabels",
                unattended(true),
                SPLIT_LIMITS
            )
            .await,
            OutsideAdmission::Allowed {
                action: None,
                acknowledged: true
            }
        );
    }
    assert_eq!(
        admit_split(
            &bridge,
            &ledger,
            "UpdateThreadLabels",
            unattended(true),
            SPLIT_LIMITS
        )
        .await,
        OutsideAdmission::Denied {
            reason: OutsideDenial::SelfOnlyLimitReached,
            acknowledged: true
        }
    );
    assert_eq!(
        admit_split(
            &bridge,
            &ledger,
            "SendEmail",
            unattended(false),
            SPLIT_LIMITS
        )
        .await,
        OutsideAdmission::Denied {
            reason: OutsideDenial::PurchaseRequired,
            acknowledged: true
        }
    );
}

#[tokio::test]
async fn a_support_seat_without_budget_makes_no_self_only_call_either() {
    let mut bridge = outside_bridge(Ok(OutsideDecision {
        acknowledged: false,
        denial: Some(OutsideDenial::Credit(PlatformCreditDenial::SupportNoBudget)),
    }));
    bridge.links.support_seat = true;
    bridge.verifier.role = Some(macro_auth::amalgament::PlatformRole::Support);
    let ledger = Ledger::default();
    assert_eq!(
        admit_split(
            &bridge,
            &ledger,
            "UpdateThreadLabels",
            call(true),
            SPLIT_LIMITS
        )
        .await,
        OutsideAdmission::Denied {
            reason: OutsideDenial::Credit(PlatformCreditDenial::SupportNoBudget),
            acknowledged: false
        }
    );
    assert_eq!(*ledger.outside_calls.lock().unwrap(), 0);
}
