//! A funded prompt bound for Vercel, large by its bytes, is measured on
//! Vercel's own count endpoint with the gateway key and held for its count
//! with a margin: exact for a listed Claude model, an estimate for anything
//! else. A prompt that cannot be counted is held for its bytes or window,
//! never refused for its size. Nothing on this route goes to Anthropic
//! directly.

use super::*;
use crate::model::gateway::Gateway;
use crate::model::metering::ModelLimits;

const GATEWAY_KEY: &str = "gateway-key";
const COUNT_URL: &str = "https://ai-gateway.vercel.sh/v1/messages/count_tokens";

/// A Vercel client whose routes allow every model.
fn gateway_client(transport: &Transport, gateway: Gateway) -> MeteredHttpClient<Transport> {
    MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic)
        .with_gateway(gateway)
        .with_gateway_routes(Arc::new(HaikuFive))
}

fn support(provider: &str, model: &str, ceiling: u64, counted_on_gateway: bool) -> ProviderSupport {
    ProviderSupport {
        model: ProviderModel::new(provider, model).unwrap(),
        protocol: WireProtocol::Anthropic,
        input_token_ceiling: ceiling,
        output_token_ceiling: 20,
        zero_usage_is_missing: true,
        counted_on_gateway,
        long_tier_threshold: None,
    }
}

/// An exact profile for `model` ahead of the all-model Vercel profile, as
/// the funded profiles are laid out.
fn scope(
    journal: &Arc<Journal>,
    model: &str,
    ceiling: u64,
    counted_on_gateway: bool,
) -> MeteringContext {
    MeteringContext::new(
        FinancialMode::Activated,
        FinancialCapability::Available(journal.clone()),
        UsageContext::system(AiFeature::Chat),
        vec![
            support("vercel", model, ceiling, counted_on_gateway),
            support("vercel", ProviderSupport::ANY_MODEL, ceiling, false),
        ],
    )
}

/// A request rig would send to Vercel: the gateway key and Anthropic headers.
fn large(model: &str, bytes: usize) -> Request<Bytes> {
    let body = json!({
        "model": model,
        "max_tokens": 50,
        "system": "be brief",
        "tools": [{"name": "lookup", "input_schema": {"type": "object"}}],
        "messages": [{"role": "user", "content": "x".repeat(bytes)}],
    });
    Request::builder()
        .uri("https://ai-gateway.vercel.sh/v1/messages")
        .header("x-api-key", GATEWAY_KEY)
        .header("anthropic-version", "2023-06-01")
        .body(Bytes::from(body.to_string()))
        .unwrap()
}

fn counting(count: &'static [u8]) -> Transport {
    let transport = Transport::new(anthropic_response());
    transport
        .remaining
        .lock()
        .unwrap()
        .push_back(Bytes::from_static(count));
    transport
}

/// Vercel's exact count answer of `tokens`.
fn exact_answer(tokens: u64) -> Bytes {
    Bytes::from(format!(
        r#"{{"input_tokens":{tokens},"provider_metadata":{{"gateway":{{"countTokens":{{"estimated":false}}}}}}}}"#
    ))
}

/// A transport answering the count with `answer`, then the provider.
fn answering(answer: Bytes) -> Transport {
    let transport = Transport::new(anthropic_response());
    transport.remaining.lock().unwrap().push_back(answer);
    transport
}

/// Bytes of a prompt over [`crate::COUNT_ABOVE_TOKENS`], so it is counted.
const LARGE: usize = 30_000;

/// The held prompt of a 5,000-token exact count: x 1.02 + 64.
const HELD_EXACT: u64 = 5_164;
/// The held prompt of a 8,000-token estimate (over the estimate floor of
/// one token per five bytes for a [`LARGE`] prompt): x 1.30 + 4,160.
const HELD_ESTIMATE: u64 = 14_560;

async fn refusal(
    client: MeteredHttpClient<Transport>,
    scope: MeteringContext,
    request: Request<Bytes>,
) -> String {
    match scope.scope(client.send::<_, Bytes>(request)).await {
        Ok(_) => panic!("the prompt must be refused"),
        Err(error) => format!("{error:?}"),
    }
}

