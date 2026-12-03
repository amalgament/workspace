use super::*;
use crate::ModelSpeed;
use ai_usage::{UsageAmount, UsageEvent, UsageRecorder};

#[derive(Default)]
struct Recorder(Mutex<Vec<UsageEvent>>);
impl UsageRecorder for Recorder {
    fn record(&self, event: UsageEvent) {
        self.0.lock().unwrap().push(event);
    }
}

#[tokio::test]
async fn responses_transport_prices_actual_tier_and_rejects_mismatched_request() {
    let recorder = Arc::new(Recorder::default());
    let context = MeteringContext::for_session(
        recorder.clone(),
        &UsageContext::new(
            AiFeature::Chat,
            "macro|speed@example.com".to_owned().try_into().unwrap(),
        ),
        "openai/gpt-6.1-sol",
        ModelSpeed::Ultrafast,
    )
    .unwrap();
    let transport = Transport::new(json!({"status":"completed", "service_tier":"ultrafast", "usage":{"input_tokens":100,"output_tokens":20,"input_tokens_details":{"cached_tokens":30},"output_tokens_details":{"reasoning_tokens":5}}}).to_string());
    let client = MeteredHttpClient::new(transport.clone(), "openai", WireProtocol::Responses);
    context
        .scope(async {
            for tier in ["ultrafast", "default"] {
                let request = Request::builder()
                    .uri("https://example.test/responses")
                    .body(Bytes::from(
                        json!({"model":"gpt-6.1-sol","service_tier":tier}).to_string(),
                    ))
                    .unwrap();
                let result = client.send::<_, Bytes>(request).await;
                assert_eq!(result.is_ok(), tier == "ultrafast");
            }
        })
        .await;
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);
    let events = recorder.0.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].model, "gpt-6.1-sol:ultrafast");
    assert!(matches!(
        events[0].amount,
        UsageAmount::Tokens {
            input: 70,
            output: 20,
            cache_read: 30,
            ..
        }
    ));
}

#[tokio::test]
async fn streaming_prices_completed_openai_and_claude_tiers_once() {
    for (model, protocol, speed, body, wire, expected) in [
        (
            "openai/gpt-6-astra",
            WireProtocol::Responses,
            ModelSpeed::Ultrafast,
            json!({"model":"gpt-6-astra","service_tier":"ultrafast"}),
            "data: {\"type\":\"response.completed\",\"response\":{\"service_tier\":\"ultrafast\",\"usage\":{\"input_tokens\":10,\"output_tokens\":20}}}\n\n",
            "gpt-6-astra:ultrafast",
        ),
        (
            "anthropic/claude-opus-5-5",
            WireProtocol::Anthropic,
            ModelSpeed::Fast,
            json!({"model":"claude-opus-5-5","speed":"fast"}),
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"speed\":\"fast\",\"input_tokens\":10,\"output_tokens\":1,\"cache_read_input_tokens\":5,\"cache_creation_input_tokens\":3}}}\n\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":20}}\n\ndata: {\"type\":\"message_stop\"}\n\n",
            "claude-opus-5-5:fast",
        ),
        (
            "anthropic/claude-opus-5-5",
            WireProtocol::Anthropic,
            ModelSpeed::Fast,
            json!({"model":"claude-opus-5-5","speed":"fast"}),
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"speed\":\"standard\",\"input_tokens\":10,\"output_tokens\":1}}}\n\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":20}}\n\ndata: {\"type\":\"message_stop\"}\n\n",
            "claude-opus-5-5",
        ),
    ] {
        let recorder = Arc::new(Recorder::default());
        let context = MeteringContext::for_session(
            recorder.clone(),
            &UsageContext::system(AiFeature::Chat),
            model,
            speed,
        )
        .unwrap();
        let provider = model.split_once('/').unwrap().0;
        let transport = Transport::new(wire);
        let client = MeteredHttpClient::new(transport.clone(), provider, protocol);
        context
            .scope(async {
                let request = Request::builder()
                    .uri("https://example.test/api")
                    .header("anthropic-beta", "existing-beta")
                    .body(Bytes::from(body.to_string()))
                    .unwrap();
                let mut stream = client.send_streaming(request).await.unwrap().into_body();
                while let Some(chunk) = stream.next().await {
                    chunk.unwrap();
                }
            })
            .await;
        let events = recorder.0.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].model, expected);
        assert!(matches!(
            events[0].amount,
            UsageAmount::Tokens {
                input: 10,
                output: 20,
                ..
            }
        ));
        if expected.ends_with(":fast") {
            assert!(matches!(
                events[0].amount,
                UsageAmount::Tokens {
                    cache_read: 5,
                    cache_write: 3,
                    ..
                }
            ));
        }
        if provider == "anthropic" {
            let headers = transport.headers.lock().unwrap();
            let beta = headers[0]["anthropic-beta"].to_str().unwrap();
            assert!(beta.contains("existing-beta"));
            assert!(beta.contains("fast-mode-2026-02-01"));
        }
    }
}

