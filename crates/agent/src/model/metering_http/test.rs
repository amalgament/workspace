mod account;
mod proxy;
mod review;
mod tracking;
mod warm;

use super::super::metering::ProviderSupport;
use super::*;
use ai_usage::financial::*;
use ai_usage::{AiFeature, FinancialFuture, FinancialUsage, UsageContext};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Records nothing and prices every model, for tests about transport and
/// scopes rather than admission.
pub(super) struct PricedRecorder;
impl ai_usage::UsageRecorder for PricedRecorder {
    fn record(&self, _event: ai_usage::UsageEvent) {}
    fn has_price(&self, _price_key: &str) -> bool {
        true
    }
}

#[derive(Default)]
struct Journal {
    begins: Mutex<Vec<BeginInvocation>>,
    finals: Mutex<Vec<FinalizeInvocation>>,
    deliveries: Mutex<Vec<FinalizeInvocation>>,
    deny_after: Option<usize>,
    lose_ack: bool,
    replay_begin: bool,
    /// Admit against a rate that prices cache tokens at zero.
    zero_cache: bool,
    /// Admit at this prompt-family rate (picodollars per token) instead.
    prompt_rate: Option<u64>,
}

impl FinancialUsage for Journal {
    fn begin(
        &self,
        request: BeginInvocation,
    ) -> FinancialFuture<'_, Recorded<AuthorizedInvocation>> {
        Box::pin(async move {
            let mut begins = self.begins.lock().unwrap();
            if self.deny_after.is_some_and(|n| begins.len() >= n) {
                return Err(FinancialError::FundingDenied);
            }
            begins.push(request.clone());
            let mut value = admission(request);
            if self.zero_cache {
                value.rate.tokens.cache_read = 0;
                value.rate.tokens.cache_write = 0;
            }
            if let Some(rate) = self.prompt_rate {
                value.rate.tokens.input = rate;
                value.rate.tokens.cache_read = rate;
                value.rate.tokens.cache_write = rate;
                value.funding.maximum_public_usage = value
                    .rate
                    .tokens
                    .ceiling(value.request.token_budget)
                    .unwrap();
            }
            Ok(Recorded {
                value,
                disposition: if self.replay_begin {
                    WriteDisposition::Replayed
                } else {
                    WriteDisposition::Inserted
                },
            })
        })
    }
    fn finalize(
        &self,
        evidence: FinalizeInvocation,
    ) -> FinancialFuture<'_, Recorded<InvocationRecord>> {
        Box::pin(async move {
            let mut deliveries = self.deliveries.lock().unwrap();
            deliveries.push(evidence.clone());
            let mut finals = self.finals.lock().unwrap();
            let disposition = if let Some(previous) = finals
                .iter()
                .find(|p| p.invocation_id == evidence.invocation_id)
            {
                previous.check_replay(&evidence)?;
                WriteDisposition::Replayed
            } else {
                finals.push(evidence.clone());
                WriteDisposition::Inserted
            };
            if self.lose_ack && deliveries.len() == 1 {
                return Err(FinancialError::CapabilityUnavailable);
            }
            let request = self
                .begins
                .lock()
                .unwrap()
                .iter()
                .find(|b| b.invocation_id == evidence.invocation_id)
                .unwrap()
                .clone();
            let admission = admission(request);
            let state = match evidence.usage {
                UsageEvidence::Reported(usage) => InvocationState::Priced {
                    public_usage: admission.rate.tokens.price(usage)?,
                    evidence,
                },
                UsageEvidence::Missing(_) => InvocationState::Unresolved { evidence },
            };
            Ok(Recorded {
                value: InvocationRecord { admission, state },
                disposition,
            })
        })
    }
    fn get(&self, _: InvocationId) -> FinancialFuture<'_, Option<InvocationRecord>> {
        Box::pin(async { Ok(None) })
    }
    fn pending(&self, _: PendingInvocations) -> FinancialFuture<'_, Vec<InvocationRecord>> {
        Box::pin(async { Ok(vec![]) })
    }
}

fn admission(request: BeginInvocation) -> AuthorizedInvocation {
    let rate = RateSnapshot {
        version: RateVersion::new(),
        model: request.model.clone(),
        effective_at: request.occurred_at,
        tokens: TokenRates {
            input: 1,
            output: 1,
            cache_read: 1,
            cache_write: 1,
            reasoning: 1,
        },
    };
    let funding = FundingAuthorization {
        id: FundingAuthorizationId::new(),
        invocation_id: request.invocation_id,
        maximum_public_usage: rate.tokens.ceiling(request.token_budget).unwrap(),
    };
    AuthorizedInvocation {
        request,
        rate,
        funding,
    }
}

#[derive(Clone, Debug, Default)]
struct Transport {
    calls: Arc<AtomicUsize>,
    bodies: Arc<Mutex<Vec<Value>>>,
    headers: Arc<Mutex<Vec<http_client::HeaderMap>>>,
    uris: Arc<Mutex<Vec<String>>>,
    response: Bytes,
    remaining: Arc<Mutex<std::collections::VecDeque<Bytes>>>,
    fail: bool,
    stall: bool,
    connect_delay: Duration,
    /// HTTP statuses for the next calls, in order; 200 once empty.
    statuses: Arc<Mutex<std::collections::VecDeque<u16>>>,
}

impl Transport {
    fn new(response: impl Into<Bytes>) -> Self {
        Self {
            calls: Arc::default(),
            bodies: Arc::default(),
            response: response.into(),
            ..Default::default()
        }
    }
    fn next_response(&self) -> Bytes {
        self.remaining
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| self.response.clone())
    }

    fn called<T: Into<Bytes>>(&self, request: Request<T>) {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.headers.lock().unwrap().push(request.headers().clone());
        self.uris.lock().unwrap().push(request.uri().to_string());
        self.bodies
            .lock()
            .unwrap()
            .push(serde_json::from_slice(&request.into_body().into()).unwrap());
    }
}

impl HttpClientExt for Transport {
    fn send<T, U>(
        &self,
        request: Request<T>,
    ) -> impl Future<Output = http_client::Result<Response<LazyBody<U>>>> + Send + 'static
    where
        T: Into<Bytes> + Send,
        U: From<Bytes> + Send + 'static,
    {
        self.called(request);
        let response = self.next_response();
        let status = self.statuses.lock().unwrap().pop_front().unwrap_or(200);
        let fail = self.fail;
        let stall = self.stall;
        async move {
            if fail {
                return Err(http_client::Error::StreamEnded);
            }
            let body: LazyBody<U> = Box::pin(async move {
                if stall {
                    tokio::time::sleep(DRAIN_TIMEOUT * 2).await;
                }
                Ok(U::from(response))
            });
            Ok(Response::builder()
                .status(status)
                .header("x-request-id", "req-1")
                .body(body)
                .unwrap())
        }
    }
    fn send_multipart<U>(
        &self,
        _: Request<MultipartForm>,
    ) -> impl Future<Output = http_client::Result<Response<LazyBody<U>>>> + Send + 'static
    where
        U: From<Bytes> + Send + 'static,
    {
        std::future::ready(Err(http_client::Error::StreamEnded))
    }
    async fn send_streaming<T>(&self, request: Request<T>) -> http_client::Result<StreamingResponse>
    where
        T: Into<Bytes> + Send,
    {
        self.called(request);
        if !self.connect_delay.is_zero() {
            tokio::time::sleep(self.connect_delay).await;
        }
        let bytes = self.next_response();
        // Exercise arbitrary byte boundaries, including UTF-8 and CRLF.
        let chunks: Vec<_> = bytes
            .chunks(7)
            .map(|chunk| Ok(Bytes::copy_from_slice(chunk)))
            .collect();
        let stall = self.stall;
        let stream = async_stream::stream! {
            if stall {
                tokio::time::sleep(DRAIN_TIMEOUT * 2).await;
            }
            for chunk in chunks {
                yield chunk;
            }
        };
        Ok(Response::builder()
            .header("content-type", "text/event-stream")
            .body(Box::pin(stream) as http_client::sse::BoxedStream)
            .unwrap())
    }
}