/// Counted on the gateway's own count endpoint, under Vercel's model id and
/// with the gateway key as a bearer token, then held at the exact margin and
/// sent to Vercel. Nothing goes to Anthropic directly, no `x-api-key` header
/// is sent, and the count carries no `providerOptions`, which the count
/// endpoint rejects.
#[tokio::test]
async fn a_large_vercel_claude_prompt_is_counted_on_the_gateway_and_held_at_its_count() {
    for wire_model in ["claude-haiku-4-5", "anthropic/claude-haiku-4.5"] {
        let journal = Arc::new(Journal::default());
        let transport = answering(exact_answer(5_000));
        let client = gateway_client(&transport, Gateway::VercelAnthropic);
        scope(&journal, "anthropic/claude-haiku-4.5", 200_000, true)
            .scope(client.send::<_, Bytes>(large(wire_model, LARGE)))
            .await
            .unwrap();

        assert_eq!(transport.calls.load(Ordering::SeqCst), 2, "{wire_model}");
        let uris = transport.uris.lock().unwrap();
        assert_eq!(uris[0], COUNT_URL);
        assert_eq!(uris[1], "https://ai-gateway.vercel.sh/v1/messages");
        let bodies = transport.bodies.lock().unwrap();
        assert!(uris.iter().all(|uri| !uri.contains("api.anthropic.com")));
        assert_eq!(bodies[0]["model"], "anthropic/claude-haiku-4.5");
        for same in ["messages", "system", "tools"] {
            assert_eq!(bodies[0][same], bodies[1][same], "{same}");
        }
        assert!(bodies[0].get("max_tokens").is_none());
        assert!(bodies[0].get("providerOptions").is_none());
        assert!(bodies[1].get("providerOptions").is_some());
        assert_eq!(bodies[1]["model"], "anthropic/claude-haiku-4.5");
        let headers = transport.headers.lock().unwrap();
        assert_eq!(headers[0]["authorization"], format!("Bearer {GATEWAY_KEY}"));
        assert!(headers[0]["authorization"].is_sensitive());
        assert!(headers[0].get("x-api-key").is_none());
        assert_eq!(headers[0]["anthropic-version"], "2023-06-01");
        assert_eq!(headers[1]["authorization"], format!("Bearer {GATEWAY_KEY}"));
        assert!(headers[1].get("x-api-key").is_none());
        let begins = journal.begins.lock().unwrap();
        assert_eq!(begins.len(), 1);
        assert_eq!(begins[0].token_budget.input(), HELD_EXACT);
        assert_eq!(
            begins[0].model,
            ProviderModel::new("vercel", "anthropic/claude-haiku-4.5").unwrap()
        );
    }
}

/// A prompt under the count threshold by its bytes is not counted, so a
/// count endpoint that is failing can never refuse a small prompt ("say hi"
/// once got "too long" when every count failed): it is held for its bytes.
#[tokio::test]
async fn a_small_vercel_prompt_is_not_counted() {
    let journal = Arc::new(Journal::default());
    let transport = Transport::new(anthropic_response());
    let client = gateway_client(&transport, Gateway::VercelAnthropic);
    scope(&journal, "anthropic/claude-haiku-4.5", 200_000, true)
        .scope(client.send::<_, Bytes>(large("claude-haiku-4-5", 2_000)))
        .await
        .unwrap();
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);
    assert_ne!(transport.uris.lock().unwrap()[0], COUNT_URL);
    let held = journal.begins.lock().unwrap()[0].token_budget.input();
    assert!(held > 2_000 && held < 10_000, "{held}");
}

/// A request that carries no gateway key is not counted (the count would
/// need the key) and the gateway refuses it unsent.
#[tokio::test]
async fn without_a_gateway_key_a_large_vercel_prompt_is_not_counted() {
    let journal = Arc::new(Journal::default());
    let transport = answering(exact_answer(5_000));
    let client = gateway_client(&transport, Gateway::VercelAnthropic);
    let (mut parts, body) = large("claude-haiku-4-5", LARGE).into_parts();
    parts.headers.remove("x-api-key");
    let error = refusal(
        client,
        scope(&journal, "anthropic/claude-haiku-4.5", 200_000, true),
        Request::from_parts(parts, body),
    )
    .await;
    assert!(error.contains("NoKey"), "{error}");
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0, "nothing sent");
}

/// A Claude model whose profile is not marked as counted on the gateway
/// (the all-model profile), and any other vendor's model even if wrongly
/// marked, is counted but held as an estimate, whatever the answer says:
/// only Claude's gateway count was checked against what the gateway bills.
#[tokio::test]
async fn an_unmarked_or_non_claude_count_is_held_as_an_estimate() {
    for (profile, wire_model, marked) in [
        // The exact profile is for another model, so the all-model one covers.
        ("anthropic/claude-opus-5.5", "claude-haiku-4-5", true),
        ("openai/gpt-5.5", "openai/gpt-5.5", false),
        ("openai/gpt-5.5", "openai/gpt-5.5", true),
    ] {
        let journal = Arc::new(Journal::default());
        let transport = answering(exact_answer(8_000));
        let client = gateway_client(&transport, Gateway::VercelAnthropic);
        scope(&journal, profile, 200_000, marked)
            .scope(client.send::<_, Bytes>(large(wire_model, LARGE)))
            .await
            .unwrap();
        assert_eq!(transport.calls.load(Ordering::SeqCst), 2, "{wire_model}");
        assert_eq!(transport.uris.lock().unwrap()[0], COUNT_URL);
        assert_eq!(
            journal.begins.lock().unwrap()[0].token_budget.input(),
            HELD_ESTIMATE,
            "{wire_model}"
        );
    }
}

