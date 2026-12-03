use std::sync::Arc;

use ai_usage::{AiFeature, UsageContext, UsageEvent, UsageRecorder};
use jev::domain::{JevProvider, YesNoClassifier, YesNoQuestion};
use macro_user_id::user_id::MacroUserIdStr;
use memory::domain::models::MemoryKind;
use serde_json::{Value, json};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;

const CLEF_PATH: &str = "/accounts/acct/ai/run/@cf/cloudflare/clef-flash";

/// Prices Clef Flash and keeps nothing.
struct PricedRecorder;

impl UsageRecorder for PricedRecorder {
    fn has_price(&self, price_key: &str) -> bool {
        price_key == "clef-flash"
    }

    fn record(&self, _: UsageEvent) {}
}

fn user() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from("macro|owner@example.com".to_owned()).unwrap()
}

/// Every question answered "no", in Cloudflare's envelope.
fn clef_answer() -> ResponseTemplate {
    let answers: serde_json::Map<String, Value> = (0..64)
        .map(|index| (format!("q{index}"), json!({ "type": "noul", "noul": 0.01 })))
        .collect();
    ResponseTemplate::new(200).set_body_json(json!({
        "result": {
            "model": "clef-flash",
            "answers": answers,
            "usage": { "input_tokens": 10, "output_tokens": 0 }
        },
        "success": true,
        "errors": [],
        "messages": []
    }))
}

async fn clef_requests(server: &MockServer) -> usize {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|request| request.url.path() == CLEF_PATH)
        .count()
}

/// With only Cloudflare credentials, the memory privacy review, named
/// decisions (documentation and skills selection, Auto model choice) and
/// Auto mode choice all ask the one shared Clef Flash provider. One test, as
/// the provider is chosen once per process.
#[tokio::test]
async fn jev_memory_review_decisions_and_mode_choice_share_clef_flash() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(CLEF_PATH))
        .and(header("authorization", "Bearer cf-token"))
        .respond_with(clef_answer())
        .mount(&server)
        .await;
    let clef = jev::outbound::SystemOneJev::select(None, Some("acct"), Some("cf-token"))
        .unwrap()
        .unwrap();
    // Point the shared provider at the test server, as `select` chose it.
    assert_eq!(clef.model_id(), "clef-flash");
    assert!(jev::outbound::SystemOneJev::install_shared(Some(
        jev::outbound::SystemOneJev::clef_flash_at("acct", "cf-token", &server.uri()).unwrap()
    )));
    let recorder: Arc<dyn UsageRecorder> = Arc::new(PricedRecorder);

    // The memory privacy review, as ai_tools wires it for every host.
    ai_tools::memory::build_memory_judge(recorder.clone())
        .review(user(), MemoryKind::Explicit, "Prefers short status updates.")
        .await
        .unwrap();
    assert_eq!(clef_requests(&server).await, 1, "memory privacy review");

    // The cognition decisions route and the composer's Auto mode route both
    // build their classifier through `classifier`.
    let question = [YesNoQuestion::try_from("Does this need code?").unwrap()];
    for (expected, feature) in [
        (2, AiFeature::AgentDocumentationSelection),
        (3, AiFeature::SkillSelection),
        (4, AiFeature::AgentModeChoice),
    ] {
        let probabilities = classifier(recorder.clone())
            .unwrap()
            .expect("Clef Flash is configured")
            .classify(UsageContext::new(feature, user()), &json!("Fix the login bug"), &question)
            .await
            .unwrap();
        assert_eq!(probabilities.len(), 1);
        assert_eq!(clef_requests(&server).await, expected, "{feature:?}");
    }
    assert!(provider().unwrap().is_some());
}
