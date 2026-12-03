//! Model calls made on a sandboxed coding agent's behalf, metered exactly like
//! a chat turn's.
//!
//! A coding agent in a sandbox (opencode) speaks the Anthropic Messages API to
//! the egress service, which hands the request body here with the session
//! owner as the payer. Each request becomes one funded run of its own
//! ([`FundedRuns::begin`]): the call goes out through the same
//! [`MeteredHttpClient`] chat uses, routed to Vercel AI Gateway with zero data
//! retention, so the gateway allowlist, the funded profiles, the hold opened
//! before sending, prompt counting, and settlement from the gateway's reported
//! usage are all the chat turn's own code. The run is closed only after the
//! attempt finished, including when the caller went away mid-stream.
//!
//! Nothing the caller sent reaches the gateway except the body: the request
//! is rebuilt here with our key and fixed headers.

use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use ai_usage::UsageContext;
use ai_usage::financial::{FinancialError, RunId};
use bytes::Bytes;
use futures::{Stream, StreamExt};
use rig_core::http_client::{self, HeaderValue, HttpClientExt, Request, ReqwestClient};
use serde_json::Value;
use tracing::Instrument as _;

use super::gateway::{
    Gateway, GatewayError, VERCEL_ANTHROPIC_BASE_URL, VERCEL_METERED_PREFIX, published_models,
    vercel_model_id,
};
use super::metering::{MeteringContext, MeteringError, WireProtocol};
use super::metering_http::MeteredHttpClient;
use crate::FundedRuns;
use crate::error::AgentError;

/// The Anthropic API version every proxied request is sent with. The
/// caller's own `anthropic-version` is not forwarded.
const ANTHROPIC_VERSION: &str = "2023-06-01";

/// How long a stream whose caller went away may keep running so its usage is
/// read and settled. Past it the attempt is finished as interrupted, which
/// charges its hold.
const ABANDONED_DRAIN: Duration = Duration::from_secs(300);

/// Chunks buffered between the gateway and a slow caller.
const STREAM_BUFFER: usize = 16;

/// How long the gateway may take to answer a call's headers. Past it the
/// call is answered as timed out (504).
const FIRST_BYTE_TIMEOUT: Duration = Duration::from_secs(120);

/// How long a stream may go without a chunk while its caller still reads.
/// Anthropic streams send `ping` events while the model thinks, so a stream
/// this quiet is hung, not slow.
const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(120);

/// The longest a streamed reply may run while its caller still reads.
const STREAM_LIMIT: Duration = Duration::from_secs(20 * 60);

/// What a caller reads when its stream hung or ran past its limit: an
/// Anthropic `error` event, which ends the reply, with a plain message and
/// the same code the egress's error envelope uses.
const STREAM_TIMED_OUT_EVENT: &str = "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"timeout_error\",\"message\":\"The model took too long to answer. Try again.\",\"code\":\"timed_out\"}}\n\n";

/// A model reply on its way back to the sandbox.
pub enum MeteredReply {
    /// A non-streaming reply, already settled.
    Whole(Bytes),
    /// A streaming reply (server-sent events). Settled when the gateway's
    /// stream ends, whether or not the caller is still reading.
    Stream(ReplyStream),
}

/// The body of a streaming [`MeteredReply`].
pub type ReplyStream = Pin<Box<dyn Stream<Item = Result<Bytes, MeteredProxyError>> + Send>>;

/// Why a proxied model call did not produce a reply.
#[derive(Debug, thiserror::Error)]
pub enum MeteredProxyError {
    /// The model is not on the gateway allowlist, has no route, or has no
    /// published rate. Nothing was sent.
    #[error("the model is not offered")]
    NotOffered,
    /// The body is not an Anthropic Messages request with a model.
    #[error("the request is not an Anthropic Messages request")]
    Malformed,
    /// The request uses something metering cannot price or bound (images,
    /// files, a missing `max_tokens`, fast mode). Nothing was sent.
    #[error("the request is not supported for prepaid AI")]
    Unsupported,
    /// The prompt is over the prepaid ceiling, or too large to count.
    #[error("the request is over the prepaid AI size limit")]
    TooLarge,
    /// The payer's organization has no credit for the call. Nothing was sent.
    #[error("no prepaid AI credit is available")]
    Unfunded,
    /// The gateway answered with a non-success status.
    #[error("the gateway answered {status}")]
    Upstream {
        /// The gateway's status.
        status: u16,
        /// The gateway's error body.
        body: String,
    },
    /// Anything else: transport, the journal, a stopped run.
    #[error("the model call failed: {0}")]
    Failed(String),
}

