use super::CreateTaskRequest;

#[test]
fn create_task_runs_duplicate_detection_unless_asked_to_skip() {
    // Existing clients send no flag and keep duplicate detection.
    let default: CreateTaskRequest =
        serde_json::from_str(r#"{"taskName":"Call the supplier"}"#).unwrap();
    assert!(!default.skip_duplicate_detection);

    // A bulk import opts out explicitly.
    let import: CreateTaskRequest =
        serde_json::from_str(r#"{"taskName":"Imported task","skipDuplicateDetection":true}"#)
            .unwrap();
    assert!(import.skip_duplicate_detection);
}