#[tokio::test]
async fn child_completion_does_not_inherit_parent_speed_pricing() {
    let recorder = Arc::new(Recorder::default());
    let usage = UsageContext::system(AiFeature::Chat);
    let parent = MeteringContext::for_session(
        recorder.clone(),
        &usage,
        "openai/gpt-6-astra",
        ModelSpeed::Ultrafast,
    )
    .unwrap();
    let transport = Transport::new(anthropic_response());
    let client = MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic);
    parent
        .scope(async {
            let child = MeteringContext::for_operation(recorder.as_ref(), &usage);
            MeteringContext::carry(child, async {
                client
                    .send::<_, Bytes>(request())
                    .await
                    .unwrap()
                    .into_body()
                    .await
                    .unwrap();
            })
            .await;
        })
        .await;
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);
    assert!(recorder.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn missing_delivered_tier_preserves_legacy_provider_results() {
    for (protocol, model, speed, request_body, response) in [
        (
            WireProtocol::Responses,
            "openai/gpt-6-astra",
            ModelSpeed::Ultrafast,
            json!({"model":"gpt-6-astra","service_tier":"ultrafast"}),
            json!({"status":"completed","usage":{"input_tokens":10,"output_tokens":20}}),
        ),
        (
            WireProtocol::Anthropic,
            "anthropic/claude-opus-5-5",
            ModelSpeed::Fast,
            json!({"model":"claude-opus-5-5","speed":"fast"}),
            json!({"usage":{"input_tokens":10,"output_tokens":20}}),
        ),
    ] {
        let recorder = Arc::new(Recorder::default());
        let context = MeteringContext::for_session(
            recorder.clone(),
            &UsageContext::system(AiFeature::Chat),
            model,
            speed,
        )
        .unwrap();
        let provider = model.split_once('/').unwrap().0;
        let client =
            MeteredHttpClient::new(Transport::new(response.to_string()), provider, protocol);
        context
            .scope(async {
                let request = Request::builder()
                    .uri("https://example.test/api")
                    .body(Bytes::from(request_body.to_string()))
                    .unwrap();
                let delivered = client.send::<_, Bytes>(request).await.unwrap();
                assert_eq!(
                    delivered.into_body().await.unwrap(),
                    Bytes::from(response.to_string())
                );
            })
            .await;
        assert!(recorder.0.lock().unwrap().is_empty());
    }
}

/// A Haiku 5.5 session records each provider call as its own row, so the
/// long tier (one request over 100k prompt tokens) is judged per call. Two
/// 60k calls in one session give two 60k rows, not one 120k row.
#[tokio::test]
async fn haiku_5_5_session_records_one_row_per_call() {
    let recorder = Arc::new(Recorder::default());
    let context = MeteringContext::for_session(
        recorder.clone(),
        &UsageContext::system(AiFeature::Chat),
        "anthropic/claude-haiku-5-5",
        ModelSpeed::Standard,
    )
    .unwrap();
    assert!(context.records_per_call());
    let wire = "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":10000,\"output_tokens\":1,\"cache_read_input_tokens\":50000}}}\n\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":20}}\n\ndata: {\"type\":\"message_stop\"}\n\n";
    let transport = Transport::new(wire);
    let client = MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic);
    context
        .scope(async {
            for _ in 0..2 {
                let request = Request::builder()
                    .uri("https://example.test/api")
                    .body(Bytes::from(json!({"model":"claude-haiku-5-5"}).to_string()))
                    .unwrap();
                let mut stream = client.send_streaming(request).await.unwrap().into_body();
                while let Some(chunk) = stream.next().await {
                    chunk.unwrap();
                }
            }
        })
        .await;
    let events = recorder.0.lock().unwrap();
    assert_eq!(events.len(), 2);
    for event in events.iter() {
        assert_eq!(event.model, "claude-haiku-5-5");
        assert!(matches!(
            event.amount,
            UsageAmount::Tokens {
                input: 10_000,
                cache_read: 50_000,
                ..
            }
        ));
    }
}

