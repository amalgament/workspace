use std::sync::Mutex;

use agent::{CloseFuture, ClosedFuture, MeteringContext, MeteringError};
use ai_usage::AiFeature;
use ai_usage::financial::{FinancialCapability, FinancialError, FinancialMode, RunId};
use macro_user_id::user_id::MacroUserIdStr;
use uuid::Uuid;

use super::*;

/// What the model answers, and every call it saw: the usage, and whether it
/// ran inside an activated (funded) scope.
struct Model {
    answer: fn() -> anyhow::Result<Value>,
    calls: Mutex<Vec<(UsageContext, bool)>>,
}

impl Model {
    fn answering(answer: fn() -> anyhow::Result<Value>) -> Self {
        Self {
            answer,
            calls: Mutex::default(),
        }
    }
}

impl StructuredModel for Arc<Model> {
    async fn complete(
        &self,
        _system: &'static str,
        _prompt: String,
        _schema: Value,
        usage: UsageContext,
    ) -> anyhow::Result<Value> {
        let funded = MeteringContext::current().is_some();
        self.calls.lock().unwrap().push((usage, funded));
        (self.answer)()
    }
}

/// Funded runs that record what they were opened for and which were closed.
#[derive(Default)]
struct Runs {
    begun: Mutex<Vec<UsageContext>>,
    closed: Mutex<Vec<RunId>>,
}

impl FundedRuns for Runs {
    fn begin(&self, usage: UsageContext) -> MeteringContext {
        self.begun.lock().unwrap().push(usage.clone());
        MeteringContext::new(
            FinancialMode::Activated,
            FinancialCapability::Unavailable,
            usage,
            vec![],
        )
    }

    fn close(&self, run_id: RunId) -> CloseFuture<'_> {
        Box::pin(async move {
            self.closed.lock().unwrap().push(run_id);
            Ok(())
        })
    }

    fn renew(&self, _run_id: RunId) -> CloseFuture<'_> {
        Box::pin(async { Ok(()) })
    }

    fn is_closed(&self, _run_id: RunId) -> ClosedFuture<'_> {
        Box::pin(async { Ok(false) })
    }
}

fn usage() -> UsageContext {
    let owner = MacroUserIdStr::try_from_email("owner@example.com").unwrap();
    UsageContext::new(AiFeature::Automation, owner).with_entity(Some(Uuid::nil()))
}

fn questions() -> Vec<YesNoQuestion> {
    vec![
        YesNoQuestion::try_from("Is it urgent?").unwrap(),
        YesNoQuestion::try_from("Is it from a customer?").unwrap(),
    ]
}

async fn classify(
    answer: fn() -> anyhow::Result<Value>,
) -> (
    Result<Vec<Probability>, JevError>,
    Arc<Model>,
    Arc<Runs>,
) {
    let model = Arc::new(Model::answering(answer));
    let runs = Arc::new(Runs::default());
    let classifier = FundedModelClassifier::new(Arc::clone(&model), runs.clone());
    let result = classifier
        .classify(usage(), &json!({"subject": "help"}), &questions())
        .await;
    (result, model, runs)
}

fn refused(error: MeteringError) -> anyhow::Result<Value> {
    Err(anyhow::anyhow!("completion failed: {error}"))
}

/// A funded payer's classification runs once, inside one funded run opened
/// for the caller's own usage (feature, payer, entity) and closed after.
#[tokio::test]
async fn a_funded_classification_runs_once_charged_to_the_caller() {
    let (result, model, runs) = classify(|| Ok(json!({"probabilities": [0.9, 0.1]}))).await;

    let probabilities: Vec<f32> = result.unwrap().into_iter().map(Probability::get).collect();
    assert_eq!(probabilities, vec![0.9, 0.1]);
    let calls = model.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].1, "the model ran outside the funded run");
    let begun = runs.begun.lock().unwrap();
    assert_eq!(begun.len(), 1);
    for seen in [&begun[0], &calls[0].0] {
        assert_eq!(seen.feature, AiFeature::Automation);
        assert_eq!(seen.user, usage().user);
        assert_eq!(seen.entity, Some(Uuid::nil()));
    }
    assert_eq!(runs.closed.lock().unwrap().len(), 1);
}

