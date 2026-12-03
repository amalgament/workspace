//! The sandbox model proxy (`crate::model::metering_proxy`): every call is a
//! funded run charged to its payer, refused unsent without credit or for a
//! model not offered, and settled from the gateway's usage even when the
//! caller leaves mid-stream.

use super::*;
use crate::model::gateway::{GatewayRoute, GatewayRoutes, RouteFuture};
use crate::model::metering_proxy::{
    MeteredModelProxy, MeteredProxyError, MeteredReply, OMITTED_TOOL_MEDIA, omit_tool_result_media,
};
use crate::{CloseFuture, ClosedFuture, FundedRuns};
use macro_user_id::user_id::MacroUserIdStr;

const OFFERED: &str = "vercel/anthropic/claude-haiku-4.5";

/// The gateway allowlist's route for [`OFFERED`]: zero data retention, one
/// provider.
struct Routes;

impl GatewayRoutes for Routes {
    fn route<'a>(&'a self, id: &'a str) -> RouteFuture<'a> {
        Box::pin(async move {
            (id == OFFERED).then(|| GatewayRoute {
                providers: vec!["anthropic".to_owned()],
                zdr: true,
                limits: None,
            })
        })
    }
}

/// Opens activated runs on `journal` (or unactivated ones) and reports each
/// run it is asked to close.
struct Funding {
    journal: Arc<Journal>,
    activated: bool,
    begun: Mutex<Vec<(UsageContext, RunId)>>,
    closed: tokio::sync::mpsc::UnboundedSender<RunId>,
}

impl Funding {
    fn new(
        journal: Arc<Journal>,
        activated: bool,
    ) -> (Arc<Self>, tokio::sync::mpsc::UnboundedReceiver<RunId>) {
        let (closed, closes) = tokio::sync::mpsc::unbounded_channel();
        (
            Arc::new(Self {
                journal,
                activated,
                begun: Mutex::default(),
                closed,
            }),
            closes,
        )
    }

    fn begun(&self) -> Vec<(UsageContext, RunId)> {
        self.begun.lock().unwrap().clone()
    }
}

impl FundedRuns for Funding {
    fn begin(&self, usage: UsageContext) -> MeteringContext {
        let mode = if self.activated {
            FinancialMode::Activated
        } else {
            FinancialMode::Legacy
        };
        let context = MeteringContext::new(
            mode,
            FinancialCapability::Available(self.journal.clone()),
            usage.clone(),
            vec![ProviderSupport {
                model: ProviderModel::new("vercel", ProviderSupport::ANY_MODEL).unwrap(),
                protocol: WireProtocol::Anthropic,
                input_token_ceiling: 100_000,
                output_token_ceiling: 20,
                zero_usage_is_missing: true,
                counted_on_gateway: false,
                long_tier_threshold: None,
            }],
        );
        self.begun.lock().unwrap().push((usage, context.run_id()));
        context
    }

    fn close(&self, run_id: RunId) -> CloseFuture<'_> {
        let _ = self.closed.send(run_id);
        Box::pin(async { Ok(()) })
    }

    fn renew(&self, _run_id: RunId) -> CloseFuture<'_> {
        Box::pin(async { Ok(()) })
    }

    fn is_closed(&self, _run_id: RunId) -> ClosedFuture<'_> {
        Box::pin(async { Ok(false) })
    }
}

fn owner() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from_email("owner@macro.com").unwrap()
}

/// What the egress service charges a sandbox call to: the session owner,
/// for one session (a fresh id).
fn payer() -> UsageContext {
    UsageContext::new(AiFeature::AgentSession, owner())
        .with_agent_session(Some(RunId::new().as_uuid()))
}

fn proxy(transport: &Transport, funding: Arc<Funding>) -> MeteredModelProxy<Transport> {
    MeteredModelProxy::with_transport(
        transport.clone(),
        "gateway-key",
        "https://ai-gateway.vercel.sh",
        funding,
    )
    .unwrap()
    .for_test(&[OFFERED], Arc::new(Routes))
}