/// Which models may be called.
#[derive(Clone)]
enum Offered {
    /// The gateway allowlist the composition root publishes
    /// ([`super::gateway::set_gateway_models`]).
    Published,
    /// A fixed list of gateway ids, for tests.
    #[cfg(test)]
    Only(Arc<Vec<String>>),
}

/// Forwards Anthropic Messages requests to Vercel AI Gateway, each as one
/// funded run charged to its payer.
pub struct MeteredModelProxy<H = ReqwestClient> {
    client: MeteredHttpClient<H>,
    funding: Arc<dyn FundedRuns>,
    api_key: HeaderValue,
    messages_url: String,
    offered: Offered,
}

impl MeteredModelProxy<ReqwestClient> {
    /// The proxy on `AI_GATEWAY_API_KEY`, or `None` when the key is unset.
    pub fn from_env(funding: Arc<dyn FundedRuns>) -> Result<Option<Self>, AgentError> {
        let key = super::router::AiGatewayApiKey::new();
        let Some(key) = key
            .as_ref()
            .and_then(|key| key.value())
            .map(str::trim)
            .filter(|key| !key.is_empty())
        else {
            return Ok(None);
        };
        // No executions may hide below the financial HTTP boundary.
        let http = ReqwestClient::builder()
            .retry(reqwest::retry::never())
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| http_client::Error::Instance(Box::new(error)))?;
        Self::with_transport(http, key, VERCEL_ANTHROPIC_BASE_URL, funding).map(Some)
    }
}