/// Routes from a fixed table, as the model catalog would serve them.
struct FakeRoutes(std::collections::HashMap<String, crate::model::gateway::GatewayRoute>);

impl FakeRoutes {
    fn anthropic_for(id: &str) -> Self {
        Self(std::collections::HashMap::from([(
            id.to_owned(),
            crate::model::gateway::GatewayRoute {
                providers: vec!["anthropic".to_owned()],
                zdr: false,
                limits: None,
            },
        )]))
    }
}

impl crate::model::gateway::GatewayRoutes for FakeRoutes {
    fn route<'a>(&'a self, id: &'a str) -> crate::model::gateway::RouteFuture<'a> {
        Box::pin(async move { self.0.get(id).cloned() })
    }
}

fn gateway_wire() -> &'static str {
    "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":10,\"output_tokens\":1}}}\n\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":20}}\n\ndata: {\"type\":\"message_stop\"}\n\n"
}

async fn send_through_gateway(client: &MeteredHttpClient<Transport>) -> bool {
    let request = Request::builder()
        .uri("https://example.test/api")
        .header("x-api-key", "test-key")
        .body(Bytes::from(json!({"model":"claude-haiku-4-5"}).to_string()))
        .unwrap();
    match client.send_streaming(request).await {
        Ok(response) => {
            let mut stream = response.into_body();
            while let Some(chunk) = stream.next().await {
                chunk.unwrap();
            }
            true
        }
        Err(_) => false,
    }
}

/// A call through OpenRouter runs only where its usage is one row per call,
/// recorded whole under `openrouter/<id>`: the catalog may price a long tier,
/// which a turn's summed row would overcharge.
#[tokio::test]
async fn gateway_calls_record_per_call_under_openrouter_ids_or_do_not_run() {
    let transport = Transport::new(gateway_wire());
    let client = MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic)
        .with_gateway(crate::model::gateway::Gateway::OpenRouterAnthropic)
        .with_gateway_routes(Arc::new(FakeRoutes::anthropic_for(
            "openrouter/anthropic/claude-haiku-4.5",
        )));
    let usage = UsageContext::system(AiFeature::Chat);

    // No usage scope, or a scope that records a turn's summed row: refused
    // before anything is sent.
    assert!(!send_through_gateway(&client).await);
    let summed = MeteringContext::new(
        FinancialMode::Legacy,
        FinancialCapability::Unavailable,
        usage.clone(),
        vec![],
    );
    assert!(!summed.scope(send_through_gateway(&client)).await);
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0);

    // A session under the OpenRouter id records each call on its own row.
    let recorder = Arc::new(Recorder::default());
    let session = MeteringContext::for_session(
        recorder.clone(),
        &usage,
        "openrouter/anthropic/claude-haiku-4.5",
        ModelSpeed::Standard,
    )
    .unwrap();
    assert!(session.records_per_call());
    session
        .scope(async {
            assert!(send_through_gateway(&client).await);
            assert!(send_through_gateway(&client).await);
        })
        .await;
    {
        let events = recorder.0.lock().unwrap();
        assert_eq!(events.len(), 2);
        assert!(
            events
                .iter()
                .all(|event| event.model == "openrouter/anthropic/claude-haiku-4.5")
        );
    }

    // Each call went only to the route's providers.
    {
        let bodies = transport.bodies.lock().unwrap();
        assert_eq!(bodies[0]["model"], "anthropic/claude-haiku-4.5");
        assert_eq!(bodies[0]["provider"]["only"], json!(["anthropic"]));
        assert_eq!(bodies[0]["provider"]["allow_fallbacks"], json!(false));
    }

    // A one-shot completion's scope is one call, so it may run.
    let single = MeteringContext::single_call(None, &usage);
    assert!(single.scope(send_through_gateway(&client)).await);
    assert_eq!(transport.calls.load(Ordering::SeqCst), 3);
}

