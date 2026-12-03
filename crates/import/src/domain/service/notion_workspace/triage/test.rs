use super::*;

fn page(key: &str, title: &str) -> TriageItem {
    TriageItem {
        key: key.to_string(),
        kind: ImportKind::Page,
        title: title.to_string(),
        path: Vec::new(),
        children: 0,
        table: None,
    }
}

fn table(key: &str, title: &str) -> TriageItem {
    TriageItem {
        table: Some(TriageTable {
            columns: vec!["Name (title)".to_string(), "Status (status)".to_string()],
            rows: 12,
            sample_titles: vec!["Fix login".to_string()],
        }),
        kind: ImportKind::DataSource,
        ..page(key, title)
    }
}

#[test]
fn verdicts_keep_the_models_answers_and_fill_in_what_it_left_out() {
    let batch = vec![
        page("a", "Roadmap"),
        page("b", "Untitled"),
        table("c", "Bugs"),
        page("d", "Team wiki"),
    ];
    let verdicts = vec![
        Verdict {
            key: "b".to_string(),
            decision: NotionDecision::Skip,
            reason: Some("Empty page".to_string()),
            task_fields: None,
            shared: None,
            shared_reason: None,
        },
        Verdict {
            key: "c".to_string(),
            decision: NotionDecision::Tasks,
            reason: Some("A bug tracker".to_string()),
            task_fields: Some(NotionTaskFields {
                status: Some("Status".to_string()),
                ..NotionTaskFields::default()
            }),
            shared: None,
            shared_reason: None,
        },
        // Only a data source can become tasks.
        Verdict {
            key: "d".to_string(),
            decision: NotionDecision::Tasks,
            reason: None,
            task_fields: Some(NotionTaskFields::default()),
            shared: None,
            shared_reason: None,
        },
        // A key the batch never had is dropped.
        Verdict {
            key: "zz".to_string(),
            decision: NotionDecision::Skip,
            reason: None,
            task_fields: None,
            shared: None,
            shared_reason: None,
        },
    ];

    let decided = fill_missing(&batch, verdicts);

    assert_eq!(decided.len(), 4);
    assert_eq!(decided["a"].decision, NotionDecision::Copy);
    assert_eq!(
        decided["a"].reason.as_deref(),
        Some("The decision model gave no answer")
    );
    assert_eq!(decided["b"].decision, NotionDecision::Skip);
    assert_eq!(decided["c"].decision, NotionDecision::Tasks);
    assert_eq!(
        decided["c"]
            .task_fields
            .as_ref()
            .and_then(|fields| fields.status.as_deref()),
        Some("Status")
    );
    assert_eq!(decided["d"].decision, NotionDecision::Copy);
    assert_eq!(decided["d"].task_fields, None);
}

#[test]
fn the_verdict_schema_is_one_the_structured_output_validator_accepts() {
    let validator =
        agent::structured_output::validate_schema(&triage_schema(NotionSharing::Personal)).unwrap();
    let answer = serde_json::json!({
        "verdicts": [
            { "key": "c", "decision": "tasks", "reason": "A bug tracker", "taskFields": { "status": "Status" } },
            { "key": "a", "decision": "copy" }
        ]
    });
    assert!(validator.is_valid(&answer));
    let output: TriageOutput = serde_json::from_value(answer).unwrap();
    assert_eq!(output.verdicts[0].decision, NotionDecision::Tasks);
    assert!(!validator.is_valid(&serde_json::json!({
        "verdicts": [{ "key": "a", "decision": "delete" }]
    })));
}

#[test]
fn sharing_is_asked_of_the_model_only_when_the_user_left_it_to_the_model() {
    let verdict = serde_json::json!({
        "verdicts": [{ "key": "a", "decision": "copy" }]
    });
    let with_sharing = serde_json::json!({
        "verdicts": [{ "key": "a", "decision": "copy", "shared": true, "sharedReason": "The team wiki" }]
    });
    let personal =
        agent::structured_output::validate_schema(&triage_schema(NotionSharing::Team)).unwrap();
    let ai = agent::structured_output::validate_schema(&triage_schema(NotionSharing::Ai)).unwrap();

    assert!(personal.is_valid(&verdict));
    assert!(
        !personal.is_valid(&with_sharing),
        "sharing is the user's when they chose it"
    );
    assert!(
        !ai.is_valid(&verdict),
        "every verdict says whether to share"
    );
    assert!(ai.is_valid(&with_sharing));
    assert!(triage_system(NotionSharing::Ai).contains(TRIAGE_SHARING));
    assert!(!triage_system(NotionSharing::Personal).contains(TRIAGE_SHARING));

    let parsed: TriageOutput = serde_json::from_value(with_sharing).unwrap();
    assert_eq!(parsed.verdicts[0].shared, Some(true));
    assert_eq!(
        parsed.verdicts[0].shared_reason.as_deref(),
        Some("The team wiki")
    );
}

/// Answers every batch with `answer`, counting the calls and whether each
/// ran inside an activated (funded) scope.
struct Answering {
    answer: fn() -> anyhow::Result<Vec<Verdict>>,
    calls: std::sync::Mutex<Vec<bool>>,
}

