use super::*;

fn call(id: u64, label: &str, status: RecordedCallStatus) -> ExecutionActivity {
    ExecutionActivity {
        id,
        label: label.to_owned(),
        status,
        error: None,
    }
}

/// A program that counted rows in five databases caught every failed query
/// and returned zeros as a success: the receipt says five calls failed, and
/// why, so the zeros are not read as fact and the program can be fixed.
#[test]
fn a_success_past_failed_calls_says_so_and_why() {
    let mut activity = vec![call(1, "List Databases", RecordedCallStatus::Completed)];
    for id in 2..7 {
        let mut failed = call(id, "Query Databases", RecordedCallStatus::Failed);
        failed.error = Some("expected end of statement, found 1".to_owned());
        activity.push(failed);
    }
    let note = caught_failures(ExecutionStatus::Succeeded, &activity).unwrap();
    assert_eq!(
        note,
        "NOT A COMPLETE ANSWER: 5 SDK calls failed inside this program (Query Databases), \
         and it went on and succeeded, so any count, total or empty list in its result may \
         stand for a call that failed. Never report those as 0 or empty. The server said: \
         \"expected end of statement, found 1\". Fix the program and run it again."
    );
}

#[test]
fn a_clean_success_or_a_failed_run_has_no_note() {
    let clean = [call(1, "List Databases", RecordedCallStatus::Completed)];
    assert!(caught_failures(ExecutionStatus::Succeeded, &clean).is_none());
    let failed = [call(1, "Query Databases", RecordedCallStatus::Failed)];
    // The run's own error already reports a failed program.
    assert!(caught_failures(ExecutionStatus::Failed, &failed).is_none());
    let one = caught_failures(ExecutionStatus::Succeeded, &failed).unwrap();
    assert!(one.starts_with(
        "NOT A COMPLETE ANSWER: 1 SDK call failed inside this program (Query Databases)"
    ));
    assert!(one.ends_with("To see why, run it again without catching the error."));
}

/// The SDK's failure reason lands on the failed call, bounded; a started
/// call without one keeps none.
#[test]
fn a_failed_call_keeps_the_reason_the_sdk_sent() {
    let mut activity = Vec::new();
    let mut truncated = false;
    let event = |status: &str, error: Option<String>| {
        let mut value = serde_json::json!({
            "id": 7, "service": "storage", "operation": "queryDatabases", "status": status
        });
        if let Some(error) = error {
            value["error"] = error.into();
        }
        value
    };
    observe(&mut activity, &mut truncated, event("started", None));
    observe(
        &mut activity,
        &mut truncated,
        event("failed", Some("x".repeat(500))),
    );
    assert_eq!(
        activity.len(),
        1,
        "queryDatabases is in the operation catalog"
    );
    assert_eq!(activity[0].status, RecordedCallStatus::Failed);
    assert_eq!(activity[0].error.as_deref(), Some("x".repeat(200).as_str()));
    let json = serde_json::to_value(&activity[0]).unwrap();
    assert_eq!(json["error"], "x".repeat(200));
}
