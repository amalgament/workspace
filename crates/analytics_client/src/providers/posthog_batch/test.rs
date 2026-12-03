use super::*;
use serde_json::json;

#[test]
fn batch_goes_to_the_hosts_batch_path() {
    assert_eq!(
        batch_url("https://us.i.posthog.com/"),
        "https://us.i.posthog.com/batch/"
    );
    assert_eq!(
        batch_url("https://us.i.posthog.com"),
        "https://us.i.posthog.com/batch/"
    );
}

#[test]
fn batch_body_carries_the_key_and_events() {
    let events = vec![json!({ "event": "a", "distinct_id": "u_1", "properties": {} })];
    assert_eq!(
        batch_body("phc_test", events.clone()),
        json!({ "api_key": "phc_test", "batch": events })
    );
}