/// A gateway model with no reviewed route never runs, even in a per-call
/// scope; nothing is sent and nothing is recorded. A routed call goes only to
/// the route's providers.
#[tokio::test]
async fn gateway_calls_without_a_route_do_not_run() {
    let transport = Transport::new(gateway_wire());
    let client = MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic)
        .with_gateway(crate::model::gateway::Gateway::OpenRouterAnthropic)
        .with_gateway_routes(Arc::new(FakeRoutes::anthropic_for(
            "openrouter/anthropic/claude-sonnet-5.5",
        )));
    let recorder = Arc::new(Recorder::default());
    let session = MeteringContext::for_session(
        recorder.clone(),
        &UsageContext::system(AiFeature::Chat),
        "openrouter/anthropic/claude-haiku-4.5",
        ModelSpeed::Standard,
    )
    .unwrap();
    assert!(!session.scope(send_through_gateway(&client)).await);
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0);
    assert!(recorder.0.lock().unwrap().is_empty());
}

/// Multipart requests skip the route check, so a gateway client never sends
/// one: it is refused before the transport, which here would end the stream.
#[tokio::test]
async fn gateway_refuses_multipart_requests() {
    let transport = Transport::new(gateway_wire());
    let client = MeteredHttpClient::new(transport, "anthropic", WireProtocol::Anthropic)
        .with_gateway(crate::model::gateway::Gateway::OpenRouterAnthropic);
    let request = Request::builder()
        .uri("https://example.test/api")
        .body(rig_core::http_client::MultipartForm::new())
        .unwrap();
    let result = client.send_multipart::<Bytes>(request).await;
    assert!(matches!(result, Err(http_client::Error::Instance(_))));
}

impl FakeRoutes {
    fn zdr_for(ids: &[(&str, &str)]) -> Self {
        Self(
            ids.iter()
                .map(|(id, provider)| {
                    (
                        (*id).to_owned(),
                        crate::model::gateway::GatewayRoute {
                            providers: vec![(*provider).to_owned()],
                            zdr: true,
                            limits: None,
                        },
                    )
                })
                .collect(),
        )
    }
}

fn vercel_client(transport: &Transport, routes: FakeRoutes) -> MeteredHttpClient<Transport> {
    MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic)
        .with_gateway(crate::model::gateway::Gateway::VercelAnthropic)
        .with_gateway_routes(Arc::new(routes))
}

async fn send_model_through_gateway(client: &MeteredHttpClient<Transport>, model: &str) -> bool {
    let request = Request::builder()
        .uri("https://ai-gateway.vercel.sh/v1/messages")
        .header("x-api-key", "test-key")
        .body(Bytes::from(
            json!({"model": model, "max_tokens": 10}).to_string(),
        ))
        .unwrap();
    match client.send_streaming(request).await {
        Ok(response) => {
            let mut stream = response.into_body();
            while let Some(chunk) = stream.next().await {
                chunk.unwrap();
            }
            true
        }
        Err(_) => false,
    }
}