impl<H: HttpClientExt + Clone + 'static> MeteredModelProxy<H> {
    /// The proxy over `inner`, sending to `base_url`'s `/v1/messages`.
    pub(crate) fn with_transport(
        inner: H,
        api_key: &str,
        base_url: &str,
        funding: Arc<dyn FundedRuns>,
    ) -> Result<Self, AgentError> {
        let mut api_key = HeaderValue::from_str(api_key)
            .map_err(|error| AgentError::Other(anyhow::anyhow!("gateway key: {error}")))?;
        api_key.set_sensitive(true);
        Ok(Self {
            client: MeteredHttpClient::new(inner, "anthropic", WireProtocol::Anthropic)
                .with_gateway(Gateway::VercelAnthropic),
            funding,
            api_key,
            messages_url: format!("{}/v1/messages", base_url.trim_end_matches('/')),
            offered: Offered::Published,
        })
    }

    /// Only `ids` (`vercel/<vendor>/<model>`) are offered, and gateway calls
    /// are checked against `routes`.
    #[cfg(test)]
    pub(crate) fn for_test(
        mut self,
        ids: &[&str],
        routes: Arc<dyn super::gateway::GatewayRoutes>,
    ) -> Self {
        self.offered = Offered::Only(Arc::new(ids.iter().map(|id| (*id).to_owned()).collect()));
        self.client = self.client.with_gateway_routes(routes);
        self
    }

    /// Whether `model`, as a Messages request names it (`claude-haiku-4-5`,
    /// `anthropic/claude-haiku-4.5`, `openai/gpt-5.5`), is on the gateway
    /// allowlist. A model not offered is refused before anything is sent.
    pub fn offers(&self, model: &str) -> bool {
        let id = format!("{VERCEL_METERED_PREFIX}{}", vercel_model_id(model.trim()));
        match &self.offered {
            Offered::Published => published_models().get(&id).is_some(),
            #[cfg(test)]
            Offered::Only(ids) => ids.iter().any(|offered| *offered == id),
        }
    }

    /// Send `body`, an Anthropic Messages request, as one funded run charged
    /// to `payer`. Streams when the body asks to (`"stream": true`).
    ///
    /// The run is closed once its attempt is finished. The work runs on its
    /// own task, so a caller that goes away does not stop settlement.
    pub async fn forward(
        &self,
        payer: UsageContext,
        body: Bytes,
    ) -> Result<MeteredReply, MeteredProxyError> {
        let mut parsed: Value =
            serde_json::from_slice(&body).map_err(|_| MeteredProxyError::Malformed)?;
        let model = parsed
            .get("model")
            .and_then(Value::as_str)
            .ok_or(MeteredProxyError::Malformed)?;
        if !self.offers(model) {
            return Err(MeteredProxyError::NotOffered);
        }
        let streaming = parsed.get("stream").and_then(Value::as_bool) == Some(true);
        // A tool's screenshots would refuse this call and every later one in
        // the conversation: metering cannot price images, so they go as a
        // note instead. Images anywhere else are still refused.
        let omitted = omit_tool_result_media(&mut parsed);
        let body = if omitted == 0 {
            body
        } else {
            tracing::info!(
                omitted,
                "sandbox model call: tool result images left out for metering"
            );
            Bytes::from(serde_json::to_vec(&parsed).map_err(|_| MeteredProxyError::Malformed)?)
        };
        let request = self.request(body)?;

        // The payer's run. Every attempt inside reserves its own hold before
        // anything is sent; without an activated scope nothing is sent.
        let scope = self
            .funding
            .begin(payer)
            .with_analytics_label(super::generation_analytics::CODER_LABEL);
        if !scope.activated() {
            tracing::error!("sandbox model call refused: the funded scope is not activated");
            return Err(MeteredProxyError::Unfunded);
        }
        let run = RunCloser {
            funding: Arc::clone(&self.funding),
            run_id: scope.run_id(),
        };
        let client = self.client.clone();
        let (reply, replied) = tokio::sync::oneshot::channel();
        let work = async move {
            if streaming {
                stream_reply(client, scope, request, reply).await;
            } else {
                let result = send_whole(&client, &scope, request).await;
                let _ = reply.send(result);
            }
            run.close().await;
        };
        tokio::spawn(work.in_current_span());
        replied
            .await
            .map_err(|_| MeteredProxyError::Failed("the model call task ended".to_owned()))?
    }

    /// The gateway request: our URL, our key, fixed headers, the caller's
    /// body. The metered client rewrites the body for the gateway.
    fn request(&self, body: Bytes) -> Result<Request<Bytes>, MeteredProxyError> {
        Request::builder()
            .method("POST")
            .uri(&self.messages_url)
            .header("content-type", "application/json")
            .header("anthropic-version", ANTHROPIC_VERSION)
            .header("x-api-key", self.api_key.clone())
            .body(body)
            .map_err(|_| MeteredProxyError::Malformed)
    }
}

/// What a model reads in place of an image or file a tool returned.
pub(crate) const OMITTED_TOOL_MEDIA: &str = "[An image or file this tool returned was left out: \
prepaid AI cannot read images or files here. Work from the tool's text and JSON.]";

/// Replaces every image or document block inside a `tool_result`'s content
/// with a text note ([`OMITTED_TOOL_MEDIA`]) that keeps the block's
/// `cache_control`, so the prompt cache breakpoint stays where the caller put
/// it. Returns how many blocks were replaced. Only tool results are touched:
/// an image the caller sent anywhere else is left for metering to refuse.
pub(crate) fn omit_tool_result_media(body: &mut Value) -> usize {
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return 0;
    };
    let mut omitted = 0;
    let results = messages
        .iter_mut()
        .filter_map(|message| message.get_mut("content")?.as_array_mut())
        .flatten()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("tool_result"));
    for result in results {
        let Some(content) = result.get_mut("content").and_then(Value::as_array_mut) else {
            continue;
        };
        for block in content {
            if !matches!(
                block.get("type").and_then(Value::as_str),
                Some("image" | "document")
            ) {
                continue;
            }
            let mut note = serde_json::json!({"type": "text", "text": OMITTED_TOOL_MEDIA});
            if let Some(cache_control) = block.get("cache_control") {
                note["cache_control"] = cache_control.clone();
            }
            *block = note;
            omitted += 1;
        }
    }
    omitted
}