/// No credit is its own permanent error, never a transient one, and the run
/// is still closed.
#[tokio::test]
async fn no_credit_is_a_permanent_refusal() {
    let (result, model, runs) =
        classify(|| refused(MeteringError::Financial(FinancialError::InsufficientCredit))).await;

    let error = result.unwrap_err();
    assert_eq!(error, JevError::NoCredit);
    assert!(!error.is_transient());
    assert_eq!(
        agent::turn_failure_hint(&error.to_string()),
        Some(TurnFailureHint::NoCredit)
    );
    assert_eq!(model.calls.lock().unwrap().len(), 1);
    assert_eq!(runs.closed.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_spending_limit_is_a_permanent_refusal() {
    let (result, ..) =
        classify(|| refused(MeteringError::Financial(FinancialError::SpendLimitReached))).await;

    assert_eq!(result.unwrap_err(), JevError::SpendLimitReached);
}

/// Any other refusal of ours is permanent too; only an outage is transient.
#[tokio::test]
async fn other_refusals_are_permanent_and_outages_transient() {
    let (stopped, ..) = classify(|| refused(MeteringError::Stopped)).await;
    assert_eq!(stopped.unwrap_err(), JevError::Rejected);

    let (outage, ..) = classify(|| Err(anyhow::anyhow!("provider returned 529 overloaded"))).await;
    assert!(outage.unwrap_err().is_transient());
}

#[tokio::test]
async fn an_answer_per_question_is_required() {
    let (short, ..) = classify(|| Ok(json!({"probabilities": [0.9]}))).await;
    assert_eq!(short.unwrap_err(), JevError::InvalidResponse);

    let (out_of_range, ..) = classify(|| Ok(json!({"probabilities": [0.9, 1.5]}))).await;
    assert_eq!(out_of_range.unwrap_err(), JevError::InvalidResponse);
}

#[test]
fn a_large_input_is_cut_short() {
    let input = json!({ "body": "é".repeat(MAX_INPUT_BYTES) });
    let prompt = render_prompt(&input, &questions());
    assert!(prompt.len() < MAX_INPUT_BYTES + 200);
    assert!(prompt.contains("[input cut short]"));
    assert!(prompt.ends_with("2. Is it from a customer?\n"));
}

/// A direct classifier that counts its calls.
#[derive(Default)]
struct Direct(Mutex<usize>);

impl YesNoClassifier for Arc<Direct> {
    async fn classify(
        &self,
        _usage: UsageContext,
        _input: &Value,
        questions: &[YesNoQuestion],
    ) -> Result<Vec<Probability>, JevError> {
        *self.0.lock().unwrap() += 1;
        Ok(questions.iter().map(|_| Probability::new(0.5).unwrap()).collect())
    }
}

/// Customer work is funded; platform overhead stays on the direct provider.
#[tokio::test]
async fn customer_work_is_funded_and_overhead_stays_direct() {
    let model = Arc::new(Model::answering(|| {
        Ok(json!({"probabilities": [0.9, 0.1]}))
    }));
    let runs = Arc::new(Runs::default());
    let direct = Arc::new(Direct::default());
    let classifier = ChargedClassifier::new(
        Some(FundedModelClassifier::new(Arc::clone(&model), runs.clone())),
        Some(Arc::clone(&direct)),
    )
    .unwrap();
    let owner = usage().user;

    classifier
        .classify(usage(), &json!({}), &questions())
        .await
        .unwrap();
    classifier
        .classify(
            UsageContext::new(AiFeature::AutoModelChoice, owner),
            &json!({}),
            &questions(),
        )
        .await
        .unwrap();

    assert_eq!(model.calls.lock().unwrap().len(), 1);
    assert_eq!(runs.begun.lock().unwrap().len(), 1);
    assert_eq!(*direct.0.lock().unwrap(), 1);
}

#[test]
fn a_classifier_needs_one_of_its_halves() {
    assert!(ChargedClassifier::<Arc<Direct>, Arc<Model>>::new(None, None).is_none());
}