/// Through Vercel, Claude and other vendors' allowlisted models record one
/// row per call under `vercel/<Vercel id>`, with zero data retention asked
/// of the route's providers; outside a per-call scope nothing is sent.
#[tokio::test]
async fn vercel_calls_record_per_call_under_vercel_ids() {
    let transport = Transport::new(gateway_wire());
    let client = vercel_client(
        &transport,
        FakeRoutes::zdr_for(&[
            ("vercel/anthropic/claude-haiku-4.5", "anthropic"),
            ("vercel/openai/gpt-5.5", "openai"),
            ("vercel/google/gemini-3.8-flash", "vertex"),
        ]),
    );
    let usage = UsageContext::system(AiFeature::Chat);
    assert!(!send_through_gateway(&client).await);
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0);

    for (wire, metered, provider) in [
        (
            "claude-haiku-4-5",
            "vercel/anthropic/claude-haiku-4.5",
            "anthropic",
        ),
        ("openai/gpt-5.5", "vercel/openai/gpt-5.5", "openai"),
        (
            "google/gemini-3.8-flash",
            "vercel/google/gemini-3.8-flash",
            "vertex",
        ),
    ] {
        let recorder = Arc::new(Recorder::default());
        let session =
            MeteringContext::for_session(recorder.clone(), &usage, metered, ModelSpeed::Standard)
                .unwrap();
        assert!(session.records_per_call(), "{metered}");
        assert!(
            session
                .scope(send_model_through_gateway(&client, wire))
                .await,
            "{metered}"
        );
        let events = recorder.0.lock().unwrap();
        assert_eq!(events.len(), 1, "{metered}");
        assert_eq!(events[0].model, metered);
        let bodies = transport.bodies.lock().unwrap();
        let sent = bodies.last().unwrap();
        assert_eq!(
            sent["providerOptions"]["gateway"],
            json!({"order": [provider], "only": [provider], "zeroDataRetention": true})
        );
        let headers = transport.headers.lock().unwrap();
        assert_eq!(
            headers.last().unwrap().get("authorization").unwrap(),
            "Bearer test-key"
        );
    }
}

/// A model off the allowlist never runs through Vercel, even with a price
/// and a per-call scope: Fable (retained on every provider), a -fast
/// variant, and an unreviewed vendor model are refused before sending.
#[tokio::test]
async fn vercel_models_off_the_allowlist_do_not_run() {
    let transport = Transport::new(gateway_wire());
    let client = vercel_client(
        &transport,
        FakeRoutes::zdr_for(&[("vercel/anthropic/claude-haiku-4.5", "anthropic")]),
    );
    let usage = UsageContext::system(AiFeature::Chat);
    for (wire, metered) in [
        ("claude-fable-5", "vercel/anthropic/claude-fable-5"),
        (
            "anthropic/claude-opus-4.8-fast",
            "vercel/anthropic/claude-opus-4.8-fast",
        ),
        ("openai/gpt-5.5", "vercel/openai/gpt-5.5"),
    ] {
        let recorder = Arc::new(Recorder::default());
        let session =
            MeteringContext::for_session(recorder.clone(), &usage, metered, ModelSpeed::Standard)
                .unwrap();
        assert!(
            !session
                .scope(send_model_through_gateway(&client, wire))
                .await,
            "{metered}"
        );
        assert!(recorder.0.lock().unwrap().is_empty());
    }
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0);
}

/// A route without zero data retention is refused even when the routes
/// serve one.
#[tokio::test]
async fn vercel_refuses_a_route_without_zdr() {
    let transport = Transport::new(gateway_wire());
    let client = MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic)
        .with_gateway(crate::model::gateway::Gateway::VercelAnthropic)
        .with_gateway_routes(Arc::new(FakeRoutes::anthropic_for(
            "vercel/anthropic/claude-haiku-4.5",
        )));
    let recorder = Arc::new(Recorder::default());
    let session = MeteringContext::for_session(
        recorder.clone(),
        &UsageContext::system(AiFeature::Chat),
        "vercel/anthropic/claude-haiku-4.5",
        ModelSpeed::Standard,
    )
    .unwrap();
    assert!(
        !session
            .scope(send_model_through_gateway(&client, "claude-haiku-4-5"))
            .await
    );
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0);
}