fn body(model: &str, stream: bool) -> Bytes {
    Bytes::from(
        json!({
            "model": model,
            "max_tokens": 50,
            "stream": stream,
            "messages": [{"role": "user", "content": "hi"}],
        })
        .to_string(),
    )
}

fn sse() -> &'static str {
    "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg-s\",\"usage\":{\"input_tokens\":10,\"output_tokens\":1}}}\n\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":20}}\n\ndata: {\"type\":\"message_stop\"}\n\n"
}

async fn next_close(closes: &mut tokio::sync::mpsc::UnboundedReceiver<RunId>) -> RunId {
    tokio::time::timeout(Duration::from_secs(30), closes.recv())
        .await
        .expect("the run was closed")
        .expect("the funding is alive")
}

/// A funded call goes out once, with our key and nothing else the caller
/// sent, its hold is opened for the payer before sending, it settles at the
/// gateway's reported usage, and its run is closed.
#[tokio::test]
async fn proxy_funded_call_forwards_once_and_settles_to_the_payer() {
    let journal = Arc::new(Journal::default());
    let (funding, mut closes) = Funding::new(journal.clone(), true);
    let transport = Transport::new(anthropic_response());
    let proxy = proxy(&transport, funding.clone());

    let payer = payer();
    let session = payer.agent_session_id;
    let reply = proxy
        .forward(payer, body("claude-haiku-4-5", false))
        .await
        .expect("a funded call is answered");
    let MeteredReply::Whole(answer) = reply else {
        panic!("a non-streaming request gets a whole reply");
    };
    assert_eq!(answer, anthropic_response());
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);

    let begins = journal.begins.lock().unwrap().clone();
    assert_eq!(begins.len(), 1, "one hold, opened before sending");
    assert_eq!(begins[0].user, owner());
    assert_eq!(begins[0].feature, AiFeature::AgentSession);
    assert_eq!(begins[0].model.provider(), "vercel");
    assert_eq!(begins[0].model.model(), "anthropic/claude-haiku-4.5");
    let finals = journal.finals.lock().unwrap().clone();
    assert_eq!(finals.len(), 1);
    assert_eq!(finals[0].invocation_id, begins[0].invocation_id);
    assert_eq!(
        finals[0].usage,
        UsageEvidence::Reported(TrustedTokenUsage::from_disjoint(10, 5, 2, 3, 0))
    );

    let begun = funding.begun();
    assert_eq!(begun.len(), 1);
    assert!(session.is_some());
    assert_eq!(begun[0].0.agent_session_id, session);
    assert_eq!(next_close(&mut closes).await, begun[0].1);

    // Our key, as the gateway takes it, and only our headers.
    let headers = transport.headers.lock().unwrap()[0].clone();
    let mut names: Vec<&str> = headers.keys().map(|name| name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        ["anthropic-version", "authorization", "content-type"]
    );
    assert_eq!(headers["authorization"], "Bearer gateway-key");
    let sent = transport.bodies.lock().unwrap()[0].clone();
    assert_eq!(sent["model"], "anthropic/claude-haiku-4.5");
    assert_eq!(sent["max_tokens"], 20, "clamped to the funded ceiling");
    assert_eq!(
        sent["providerOptions"]["gateway"]["zeroDataRetention"],
        true
    );
}

/// Without credit the hold is refused, and nothing reaches the gateway.
#[tokio::test]
async fn proxy_without_credit_sends_nothing() {
    let journal = Arc::new(Journal {
        deny_after: Some(0),
        ..Journal::default()
    });
    let (funding, mut closes) = Funding::new(journal.clone(), true);
    let transport = Transport::new(anthropic_response());
    let proxy = proxy(&transport, funding.clone());

    let refused = proxy
        .forward(payer(), body("claude-haiku-4-5", false))
        .await;
    assert!(matches!(refused, Err(MeteredProxyError::Unfunded)));
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0);
    assert_eq!(next_close(&mut closes).await, funding.begun()[0].1);

    let refused = proxy.forward(payer(), body("claude-haiku-4-5", true)).await;
    assert!(matches!(refused, Err(MeteredProxyError::Unfunded)));
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0);
}