/// A Claude count Vercel marks as an estimate, or does not mark exact, is
/// held at the estimate margin.
#[tokio::test]
async fn a_claude_count_not_marked_exact_is_held_as_an_estimate() {
    let answers: [&'static [u8]; 6] = [
        br#"{"input_tokens":8000,"providerMetadata":{"gateway":{"countTokens":{"estimated":true}}}}"#,
        br#"{"input_tokens":8000,"provider_metadata":{"gateway":{"countTokens":{"estimated":true}}}}"#,
        // No marker at all, or one that is not the boolean false.
        br#"{"input_tokens":8000}"#,
        br#"{"input_tokens":8000,"provider_metadata":{"gateway":{"countTokens":{}}}}"#,
        br#"{"input_tokens":8000,"provider_metadata":{"gateway":{"countTokens":{"estimated":"false"}}}}"#,
        br#"{"input_tokens":8000,"provider_metadata":{"gateway":{"countTokens":{"estimated":null}}}}"#,
    ];
    for answer in answers {
        let journal = Arc::new(Journal::default());
        let transport = counting(answer);
        let client = gateway_client(&transport, Gateway::VercelAnthropic);
        scope(&journal, "anthropic/claude-haiku-4.5", 200_000, true)
            .scope(client.send::<_, Bytes>(large("claude-haiku-4-5", LARGE)))
            .await
            .unwrap();
        let answer = String::from_utf8_lossy(answer);
        assert_eq!(transport.calls.load(Ordering::SeqCst), 2, "{answer}");
        assert_eq!(
            journal.begins.lock().unwrap()[0].token_budget.input(),
            HELD_ESTIMATE,
            "{answer}"
        );
    }
}

/// An estimate is believed only at one token per five counted bytes or
/// more: under it (a [`LARGE`] prompt estimated at about bytes / 6) the
/// prompt is held for its bytes; at about bytes / 4 it is held at the
/// estimate margin. An exact Claude count keeps the one-per-16 floor: at
/// about bytes / 10 it still counts.
#[tokio::test]
async fn an_estimate_under_one_token_per_five_bytes_holds_the_bytes() {
    let estimated = |tokens: u64| {
        Bytes::from(format!(
            r#"{{"input_tokens":{tokens},"provider_metadata":{{"gateway":{{"countTokens":{{"estimated":true}}}}}}}}"#
        ))
    };
    for (answer, held) in [
        (estimated(5_000), None),
        (estimated(8_000), Some(8_000 * 130 / 100 + 4_160)),
        (exact_answer(3_000), Some(3_000 * 102 / 100 + 64)),
    ] {
        let journal = Arc::new(Journal::default());
        let transport = answering(answer);
        let client = gateway_client(&transport, Gateway::VercelAnthropic);
        scope(&journal, "anthropic/claude-haiku-4.5", 200_000, true)
            .scope(client.send::<_, Bytes>(large("claude-haiku-4-5", LARGE)))
            .await
            .unwrap();
        assert_eq!(transport.calls.load(Ordering::SeqCst), 2);
        let input = journal.begins.lock().unwrap()[0].token_budget.input();
        match held {
            Some(held) => assert_eq!(input, held),
            None => assert!(input > LARGE as u64, "{input}"),
        }
    }
}

/// A count that fails or answers without a number is no count: the prompt
/// still runs, held for its bytes. The count request itself failing is the
/// same.
#[tokio::test]
async fn a_failed_vercel_count_holds_the_bytes() {
    let answers: [&'static [u8]; 2] = [br#"{"error":"overloaded"}"#, b"not json"];
    for answer in answers {
        let journal = Arc::new(Journal::default());
        let transport = counting(answer);
        let client = gateway_client(&transport, Gateway::VercelAnthropic);
        scope(&journal, "anthropic/claude-haiku-4.5", 200_000, true)
            .scope(client.send::<_, Bytes>(large("claude-haiku-4-5", LARGE)))
            .await
            .unwrap();
        assert_eq!(
            transport.calls.load(Ordering::SeqCst),
            2,
            "count, then Vercel"
        );
        assert_eq!(transport.uris.lock().unwrap()[0], COUNT_URL);
        assert!(journal.begins.lock().unwrap()[0].token_budget.input() > LARGE as u64);
    }

    // The count request itself fails, and so would the provider's: the
    // transport fails every call. Nothing is held past the count.
    let journal = Arc::new(Journal::default());
    let mut transport = Transport::new(anthropic_response());
    transport.fail = true;
    let client = gateway_client(&transport, Gateway::VercelAnthropic);
    let result = scope(&journal, "anthropic/claude-haiku-4.5", 200_000, true)
        .scope(client.send::<_, Bytes>(large("claude-haiku-4-5", LARGE)))
        .await;
    assert!(result.is_err());
    assert_eq!(
        transport.calls.load(Ordering::SeqCst),
        2,
        "count, then Vercel"
    );
    assert!(journal.begins.lock().unwrap()[0].token_budget.input() > LARGE as u64);
}

/// A count over the bytes is held at the bytes: a count never raises a
/// hold past what the prompt can be.
#[tokio::test]
async fn a_vercel_count_over_the_bytes_is_held_at_the_bytes() {
    let journal = Arc::new(Journal::default());
    let transport = answering(exact_answer(1_000_000));
    let client = gateway_client(&transport, Gateway::VercelAnthropic);
    scope(&journal, "anthropic/claude-haiku-4.5", 200_000, true)
        .scope(client.send::<_, Bytes>(large("claude-haiku-4-5", LARGE)))
        .await
        .unwrap();
    assert_eq!(transport.calls.load(Ordering::SeqCst), 2);
    let held = journal.begins.lock().unwrap()[0].token_budget.input();
    assert!(held > LARGE as u64 && held < 40_000, "{held}");
}

/// OpenRouter calls are never counted: held for their bytes, never the
/// profile's smaller `input_token_ceiling`.
#[tokio::test]
async fn a_large_openrouter_prompt_is_held_uncounted() {
    let journal = Arc::new(Journal::default());
    let transport = answering(exact_answer(5_000));
    let client = gateway_client(&transport, Gateway::OpenRouterAnthropic);
    let scope = MeteringContext::new(
        FinancialMode::Activated,
        FinancialCapability::Available(journal.clone()),
        UsageContext::system(AiFeature::Chat),
        vec![support(
            "openrouter",
            "anthropic/claude-haiku-4.5",
            20_000,
            true,
        )],
    );
    scope
        .scope(client.send::<_, Bytes>(large("claude-haiku-4-5", LARGE)))
        .await
        .unwrap();
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1, "no count");
    assert_ne!(transport.uris.lock().unwrap()[0], COUNT_URL);
    assert!(journal.begins.lock().unwrap()[0].token_budget.input() > LARGE as u64);
}

