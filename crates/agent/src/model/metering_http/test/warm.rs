//! A funded attempt that appends to its conversation's previous attempt,
//! within the window, holds the prompt that attempt cached at the cache-read
//! rate; any other attempt holds its whole prompt at the prompt rate.

use super::*;

/// A funded scope on the direct `model`, in a new agent session of its own
/// when `session`.
fn session_scope(journal: &Arc<Journal>, session: bool) -> MeteringContext {
    let mut usage = UsageContext::system(AiFeature::Chat);
    usage.agent_session_id = session.then(|| RunId::new().as_uuid());
    MeteringContext::new(
        FinancialMode::Activated,
        FinancialCapability::Available(journal.clone()),
        usage,
        vec![ProviderSupport {
            model: ProviderModel::new("anthropic", "model").unwrap(),
            protocol: WireProtocol::Anthropic,
            input_token_ceiling: 100_000,
            output_token_ceiling: 20,
            zero_usage_is_missing: false,
            counted_on_gateway: false,
            long_tier_threshold: None,
        }],
    )
}

/// A direct Messages request with `messages` user turns and `tools`.
fn turn(messages: &[&str], tools: Value) -> Request<Bytes> {
    let body = json!({
        "model": "model",
        "max_tokens": 50,
        "system": "be brief",
        "tools": tools,
        "messages": messages
            .iter()
            .map(|text| json!({"role": "user", "content": text}))
            .collect::<Vec<_>>(),
    });
    Request::builder()
        .uri("https://example.test/v1/messages")
        .header("x-api-key", "test-key")
        .body(Bytes::from(body.to_string()))
        .unwrap()
}

fn tools() -> Value {
    json!([{"name": "lookup", "input_schema": {"type": "object"}}])
}

/// The first attempt is cold (no cache-read tokens held). The canned
/// response reports 2 cache reads and 3 cache writes, so an appended next
/// attempt holds 5 prompt tokens at the cache-read rate; a tools change, or
/// another conversation, holds none.
#[tokio::test]
async fn an_appended_attempt_holds_its_cached_prompt_at_the_cache_read_rate() {
    let journal = Arc::new(Journal::default());
    let transport = Transport::new(anthropic_response());
    let client = MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic);
    let scope = session_scope(&journal, true);
    for request in [
        turn(&["a"], tools()),
        turn(&["a", "b"], tools()),
        turn(&["a", "b", "c"], json!([])),
    ] {
        scope.scope(client.send::<_, Bytes>(request)).await.unwrap();
    }
    let other = Arc::new(Journal::default());
    session_scope(&other, true)
        .scope(client.send::<_, Bytes>(turn(&["a", "b", "c"], tools())))
        .await
        .unwrap();
    // No conversation at all: never warm.
    let none = Arc::new(Journal::default());
    let unattached = session_scope(&none, false);
    for request in [turn(&["a"], tools()), turn(&["a", "b"], tools())] {
        unattached
            .scope(client.send::<_, Bytes>(request))
            .await
            .unwrap();
    }

    let begins = journal.begins.lock().unwrap();
    let cached: Vec<u64> = begins
        .iter()
        .map(|begin| begin.token_budget.cache_read())
        .collect();
    assert_eq!(cached, [0, 5, 0], "cold, warm, tools changed");
    // The warm attempt's whole prompt is still held: 5 of it as cache reads.
    let bytes = |request: Request<Bytes>| {
        let mut body: Value = serde_json::from_slice(request.body()).unwrap();
        body["max_tokens"] = json!(20);
        u64::try_from(serde_json::to_vec(&body).unwrap().len()).unwrap() + 64 + 4_096
    };
    assert_eq!(
        begins[1].token_budget.input() + begins[1].token_budget.cache_read(),
        bytes(turn(&["a", "b"], tools()))
    );
    assert_eq!(other.begins.lock().unwrap()[0].token_budget.cache_read(), 0);
    assert!(
        none.begins
            .lock()
            .unwrap()
            .iter()
            .all(|begin| begin.token_budget.cache_read() == 0)
    );
}