fn context(
    journal: Arc<Journal>,
    protocol: WireProtocol,
    provider: &str,
    model: &str,
) -> MeteringContext {
    MeteringContext::new(
        FinancialMode::Activated,
        FinancialCapability::Available(journal),
        UsageContext::system(AiFeature::Chat),
        vec![ProviderSupport {
            model: ProviderModel::new(provider, model).unwrap(),
            protocol,
            input_token_ceiling: 100_000,
            output_token_ceiling: 20,
            zero_usage_is_missing: false,
            counted_on_gateway: false,
            long_tier_threshold: None,
        }],
    )
}

fn request() -> Request<Bytes> {
    Request::builder()
        .uri("https://example.test/v1/messages")
        .body(Bytes::from_static(br#"{"model":"model","max_tokens":50}"#))
        .unwrap()
}

fn anthropic_response() -> Bytes {
    Bytes::from_static(br#"{"id":"msg-1","content":[{"text":"not JSON"}],"usage":{"input_tokens":10,"output_tokens":5,"cache_read_input_tokens":2,"cache_creation_input_tokens":3}}"#)
}

#[test]
fn provider_semantics_are_disjoint() {
    let cases = [
        (
            WireProtocol::Anthropic,
            json!({"input_tokens":10,"output_tokens":5,"cache_read_input_tokens":2,"cache_creation_input_tokens":3}),
            TrustedTokenUsage::from_disjoint(10, 5, 2, 3, 0),
        ),
        (
            WireProtocol::Responses,
            json!({"input_tokens":10,"output_tokens":5,"input_tokens_details":{"cached_tokens":2},"output_tokens_details":{"reasoning_tokens":3}}),
            TrustedTokenUsage::from_disjoint(8, 2, 2, 0, 3),
        ),
        (
            WireProtocol::ChatCompletions,
            json!({"prompt_tokens":10,"completion_tokens":5,"prompt_tokens_details":{"cached_tokens":2},"completion_tokens_details":{"reasoning_tokens":3}}),
            TrustedTokenUsage::from_disjoint(8, 2, 2, 0, 3),
        ),
        (
            WireProtocol::Gemini,
            json!({"promptTokenCount":10,"candidatesTokenCount":5,"cachedContentTokenCount":2,"thoughtsTokenCount":3}),
            TrustedTokenUsage::from_disjoint(8, 5, 2, 0, 3),
        ),
    ];
    for (protocol, usage, expected) in cases {
        assert_eq!(normalize(protocol, &usage), Some(expected));
    }
}

/// gpt-6-astra reports prompt-cache writes on a cache miss, inside `input_tokens`.
#[test]
fn openai_cache_writes_are_a_billed_dimension() {
    assert_eq!(
        normalize(
            WireProtocol::Responses,
            &json!({"input_tokens":9015,"input_tokens_details":{"cache_write_tokens":9012,"cached_tokens":0},"output_tokens":5,"output_tokens_details":{"reasoning_tokens":0},"total_tokens":9020}),
        ),
        Some(TrustedTokenUsage::from_disjoint(3, 5, 0, 9012, 0))
    );
}

#[test]
fn absent_inconsistent_and_unsupported_counters_are_not_zero() {
    assert_eq!(
        normalize(
            WireProtocol::Gemini,
            &json!({"promptTokenCount":10,"candidatesTokenCount":5,"thoughtsTokenCount":3,"totalTokenCount":0})
        ),
        Some(TrustedTokenUsage::from_disjoint(10, 5, 0, 0, 3))
    );
    assert!(
        normalize(
            WireProtocol::Gemini,
            &json!({"promptTokenCount":10,"candidatesTokenCount":5,"totalTokenCount":18})
        )
        .is_none()
    );
    assert!(normalize(WireProtocol::Responses, &json!({"input_tokens":0})).is_none());
    assert!(
        normalize(
            WireProtocol::Gemini,
            &json!({"promptTokenCount":-1,"candidatesTokenCount":2})
        )
        .is_none()
    );
    assert!(
        normalize(
            WireProtocol::Responses,
            &json!({"input_tokens":1,"output_tokens":1,"input_tokens_details":{"cached_tokens":2}})
        )
        .is_none()
    );
    assert!(normalize(WireProtocol::Anthropic, &json!({"input_tokens":1,"output_tokens":1,"cache_creation":{"ephemeral_1h_input_tokens":1}})).is_none());
    let mut facts = Facts::new(WireProtocol::ChatCompletions, true, None);
    facts.response(br#"{"usage":{"prompt_tokens":0,"completion_tokens":0}}"#);
    assert!(matches!(facts.evidence(), UsageEvidence::Missing(_)));
    facts.zero_usage_is_missing = false;
    assert_eq!(
        facts.evidence(),
        UsageEvidence::Reported(TrustedTokenUsage::from_disjoint(0, 0, 0, 0, 0))
    );
}

#[test]
fn repeated_cumulative_sse_counters_and_zero_placeholders_are_not_added() {
    let mut facts = Facts::new(WireProtocol::Anthropic, false, None);
    facts.event(br#"{"type":"message_start","message":{"id":"msg","usage":{"input_tokens":10,"output_tokens":1,"cache_read_input_tokens":2}}}"#);
    for _ in 0..2 {
        facts.event(br#"{"type":"message_delta","usage":{"input_tokens":0,"output_tokens":7,"cache_read_input_tokens":0}}"#);
    }
    assert_eq!(
        facts.evidence(),
        UsageEvidence::Missing(UnresolvedReason::Interrupted)
    );
    facts.event(br#"{"type":"message_stop"}"#);
    assert_eq!(
        facts.evidence(),
        UsageEvidence::Reported(TrustedTokenUsage::from_disjoint(10, 7, 2, 0, 0))
    );
}

#[tokio::test]
async fn funding_is_awaited_and_limits_are_enforced_before_transport() {
    let journal = Arc::new(Journal::default());
    let transport = Transport::new(anthropic_response());
    let client = MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic);
    context(
        journal.clone(),
        WireProtocol::Anthropic,
        "anthropic",
        "model",
    )
    .scope(async {
        client.send::<_, Bytes>(request()).await.unwrap();
    })
    .await;
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);
    assert_eq!(transport.bodies.lock().unwrap()[0]["max_tokens"], 20);
    assert_eq!(journal.begins.lock().unwrap().len(), 1);
    assert_eq!(
        journal.finals.lock().unwrap()[0]
            .provider_request_id
            .as_ref()
            .unwrap()
            .as_str(),
        "req-1"
    );
}

#[tokio::test]
async fn multiround_partial_failure_preserves_completed_round_and_stops_retries() {
    let journal = Arc::new(Journal {
        deny_after: Some(1),
        ..Default::default()
    });
    let transport = Transport::new(anthropic_response());
    let client = MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic);
    context(
        journal.clone(),
        WireProtocol::Anthropic,
        "anthropic",
        "model",
    )
    .scope(async {
        client.send::<_, Bytes>(request()).await.unwrap();
        assert!(client.send::<_, Bytes>(request()).await.is_err());
        assert!(client.send::<_, Bytes>(request()).await.is_err());
    })
    .await;
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);
    assert_eq!(journal.finals.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn distinct_executions_have_distinct_ids_but_lost_ack_reuses_evidence() {
    let journal = Arc::new(Journal {
        lose_ack: true,
        ..Default::default()
    });
    let client = MeteredHttpClient::new(
        Transport::new(anthropic_response()),
        "anthropic",
        WireProtocol::Anthropic,
    );
    context(
        journal.clone(),
        WireProtocol::Anthropic,
        "anthropic",
        "model",
    )
    .scope(async {
        for _ in 0..2 {
            client.send::<_, Bytes>(request()).await.unwrap();
        }
    })
    .await;
    let begins = journal.begins.lock().unwrap();
    assert_ne!(begins[0].invocation_id, begins[1].invocation_id);
    assert_eq!(begins[0].run_id, begins[1].run_id);
    let deliveries = journal.deliveries.lock().unwrap();
    assert_eq!(deliveries[0], deliveries[1]);
    assert_eq!(journal.finals.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn structured_parse_failure_is_after_evidence_persistence() {
    let journal = Arc::new(Journal::default());
    let client = MeteredHttpClient::new(
        Transport::new(anthropic_response()),
        "anthropic",
        WireProtocol::Anthropic,
    );
    context(
        journal.clone(),
        WireProtocol::Anthropic,
        "anthropic",
        "model",
    )
    .scope(async {
        let response = client
            .send::<_, Bytes>(request())
            .await
            .unwrap()
            .into_body()
            .await
            .unwrap();
        let value: Value = serde_json::from_slice(&response).unwrap();
        assert!(
            serde_json::from_str::<Value>(value["content"][0]["text"].as_str().unwrap()).is_err()
        );
        assert_eq!(journal.finals.lock().unwrap().len(), 1);
    })
    .await;
}

#[tokio::test]
async fn cancellation_or_invalid_tool_consumer_does_not_discard_terminal_evidence() {
    let journal = Arc::new(Journal::default());
    let sse = concat!(
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg\",\"usage\":{\"input_tokens\":10,\"output_tokens\":1}}}\r\n\r\n",
        "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":7}}\n\n",
        "data: {\"type\":\"message_stop\"}\n\n"
    );
    let client = MeteredHttpClient::new(Transport::new(sse), "anthropic", WireProtocol::Anthropic);
    context(
        journal.clone(),
        WireProtocol::Anthropic,
        "anthropic",
        "model",
    )
    .scope(async {
        // Drop before reading any body; the provider's completed round still lands.
        drop(client.send_streaming(request()).await.unwrap());
    })
    .await;
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if !journal.finals.lock().unwrap().is_empty() {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        journal.finals.lock().unwrap()[0].usage,
        UsageEvidence::Reported(TrustedTokenUsage::from_disjoint(10, 7, 0, 0, 0))
    );
}

#[tokio::test]
async fn lost_transport_after_execution_stays_unresolved() {
    let journal = Arc::new(Journal::default());
    let transport = Transport {
        fail: true,
        ..Transport::new("")
    };
    let client = MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic);
    context(
        journal.clone(),
        WireProtocol::Anthropic,
        "anthropic",
        "model",
    )
    .scope(async {
        assert!(client.send::<_, Bytes>(request()).await.is_err());
    })
    .await;
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        journal.finals.lock().unwrap()[0].usage,
        UsageEvidence::Missing(UnresolvedReason::Interrupted)
    );
}

#[tokio::test]
async fn absent_support_is_an_activation_gate_not_an_exemption() {
    let journal = Arc::new(Journal::default());
    let transport = Transport::new(anthropic_response());
    let client = MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic);
    context(
        journal,
        WireProtocol::Anthropic,
        "anthropic",
        "different-model",
    )
    .scope(async {
        assert!(client.send::<_, Bytes>(request()).await.is_err());
    })
    .await;
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn live_nonstream_request_outlives_the_cancelled_drain_budget() {
    let journal = Arc::new(Journal::default());
    let transport = Transport {
        stall: true,
        ..Transport::new(anthropic_response())
    };
    let client = MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic);
    context(
        journal.clone(),
        WireProtocol::Anthropic,
        "anthropic",
        "model",
    )
    .scope(async {
        client.send::<_, Bytes>(request()).await.unwrap();
    })
    .await;
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);
    let finals = journal.finals.lock().unwrap();
    assert_eq!(finals[0].outcome, ProviderOutcome::Succeeded);
    assert!(matches!(finals[0].usage, UsageEvidence::Reported(_)));
}

#[tokio::test]
async fn rig_invalid_tool_retry_is_two_authorized_executions() {
    use crate::{AgentLoop, StreamPart};
    use ai_toolset::AsyncToolCollection;
    use rig_core::client::CompletionClient;
    use rig_core::providers::gemini;

    let journal = Arc::new(Journal::default());
    let bad = json!({"responseId":"bad", "candidates":[{"content":{"role":"model","parts":[{"functionCall":{"name":"unknown_tool","args":{}}}]},"finishReason":"STOP"}], "usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":2}});
    let good = json!({"responseId":"good", "candidates":[{"content":{"role":"model","parts":[{"text":"done"}]},"finishReason":"STOP"}], "usageMetadata":{"promptTokenCount":12,"candidatesTokenCount":3}});
    let transport = Transport::default();
    transport
        .remaining
        .lock()
        .unwrap()
        .extend([bad, good].map(|event| Bytes::from(format!("data: {event}\n\n"))));
    let client = gemini::Client::builder()
        .api_key("test")
        .http_client(MeteredHttpClient::new(
            transport.clone(),
            "google",
            WireProtocol::Gemini,
        ))
        .build()
        .unwrap();
    let agent = AgentLoop::new(Arc::new(PricedRecorder)).with_max_tokens(20);
    let mut session = context(journal.clone(), WireProtocol::Gemini, "google", "model")
        .scope(agent.test_session(
            Arc::new(AsyncToolCollection::<()>::new()),
            Arc::new(()),
            "system",
            UsageContext::system(AiFeature::Chat),
            client.completion_model("model"),
        ))
        .await;
    // The session and its spawned driver retain the scope after construction.
    let mut stream = session
        .send_message(vec![rig_core::message::Message::user("hello")])
        .await
        .unwrap();
    let mut output = String::new();
    while let Some(item) = stream.next().await {
        if let StreamPart::Content(text) = item.unwrap() {
            output.push_str(&text);
        }
    }
    assert_eq!(output, "done");
    assert_eq!(transport.calls.load(Ordering::SeqCst), 2);
    let finals = journal.finals.lock().unwrap();
    assert_eq!(finals.len(), 2);
    assert_ne!(finals[0].invocation_id, finals[1].invocation_id);
    assert_eq!(
        finals[0].usage,
        UsageEvidence::Reported(TrustedTokenUsage::from_disjoint(10, 2, 0, 0, 0))
    );
}