/// A count answered with an error status is no count, even when its body
/// carries a number (a rate limit or overload page): the prompt is held for
/// its bytes, never for the number. Without the status check a 429 body
/// with a small `input_tokens` would hold a large prompt short.
#[tokio::test]
async fn a_vercel_count_with_an_error_status_is_no_count() {
    for status in [429_u16, 500, 529] {
        let journal = Arc::new(Journal::default());
        let transport = answering(exact_answer(5_000));
        transport.statuses.lock().unwrap().push_back(status);
        let client = gateway_client(&transport, Gateway::VercelAnthropic);
        scope(&journal, "anthropic/claude-haiku-4.5", 200_000, true)
            .scope(client.send::<_, Bytes>(large("claude-haiku-4-5", LARGE)))
            .await
            .unwrap();
        assert_eq!(transport.calls.load(Ordering::SeqCst), 2, "{status}");
        assert_eq!(transport.uris.lock().unwrap()[0], COUNT_URL);
        assert!(
            journal.begins.lock().unwrap()[0].token_budget.input() > LARGE as u64,
            "{status}"
        );
    }
}

const HAIKU: &str = "anthropic/claude-haiku-4.5";
/// The id rig sends for the model, before the gateway renames it.
const HAIKU_DIRECT: &str = "claude-haiku-4-5";

/// A counting Vercel client and scope for Claude Haiku 4.5.
fn haiku(
    transport: &Transport,
    journal: &Arc<Journal>,
) -> (MeteredHttpClient<Transport>, MeteringContext) {
    (
        gateway_client(transport, Gateway::VercelAnthropic),
        scope(journal, HAIKU, 200_000, true),
    )
}

/// `large` with extra top-level fields.
fn large_with(extra: Value) -> Request<Bytes> {
    let (parts, body) = large(HAIKU_DIRECT, LARGE).into_parts();
    let mut body: Value = serde_json::from_slice(&body).unwrap();
    for (field, value) in extra.as_object().unwrap() {
        body[field] = value.clone();
    }
    Request::from_parts(parts, Bytes::from(body.to_string()))
}

/// The streaming send the agent loop uses counts the same way: one count on
/// Vercel, then the stream from Vercel, held at the count.
#[tokio::test]
async fn the_streaming_path_counts_before_it_streams() {
    let journal = Arc::new(Journal::default());
    let sse = concat!(
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg\",\"usage\":{\"input_tokens\":500,\"output_tokens\":1}}}\n\n",
        "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":7}}\n\n",
        "data: {\"type\":\"message_stop\"}\n\n"
    );
    let transport = Transport::new(sse);
    transport
        .remaining
        .lock()
        .unwrap()
        .push_back(exact_answer(5_000));
    let (client, scope) = haiku(&transport, &journal);
    scope
        .scope(async {
            let mut body = client
                .send_streaming(large(HAIKU_DIRECT, LARGE))
                .await
                .unwrap()
                .into_body();
            while body.next().await.is_some() {}
        })
        .await;
    assert_eq!(transport.calls.load(Ordering::SeqCst), 2);
    let uris = transport.uris.lock().unwrap();
    assert_eq!(uris[0], COUNT_URL);
    assert_eq!(uris[1], "https://ai-gateway.vercel.sh/v1/messages");
    assert_eq!(transport.bodies.lock().unwrap()[0]["model"], HAIKU);
    assert_eq!(
        journal.begins.lock().unwrap()[0].token_budget.input(),
        HELD_EXACT
    );
}

