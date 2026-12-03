use super::*;
use crate::DenyReason;
use std::sync::atomic::{AtomicUsize, Ordering};

const NO_CREDIT: AiAdmissionError = AiAdmissionError::Denied(DenyReason::AllowanceExhausted);

/// Answers from a changeable result and counts how often it was asked.
struct FakeInner {
    answer: Mutex<Result<(), AiAdmissionError>>,
    asked: AtomicUsize,
}

impl AiAdmissionService for FakeInner {
    fn admit<'a>(
        &'a self,
        _user: &'a MacroUserIdStr<'_>,
        _feature: AiFeature,
    ) -> AdmissionFuture<'a> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        let answer = *self.answer.lock().unwrap();
        Box::pin(async move { answer })
    }
}

#[derive(Clone, Default)]
struct FakeLog(Arc<Mutex<Vec<(String, AiFeature)>>>);

impl SkippedWorkLog for FakeLog {
    async fn record(
        &self,
        user: &MacroUserIdStr<'_>,
        feature: AiFeature,
    ) -> Result<(), rootcause::Report> {
        self.0
            .lock()
            .unwrap()
            .push((user.as_ref().to_owned(), feature));
        Ok(())
    }

    async fn counts(
        &self,
        _viewer: &MacroUserIdStr<'_>,
        _since: NaiveDate,
    ) -> Result<BTreeMap<AiFeature, i64>, rootcause::Report> {
        Ok(BTreeMap::new())
    }
}

fn admission(
    answer: Result<(), AiAdmissionError>,
    ttl: Duration,
) -> (SkippedWorkAdmission<FakeLog>, Arc<FakeInner>, FakeLog) {
    let inner = Arc::new(FakeInner {
        answer: Mutex::new(answer),
        asked: AtomicUsize::new(0),
    });
    let log = FakeLog::default();
    (
        SkippedWorkAdmission::new(inner.clone(), log.clone(), ttl),
        inner,
        log,
    )
}

fn user() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from("macro|skipped@example.com".to_owned()).unwrap()
}

#[tokio::test]
async fn a_refused_background_burst_asks_billing_once_and_counts_every_item() {
    let (admission, inner, log) = admission(Err(NO_CREDIT), BACKGROUND_REFUSAL_TTL);
    for _ in 0..50 {
        assert_eq!(
            admission.admit(&user(), AiFeature::EmailFocus).await,
            Err(NO_CREDIT)
        );
    }
    assert_eq!(inner.asked.load(Ordering::SeqCst), 1);
    assert_eq!(log.0.lock().unwrap().len(), 50);
}

#[tokio::test]
async fn an_expired_refusal_asks_billing_again() {
    let (admission, inner, _log) = admission(Err(NO_CREDIT), Duration::ZERO);
    for _ in 0..3 {
        assert!(
            admission
                .admit(&user(), AiFeature::CallSummary)
                .await
                .is_err()
        );
    }
    assert_eq!(inner.asked.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn work_a_person_asks_for_always_asks_and_its_success_forgets_the_refusal() {
    let (admission, inner, log) = admission(Err(NO_CREDIT), BACKGROUND_REFUSAL_TTL);
    assert!(
        admission
            .admit(&user(), AiFeature::ChatRename)
            .await
            .is_err()
    );
    // Credits arrive; chat asks billing despite the remembered refusal.
    *inner.answer.lock().unwrap() = Ok(());
    assert_eq!(admission.admit(&user(), AiFeature::Chat).await, Ok(()));
    assert_eq!(
        admission.admit(&user(), AiFeature::ChatRename).await,
        Ok(())
    );
    assert_eq!(inner.asked.load(Ordering::SeqCst), 3);
    assert_eq!(
        *log.0.lock().unwrap(),
        vec![(
            "macro|skipped@example.com".to_owned(),
            AiFeature::ChatRename
        )]
    );
}

#[tokio::test]
async fn only_refusals_for_money_of_counted_features_are_counted() {
    let (admission, inner, log) = admission(Err(NO_CREDIT), BACKGROUND_REFUSAL_TTL);
    assert!(admission.admit(&user(), AiFeature::Chat).await.is_err());
    assert!(admission.admit(&user(), AiFeature::Chat).await.is_err());
    // Chat refusals are neither remembered nor counted.
    assert_eq!(inner.asked.load(Ordering::SeqCst), 2);
    assert!(
        admission
            .admit(&user(), AiFeature::Dictation)
            .await
            .is_err()
    );
    assert_eq!(
        *log.0.lock().unwrap(),
        vec![("macro|skipped@example.com".to_owned(), AiFeature::Dictation)]
    );

    let (admission, inner, log) = admission_unavailable(BACKGROUND_REFUSAL_TTL);
    assert!(admission.admit(&user(), AiFeature::Memory).await.is_err());
    assert!(admission.admit(&user(), AiFeature::Memory).await.is_err());
    // An outage is remembered, so it is not hammered, but it is no skip to show.
    assert_eq!(inner.asked.load(Ordering::SeqCst), 1);
    assert!(log.0.lock().unwrap().is_empty());
}

fn admission_unavailable(
    ttl: Duration,
) -> (SkippedWorkAdmission<FakeLog>, Arc<FakeInner>, FakeLog) {
    admission(Err(AiAdmissionError::Unavailable), ttl)
}

#[test]
fn background_features_are_the_ones_started_without_a_request() {
    for feature in [
        AiFeature::Memory,
        AiFeature::AiProjection,
        AiFeature::CallSummary,
        AiFeature::ChatRename,
        AiFeature::AgentModeChoice,
        AiFeature::EmailFocus,
        AiFeature::TaskDedup,
        AiFeature::AgentDocumentationSelection,
        AiFeature::SkillSelection,
        AiFeature::AutoModelChoice,
    ] {
        assert!(is_background(feature), "{feature:?}");
    }
    assert!(!is_background(AiFeature::Dictation));
    assert!(is_counted_when_skipped(AiFeature::Dictation));
    assert!(!is_counted_when_skipped(AiFeature::Chat));
}