#[tokio::test]
async fn routing_fallback_is_attributed_to_actual_provider_and_wire_model() {
    use crate::model::anthropic_prompt_layout::AnthropicPromptLayout;
    use crate::model::router::{ModelRouter, RoutedModel};
    use rig_agent::agent::AgentBuilder;
    use rig_agent::completion::Prompt;
    use rig_core::providers::{anthropic, openai};

    let journal = Arc::new(Journal::default());
    let transport = Transport::new(anthropic_response());
    let anthropic = anthropic::Client::builder()
        .api_key("test")
        .http_client(AnthropicPromptLayout::new(MeteredHttpClient::new(
            transport.clone(),
            "anthropic",
            WireProtocol::Anthropic,
        )))
        .build()
        .unwrap();
    let openai = openai::Client::builder()
        .api_key("test")
        .http_client(MeteredHttpClient::new(
            transport.clone(),
            "openai",
            WireProtocol::Responses,
        ))
        .build()
        .unwrap();
    let router = ModelRouter::new(anthropic, openai);
    let routed = router.route_or_default("unknown/model");
    let model = routed.model_name().to_owned();
    let RoutedModel::Anthropic(routed) = routed else {
        panic!("expected native fallback")
    };
    context(
        journal.clone(),
        WireProtocol::Anthropic,
        "anthropic",
        &model,
    )
    .scope(async {
        // Deliberately malformed SDK response, but wire usage is persisted first.
        let agent = AgentBuilder::new(routed.completion())
            .max_tokens(20)
            .build();
        let _ = agent.prompt("hello").await;
    })
    .await;
    let begins = journal.begins.lock().unwrap();
    assert_eq!(begins.len(), 1);
    assert_eq!(
        begins[0].model,
        ProviderModel::new("anthropic", model).unwrap()
    );
    assert_eq!(journal.finals.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn responses_sdk_uses_the_capped_wire_budget_and_preserves_usage_on_parse_error() {
    use rig_agent::agent::AgentBuilder;
    use rig_agent::completion::Prompt;
    use rig_core::client::CompletionClient;
    use rig_core::providers::openai;

    let journal = Arc::new(Journal::default());
    let transport = Transport::new(Bytes::from(
        json!({"usage": {
            "input_tokens": 10, "output_tokens": 5, "input_tokens_details": {"cached_tokens": 2},
            "output_tokens_details": {"reasoning_tokens": 3}
        }})
        .to_string(),
    ));
    let client = openai::Client::builder()
        .api_key("test")
        .http_client(MeteredHttpClient::new(
            transport.clone(),
            "openai",
            WireProtocol::Responses,
        ))
        .build()
        .unwrap();
    let agent = AgentBuilder::new(client.completion_model("model"))
        .max_tokens(50)
        .build();
    context(journal.clone(), WireProtocol::Responses, "openai", "model")
        .scope(async {
            assert!(agent.prompt("hello").await.is_err());
        })
        .await;
    assert_eq!(transport.bodies.lock().unwrap()[0]["max_output_tokens"], 20);
    assert_eq!(
        journal.finals.lock().unwrap()[0].usage,
        UsageEvidence::Reported(TrustedTokenUsage::from_disjoint(8, 2, 2, 0, 3))
    );
}

#[tokio::test]
async fn compatible_sdk_authorizes_the_account_qualified_wire_model() {
    use crate::model::openai::OpenAiChatCompletionsModel;
    use crate::model::types::Model;
    use rig_agent::agent::AgentBuilder;
    use rig_agent::completion::Prompt;
    use rig_core::providers::openai;

    let journal = Arc::new(Journal::default());
    let transport = Transport::new(Bytes::from(json!({"usage": {
        "prompt_tokens": 10, "completion_tokens": 5, "prompt_tokens_details": {"cached_tokens": 2},
        "completion_tokens_details": {"reasoning_tokens": 3}
    }}).to_string()));
    let client = openai::CompletionsClient::builder()
        .api_key("test")
        .http_client(MeteredHttpClient::new(
            transport.clone(),
            "fireworks",
            WireProtocol::ChatCompletions,
        ))
        .build()
        .unwrap();
    let model = OpenAiChatCompletionsModel::new(
        Model::try_from("fireworks/kimi").unwrap(),
        Arc::new(client),
    );
    let agent = AgentBuilder::new(model.completion()).max_tokens(50).build();
    context(
        journal.clone(),
        WireProtocol::ChatCompletions,
        "fireworks",
        "accounts/fireworks/models/kimi",
    )
    .scope(async {
        assert!(agent.prompt("hello").await.is_err());
    })
    .await;
    assert_eq!(transport.bodies.lock().unwrap()[0]["max_tokens"], 20);
    assert_eq!(
        journal.begins.lock().unwrap()[0].model.model(),
        "accounts/fireworks/models/kimi"
    );
    assert_eq!(
        journal.finals.lock().unwrap()[0].usage,
        UsageEvidence::Reported(TrustedTokenUsage::from_disjoint(8, 2, 2, 0, 3))
    );
}

#[test]
fn incomplete_stream_snapshots_are_never_promoted_to_final_usage() {
    let mut gemini = Facts::new(WireProtocol::Gemini, false, None);
    gemini.event(br#"{"usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":2}}"#);
    gemini.event(br#"{"candidates":[{"finishReason":"STOP"}]}"#);
    assert!(matches!(gemini.evidence(), UsageEvidence::Missing(_)));
    let mut anthropic = Facts::new(WireProtocol::Anthropic, false, None);
    anthropic.event(
        br#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
    );
    anthropic.event(br#"{"type":"error"}"#);
    assert!(matches!(anthropic.evidence(), UsageEvidence::Missing(_)));
    // A mid-stream error may follow billed work, so it is never a plain
    // failure, which settles at zero.
    assert_eq!(anthropic.outcome, ProviderOutcome::Unknown);
    let mut chat = Facts::new(WireProtocol::ChatCompletions, false, None);
    chat.event(br#"{"choices":[{}],"usage":{"prompt_tokens":10,"completion_tokens":2}}"#);
    chat.event(b"[DONE]");
    assert!(matches!(chat.evidence(), UsageEvidence::Missing(_)));
}

#[test]
fn every_protocol_reports_why_the_provider_stopped() {
    let mut anthropic = Facts::new(WireProtocol::Anthropic, false, None);
    anthropic.event(
        br#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
    );
    anthropic.event(
        br#"{"type":"message_delta","delta":{"stop_reason":"refusal"},"usage":{"output_tokens":0}}"#,
    );
    anthropic.event(br#"{"type":"message_stop"}"#);
    assert_eq!(anthropic.stop_reason.as_deref(), Some("refusal"));

    let mut responses = Facts::new(WireProtocol::Responses, false, None);
    responses.event(br#"{"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"}}}"#);
    assert_eq!(responses.stop_reason.as_deref(), Some("max_output_tokens"));

    let mut completed = Facts::new(WireProtocol::Responses, false, None);
    completed.event(br#"{"type":"response.completed","response":{"status":"completed"}}"#);
    assert_eq!(completed.stop_reason.as_deref(), Some("completed"));

    let mut chat = Facts::new(WireProtocol::ChatCompletions, false, None);
    chat.event(br#"{"choices":[{"delta":{"content":"hi"},"finish_reason":null}]}"#);
    chat.event(br#"{"choices":[{"delta":{},"finish_reason":"length"}]}"#);
    chat.event(br#"{"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":2}}"#);
    assert_eq!(chat.stop_reason.as_deref(), Some("length"));

    let mut gemini = Facts::new(WireProtocol::Gemini, false, None);
    gemini.event(br#"{"candidates":[{"finishReason":"SAFETY"}]}"#);
    assert_eq!(gemini.stop_reason.as_deref(), Some("SAFETY"));
}

/// Rig's streaming span keeps only usage; the stop reason comes from here.
#[tokio::test]
async fn the_stop_reason_lands_on_the_model_call_span() {
    use opentelemetry::trace::TracerProvider as _;
    use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider};
    use tracing::Instrument as _;
    use tracing_subscriber::layer::SubscriberExt as _;

    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .build();
    let layer = tracing_opentelemetry::layer().with_tracer(provider.tracer("test"));
    let _guard = tracing::subscriber::set_default(tracing_subscriber::registry().with(layer));
    tracing::callsite::rebuild_interest_cache();

    let journal = Arc::new(Journal::default());
    let sse = concat!(
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg\",\"usage\":{\"input_tokens\":10,\"output_tokens\":1}}}\n\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"refusal\"},\"usage\":{\"output_tokens\":0}}\n\n",
        "data: {\"type\":\"message_stop\"}\n\n"
    );
    let client = MeteredHttpClient::new(Transport::new(sse), "anthropic", WireProtocol::Anthropic);
    context(
        journal.clone(),
        WireProtocol::Anthropic,
        "anthropic",
        "model",
    )
    .scope(
        async {
            let mut body = client.send_streaming(request()).await.unwrap().into_body();
            while body.next().await.is_some() {}
        }
        .instrument(tracing::info_span!("chat_streaming")),
    )
    .await;

    provider.force_flush().unwrap();
    let spans = exporter.get_finished_spans().unwrap();
    let call = spans
        .iter()
        .find(|span| span.name == "chat_streaming")
        .expect("the model call span finished");
    let reasons = call
        .attributes
        .iter()
        .find(|kv| kv.key.as_str() == attr::RESPONSE_FINISH_REASONS)
        .map(|kv| kv.value.to_string());
    assert_eq!(reasons.as_deref(), Some("[\"refusal\"]"));
}

#[tokio::test]
async fn replayed_admission_never_executes_again() {
    let journal = Arc::new(Journal {
        replay_begin: true,
        ..Default::default()
    });
    let transport = Transport::new(anthropic_response());
    let client = MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic);
    context(journal, WireProtocol::Anthropic, "anthropic", "model")
        .scope(async {
            assert!(client.send::<_, Bytes>(request()).await.is_err());
        })
        .await;
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn non_success_http_status_still_retains_reported_usage() {
    let journal = Arc::new(Journal::default());
    let context = context(
        journal.clone(),
        WireProtocol::Anthropic,
        "anthropic",
        "model",
    );
    let attempt = context
        .begin(
            ProviderModel::new("anthropic", "model").unwrap(),
            WireProtocol::Anthropic,
            &mut json!({"max_tokens":20}),
            None,
            None,
        )
        .await
        .unwrap();
    let error = http_client::Error::InvalidStatusCodeWithMessage(
        reqwest::StatusCode::INTERNAL_SERVER_ERROR,
        String::from_utf8(anthropic_response().to_vec()).unwrap(),
    );
    finish_failure(attempt, &error).await.unwrap();
    let finals = journal.finals.lock().unwrap();
    assert_eq!(finals[0].outcome, ProviderOutcome::Failed);
    assert!(matches!(finals[0].usage, UsageEvidence::Reported(_)));
    assert_eq!(
        finals[0].provider_request_id.as_ref().unwrap().as_str(),
        "msg-1"
    );
}

#[tokio::test]
async fn provider_excess_is_not_clipped_to_the_authorized_budget() {
    let journal = Arc::new(Journal::default());
    let transport = Transport::new(Bytes::from(
        json!({"usage":{"input_tokens":10,"output_tokens":1000}}).to_string(),
    ));
    let client = MeteredHttpClient::new(transport, "anthropic", WireProtocol::Anthropic);
    context(
        journal.clone(),
        WireProtocol::Anthropic,
        "anthropic",
        "model",
    )
    .scope(async {
        client.send::<_, Bytes>(request()).await.unwrap();
    })
    .await;
    assert_eq!(journal.begins.lock().unwrap()[0].token_budget.output(), 20);
    // The funding domain needs the full excess to classify Macro-absorbed usage;
    // the producer must neither truncate it nor invent customer liability.
    assert_eq!(
        journal.finals.lock().unwrap()[0].usage,
        UsageEvidence::Reported(TrustedTokenUsage::from_disjoint(10, 1000, 0, 0, 0))
    );
}

#[tokio::test]
async fn a_reshaped_anthropic_request_is_metered_with_its_cache_usage() {
    use crate::model::anthropic_prompt_layout::AnthropicPromptLayout;

    let journal = Arc::new(Journal::default());
    let transport = Transport::new(concat!(
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg\",\"usage\":{\"input_tokens\":4,\"cache_read_input_tokens\":30000,\"cache_creation_input_tokens\":250}}}\n\n",
        "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":7}}\n\n",
        "data: {\"type\":\"message_stop\"}\n\n",
    ));
    let client = AnthropicPromptLayout::new(MeteredHttpClient::new(
        transport.clone(),
        "anthropic",
        WireProtocol::Anthropic,
    ));
    let body = json!({
        "model": "model",
        "max_tokens": 50,
        "tools": [
            {"name": "LoadTools", "input_schema": {"type": "object"}, "cache_control": {"type": "ephemeral"}},
            {"name": "EditPresentation", "input_schema": {"type": "object"}, "defer_loading": true},
        ],
        "system": [
            {"type": "text", "text": "Shared"},
            {"type": "text", "text": "Task A", "cache_control": {"type": "ephemeral"}},
        ],
        "messages": [
            {"role": "user", "content": [{"type": "text", "text": "edit my deck"}]},
            {"role": "assistant", "content": [{"type": "tool_use", "id": "toolu_load", "name": "LoadTools", "input": {}}]},
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_load", "content": "loaded"}]},
        ],
        "cache_control": {"type": "ephemeral"},
        "macro_prompt_layout": {
            "cache_shared_system": true,
            "tool_references": [{"tool_use_id": "toolu_load", "tool_names": ["EditPresentation"]}],
        },
    });
    context(
        journal.clone(),
        WireProtocol::Anthropic,
        "anthropic",
        "model",
    )
    .scope(async {
        let request = Request::builder()
            .uri("https://example.test/v1/messages")
            .body(Bytes::from(body.to_string()))
            .unwrap();
        let mut stream = client.send_streaming(request).await.unwrap().into_body();
        while stream.next().await.is_some() {}
    })
    .await;

    let sent = transport.bodies.lock().unwrap()[0].clone();
    assert_eq!(sent.get("macro_prompt_layout"), None);
    assert_eq!(
        sent["messages"][2]["content"][0]["content"],
        json!([{"type": "tool_reference", "tool_name": "EditPresentation"}])
    );
    let begins = journal.begins.lock().unwrap();
    assert_eq!(begins.len(), 1, "metering admits the reshaped request");
    assert_eq!(
        journal.finals.lock().unwrap()[0].usage,
        UsageEvidence::Reported(TrustedTokenUsage::from_disjoint(4, 7, 30000, 250, 0))
    );
}

mod speed;

/// An Anthropic request always asks for prompt caching, so a rate that prices
/// cache tokens at zero would run them uncharged: the attempt is refused
/// before the provider, and finished as a failure without usage, which
/// settles at zero and frees its hold.
#[tokio::test]
async fn a_zero_cache_rate_refuses_anthropic_before_the_provider() {
    let journal = Arc::new(Journal {
        zero_cache: true,
        ..Default::default()
    });
    let transport = Transport::new(anthropic_response());
    let client = MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic);
    let result = context(
        journal.clone(),
        WireProtocol::Anthropic,
        "anthropic",
        "model",
    )
    .scope(client.send::<_, Bytes>(request()))
    .await;
    assert!(result.is_err());
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0);
    let finals = journal.finals.lock().unwrap();
    assert_eq!(finals.len(), 1);
    assert_eq!(finals[0].outcome, ProviderOutcome::Failed);
    assert!(matches!(finals[0].usage, UsageEvidence::Missing(_)));
}

fn counted_context(journal: Arc<Journal>, input_token_ceiling: u64) -> MeteringContext {
    MeteringContext::new(
        FinancialMode::Activated,
        FinancialCapability::Available(journal),
        UsageContext::system(AiFeature::Chat),
        vec![ProviderSupport {
            model: ProviderModel::new("anthropic", "model").unwrap(),
            protocol: WireProtocol::Anthropic,
            input_token_ceiling,
            output_token_ceiling: 20,
            zero_usage_is_missing: false,
            counted_on_gateway: false,
            long_tier_threshold: None,
        }],
    )
}

/// A direct Anthropic request of about 30,000 bytes: over
/// [`crate::COUNT_ABOVE_TOKENS`] by its bytes, so it is counted.
fn large_request() -> Request<Bytes> {
    let body = json!({
        "model": "model",
        "max_tokens": 50,
        "messages": [{"role": "user", "content": "x".repeat(30_000)}],
    });
    Request::builder()
        .uri("https://example.test/v1/messages")
        .header("x-api-key", "test-key")
        .body(Bytes::from(serde_json::to_vec(&body).unwrap()))
        .unwrap()
}

/// `large_request`'s byte bound: its bytes as sent (`max_tokens` clamped to
/// the profile's 20) plus role framing.
fn large_request_bound() -> u64 {
    let body = json!({
        "model": "model",
        "max_tokens": 20,
        "messages": [{"role": "user", "content": "x".repeat(30_000)}],
    });
    u64::try_from(serde_json::to_vec(&body).unwrap().len()).unwrap() + 64
}

/// A transport that answers the count with `count`, then the provider.
fn counting_transport(count: &'static [u8]) -> Transport {
    let transport = Transport::new(anthropic_response());
    transport
        .remaining
        .lock()
        .unwrap()
        .push_back(Bytes::from_static(count));
    transport
}

/// A funded request large by its bytes is counted first and held at its
/// exact count x 1.02 + 64; a count over its bytes is held at its bytes.
/// Neither is refused.
#[tokio::test]
async fn a_large_funded_prompt_is_counted_before_it_is_held() {
    let journal = Arc::new(Journal::default());
    let transport = counting_transport(br#"{"input_tokens":5000}"#);
    let client = MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic);
    counted_context(journal.clone(), 200_000)
        .scope(client.send::<_, Bytes>(large_request()))
        .await
        .unwrap();
    assert_eq!(transport.calls.load(Ordering::SeqCst), 2);
    let bodies = transport.bodies.lock().unwrap();
    assert!(
        bodies[0].get("max_tokens").is_none(),
        "the count sends no limit"
    );
    assert!(bodies[0].get("messages").is_some());
    assert_eq!(
        journal.begins.lock().unwrap()[0].token_budget.input(),
        5_164
    );

    let over = Arc::new(Journal::default());
    let transport = counting_transport(br#"{"input_tokens":50000}"#);
    let client = MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic);
    counted_context(over.clone(), 200_000)
        .scope(client.send::<_, Bytes>(large_request()))
        .await
        .unwrap();
    assert_eq!(transport.calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        over.begins.lock().unwrap()[0].token_budget.input(),
        large_request_bound()
    );
}

/// When the count cannot be had, a large funded request still runs, held
/// for its bytes, whatever the profile's `input_token_ceiling`: a route
/// without a probed window is never held short.
#[tokio::test]
async fn an_uncounted_large_prompt_is_held_for_its_bytes() {
    for fallback in [200_000, 1_000] {
        let held = large_request_bound();
        let journal = Arc::new(Journal::default());
        let transport = counting_transport(br#"{"error":"overloaded"}"#);
        let client =
            MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic);
        counted_context(journal.clone(), fallback)
            .scope(client.send::<_, Bytes>(large_request()))
            .await
            .unwrap();
        assert_eq!(transport.calls.load(Ordering::SeqCst), 2, "{fallback}");
        assert_eq!(journal.begins.lock().unwrap()[0].token_budget.input(), held);
    }
}

/// A funded call through Vercel is held to the same text-only profile as a
/// direct one, before anything is sent: built-in server tools, a 1-hour cache
/// TTL, images, fast mode and a thinking budget past the output ceiling are
/// refused; a plain request is admitted under Vercel's id.
#[tokio::test]
async fn funded_vercel_calls_keep_the_constrained_profile() {
    let routes = Arc::new(speed_routes());
    let refused = [
        json!({"model":"claude-haiku-4-5","max_tokens":50,"tools":[{"type":"web_search_20250305","name":"web_search"}]}),
        json!({"model":"claude-haiku-4-5","max_tokens":50,"system":[{"type":"text","text":"s","cache_control":{"type":"ephemeral","ttl":"1h"}}]}),
        json!({"model":"claude-haiku-4-5","max_tokens":50,"messages":[{"role":"user","content":[{"type":"image","source":{"type":"base64","media_type":"image/png","data":"AA=="}}]}]}),
        json!({"model":"claude-haiku-4-5","max_tokens":50,"speed":"fast"}),
        json!({"model":"claude-haiku-4-5","max_tokens":50,"thinking":{"type":"enabled","budget_tokens":30}}),
        json!({"model":"claude-haiku-4-5","max_tokens":50,"mcp_servers":[{"type":"url","url":"https://example.test"}]}),
    ];
    for body in refused {
        let journal = Arc::new(Journal::default());
        let transport = Transport::new(anthropic_response());
        let client =
            MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic)
                .with_gateway(crate::model::gateway::Gateway::VercelAnthropic)
                .with_gateway_routes(routes.clone());
        let scope = context(
            journal.clone(),
            WireProtocol::Anthropic,
            "vercel",
            ProviderSupport::ANY_MODEL,
        );
        let request = Request::builder()
            .uri("https://ai-gateway.vercel.sh/v1/messages")
            .header("x-api-key", "test-key")
            .body(Bytes::from(body.to_string()))
            .unwrap();
        assert!(
            scope.scope(client.send::<_, Bytes>(request)).await.is_err(),
            "{body}"
        );
        assert_eq!(transport.calls.load(Ordering::SeqCst), 0, "{body}");
        assert!(journal.begins.lock().unwrap().is_empty(), "{body}");
    }

    let journal = Arc::new(Journal::default());
    let transport = Transport::new(anthropic_response());
    let client = MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic)
        .with_gateway(crate::model::gateway::Gateway::VercelAnthropic)
        .with_gateway_routes(routes);
    let scope = context(
        journal.clone(),
        WireProtocol::Anthropic,
        "vercel",
        ProviderSupport::ANY_MODEL,
    );
    let request = Request::builder()
        .uri("https://ai-gateway.vercel.sh/v1/messages")
        .header("x-api-key", "test-key")
        .body(Bytes::from(
            json!({"model":"claude-haiku-4-5","max_tokens":50}).to_string(),
        ))
        .unwrap();
    scope.scope(client.send::<_, Bytes>(request)).await.unwrap();
    let begins = journal.begins.lock().unwrap();
    assert_eq!(begins.len(), 1);
    assert_eq!(
        begins[0].model,
        ProviderModel::new("vercel", "anthropic/claude-haiku-4.5").unwrap()
    );
    let sent = &transport.bodies.lock().unwrap()[0];
    assert_eq!(sent["max_tokens"], 20);
    assert_eq!(
        sent["providerOptions"]["gateway"]["zeroDataRetention"],
        true
    );
}

/// Routes for the funded Vercel test: Claude Haiku 4.5 only.
fn speed_routes() -> impl crate::model::gateway::GatewayRoutes {
    struct Haiku;
    impl crate::model::gateway::GatewayRoutes for Haiku {
        fn route<'a>(&'a self, id: &'a str) -> crate::model::gateway::RouteFuture<'a> {
            Box::pin(async move {
                (id == "vercel/anthropic/claude-haiku-4.5").then(|| {
                    crate::model::gateway::GatewayRoute {
                        providers: vec!["anthropic".to_owned()],
                        zdr: true,
                        limits: None,
                    }
                })
            })
        }
    }
    Haiku
}

fn vercel_funded_client(transport: &Transport) -> MeteredHttpClient<Transport> {
    MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic)
        .with_gateway(crate::model::gateway::Gateway::VercelAnthropic)
        .with_gateway_routes(Arc::new(speed_routes()))
}

fn vercel_request(body: Value) -> Request<Bytes> {
    Request::builder()
        .uri("https://ai-gateway.vercel.sh/v1/messages")
        .header("x-api-key", "test-key")
        .body(Bytes::from(body.to_string()))
        .unwrap()
}

/// A count marked as an estimate is held at the estimate margin:
/// x 1.30 + 4,160 (8,000 tokens is over the estimate floor of one token
/// per five bytes).
#[tokio::test]
async fn an_estimated_count_is_held_at_the_estimate_margin() {
    let journal = Arc::new(Journal::default());
    let transport = counting_transport(
        br#"{"input_tokens":8000,"providerMetadata":{"gateway":{"countTokens":{"estimated":true,"reason":"no_anthropic_endpoint"}}}}"#,
    );
    let client = MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic);
    counted_context(journal.clone(), 200_000)
        .scope(client.send::<_, Bytes>(large_request()))
        .await
        .unwrap();
    assert_eq!(transport.calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        journal.begins.lock().unwrap()[0].token_budget.input(),
        14_560
    );
}

mod local_count;
mod vercel_count;

/// Haiku 5.5's tier (100,000) on its own profile wins over the catch-all:
/// a prompt that cannot be shown under it is refused before anything is
/// held or sent to Vercel; one counted under it runs.
#[tokio::test]
async fn haiku_5_5_past_its_standard_price_never_reaches_vercel() {
    let scope = |journal: &Arc<Journal>| {
        MeteringContext::new(
            FinancialMode::Activated,
            FinancialCapability::Available(journal.clone()),
            UsageContext::system(AiFeature::Chat),
            vec![
                ProviderSupport {
                    model: ProviderModel::new("vercel", "anthropic/claude-haiku-5.5").unwrap(),
                    protocol: WireProtocol::Anthropic,
                    input_token_ceiling: 200_000,
                    output_token_ceiling: 20,
                    zero_usage_is_missing: true,
                    counted_on_gateway: true,
                    long_tier_threshold: Some(100_000),
                },
                ProviderSupport {
                    model: ProviderModel::new("vercel", ProviderSupport::ANY_MODEL).unwrap(),
                    protocol: WireProtocol::Anthropic,
                    input_token_ceiling: 200_000,
                    output_token_ceiling: 20,
                    zero_usage_is_missing: true,
                    counted_on_gateway: false,
                    long_tier_threshold: None,
                },
            ],
        )
    };
    let body = json!({"model": "claude-haiku-5-5", "max_tokens": 50, "messages": [{"role": "user", "content": "x".repeat(155_000)}]});

    // The count fails: held for its bytes, past the tier, refused.
    let journal = Arc::new(Journal::default());
    let transport = counting_transport(br#"{"error":"overloaded"}"#);
    let client = MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic)
        .with_gateway(crate::model::gateway::Gateway::VercelAnthropic)
        .with_gateway_routes(Arc::new(HaikuFive));
    let Err(error) = scope(&journal)
        .scope(client.send::<_, Bytes>(vercel_request(body.clone())))
        .await
    else {
        panic!("a Haiku 5.5 prompt that may be past its tier must be refused");
    };
    assert!(
        format!("{error:?}").contains("PastStandardPrice"),
        "{error:?}"
    );
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1, "only the count");
    assert!(journal.begins.lock().unwrap().is_empty());

    // Counted exact at 53,000 tokens: held at 54,124 and sent.
    let journal = Arc::new(Journal::default());
    let transport = counting_transport(
        br#"{"input_tokens":53000,"provider_metadata":{"gateway":{"countTokens":{"estimated":false}}}}"#,
    );
    let client = MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic)
        .with_gateway(crate::model::gateway::Gateway::VercelAnthropic)
        .with_gateway_routes(Arc::new(HaikuFive));
    scope(&journal)
        .scope(client.send::<_, Bytes>(vercel_request(body)))
        .await
        .unwrap();
    assert_eq!(transport.calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        journal.begins.lock().unwrap()[0].token_budget.input(),
        54_124
    );
}

struct HaikuFive;
impl crate::model::gateway::GatewayRoutes for HaikuFive {
    fn route<'a>(&'a self, _id: &'a str) -> crate::model::gateway::RouteFuture<'a> {
        Box::pin(async {
            Some(crate::model::gateway::GatewayRoute {
                providers: vec!["anthropic".to_owned()],
                zdr: true,
                limits: None,
            })
        })
    }
}

/// Through Vercel an all-zero or absent usage block is unresolved evidence,
/// never a free call, on the funded path.
#[tokio::test]
async fn zero_or_absent_vercel_usage_is_not_free() {
    for response in [
        r#"{"id":"msg_1","content":[],"usage":{"input_tokens":0,"output_tokens":0,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}"#,
        r#"{"id":"msg_1","content":[]}"#,
    ] {
        let journal = Arc::new(Journal::default());
        let transport = Transport::new(response.to_owned());
        let client = vercel_funded_client(&transport);
        let scope = context(
            journal.clone(),
            WireProtocol::Anthropic,
            "vercel",
            ProviderSupport::ANY_MODEL,
        );
        let _ = scope
            .scope(client.send::<_, Bytes>(vercel_request(
                json!({"model": "claude-haiku-4-5", "max_tokens": 50}),
            )))
            .await;
        let finals = journal.finals.lock().unwrap();
        assert_eq!(finals.len(), 1, "{response}");
        assert!(
            matches!(finals[0].usage, UsageEvidence::Missing(_)),
            "{response}: {:?}",
            finals[0].usage
        );
    }
}

/// An all-zero usage block through Vercel is unresolved on the unfunded
/// per-call path too: nothing is recorded as a free call.
#[tokio::test]
async fn zero_vercel_usage_records_nothing_unfunded() {
    #[derive(Default)]
    struct Recorder(Mutex<Vec<ai_usage::UsageEvent>>);
    impl ai_usage::UsageRecorder for Recorder {
        fn record(&self, event: ai_usage::UsageEvent) {
            self.0.lock().unwrap().push(event);
        }
    }
    let transport =
        Transport::new(r#"{"id":"msg_1","usage":{"input_tokens":0,"output_tokens":0}}"#.to_owned());
    let client = vercel_funded_client(&transport);
    let recorder = Arc::new(Recorder::default());
    let session = MeteringContext::for_session(
        recorder.clone(),
        &UsageContext::system(AiFeature::Chat),
        "vercel/anthropic/claude-haiku-4.5",
        crate::ModelSpeed::Standard,
    )
    .unwrap();
    let _ = session
        .scope(client.send::<_, Bytes>(vercel_request(
            json!({"model": "claude-haiku-4-5", "max_tokens": 50}),
        )))
        .await;
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);
    assert!(recorder.0.lock().unwrap().is_empty());
}

/// The prepaid-run cost check compares the journal's price with Vercel's
/// reported cost: equal reconciles, a dearer gateway is an undercharge, an
/// unpriced attempt is flagged, and no reported cost checks nothing.
#[tokio::test]
async fn the_prepaid_cost_check_compares_the_journal_price() {
    let journal = Arc::new(Journal::default());
    let transport = Transport::new(anthropic_response());
    let client = vercel_funded_client(&transport);
    let scope = context(
        journal.clone(),
        WireProtocol::Anthropic,
        "vercel",
        ProviderSupport::ANY_MODEL,
    );
    scope
        .scope(client.send::<_, Bytes>(vercel_request(
            json!({"model": "claude-haiku-4-5", "max_tokens": 50}),
        )))
        .await
        .unwrap();
    let request = journal.begins.lock().unwrap()[0].clone();
    let evidence = journal.finals.lock().unwrap()[0].clone();
    let admission = admission(request);
    let UsageEvidence::Reported(usage) = evidence.usage else {
        panic!("usage reported");
    };
    let public_usage = admission.rate.tokens.price(usage).unwrap();
    let ours = public_usage.units() as f64 / 1e12;
    let priced = InvocationRecord {
        admission: admission.clone(),
        state: InvocationState::Priced {
            evidence: evidence.clone(),
            public_usage,
        },
    };
    use crate::model::metering::reconcile_financial;
    assert_eq!(
        reconcile_financial(&priced, Some(ours)),
        Some(ai_usage::GatewayCostCheck::Reconciled)
    );
    assert_eq!(
        reconcile_financial(&priced, Some(ours * 1.5)),
        Some(ai_usage::GatewayCostCheck::UnderCharged)
    );
    assert_eq!(reconcile_financial(&priced, None), None);
    let pending = InvocationRecord {
        admission,
        state: InvocationState::Pending,
    };
    assert_eq!(
        reconcile_financial(&pending, Some(ours)),
        Some(ai_usage::GatewayCostCheck::Unpriced)
    );
}

/// Records the refused attempts this process's metered clients report.
struct Refusals(Mutex<Vec<super::super::generation_analytics::GenerationRecord>>);

impl super::super::generation_analytics::GenerationObserver for Refusals {
    fn observe(&self, record: super::super::generation_analytics::GenerationRecord) {
        if record.refusal.is_some() {
            self.0.lock().unwrap().push(record);
        }
    }
}

/// A prompt refused unsent past its model's standard price reaches
/// analytics as one failed `$ai_generation` named by its model, with the
/// fixed kind and no usage.
#[tokio::test]
async fn a_refused_unsent_prompt_is_one_failed_generation() {
    static REFUSALS: std::sync::OnceLock<Arc<Refusals>> = std::sync::OnceLock::new();
    let refusals = REFUSALS
        .get_or_init(|| {
            let refusals = Arc::new(Refusals(Mutex::new(Vec::new())));
            super::super::generation_analytics::install_generation_observer(refusals.clone());
            refusals
        })
        .clone();
    let journal = Arc::new(Journal::default());
    let context = MeteringContext::new(
        FinancialMode::Activated,
        FinancialCapability::Available(journal.clone()),
        UsageContext::system(AiFeature::Chat),
        vec![ProviderSupport {
            model: ProviderModel::new("anthropic", "refusal-wiring-model").unwrap(),
            protocol: WireProtocol::Anthropic,
            input_token_ceiling: 1_000,
            output_token_ceiling: 20,
            zero_usage_is_missing: false,
            counted_on_gateway: false,
            long_tier_threshold: Some(1_000),
        }],
    );
    let transport = Transport::new(anthropic_response());
    transport
        .remaining
        .lock()
        .unwrap()
        .push_back(Bytes::from_static(br#"{"input_tokens":5000}"#));
    let client = MeteredHttpClient::new(transport.clone(), "anthropic", WireProtocol::Anthropic);
    let body = json!({
        "model": "refusal-wiring-model",
        "max_tokens": 50,
        "messages": [{"role": "user", "content": "x".repeat(8_000)}],
    });
    let request = Request::builder()
        .uri("https://example.test/v1/messages")
        .header("x-api-key", "test-key")
        .body(Bytes::from(serde_json::to_vec(&body).unwrap()))
        .unwrap();
    let refused = context.scope(client.send::<_, Bytes>(request)).await;
    assert!(refused.is_err());
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0, "nothing sent");

    let records: Vec<_> = refusals
        .0
        .lock()
        .unwrap()
        .iter()
        .filter(|record| record.model == "refusal-wiring-model")
        .cloned()
        .collect();
    assert_eq!(records.len(), 1, "{records:?}");
    let record = &records[0];
    assert_eq!(record.provider, "anthropic");
    assert_eq!(record.refusal, Some("past_standard_price"));
    assert_eq!(record.outcome, ProviderOutcome::Failed);
    assert!(record.funded);
    assert!(record.http_status.is_none());
    assert!(matches!(record.usage, UsageEvidence::Missing(_)));
}
