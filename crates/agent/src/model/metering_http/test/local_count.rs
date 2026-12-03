//! A large prompt for a model whose vendor publishes its tokenizer is
//! counted locally and the count logged against the billed prompt; the
//! count never changes the hold. Every other model has no local count.

use super::account::Events;
use super::*;
use crate::model::gateway::Gateway;
use crate::model::metering::ModelLimits;
use crate::model::prompt_count::LocalTokenizer;
use tracing_subscriber::layer::SubscriberExt as _;

/// A route carrying a probed 20,000-token window: a cheap prompt whose bytes
/// are over it is held for the window.
struct ProbedWindow;
impl crate::model::gateway::GatewayRoutes for ProbedWindow {
    fn route<'a>(&'a self, _id: &'a str) -> crate::model::gateway::RouteFuture<'a> {
        Box::pin(async move {
            Some(crate::model::gateway::GatewayRoute {
                providers: vec!["baseten".to_owned()],
                zdr: true,
                limits: Some(ModelLimits {
                    context_window: 20_000,
                    max_output: 10,
                    long_tier_threshold: None,
                    held_window: Some(20_000),
                }),
            })
        })
    }
}

/// About 36,000 bytes of English prose for `model`: over its 1,000-token
/// funded ceiling by bytes, so it is counted.
fn prose(model: &str) -> Value {
    json!({
        "model": model,
        "max_tokens": 50,
        "system": "be brief",
        "tools": [{"name": "lookup", "input_schema": {"type": "object"}}],
        "messages": [{"role": "user", "content":
            "The team reviewed the quarterly numbers and agreed to ship the billing change next week. ".repeat(400)}],
    })
}

/// Send `prose(model)` funded, the provider answering `response`; returns
/// the journal and every event logged.
async fn send(model: &str, response: &'static [u8]) -> (Arc<Journal>, Vec<String>) {
    let events = Events::default();
    let _guard =
        tracing::subscriber::set_default(tracing_subscriber::registry().with(events.clone()));
    let journal = Arc::new(Journal {
        prompt_rate: Some(300_000),
        ..Journal::default()
    });
    let client = MeteredHttpClient::new(
        Transport::new(Bytes::from_static(response)),
        "anthropic",
        WireProtocol::Anthropic,
    )
    .with_gateway(Gateway::VercelAnthropic)
    .with_gateway_routes(Arc::new(ProbedWindow));
    let any = ProviderSupport {
        model: ProviderModel::new("vercel", ProviderSupport::ANY_MODEL).unwrap(),
        protocol: WireProtocol::Anthropic,
        input_token_ceiling: 1_000,
        output_token_ceiling: 20,
        zero_usage_is_missing: true,
        counted_on_gateway: false,
        long_tier_threshold: None,
    };
    let scope = MeteringContext::new(
        FinancialMode::Activated,
        FinancialCapability::Available(journal.clone()),
        UsageContext::system(AiFeature::Chat),
        vec![any],
    );
    let request = Request::builder()
        .uri("https://ai-gateway.vercel.sh/v1/messages")
        .header("x-api-key", "gateway-key")
        .header("anthropic-version", "2023-06-01")
        .body(Bytes::from(prose(model).to_string()))
        .unwrap();
    scope.scope(client.send::<_, Bytes>(request)).await.unwrap();
    let logged = events.0.lock().unwrap().clone();
    (journal, logged)
}

const BILLED_15: &[u8] = br#"{"id":"msg-1","content":[{"text":"ok"}],"usage":{"input_tokens":10,"output_tokens":5,"cache_read_input_tokens":2,"cache_creation_input_tokens":3}}"#;
const BILLED_900K: &[u8] = br#"{"id":"msg-1","content":[{"text":"ok"}],"usage":{"input_tokens":900000,"output_tokens":5,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}"#;

/// DeepSeek V4.1 Flash and Mistral Large 4: the prompt is counted, the hold
/// is the window it was before the count, and settlement logs the count,
/// its bound and the billed prompt (10 + 2 + 3).
#[tokio::test]
async fn a_counted_prompt_is_logged_against_its_bill_and_leaves_the_hold() {
    for (model, tokenizer) in [
        (
            "deepseek/deepseek-v4.1-flash-1017",
            LocalTokenizer::DeepSeekV41Flash1017,
        ),
        ("mistral/mistral-large-4", LocalTokenizer::MistralLarge4),
    ] {
        let (journal, events) = send(model, BILLED_15).await;
        assert_eq!(
            journal.begins.lock().unwrap()[0].token_budget.input(),
            20_000,
            "{model}"
        );
        let count = tokenizer.count(&prose(model)).unwrap();
        let line = format!(
            "INFO message=local prompt count against the billed prompt model=\"{model}\" counted_prompt_tokens={} bound_prompt_tokens={} billed_prompt_tokens=15",
            count.tokens, count.bound
        );
        assert!(
            events.iter().any(|event| event.starts_with(&line)),
            "{model}: {events:?}"
        );
    }
}

/// A bill over the count's bound pages.
#[tokio::test]
async fn a_bill_over_the_counts_bound_is_logged_at_error() {
    let (_, events) = send("deepseek/deepseek-v4.1-flash-1017", BILLED_900K).await;
    assert!(
        events.iter().any(|event| event.starts_with("ERROR")
            && event.contains("alert=\"ai_prompt_over_local_count\"")
            && event.contains("billed_prompt_tokens=900000")),
        "{events:?}"
    );
}

/// GPT-6 (no published tokenizer) and MiniMax M3 (license not cleared) are
/// not counted: the same call runs as before with no local count logged.
#[tokio::test]
async fn a_model_without_a_verified_tokenizer_is_not_counted() {
    for model in ["openai/gpt-6.2-sol", "minimax/minimax-m3"] {
        let (journal, events) = send(model, BILLED_15).await;
        assert_eq!(
            journal.begins.lock().unwrap()[0].token_budget.input(),
            20_000,
            "{model}"
        );
        assert!(
            !events
                .iter()
                .any(|event| event.contains("counted_prompt_tokens")),
            "{model}: {events:?}"
        );
    }
}