/// Only a positive whole number is a count. A fraction, a negative, a
/// string, null, zero, and a number too small for the bytes sent (under one
/// token per 16 bytes, deferred tool definitions aside) are failed counts:
/// the prompt is held for its bytes, never for the number.
#[tokio::test]
async fn a_count_that_is_not_a_plausible_whole_number_is_no_count() {
    let answers: [&'static [u8]; 7] = [
        br#"{"input_tokens":5000.5,"provider_metadata":{"gateway":{"countTokens":{"estimated":false}}}}"#,
        br#"{"input_tokens":-5000,"provider_metadata":{"gateway":{"countTokens":{"estimated":false}}}}"#,
        br#"{"input_tokens":"5000","provider_metadata":{"gateway":{"countTokens":{"estimated":false}}}}"#,
        br#"{"input_tokens":null,"provider_metadata":{"gateway":{"countTokens":{"estimated":false}}}}"#,
        br#"{"input_tokens":0,"provider_metadata":{"gateway":{"countTokens":{"estimated":false}}}}"#,
        br#"{"input_tokens":1,"provider_metadata":{"gateway":{"countTokens":{"estimated":false}}}}"#,
        // The body is over 30,000 bytes, so under 1,875 tokens is not believed.
        br#"{"input_tokens":1874,"provider_metadata":{"gateway":{"countTokens":{"estimated":false}}}}"#,
    ];
    for answer in answers {
        let journal = Arc::new(Journal::default());
        let transport = counting(answer);
        let (client, scope) = haiku(&transport, &journal);
        scope
            .scope(client.send::<_, Bytes>(large(HAIKU_DIRECT, LARGE)))
            .await
            .unwrap();
        let answer = String::from_utf8_lossy(answer);
        assert_eq!(transport.calls.load(Ordering::SeqCst), 2, "{answer}");
        assert!(
            journal.begins.lock().unwrap()[0].token_budget.input() > LARGE as u64,
            "{answer}"
        );
    }
}

/// A count that does not answer within 15 seconds is no count: the prompt
/// then runs, held for its bytes.
#[tokio::test(start_paused = true)]
async fn a_count_that_times_out_is_no_count() {
    let journal = Arc::new(Journal::default());
    let mut transport = answering(exact_answer(5_000));
    transport.stall = true;
    let (client, scope) = haiku(&transport, &journal);
    let started = tokio::time::Instant::now();
    // The provider's reply stalls too; only the count's timeout matters.
    let _ = scope
        .scope(client.send::<_, Bytes>(large(HAIKU_DIRECT, LARGE)))
        .await;
    assert!(started.elapsed() >= Duration::from_secs(15));
    assert_eq!(
        transport.calls.load(Ordering::SeqCst),
        2,
        "count, then Vercel"
    );
    assert!(journal.begins.lock().unwrap()[0].token_budget.input() > LARGE as u64);
}

/// Thinking is counted, and what adds no prompt tokens (top-level
/// `cache_control`, effort, sampling) is allowed but not sent to the count.
/// Cache breakpoints inside the system and messages travel with them.
#[tokio::test]
async fn thinking_and_cache_control_are_counted_as_sent() {
    let journal = Arc::new(Journal::default());
    let transport = answering(exact_answer(5_000));
    let (client, scope) = haiku(&transport, &journal);
    let request = large_with(json!({
        "thinking": {"type": "enabled", "budget_tokens": 10},
        "cache_control": {"type": "ephemeral"},
        "output_config": {"effort": "low"},
        "system": [{"type": "text", "text": "be brief", "cache_control": {"type": "ephemeral"}}],
        "temperature": 1,
        "stream": true,
        "service_tier": "default",
    }));
    scope.scope(client.send::<_, Bytes>(request)).await.unwrap();
    assert_eq!(transport.calls.load(Ordering::SeqCst), 2);
    let bodies = transport.bodies.lock().unwrap();
    let mut fields: Vec<&str> = bodies[0]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    fields.sort_unstable();
    assert_eq!(fields, ["messages", "model", "system", "thinking", "tools"]);
    assert_eq!(bodies[0]["thinking"], bodies[1]["thinking"]);
    assert_eq!(bodies[0]["system"], bodies[1]["system"]);
    assert_eq!(bodies[0]["system"][0]["cache_control"]["type"], "ephemeral");
    assert_eq!(bodies[1]["cache_control"]["type"], "ephemeral");
}

/// opencode's adaptive thinking carries `block_binding`, which the count
/// endpoint rejects: the count leaves it out (it does not change the size)
/// and the provider request still carries it, so the prompt is counted and
/// held at its count instead of its bytes.
#[tokio::test]
async fn adaptive_thinking_is_counted_without_block_binding() {
    let journal = Arc::new(Journal::default());
    let transport = answering(exact_answer(5_000));
    let (client, scope) = haiku(&transport, &journal);
    let thinking =
        json!({"type": "adaptive", "block_binding": {"prefix_mismatch_behavior": "drop_block"}});
    let request = large_with(json!({ "thinking": thinking }));
    scope.scope(client.send::<_, Bytes>(request)).await.unwrap();
    assert_eq!(transport.calls.load(Ordering::SeqCst), 2);
    assert_eq!(transport.uris.lock().unwrap()[0], COUNT_URL);
    let bodies = transport.bodies.lock().unwrap();
    assert_eq!(bodies[0]["thinking"], json!({"type": "adaptive"}));
    assert_eq!(bodies[1]["thinking"], thinking);
    assert_eq!(
        journal.begins.lock().unwrap()[0].token_budget.input(),
        HELD_EXACT
    );
}

