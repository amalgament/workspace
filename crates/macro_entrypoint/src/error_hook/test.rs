use super::*;
use std::sync::Mutex;
use tracing_subscriber::layer::SubscriberExt;

static SEEN: Mutex<Vec<(String, Option<String>, Option<String>)>> = Mutex::new(Vec::new());

fn remember(event: &ErrorEvent<'_>) {
    SEEN.lock().unwrap().push((
        event.target.to_owned(),
        event.message.map(str::to_owned),
        event.alert.map(str::to_owned),
    ));
}

#[test]
fn only_error_events_reach_the_hook_without_their_other_fields() {
    let subscriber = tracing_subscriber::registry().with(ErrorHookLayer(remember));
    tracing::subscriber::with_default(subscriber, || {
        tracing::warn!("not an error");
        tracing::error!(target: "harness::x", user = "someone@example.com", "it failed");
        tracing::error!(target: "harness::y", alert = "an_alert", "alerted");
    });
    let seen = SEEN.lock().unwrap().clone();
    assert_eq!(
        seen,
        vec![
            ("harness::x".to_owned(), Some("it failed".to_owned()), None),
            (
                "harness::y".to_owned(),
                Some("alerted".to_owned()),
                Some("an_alert".to_owned())
            ),
        ]
    );
}
