use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Answers with a fixed result and counts how often it was asked.
struct FakeCredits {
    answer: Option<PlatformCreditAnswer>,
    asked: Arc<AtomicUsize>,
}

impl PlatformCreditSource for FakeCredits {
    async fn check(
        &self,
        user: &MacroUserIdStr<'_>,
    ) -> Result<PlatformCreditAnswer, PlatformCreditsUnavailable> {
        assert_eq!(user.as_ref(), "macro|linked@example.com");
        self.asked.fetch_add(1, Ordering::SeqCst);
        self.answer.ok_or(PlatformCreditsUnavailable)
    }
}

/// The workspace admission underneath, with a fixed answer.
struct FakeInner {
    answer: Result<(), AiAdmissionError>,
    asked: Arc<AtomicUsize>,
}

impl AiAdmissionService for FakeInner {
    fn admit<'a>(
        &'a self,
        _user: &'a MacroUserIdStr<'_>,
        _feature: AiFeature,
    ) -> AdmissionFuture<'a> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        let answer = self.answer;
        Box::pin(async move { answer })
    }
}

struct Harness {
    admission: PlatformCreditsAdmission<FakeCredits>,
    platform_asked: Arc<AtomicUsize>,
    inner_asked: Arc<AtomicUsize>,
}

fn harness(
    answer: Option<PlatformCreditAnswer>,
    inner: Result<(), AiAdmissionError>,
    enforcement: AiUsageEnforcement,
) -> Harness {
    let platform_asked = Arc::new(AtomicUsize::new(0));
    let inner_asked = Arc::new(AtomicUsize::new(0));
    Harness {
        admission: PlatformCreditsAdmission::new(
            Arc::new(FakeInner {
                answer: inner,
                asked: inner_asked.clone(),
            }),
            FakeCredits {
                answer,
                asked: platform_asked.clone(),
            },
            enforcement,
        ),
        platform_asked,
        inner_asked,
    }
}

fn user() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from("macro|linked@example.com".to_owned()).unwrap()
}

#[tokio::test]
async fn a_linked_user_is_decided_by_the_platform_alone() {
    // The workspace allowance is exhausted, yet platform credits admit.
    let exhausted = Err(AiAdmissionError::Denied(DenyReason::FreeAllowanceExhausted));
    for (answer, expected) in [
        (PlatformCreditAnswer::Allowed, Ok(())),
        (
            PlatformCreditAnswer::NoCredit,
            Err(AiAdmissionError::Denied(DenyReason::AllowanceExhausted)),
        ),
        (
            PlatformCreditAnswer::NotMember,
            Err(AiAdmissionError::Denied(DenyReason::SessionEnded)),
        ),
        (
            PlatformCreditAnswer::SupportNoBudget,
            Err(AiAdmissionError::Denied(DenyReason::SupportNoBudget)),
        ),
        (
            PlatformCreditAnswer::LimitReached,
            Err(AiAdmissionError::Denied(DenyReason::OverageLimitReached)),
        ),
    ] {
        let h = harness(Some(answer), exhausted, AiUsageEnforcement::Enabled);
        assert_eq!(
            h.admission.admit(&user(), AiFeature::Chat).await,
            expected,
            "{answer:?}"
        );
        assert_eq!(h.platform_asked.load(Ordering::SeqCst), 1);
        assert_eq!(h.inner_asked.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn a_prepaid_platform_leaves_ai_to_the_per_attempt_hold_only_in_prepaid_hosts() {
    // A prepaid host's metered transport refuses any attempt without a hold,
    // so the hold decides; any other host must not run AI against it.
    for (enforcement, expected) in [
        (AiUsageEnforcement::EveryFeature, Ok(())),
        (
            AiUsageEnforcement::Enabled,
            Err(AiAdmissionError::Unavailable),
        ),
    ] {
        let h = harness(
            Some(PlatformCreditAnswer::PrepaidRequired),
            Ok(()),
            enforcement,
        );
        assert_eq!(h.admission.admit(&user(), AiFeature::Chat).await, expected);
        assert_eq!(h.inner_asked.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn an_unreachable_platform_refuses_even_when_the_workspace_would_admit() {
    let h = harness(None, Ok(()), AiUsageEnforcement::Enabled);
    assert_eq!(
        h.admission.admit(&user(), AiFeature::Chat).await,
        Err(AiAdmissionError::Unavailable)
    );
    assert_eq!(h.inner_asked.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn an_unlinked_user_gets_the_workspace_answer() {
    let denied = Err(AiAdmissionError::Denied(DenyReason::FreeAllowanceExhausted));
    let h = harness(
        Some(PlatformCreditAnswer::NotLinked),
        denied,
        AiUsageEnforcement::Enabled,
    );
    assert_eq!(h.admission.admit(&user(), AiFeature::Chat).await, denied);
    assert_eq!(h.platform_asked.load(Ordering::SeqCst), 1);
    assert_eq!(h.inner_asked.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn every_feature_refuses_unlinked_users_without_a_workspace_fallback() {
    let h = harness(
        Some(PlatformCreditAnswer::NotLinked),
        Ok(()),
        AiUsageEnforcement::EveryFeature,
    );
    assert_eq!(
        h.admission.admit(&user(), AiFeature::Chat).await,
        Err(AiAdmissionError::Denied(DenyReason::PlatformNotLinked))
    );
    assert_eq!(h.platform_asked.load(Ordering::SeqCst), 1);
    assert_eq!(h.inner_asked.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn uncounted_work_never_asks_the_platform() {
    // Non-billable features, with enforcement on.
    let h = harness(None, Ok(()), AiUsageEnforcement::Enabled);
    for feature in ai_usage::NON_BILLABLE_AI_FEATURES {
        assert_eq!(h.admission.admit(&user(), feature).await, Ok(()));
    }
    // Billable work while enforcement is off.
    let off = harness(None, Ok(()), AiUsageEnforcement::Disabled);
    assert_eq!(off.admission.admit(&user(), AiFeature::Chat).await, Ok(()));
    assert_eq!(h.platform_asked.load(Ordering::SeqCst), 0);
    assert_eq!(off.platform_asked.load(Ordering::SeqCst), 0);
    assert_eq!(
        h.inner_asked.load(Ordering::SeqCst),
        ai_usage::NON_BILLABLE_AI_FEATURES.len()
    );
}

#[tokio::test]
async fn every_feature_refuses_unattributed_system_work_before_any_credit_lookup() {
    let h = harness(
        Some(PlatformCreditAnswer::Allowed),
        Ok(()),
        AiUsageEnforcement::EveryFeature,
    );
    assert_eq!(
        h.admission.admit(&SYSTEM_USER_ID, AiFeature::Chat).await,
        Err(AiAdmissionError::Denied(DenyReason::PlatformNotLinked))
    );
    assert_eq!(h.platform_asked.load(Ordering::SeqCst), 0);
    assert_eq!(h.inner_asked.load(Ordering::SeqCst), 0);
}
