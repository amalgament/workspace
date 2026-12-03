use std::sync::Mutex;

use super::*;

fn batch(id: u128) -> ChargeBatch {
    ChargeBatch {
        id: Uuid::from_u128(id),
        org: PlatformOrgId::new(Uuid::from_u128(0xaaaa)).unwrap(),
        cost_micros: 1_500,
        calls: 2,
        actions: ActionUnits::default(),
        lines: Vec::new(),
    }
}

struct FakeBatches {
    close: Result<usize, BridgeError>,
    pending: Vec<ChargeBatch>,
    charged: Mutex<Vec<(Uuid, i64)>>,
}

impl ChargeBatches for FakeBatches {
    async fn close_batches(&self, _billable: Option<&[String]>) -> Result<usize, BridgeError> {
        self.close
    }

    async fn uncharged(&self) -> Result<Vec<ChargeBatch>, BridgeError> {
        Ok(self.pending.clone())
    }

    async fn mark_charged(&self, batch: Uuid, charged_minor: i64) -> Result<(), BridgeError> {
        self.charged.lock().unwrap().push((batch, charged_minor));
        Ok(())
    }

    async fn mark_attempted(&self, _batch: Uuid, _refused: bool) -> Result<(), BridgeError> {
        Ok(())
    }
}

/// Refuses one batch id; charges the rest 7 cents each.
struct FakeCredits {
    refuse: Uuid,
}

impl PlatformCredits for FakeCredits {
    async fn check_credit(
        &self,
        _platform_user: PlatformUserId,
        _platform_org: PlatformOrgId,
        _pending: PendingUsage,
        _purpose: crate::domain::amalgament::credits::CheckPurpose,
    ) -> Result<CreditDecision, BridgeError> {
        Ok(CreditDecision::Allowed)
    }

    async fn charge_batch(&self, batch: &ChargeBatch) -> Result<i64, ChargeFailure> {
        if batch.id == self.refuse {
            Err(ChargeFailure::Unavailable)
        } else {
            Ok(7)
        }
    }
}

#[tokio::test]
async fn a_failed_charge_stays_uncharged_and_does_not_stop_the_others() {
    let batches = FakeBatches {
        close: Ok(1),
        pending: vec![batch(1), batch(2), batch(3)],
        charged: Mutex::new(Vec::new()),
    };
    let report = charge_usage(
        &batches,
        &FakeCredits {
            refuse: Uuid::from_u128(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        report,
        ChargeReport {
            created: 1,
            charged: 2,
            failed: 1,
            unfunded_ai: 0,
        }
    );
    assert_eq!(
        *batches.charged.lock().unwrap(),
        vec![(Uuid::from_u128(1), 7), (Uuid::from_u128(3), 7)]
    );
}

#[tokio::test]
async fn earlier_batches_are_still_charged_when_closing_fails() {
    let batches = FakeBatches {
        close: Err(BridgeError::Unavailable),
        pending: vec![batch(1)],
        charged: Mutex::new(Vec::new()),
    };
    let report = charge_usage(
        &batches,
        &FakeCredits {
            refuse: Uuid::nil(),
        },
    )
    .await
    .unwrap();
    assert_eq!(report.charged, 1);
}

#[test]
fn a_prepaid_message_is_standard_only_when_every_attempt_is_chat_on_a_standard_model() {
    let standard = vec![
        "claude-haiku-4-5".to_owned(),
        "openrouter/anthropic/claude-haiku-4.5".to_owned(),
    ];
    let tier =
        |attempts: &[(&str, bool)]| ChargeTier::of_message(attempts.iter().copied(), &standard);

    assert_eq!(tier(&[("claude-haiku-4-5", true)]), ChargeTier::Standard);
    assert_eq!(
        tier(&[("claude-haiku-4-5-20251001", true)]),
        ChargeTier::Standard
    );
    assert_eq!(
        tier(&[
            ("openrouter/anthropic/claude-haiku-4.5", true),
            ("claude-haiku-4-5", true)
        ]),
        ChargeTier::Standard
    );
    // Any other model, a background call, or no attempts at all is premium.
    assert_eq!(tier(&[("claude-sonnet-5-5", true)]), ChargeTier::Premium);
    assert_eq!(
        tier(&[("claude-haiku-4-5", true), ("claude-sonnet-5-5", true)]),
        ChargeTier::Premium
    );
    assert_eq!(tier(&[("claude-haiku-4-5", false)]), ChargeTier::Premium);
    assert_eq!(tier(&[("claude-haiku-4-5x", true)]), ChargeTier::Premium);
    assert_eq!(tier(&[]), ChargeTier::Premium);
    assert_eq!(
        ChargeTier::of_message([("claude-haiku-4-5", true)], &[]),
        ChargeTier::Premium
    );
}

/// Research is at cost only when every attempt is research. Any mix with AI
/// is premium, never at cost and never standard, even if a standard list
/// names the research model by mistake.
#[test]
fn a_message_is_at_cost_only_when_every_attempt_is_research() {
    use ai_billing::domain::research::RESEARCH_MODEL;
    let standard = vec!["claude-haiku-4-5".to_owned(), RESEARCH_MODEL.to_owned()];
    let tier =
        |attempts: &[(&str, bool)]| ChargeTier::of_message(attempts.iter().copied(), &standard);
    assert_eq!(tier(&[(RESEARCH_MODEL, false)]), ChargeTier::AtCost);
    assert_eq!(
        tier(&[(RESEARCH_MODEL, false), (RESEARCH_MODEL, true)]),
        ChargeTier::AtCost
    );
    assert_eq!(
        tier(&[(RESEARCH_MODEL, false), ("claude-haiku-4-5", true)]),
        ChargeTier::Premium
    );
    assert_eq!(
        tier(&[("claude-haiku-4-5", true), (RESEARCH_MODEL, true)]),
        ChargeTier::Premium
    );
    assert_eq!(
        tier(&[("claude-opus-5-5", false), (RESEARCH_MODEL, false)]),
        ChargeTier::Premium
    );
    // Near names are not research.
    assert_eq!(tier(&[("research/treg-x", false)]), ChargeTier::Premium);
    assert_eq!(tier(&[("Research/treg", false)]), ChargeTier::Premium);
    assert_eq!(HoldPricing::of_model(Some(RESEARCH_MODEL)), HoldPricing::AtCost);
    assert_eq!(HoldPricing::of_model(Some("research/treg-x")), HoldPricing::Ai);
    assert_eq!(HoldPricing::of_model(Some("claude-opus-5-5")), HoldPricing::Ai);
    assert_eq!(HoldPricing::of_model(None), HoldPricing::Ai);
}