/// The cost Vercel reports rides along on the usage row for reconciliation.
#[tokio::test]
async fn vercel_reported_cost_reaches_the_usage_event() {
    let transport = Transport::new(
        json!({
            "id": "msg_1",
            "usage": {"input_tokens": 10, "output_tokens": 20},
            "provider_metadata": {"gateway": {"cost": "0.000110"}}
        })
        .to_string(),
    );
    let client = vercel_client(
        &transport,
        FakeRoutes::zdr_for(&[("vercel/anthropic/claude-haiku-4.5", "anthropic")]),
    );
    let recorder = Arc::new(Recorder::default());
    let session = MeteringContext::for_session(
        recorder.clone(),
        &UsageContext::system(AiFeature::Chat),
        "vercel/anthropic/claude-haiku-4.5",
        ModelSpeed::Standard,
    )
    .unwrap();
    session
        .scope(async {
            let request = Request::builder()
                .uri("https://ai-gateway.vercel.sh/v1/messages")
                .header("x-api-key", "test-key")
                .body(Bytes::from(
                    json!({"model": "claude-haiku-4-5", "max_tokens": 10}).to_string(),
                ))
                .unwrap();
            client.send::<_, Bytes>(request).await.unwrap();
        })
        .await;
    let events = recorder.0.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].model, "vercel/anthropic/claude-haiku-4.5");
    assert_eq!(events[0].gateway_cost_usd, Some(0.00011));
}

#[test]
fn model_call_span_records_the_tier_and_effort_sent() {
    use opentelemetry::trace::TracerProvider as _;
    use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider};
    use tracing_subscriber::layer::SubscriberExt as _;

    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .build();
    let layer = tracing_opentelemetry::layer().with_tracer(provider.tracer("test"));
    let _guard = tracing::subscriber::set_default(tracing_subscriber::registry().with(layer));
    tracing::callsite::rebuild_interest_cache();

    for (protocol, body) in [
        (
            WireProtocol::Responses,
            json!({"model":"gpt-6.1-sol","service_tier":"priority","reasoning":{"effort":"xhigh"}}),
        ),
        (
            WireProtocol::Anthropic,
            json!({"model":"claude-opus-5-5","speed":"fast","service_tier":"auto","output_config":{"effort":"low"}}),
        ),
        (WireProtocol::Responses, json!({"model":"gpt-5.5"})),
    ] {
        let span = tracing::info_span!("chat_streaming");
        record_request_settings(&span, protocol, &body);
    }

    provider.force_flush().unwrap();
    let attributes: Vec<Vec<(String, String)>> = exporter
        .get_finished_spans()
        .unwrap()
        .iter()
        .map(|span| {
            let mut attributes: Vec<_> = span
                .attributes
                .iter()
                .filter(|kv| {
                    [
                        attr::OPENAI_REQUEST_SERVICE_TIER,
                        attr::MACRO_REQUEST_REASONING_EFFORT,
                        attr::MACRO_REQUEST_SPEED,
                    ]
                    .contains(&kv.key.as_str())
                })
                .map(|kv| (kv.key.to_string(), kv.value.to_string()))
                .collect();
            attributes.sort();
            attributes
        })
        .collect();
    let pair = |key: &str, value: &str| (key.to_owned(), value.to_owned());
    assert_eq!(
        attributes,
        [
            vec![
                pair(attr::MACRO_REQUEST_REASONING_EFFORT, "xhigh"),
                pair(attr::OPENAI_REQUEST_SERVICE_TIER, "priority"),
            ],
            vec![
                pair(attr::MACRO_REQUEST_REASONING_EFFORT, "low"),
                pair(attr::MACRO_REQUEST_SPEED, "fast"),
            ],
            vec![],
        ]
    );
}
