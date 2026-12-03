use super::{ACTIVITY_SUMMARY_MODEL, clean_summary, summary_params};

#[test]
fn a_count_the_model_adds_is_dropped() {
    assert_eq!(
        clean_summary("Searching your workspace (7)…").as_deref(),
        Some("Searching your workspace…")
    );
    assert_eq!(
        clean_summary("\"Creating launch checklist tasks (12)...\"").as_deref(),
        Some("Creating launch checklist tasks...")
    );
    assert_eq!(
        clean_summary("Reading the Q3 plan (2)").as_deref(),
        Some("Reading the Q3 plan")
    );
}

#[test]
fn a_line_without_a_count_is_kept() {
    assert_eq!(
        clean_summary("\nEditing the Q3 plan…\nextra").as_deref(),
        Some("Editing the Q3 plan…")
    );
    assert_eq!(clean_summary("  \n "), None);
    assert_eq!(clean_summary("(3)…"), None);
}

/// The line runs on Haiku 5.5 and sends no reasoning setting, which the
/// gateway warns is unexpected for this call.
#[test]
fn the_summary_call_is_haiku_with_no_reasoning_field() {
    assert_eq!(ACTIVITY_SUMMARY_MODEL, "anthropic/claude-haiku-5-5");
    let params = summary_params();
    let keys: Vec<&str> = params
        .as_object()
        .expect("params are an object")
        .keys()
        .map(String::as_str)
        .collect();
    assert!(!keys.iter().any(|key| key.contains("reasoning")), "{keys:?}");
    assert_eq!(params["max_tokens"], 24);
}