/// A model off the allowlist is refused before a run is opened or anything
/// is sent; so is a body that names no model.
#[tokio::test]
async fn proxy_refuses_a_model_not_offered_before_anything() {
    let journal = Arc::new(Journal::default());
    let (funding, _closes) = Funding::new(journal.clone(), true);
    let transport = Transport::new(anthropic_response());
    let proxy = proxy(&transport, funding.clone());

    for model in [
        "claude-opus-5-5",
        "openai/gpt-5.5",
        "vercel/anthropic/claude-haiku-4.5",
    ] {
        let refused = proxy.forward(payer(), body(model, false)).await;
        assert!(
            matches!(refused, Err(MeteredProxyError::NotOffered)),
            "{model}"
        );
    }
    let refused = proxy.forward(payer(), Bytes::from_static(b"{}")).await;
    assert!(matches!(refused, Err(MeteredProxyError::Malformed)));
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0);
    assert!(journal.begins.lock().unwrap().is_empty());
    assert!(funding.begun().is_empty());
}

/// A run that is not activated (no prepaid funding) sends nothing.
#[tokio::test]
async fn proxy_refuses_outside_an_activated_run() {
    let journal = Arc::new(Journal::default());
    let (funding, _closes) = Funding::new(journal.clone(), false);
    let transport = Transport::new(anthropic_response());
    let proxy = proxy(&transport, funding);

    let refused = proxy
        .forward(payer(), body("claude-haiku-4-5", false))
        .await;
    assert!(matches!(refused, Err(MeteredProxyError::Unfunded)));
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0);
    assert!(journal.begins.lock().unwrap().is_empty());
}

/// A caller that drops the stream without reading it does not stop
/// settlement: the gateway's stream is read to its end, the attempt settles
/// at the reported usage, and only then is the run closed.
#[tokio::test]
async fn proxy_streaming_disconnect_still_settles() {
    let journal = Arc::new(Journal::default());
    let (funding, mut closes) = Funding::new(journal.clone(), true);
    let transport = Transport::new(sse());
    let proxy = proxy(&transport, funding.clone());

    let reply = proxy
        .forward(payer(), body("claude-haiku-4-5", true))
        .await
        .expect("a funded stream is answered");
    let MeteredReply::Stream(stream) = reply else {
        panic!("a streaming request gets a stream");
    };
    drop(stream);

    assert_eq!(next_close(&mut closes).await, funding.begun()[0].1);
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);
    let begins = journal.begins.lock().unwrap().clone();
    assert_eq!(begins.len(), 1);
    assert_eq!(begins[0].user, owner());
    let finals = journal.finals.lock().unwrap().clone();
    assert_eq!(finals.len(), 1, "settled before the run was closed");
    assert_eq!(
        finals[0].usage,
        UsageEvidence::Reported(TrustedTokenUsage::from_disjoint(10, 20, 0, 0, 0))
    );
}

/// A caller that reads the stream gets the gateway's events, and the attempt
/// settles the same way.
#[tokio::test]
async fn proxy_streaming_reply_is_passed_through_and_settled() {
    let journal = Arc::new(Journal::default());
    let (funding, mut closes) = Funding::new(journal.clone(), true);
    let transport = Transport::new(sse());
    let proxy = proxy(&transport, funding.clone());

    let MeteredReply::Stream(mut stream) = proxy
        .forward(payer(), body("claude-haiku-4-5", true))
        .await
        .expect("a funded stream is answered")
    else {
        panic!("a streaming request gets a stream");
    };
    let mut received = Vec::new();
    while let Some(chunk) = stream.next().await {
        received.extend_from_slice(&chunk.expect("no error"));
    }
    assert_eq!(received, sse().as_bytes());
    next_close(&mut closes).await;
    assert_eq!(journal.finals.lock().unwrap().len(), 1);
}