/// A top-level field the count would not cover is not counted, through
/// Vercel and direct alike: it could add billed input the count never saw.
/// The prompt runs, held for its bytes.
#[tokio::test]
async fn a_field_the_count_does_not_cover_is_held_uncounted() {
    let extras = [
        json!({"context_management": {"edits": []}}),
        json!({"container": "c_1"}),
        json!({"output_format": {"type": "json_schema", "schema": {}}}),
        json!({"output_config": {"effort": "low", "format": {"type": "json_schema", "schema": {}}}}),
        json!({"output_config": "low"}),
        json!({"some_future_field": true}),
    ];
    for extra in extras {
        let journal = Arc::new(Journal::default());
        let transport = Transport::new(anthropic_response());
        let (client, scope) = haiku(&transport, &journal);
        scope
            .scope(client.send::<_, Bytes>(large_with(extra.clone())))
            .await
            .unwrap();
        assert_eq!(
            transport.calls.load(Ordering::SeqCst),
            1,
            "{extra}: no count"
        );
        assert_ne!(transport.uris.lock().unwrap()[0], COUNT_URL);
        assert!(
            journal.begins.lock().unwrap()[0].token_budget.input() > LARGE as u64,
            "{extra}"
        );
    }

    // The direct Anthropic route has the same rule.
    let journal = Arc::new(Journal::default());
    let transport = Transport::new(anthropic_response());
    let client = MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic);
    let (parts, body) = large_request().into_parts();
    let mut body: Value = serde_json::from_slice(&body).unwrap();
    body["context_management"] = json!({"edits": []});
    let request = Request::from_parts(parts, Bytes::from(body.to_string()));
    counted_context(journal.clone(), 200_000)
        .scope(client.send::<_, Bytes>(request))
        .await
        .unwrap();
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1, "no count");
    assert!(journal.begins.lock().unwrap()[0].token_budget.input() > 30_000);
}

/// What refuses a funded attempt without the network is checked before the
/// count, so such a prompt never leaves to be counted: unsupported content,
/// a server tool, and a run that has already stopped.
#[tokio::test]
async fn a_prompt_refused_locally_is_never_sent_to_be_counted() {
    let refused = [
        json!({"messages": [{"role": "user", "content": [
            {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "A".repeat(LARGE)}}
        ]}]}),
        json!({"tools": [{"type": "web_search_20250305", "name": "web_search"}]}),
        json!({"mcp_servers": [{"type": "url", "url": "https://example.test"}]}),
        json!({"thinking": {"type": "enabled", "budget_tokens": 30}}),
    ];
    for extra in refused {
        let journal = Arc::new(Journal::default());
        let transport = answering(exact_answer(5_000));
        let (client, scope) = haiku(&transport, &journal);
        let error = refusal(client, scope, large_with(extra.clone())).await;
        assert!(error.contains("Unsupported"), "{extra}: {error}");
        assert_eq!(transport.calls.load(Ordering::SeqCst), 0, "{extra}");
        assert!(journal.begins.lock().unwrap().is_empty(), "{extra}");
    }

    // A denied attempt stops the run; its next large prompt is not counted.
    let journal = Arc::new(Journal {
        deny_after: Some(0),
        ..Default::default()
    });
    let transport = answering(exact_answer(5_000));
    let (client, scope) = haiku(&transport, &journal);
    let small = vercel_request(json!({"model": HAIKU_DIRECT, "max_tokens": 50}));
    let denied = refusal(client.clone(), scope.clone(), small).await;
    assert!(denied.contains("FundingDenied"), "{denied}");
    let error = refusal(client, scope, large(HAIKU_DIRECT, LARGE)).await;
    assert!(error.contains("Stopped"), "{error}");
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0);
}

/// A model with no route is refused before any count is asked for.
#[tokio::test]
async fn a_model_without_a_route_is_not_counted() {
    struct NoRoutes;
    impl crate::model::gateway::GatewayRoutes for NoRoutes {
        fn route<'a>(&'a self, _id: &'a str) -> crate::model::gateway::RouteFuture<'a> {
            Box::pin(async { None })
        }
    }
    let journal = Arc::new(Journal::default());
    let transport = answering(exact_answer(5_000));
    let client = MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic)
        .with_gateway(Gateway::VercelAnthropic)
        .with_gateway_routes(Arc::new(NoRoutes));
    let error = refusal(
        client,
        scope(&journal, HAIKU, 200_000, true),
        large(HAIKU_DIRECT, LARGE),
    )
    .await;
    assert!(error.contains("NoRoute"), "{error}");
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0);
    assert!(journal.begins.lock().unwrap().is_empty());
}