/// One non-streaming call inside `scope`.
async fn send_whole<H: HttpClientExt + Clone + 'static>(
    client: &MeteredHttpClient<H>,
    scope: &MeteringContext,
    request: Request<Bytes>,
) -> Result<MeteredReply, MeteredProxyError> {
    // The metered client reads the scope when the call is made, so it is
    // made inside the scope.
    let sent = async { client.send::<_, Bytes>(request).await };
    // A whole reply's headers come only once the model is done, so headers
    // and body share the stream's whole limit rather than the first-byte one.
    let deadline = tokio::time::Instant::now() + STREAM_LIMIT;
    let response = tokio::time::timeout_at(deadline, scope.scope(sent))
        .await
        .map_err(|_| timed_out())?
        .map_err(refusal)?;
    let body = tokio::time::timeout_at(deadline, response.into_body())
        .await
        .map_err(|_| timed_out())?
        .map_err(refusal)?;
    Ok(MeteredReply::Whole(body))
}

/// One streaming call inside `scope`: the reply is handed over as soon as the
/// gateway answers, and the gateway's stream is read to its end whether or
/// not the caller still reads it, so the attempt settles from the usage the
/// gateway reports.
async fn stream_reply<H: HttpClientExt + Clone + 'static>(
    client: MeteredHttpClient<H>,
    scope: MeteringContext,
    request: Request<Bytes>,
    reply: tokio::sync::oneshot::Sender<Result<MeteredReply, MeteredProxyError>>,
) {
    let sent = async { client.send_streaming(request).await };
    let mut upstream = match tokio::time::timeout(FIRST_BYTE_TIMEOUT, scope.scope(sent)).await {
        Ok(Ok(response)) => response.into_body(),
        Ok(Err(error)) => {
            let _ = reply.send(Err(refusal(error)));
            return;
        }
        Err(_) => {
            tracing::warn!("sandbox model call did not answer its headers in time");
            let _ = reply.send(Err(timed_out()));
            return;
        }
    };
    let limit = tokio::time::Instant::now() + STREAM_LIMIT;
    let (tx, rx) = tokio::sync::mpsc::channel(STREAM_BUFFER);
    let stream = async_stream::stream! {
        let mut rx = rx;
        while let Some(chunk) = rx.recv().await { yield chunk; }
    };
    // A caller gone before the reply was handed over is a caller gone.
    let mut abandoned_at = reply
        .send(Ok(MeteredReply::Stream(Box::pin(stream))))
        .is_err()
        .then(|| tokio::time::Instant::now() + ABANDONED_DRAIN);
    loop {
        let next = match abandoned_at {
            Some(deadline) => match tokio::time::timeout_at(deadline, upstream.next()).await {
                Ok(next) => next,
                Err(_) => {
                    tracing::warn!("abandoned sandbox model stream did not finish in time");
                    break;
                }
            },
            None => {
                let quiet = std::cmp::min(tokio::time::Instant::now() + STREAM_IDLE_TIMEOUT, limit);
                tokio::select! {
                    next = upstream.next() => next,
                    () = tx.closed() => {
                        abandoned_at = Some(tokio::time::Instant::now() + ABANDONED_DRAIN);
                        continue;
                    }
                    () = tokio::time::sleep_until(quiet) => {
                        // Hung after its headers, or past its limit: the
                        // caller hears a timeout and the attempt ends here,
                        // finished as interrupted, so the run closes.
                        tracing::warn!(
                            past_limit = tokio::time::Instant::now() >= limit,
                            "sandbox model stream went quiet; ending it as timed out"
                        );
                        let event = Ok(Bytes::from_static(STREAM_TIMED_OUT_EVENT.as_bytes()));
                        let _ = tokio::time::timeout(STREAM_IDLE_TIMEOUT, tx.send(event)).await;
                        break;
                    }
                }
            }
        };
        // Read to the end even past an error: the metered stream ends only
        // once its attempt is finished, and the run is closed after that.
        let Some(chunk) = next else { break };
        if abandoned_at.is_some() {
            continue;
        }
        // A caller that stops reading holds the funded run and its hold as
        // surely as a hung gateway: a send that waits past the idle limit,
        // or past the stream's limit, counts the caller as gone, and the
        // stream is drained without it (bounded) so the run closes.
        let wait = std::cmp::min(tokio::time::Instant::now() + STREAM_IDLE_TIMEOUT, limit);
        match tokio::time::timeout_at(wait, tx.send(chunk.map_err(refusal))).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) => abandoned_at = Some(tokio::time::Instant::now() + ABANDONED_DRAIN),
            Err(_) => {
                tracing::warn!("sandbox model caller stopped reading; draining without it");
                abandoned_at = Some(tokio::time::Instant::now() + ABANDONED_DRAIN);
            }
        }
    }
}