/// A stream that hangs after its headers, while its caller still reads, is
/// ended as timed out: the caller reads an Anthropic `error` event, and the
/// run is closed rather than held open by the hung gateway.
#[tokio::test(start_paused = true)]
async fn proxy_stream_hung_after_headers_times_out_and_closes_its_run() {
    let journal = Arc::new(Journal::default());
    let (funding, mut closes) = Funding::new(journal.clone(), true);
    let transport = Transport {
        stall: true,
        ..Transport::new(sse())
    };
    let proxy = proxy(&transport, funding.clone());

    let MeteredReply::Stream(mut stream) = proxy
        .forward(payer(), body("claude-haiku-4-5", true))
        .await
        .expect("a funded stream is answered")
    else {
        panic!("a streaming request gets a stream");
    };
    let mut received = Vec::new();
    while let Some(chunk) = stream.next().await {
        received.extend_from_slice(&chunk.expect("no transport error"));
    }
    let received = String::from_utf8(received).expect("text");
    assert!(received.starts_with("event: error\n"), "{received}");
    assert!(received.contains("\"code\":\"timed_out\""), "{received}");
    assert_eq!(next_close(&mut closes).await, funding.begun()[0].1);
}

/// A caller that holds the stream but stops reading cannot hold the funded
/// run open: past the idle limit it counts as gone, the gateway's stream is
/// drained without it, the attempt settles and the run closes.
#[tokio::test(start_paused = true)]
async fn proxy_stream_with_a_stalled_reader_still_closes_its_run() {
    let journal = Arc::new(Journal::default());
    let (funding, mut closes) = Funding::new(journal.clone(), true);
    // Far more chunks than the buffer holds, so the sender must wait.
    let long = sse().repeat(40);
    let transport = Transport::new(long);
    let proxy = proxy(&transport, funding.clone());

    let MeteredReply::Stream(stream) = proxy
        .forward(payer(), body("claude-haiku-4-5", true))
        .await
        .expect("a funded stream is answered")
    else {
        panic!("a streaming request gets a stream");
    };
    // Held, never read. The wait outlasts the idle limit on paused time.
    let closed = tokio::time::timeout(Duration::from_secs(1_000), closes.recv())
        .await
        .expect("the run was closed")
        .expect("the funding is alive");
    assert_eq!(closed, funding.begun()[0].1);
    assert_eq!(journal.finals.lock().unwrap().len(), 1, "settled");
    drop(stream);
}

/// A conversation whose tool returned screenshots (a site capture), as
/// opencode sends it: the images sit in the `tool_result`'s content, the last
/// one carrying the cache breakpoint.
fn body_with_tool_screenshots(model: &str) -> Bytes {
    let png = json!({"type": "base64", "media_type": "image/png", "data": "iVBORw0KGgoAAAA"});
    Bytes::from(
        json!({
            "model": model,
            "max_tokens": 50,
            "messages": [
                {"role": "user", "content": "rebuild my site"},
                {"role": "assistant", "content": [
                    {"type": "tool_use", "id": "toolu_1", "name": "macro_CallTool",
                     "input": {"name": "CaptureSite"}},
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "toolu_1", "content": [
                        {"type": "text", "text": "{\"captureId\":\"c\"}"},
                        {"type": "image", "source": png},
                        {"type": "image", "source": png,
                         "cache_control": {"type": "ephemeral"}},
                    ]},
                ]},
            ],
        })
        .to_string(),
    )
}