/// A Claude request with a large deferred tool catalog is mostly tool
/// definitions the provider does not put in the prompt. The count carries
/// the tools exactly as the provider request does (flags included) and the
/// `tool_reference` blocks in messages, and a count that is small for the
/// whole body but plausible for the part that is prompt is believed.
#[tokio::test]
async fn deferred_tools_are_counted_as_sent_and_do_not_make_a_count_implausible() {
    let deferred: Vec<Value> = (0..300)
        .map(|n| {
            json!({
                "name": format!("catalog_tool_{n}"),
                "description": "d".repeat(2_000),
                "input_schema": {"type": "object"},
                "defer_loading": true,
            })
        })
        .collect();
    let mut tools = vec![json!({"name": "ToolSearch", "input_schema": {"type": "object"}})];
    tools.extend(deferred);
    let body = json!({
        "model": HAIKU_DIRECT,
        "max_tokens": 50,
        "tools": tools,
        "messages": [
            {"role": "user", "content": "x".repeat(2_000)},
            {"role": "assistant", "content": [
                {"type": "tool_use", "id": "t1", "name": "ToolSearch", "input": {}}
            ]},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "t1", "content": [
                    {"type": "tool_reference", "tool_name": "catalog_tool_7"}
                ]}
            ]},
        ],
    });
    assert!(body.to_string().len() > 600_000);

    // 500 tokens for over 600 KB is under one token per 16 bytes of the
    // whole body, yet right for the 2 KB that is prompt.
    let journal = Arc::new(Journal::default());
    let transport = answering(exact_answer(500));
    let (client, scope) = haiku(&transport, &journal);
    scope
        .scope(client.send::<_, Bytes>(vercel_request(body.clone())))
        .await
        .unwrap();
    assert_eq!(transport.calls.load(Ordering::SeqCst), 2);
    let bodies = transport.bodies.lock().unwrap();
    assert_eq!(bodies[0]["tools"], body["tools"]);
    assert_eq!(bodies[0]["tools"][8]["defer_loading"], true);
    assert_eq!(bodies[0]["tools"], bodies[1]["tools"]);
    assert_eq!(bodies[0]["messages"], body["messages"]);
    assert_eq!(bodies[0]["messages"], bodies[1]["messages"]);
    // 500 x 1.02 + 64.
    assert_eq!(journal.begins.lock().unwrap()[0].token_budget.input(), 574);
    drop(bodies);

    // The floor still applies to the part that is prompt: under it, no
    // count, held for the whole body's bytes.
    let journal = Arc::new(Journal::default());
    let transport = answering(exact_answer(100));
    let (client, scope) = haiku(&transport, &journal);
    scope
        .scope(client.send::<_, Bytes>(vercel_request(body)))
        .await
        .unwrap();
    assert!(journal.begins.lock().unwrap()[0].token_budget.input() > 600_000);
}

/// Routes that carry each model's reviewed limits.
struct Limited(Option<ModelLimits>);
impl crate::model::gateway::GatewayRoutes for Limited {
    fn route<'a>(&'a self, _id: &'a str) -> crate::model::gateway::RouteFuture<'a> {
        Box::pin(async move {
            Some(crate::model::gateway::GatewayRoute {
                providers: vec!["openai".to_owned()],
                zdr: true,
                limits: self.0,
            })
        })
    }
}

/// The all-model Vercel profile as funded.
fn any_scope(journal: &Arc<Journal>, fallback: u64) -> MeteringContext {
    MeteringContext::new(
        FinancialMode::Activated,
        FinancialCapability::Available(journal.clone()),
        UsageContext::system(AiFeature::Chat),
        vec![support(
            "vercel",
            ProviderSupport::ANY_MODEL,
            fallback,
            false,
        )],
    )
}

/// A Vercel client whose routes carry `limits`.
fn limited_client(transport: &Transport, limits: ModelLimits) -> MeteredHttpClient<Transport> {
    MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic)
        .with_gateway(Gateway::VercelAnthropic)
        .with_gateway_routes(Arc::new(Limited(Some(limits))))
}

/// Wiring: a large prompt for another vendor's model that cannot be counted
/// is held for the probed window its route carries, and its wire
/// `max_tokens` is the route's output limit. The hold reads the route the
/// call is sent on. No price gate: a dear model is held for its window too.
/// Without a passing probe (regression, under-hold) it is held for its
/// bytes, not the recorded window.
#[tokio::test]
async fn an_uncounted_non_claude_prompt_is_held_for_its_probed_window() {
    for (rate, probed) in [
        (100_000, true),
        (30_000_000, true),
        (100_000, false),
        (30_000_000, false),
    ] {
        let journal = Arc::new(Journal {
            prompt_rate: Some(rate),
            ..Journal::default()
        });
        let transport = Transport::new(anthropic_response());
        let client = limited_client(
            &transport,
            ModelLimits {
                context_window: 20_000,
                max_output: 10,
                long_tier_threshold: None,
                held_window: probed.then_some(20_000),
            },
        );
        any_scope(&journal, 1_000)
            .scope(client.send::<_, Bytes>(large("openai/gpt-5.5", LARGE)))
            .await
            .unwrap();
        // The transport answers the count with a Messages body: no count.
        assert_eq!(transport.calls.load(Ordering::SeqCst), 2, "{rate}");
        assert_eq!(transport.bodies.lock().unwrap()[1]["max_tokens"], 10);
        let begins = journal.begins.lock().unwrap();
        let input = begins[0].token_budget.input();
        if probed {
            assert_eq!(input, 20_000, "{rate}");
        } else {
            assert!(input > LARGE as u64, "{rate}: {input}");
        }
        assert_eq!(begins[0].token_budget.output(), 10);
    }
}