/// A call the gateway did not answer in time, as the caller hears it.
fn timed_out() -> MeteredProxyError {
    MeteredProxyError::Upstream {
        status: 504,
        body: String::new(),
    }
}

/// Closes a run once its work is over, so settlement charges it.
struct RunCloser {
    funding: Arc<dyn FundedRuns>,
    run_id: RunId,
}

impl RunCloser {
    async fn close(self) {
        if let Err(error) = self.funding.close(self.run_id).await {
            tracing::error!(?error, run_id = %self.run_id.as_uuid(), "failed to close a sandbox model run");
        }
    }
}

/// What a metered client's failure means for the caller.
fn refusal(error: http_client::Error) -> MeteredProxyError {
    match error {
        http_client::Error::InvalidStatusCodeWithMessage(status, body) => {
            MeteredProxyError::Upstream {
                status: status.as_u16(),
                body,
            }
        }
        http_client::Error::InvalidStatusCode(status) => MeteredProxyError::Upstream {
            status: status.as_u16(),
            body: String::new(),
        },
        http_client::Error::Instance(error) => {
            if let Some(error) = error.downcast_ref::<MeteringError>() {
                return metering_refusal(error);
            }
            if let Some(error) = error.downcast_ref::<GatewayError>() {
                return match error {
                    GatewayError::NoRoute => MeteredProxyError::NotOffered,
                    GatewayError::NoModel => MeteredProxyError::Malformed,
                    GatewayError::FastUnsupported => MeteredProxyError::Unsupported,
                    GatewayError::NoKey | GatewayError::Encode => {
                        MeteredProxyError::Failed(error.to_string())
                    }
                };
            }
            MeteredProxyError::Failed(error.to_string())
        }
        other => MeteredProxyError::Failed(other.to_string()),
    }
}

fn metering_refusal(error: &MeteringError) -> MeteredProxyError {
    match error {
        MeteringError::Financial(
            FinancialError::FundingDenied
            | FinancialError::InsufficientCredit
            | FinancialError::SpendLimitReached,
        ) => MeteredProxyError::Unfunded,
        MeteringError::Financial(
            FinancialError::RateUnavailable | FinancialError::RateModelMismatch,
        )
        | MeteringError::Unpriced(_)
        | MeteringError::GatewayRouteUnserved => MeteredProxyError::NotOffered,
        MeteringError::Unsupported => MeteredProxyError::Unsupported,
        MeteringError::PastStandardPrice(_) => MeteredProxyError::TooLarge,
        // Too many calls in flight for an organization that never bought
        // credit: the caller retries shortly.
        MeteringError::Financial(FinancialError::Busy) => MeteredProxyError::Upstream {
            status: 429,
            body: serde_json::json!({
                "type": "error",
                "error": {"type": "rate_limit_error", "message": error.to_string()},
            })
            .to_string(),
        },
        // Our gateway's balance is spent: a retryable outage for the caller.
        MeteringError::GatewayUnavailable => MeteredProxyError::Upstream {
            status: 503,
            body: serde_json::json!({
                "type": "error",
                "error": {"type": "overloaded_error", "message": error.to_string()},
            })
            .to_string(),
        },
        other => MeteredProxyError::Failed(other.to_string()),
    }
}
