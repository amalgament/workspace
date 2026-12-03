use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use agent::{CloseFuture, ClosedFuture, FundedRuns, MeteringContext};
use ai_billing::{AdmissionFuture, AiAdmissionError, AiAdmissionService, DenyReason};
use ai_usage::financial::{FinancialCapability, FinancialMode, RunId};

use super::*;

/// Admission that answers as set.
struct Admission {
    allow: bool,
}

impl AiAdmissionService for Admission {
    fn admit<'a>(
        &'a self,
        _user: &'a MacroUserIdStr<'_>,
        feature: ai_usage::AiFeature,
    ) -> AdmissionFuture<'a> {
        assert_eq!(feature, ai_usage::AiFeature::Import);
        let allow = self.allow;
        Box::pin(async move {
            if allow {
                Ok(())
            } else {
                Err(AiAdmissionError::Denied(DenyReason::AllowanceExhausted))
            }
        })
    }
}

/// Records whether the model was asked, and from inside a funded run.
#[derive(Default)]
struct Model {
    calls: AtomicUsize,
    funded: Mutex<Vec<bool>>,
}

#[async_trait::async_trait]
impl Completion for Model {
    async fn complete(
        &self,
        _user: &MacroUserIdStr<'static>,
        _system: &str,
        _prompt: &str,
        _schema: Value,
        _usage: ai_usage::UsageContext,
    ) -> anyhow::Result<Value> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.funded
            .lock()
            .unwrap()
            .push(MeteringContext::current().is_some());
        Ok(json!({ "resources": [] }))
    }
}

#[derive(Default)]
struct Runs {
    begun: AtomicUsize,
    closed: Mutex<Vec<RunId>>,
}

impl FundedRuns for Runs {
    fn begin(&self, usage: ai_usage::UsageContext) -> MeteringContext {
        self.begun.fetch_add(1, Ordering::SeqCst);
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

fn user() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from("macro|owner@example.com".to_owned()).unwrap()
}

async fn propose(model: &FundedMappingModel) -> Result<Value, MappingModelError> {
    model
        .propose(&user(), Uuid::now_v7(), "system", "prompt", json!({}))
        .await
}

/// An organization without credits is refused at admission: no funded run
/// is opened and no model is called.
#[tokio::test]
async fn no_credits_means_no_model_call() {
    let completion = Arc::new(Model::default());
    let runs = Arc::new(Runs::default());
    let model = FundedMappingModel {
        admission: Arc::new(Admission { allow: false }),
        funding: Some(runs.clone()),
        completion: completion.clone(),
    };

    let refused = propose(&model).await;

    assert!(matches!(refused, Err(MappingModelError::Refused(_))));
    assert_eq!(completion.calls.load(Ordering::SeqCst), 0);
    assert_eq!(runs.begun.load(Ordering::SeqCst), 0);
}

/// Without prepaid funding the proposal is refused too, never run unfunded.
#[tokio::test]
async fn no_funding_means_no_model_call() {
    let completion = Arc::new(Model::default());
    let model = FundedMappingModel {
        admission: Arc::new(Admission { allow: true }),
        funding: None,
        completion: completion.clone(),
    };

    let refused = propose(&model).await;

    assert!(matches!(refused, Err(MappingModelError::Refused(_))));
    assert_eq!(completion.calls.load(Ordering::SeqCst), 0);
}

/// An admitted proposal asks the model once, inside one funded run that is
/// closed afterwards.
#[tokio::test]
async fn an_admitted_proposal_runs_inside_a_funded_run() {
    let completion = Arc::new(Model::default());
    let runs = Arc::new(Runs::default());
    let model = FundedMappingModel {
        admission: Arc::new(Admission { allow: true }),
        funding: Some(runs.clone()),
        completion: completion.clone(),
    };

    propose(&model).await.unwrap();

    assert_eq!(completion.calls.load(Ordering::SeqCst), 1);
    assert_eq!(*completion.funded.lock().unwrap(), vec![true]);
    assert_eq!(runs.begun.load(Ordering::SeqCst), 1);
    assert_eq!(runs.closed.lock().unwrap().len(), 1);
}

/// A sampled record is cut to 50 keys per object and four levels deep
/// before it reaches the prompt.
#[test]
fn samples_are_capped_in_width_and_depth() {
    let wide: serde_json::Map<String, Value> = (0..80)
        .map(|index| (format!("k{index:02}"), json!(index)))
        .collect();
    let deep = json!({ "a": { "b": { "c": { "d": { "e": "too deep" } } } } });

    let shortened_wide = shorten(&Value::Object(wide));
    let shortened_deep = shorten(&deep);

    assert_eq!(shortened_wide.as_object().unwrap().len(), 50);
    assert_eq!(shortened_deep["a"]["b"]["c"]["d"], json!("…"));
}