/// Regression, under-hold: on a route without limits, an uncounted prompt
/// is held for its bytes, never the profile's smaller `input_token_ceiling`.
#[tokio::test]
async fn without_route_limits_an_uncounted_prompt_is_held_for_its_bytes() {
    let journal = Arc::new(Journal::default());
    let transport = Transport::new(anthropic_response());
    let client = MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic)
        .with_gateway(Gateway::VercelAnthropic)
        .with_gateway_routes(Arc::new(Limited(None)));
    any_scope(&journal, 1_000)
        .scope(client.send::<_, Bytes>(large("openai/gpt-5.5", LARGE)))
        .await
        .unwrap();
    assert!(journal.begins.lock().unwrap()[0].token_budget.input() > LARGE as u64);
}

/// A provider whose refusal stated a limit above the row's window (the
/// probe's 262,144 against a recorded 256,000) holds the stated limit: the
/// hold must be at or above the provider's real limit, never the smaller
/// recorded window. A prompt between the two is held for its bytes.
#[tokio::test]
async fn a_stated_provider_limit_above_the_row_raises_the_hold() {
    let limits = ModelLimits {
        context_window: 30_000,
        max_output: 10,
        long_tier_threshold: None,
        held_window: Some(35_000),
    };
    for (bytes, held) in [(50_000, 35_000), (29_000, 0)] {
        let journal = Arc::new(Journal::default());
        let transport = Transport::new(anthropic_response());
        any_scope(&journal, 500)
            .scope(
                limited_client(&transport, limits)
                    .send::<_, Bytes>(large("moonshotai/kimi-k2.7-code", bytes)),
            )
            .await
            .unwrap();
        let input = journal.begins.lock().unwrap()[0].token_budget.input();
        if held > 0 {
            assert_eq!(input, held, "{bytes}");
        } else {
            assert!(input > 30_000 && input < 35_000, "{bytes}: {input}");
        }
    }
}

/// A long tier on the route row, known to no code list, guards the prompt:
/// under the threshold it runs at the base rate; held at or over it (an
/// estimate of 12,000 is held at 19,760) it is refused unsent, after only
/// the count.
#[tokio::test]
async fn a_tier_on_the_route_row_refuses_a_prompt_held_past_it() {
    let limits = ModelLimits {
        context_window: 100_000,
        max_output: 10,
        long_tier_threshold: Some(10_000),
        held_window: Some(100_000),
    };
    let journal = Arc::new(Journal::default());
    let transport = Transport::new(anthropic_response());
    any_scope(&journal, 100_000)
        .scope(limited_client(&transport, limits).send::<_, Bytes>(large("openai/gpt-5.5", 10)))
        .await
        .unwrap();
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);

    let journal = Arc::new(Journal::default());
    let transport = counting(
        br#"{"input_tokens":12000,"provider_metadata":{"gateway":{"countTokens":{"estimated":true}}}}"#,
    );
    let error = refusal(
        limited_client(&transport, limits),
        any_scope(&journal, 100_000),
        large("openai/gpt-5.5", LARGE),
    )
    .await;
    assert!(error.contains("PastStandardPrice"), "{error}");
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1, "only the count");
    assert!(journal.begins.lock().unwrap().is_empty());
}

/// Detection at settlement: a reported prompt over the route's recorded
/// window is found (and logged at error level); one within it is not.
#[test]
fn a_reported_prompt_over_the_recorded_window_is_detected() {
    use crate::model::metering::window_overrun;
    let reported = |input, read, write| {
        UsageEvidence::Reported(TrustedTokenUsage::from_disjoint(input, 5, read, write, 0))
    };
    assert_eq!(
        window_overrun(&reported(1_000, 400, 200), 1_500),
        Some(1_600)
    );
    assert_eq!(window_overrun(&reported(1_000, 300, 200), 1_500), None);
    assert_eq!(
        window_overrun(
            &UsageEvidence::Missing(UnresolvedReason::UsageNotReported),
            1
        ),
        None
    );
}

/// Through the client: a funded call whose reported prompt is over the
/// recorded window still settles at its reported usage.
#[tokio::test]
async fn a_call_reporting_more_than_its_window_still_settles_its_usage() {
    // The canned response reports a 15-token prompt; record a window of 12.
    let limits = ModelLimits {
        context_window: 12,
        max_output: 10,
        long_tier_threshold: None,
        held_window: Some(12),
    };
    let journal = Arc::new(Journal::default());
    let transport = Transport::new(anthropic_response());
    any_scope(&journal, 100_000)
        .scope(limited_client(&transport, limits).send::<_, Bytes>(large("openai/gpt-5.5", 10)))
        .await
        .unwrap();
    let finals = journal.finals.lock().unwrap();
    assert!(matches!(finals[0].usage, UsageEvidence::Reported(_)));
    assert_eq!(window_overrun_of(&finals[0].usage, 12), Some(15));
}

fn window_overrun_of(usage: &UsageEvidence, window: u64) -> Option<u64> {
    crate::model::metering::window_overrun(usage, window)
}