impl DecisionModel for Answering {
    fn decide_batch<'a>(
        &'a self,
        _: &'a [TriageItem],
        _: ImportSource,
        _: NotionSharing,
        _: ai_usage::UsageContext,
    ) -> BoxFuture<'a, anyhow::Result<Vec<Verdict>>> {
        self.calls
            .lock()
            .unwrap()
            .push(agent::MeteringContext::current().is_some());
        let answer = (self.answer)();
        async move { answer }.boxed()
    }
}

fn usage() -> ai_usage::UsageContext {
    let owner =
        macro_user_id::user_id::MacroUserIdStr::try_from_email("owner@example.com").unwrap();
    ai_usage::UsageContext::new(ai_usage::AiFeature::Import, owner)
}

async fn triage(
    admitted: fn() -> anyhow::Result<()>,
    answer: fn() -> anyhow::Result<Vec<Verdict>>,
) -> Vec<Result<HashMap<String, Verdict>, TriageRefused>> {
    let model = Answering {
        answer,
        calls: Default::default(),
    };
    let items = vec![page("a", "Roadmap")];
    decide(
        &items,
        ImportSource::Notion,
        NotionSharing::Personal,
        || async move { admitted() },
        &model,
        usage(),
    )
    .collect()
    .await
}

fn credit_refusal() -> anyhow::Result<Vec<Verdict>> {
    Err(anyhow::anyhow!(
        "{}",
        agent::MeteringError::Financial(ai_usage::financial::FinancialError::InsufficientCredit)
    ))
}

/// A batch refused for want of credit stops the plan with the plain reason;
/// it is never copied as it is.
#[tokio::test]
async fn a_credit_refusal_stops_triage_instead_of_copying() {
    let refused = triage(|| Ok(()), credit_refusal).await;
    assert_eq!(refused, vec![Err(TriageRefused::NoCredit)]);
    assert!(TriageRefused::NoCredit.to_string().starts_with("There isn't enough credit"));

    let limit = triage(
        || Ok(()),
        || {
            Err(anyhow::anyhow!(
                "{}",
                agent::MeteringError::Financial(
                    ai_usage::financial::FinancialError::SpendLimitReached
                )
            ))
        },
    )
    .await;
    assert_eq!(limit, vec![Err(TriageRefused::SpendLimitReached)]);

    let denied = triage(
        || {
            Err(ai_billing::AiAdmissionError::Denied(
                ai_billing::DenyReason::AllowanceExhausted,
            )
            .into())
        },
        || panic!("an unadmitted batch asked the model"),
    )
    .await;
    assert_eq!(denied, vec![Err(TriageRefused::NoCredit)]);
}

/// An outage still falls back to copying, so planning never fails because
/// the model was down.
#[tokio::test]
async fn an_outage_still_copies_as_it_is() {
    let copied = triage(|| Ok(()), || Err(anyhow::anyhow!("provider returned 529"))).await;
    let [Ok(verdicts)] = copied.as_slice() else {
        panic!("{copied:?}");
    };
    assert_eq!(verdicts["a"].decision, NotionDecision::Copy);
}

/// Runs that record what they were opened for and which closed.
#[derive(Default)]
struct Runs {
    begun: std::sync::Mutex<Vec<ai_usage::UsageContext>>,
    closed: std::sync::Mutex<usize>,
}

impl agent::FundedRuns for Runs {
    fn begin(&self, usage: ai_usage::UsageContext) -> agent::MeteringContext {
        self.begun.lock().unwrap().push(usage.clone());
        agent::MeteringContext::new(
            ai_usage::financial::FinancialMode::Activated,
            ai_usage::financial::FinancialCapability::Unavailable,
            usage,
            vec![],
        )
    }

    fn close(&self, _: ai_usage::financial::RunId) -> agent::CloseFuture<'_> {
        *self.closed.lock().unwrap() += 1;
        Box::pin(async { Ok(()) })
    }

    fn renew(&self, _: ai_usage::financial::RunId) -> agent::CloseFuture<'_> {
        Box::pin(async { Ok(()) })
    }

    fn is_closed(&self, _: ai_usage::financial::RunId) -> agent::ClosedFuture<'_> {
        Box::pin(async { Ok(false) })
    }
}

/// The production model runs each batch as one funded run charged to the
/// person importing, closed once.
#[tokio::test]
async fn each_batch_is_one_funded_run_charged_to_the_importer() {
    let runs = std::sync::Arc::new(Runs::default());
    let model = ModelTriage {
        recorder: std::sync::Arc::new(ai_usage::NoOpUsageRecorder),
        model: agent::PredefinedModel::Fast,
        funding: Some(runs.clone()),
    };

    // The stand-in funding refuses the call itself, after the run opened.
    let result = model
        .decide_batch(
            &[page("a", "Roadmap")],
            ImportSource::Notion,
            NotionSharing::Personal,
            usage(),
        )
        .await;

    assert!(result.is_err());
    let begun = runs.begun.lock().unwrap();
    assert_eq!(begun.len(), 1);
    assert_eq!(begun[0].feature, ai_usage::AiFeature::Import);
    assert_eq!(begun[0].user, usage().user);
    assert_eq!(*runs.closed.lock().unwrap(), 1);
}

/// A page the fallback session could not import for want of credit says so
/// in plain words.
#[test]
fn a_page_refused_for_credit_says_so() {
    let refused = credit_refusal().unwrap_err();
    assert_eq!(
        crate::domain::service::admission::failure_reason(&refused),
        agent::TurnFailureHint::NoCredit.message()
    );
}
