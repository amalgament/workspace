use super::*;

fn candidates() -> Vec<String> {
    vec![
        "https://github.com/macro-inc/macro".to_owned(),
        "https://github.com/macro-inc/infra".to_owned(),
    ]
}

#[test]
fn the_user_message_carries_candidates_recent_sessions_and_the_prompt() {
    let message = user_message("rename the button", &candidates(), &[], &candidates()[0]);
    assert!(message.contains("<candidate_repositories>\nhttps://github.com/macro-inc/macro\n"));
    assert!(message.contains("<recent_sessions>\nnone\n</recent_sessions>"));
    assert!(message.contains("<prompt>\nrename the button\n</prompt>"));
    assert!(message.contains(
        "<fallback_repository>\nhttps://github.com/macro-inc/macro\n</fallback_repository>"
    ));
}

#[test]
fn the_schema_allows_only_candidate_repositories() {
    let schema = choice_schema(&candidates());
    assert_eq!(
        schema.schema["properties"]["repository"]["enum"],
        json!(candidates()),
    );
}

/// Runs that record what they were opened for and which closed. Activated
/// with no financial capability, so the call is refused before any network.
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

/// A choice is one funded run charged to the session's owner as repository
/// choice, closed once.
#[tokio::test]
async fn a_choice_is_one_funded_run_charged_to_the_owner() {
    let runs = Arc::new(Runs::default());
    let chooser = HaikuRepositoryChooser::new(Arc::new(ai_usage::NoOpUsageRecorder))
        .with_funding(Some(runs.clone()));
    let owner = MacroUserIdStr::try_from_email("owner@example.com").unwrap();

    let result = chooser
        .decide(&owner, "rename the button", &candidates(), &[], &candidates()[0])
        .await;

    assert!(result.is_err(), "the stand-in funding refuses the call");
    let begun = runs.begun.lock().unwrap();
    assert_eq!(begun.len(), 1);
    assert_eq!(begun[0].feature, ai_usage::AiFeature::AgentRepositoryChoice);
    assert_eq!(begun[0].user, owner);
    assert_eq!(*runs.closed.lock().unwrap(), 1);
}

/// Out of credit, the choice fails as admission does, so the session shows
/// its plain no-credit message; any other failure stays a failure.
#[test]
fn a_credit_refusal_is_an_admission_refusal() {
    use ai_billing::{AiAdmissionError, DenyReason};
    let no_credit = anyhow::anyhow!(
        "{}",
        agent::MeteringError::Financial(ai_usage::financial::FinancialError::InsufficientCredit)
    );
    assert_eq!(
        refusal(&no_credit)
            .downcast_current_context::<AiAdmissionError>()
            .copied(),
        Some(AiAdmissionError::Denied(DenyReason::AllowanceExhausted))
    );
    let outage = refusal(&anyhow::anyhow!("provider returned 529"));
    assert!(outage.downcast_current_context::<AiAdmissionError>().is_none());
}
