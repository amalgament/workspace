use super::*;

#[tokio::test]
async fn the_marker_holds_only_inside_a_funded_scope() {
    assert!(!in_funded_scope());
    assert!(within_funded_scope(async { in_funded_scope() }).await);
    assert!(!in_funded_scope());
}

/// A background job's run id is the same for every retry of the job and
/// differs between jobs and keys.
#[test]
fn job_run_ids_are_stable_per_job() {
    let user = macro_user_id::user_id::MacroUserIdStr::try_from("macro|job@example.com".to_owned())
        .unwrap();
    let usage = || crate::UsageContext::new(crate::AiFeature::CallSummary, user.clone());
    let call = b"call-1";
    let first = usage().with_job_run("call-summary", call).request;
    assert!(first.is_some());
    assert_eq!(first, usage().with_job_run("call-summary", call).request);
    assert_ne!(first, usage().with_job_run("call-name", call).request);
    assert_ne!(
        first,
        usage().with_job_run("call-summary", b"call-2").request
    );
}