/// Screenshots a tool returned are sent as a note, not refused: the call is
/// held and settled like any other, the tool's text stays, and the cache
/// breakpoint moves to the note that took the image's place.
#[tokio::test]
async fn proxy_leaves_tool_result_images_out_and_meters_the_rest() {
    let journal = Arc::new(Journal::default());
    let (funding, mut closes) = Funding::new(journal.clone(), true);
    let transport = Transport::new(anthropic_response());
    let proxy = proxy(&transport, funding.clone());

    let reply = proxy
        .forward(payer(), body_with_tool_screenshots("claude-haiku-4-5"))
        .await
        .expect("a call whose tool returned screenshots is answered");
    assert!(matches!(reply, MeteredReply::Whole(_)));
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        journal.begins.lock().unwrap().len(),
        1,
        "held before sending"
    );
    assert_eq!(journal.finals.lock().unwrap().len(), 1, "settled");
    assert_eq!(next_close(&mut closes).await, funding.begun()[0].1);

    let sent = transport.bodies.lock().unwrap()[0].clone();
    assert!(
        !sent.to_string().contains("iVBORw0KGgo"),
        "no pixels reach the gateway"
    );
    let content = &sent["messages"][2]["content"][0]["content"];
    assert_eq!(content[0]["text"], "{\"captureId\":\"c\"}");
    for note in [&content[1], &content[2]] {
        assert_eq!(note["type"], "text");
        assert_eq!(note["text"], OMITTED_TOOL_MEDIA);
    }
    assert!(content[1].get("cache_control").is_none());
    assert_eq!(content[2]["cache_control"], json!({"type": "ephemeral"}));
}

/// An image the caller sent outside a tool result is still refused unsent.
#[tokio::test]
async fn proxy_still_refuses_an_image_outside_a_tool_result() {
    let journal = Arc::new(Journal::default());
    let (funding, _closes) = Funding::new(journal.clone(), true);
    let transport = Transport::new(anthropic_response());
    let proxy = proxy(&transport, funding);

    let body = json!({
        "model": "claude-haiku-4-5",
        "max_tokens": 50,
        "messages": [{"role": "user", "content": [
            {"type": "text", "text": "what is this"},
            {"type": "image", "source": {"type": "base64", "media_type": "image/png",
                                         "data": "iVBORw0KGgoAAAA"}},
        ]}],
    });
    let refused = proxy.forward(payer(), Bytes::from(body.to_string())).await;
    assert!(matches!(refused, Err(MeteredProxyError::Unsupported)));
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0);
}

/// Images and documents in tool results become notes; text, tool results
/// without block content and images elsewhere are left as they are.
#[test]
fn omit_tool_result_media_replaces_only_tool_result_media() {
    let pdf = json!({"type": "base64", "media_type": "application/pdf", "data": "JVBERi0"});
    let mut body = json!({
        "messages": [
            {"role": "user", "content": [
                {"type": "image", "source": {}},
                {"type": "tool_result", "tool_use_id": "a", "content": "plain text"},
                {"type": "tool_result", "tool_use_id": "b", "content": [
                    {"type": "document", "source": pdf},
                    {"type": "text", "text": "kept"},
                ]},
            ]},
            {"role": "assistant", "content": "no blocks"},
        ],
    });
    let before = body.clone();
    assert_eq!(omit_tool_result_media(&mut body), 1);
    assert_eq!(
        body["messages"][0]["content"][0],
        before["messages"][0]["content"][0]
    );
    assert_eq!(
        body["messages"][0]["content"][1],
        before["messages"][0]["content"][1]
    );
    assert_eq!(
        body["messages"][0]["content"][2]["content"],
        json!([{"type": "text", "text": OMITTED_TOOL_MEDIA}, {"type": "text", "text": "kept"}])
    );
    assert_eq!(body["messages"][1], before["messages"][1]);
    assert_eq!(omit_tool_result_media(&mut json!({"model": "m"})), 0);
}
