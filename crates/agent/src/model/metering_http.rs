//! Rig 0.41's public HTTP extension point. Its completion stream's inner stream
//! is private, and accepted-turn hooks miss invalid-tool recovery. Intercepting
//! each send here also accounts for `GenericEventSource` reconnect executions.
//! No GenAI spans or aggregate analytics are emitted by this adapter; it only
//! adds the provider's stop reason to Rig's streaming span, which Rig drops,
//! and logs responses that mean Macro's provider account is suspended or out
//! of credit ([`genai_telemetry::provider_account`]).

use std::sync::Arc;
use std::time::Duration;

use ai_usage::financial::{
    FinancialError, ProviderModel, ProviderOutcome, ProviderRequestId, TrustedTokenUsage,
    UnresolvedReason, UsageEvidence,
};
use bytes::Bytes;
use futures::StreamExt;
use genai_telemetry::{GenAiSpanExt as _, attr};
use rig_core::http_client::{
    self, HttpClientExt, LazyBody, MultipartForm, Request, Response, StreamingResponse,
};
use serde_json::Value;
use tracing::Instrument as _;

use super::gateway::{
    Gateway, GatewayError, GatewayRoute, GatewayRoutes, count_is_estimate, count_is_exact,
    installed_gateway_routes, vercel_reported_cost,
};
use super::metering::{
    Attempt, MeteringContext, MeteringError, ModelLimits, PromptCount, ProviderSupport,
    WireProtocol,
};
use super::prompt_count::{LocalCount, LocalTokenizer, local_prompt_count};

#[cfg(test)]
mod test;

/// Maximum time to drain a provider execution after its consumer disappears.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(300);
/// Bound transient SSE parsing memory; never retain or journal model content.
const MAX_EVENT_BYTES: usize = 1024 * 1024;

/// How long a prompt count may take before the request is refused uncounted.
const COUNT_TIMEOUT: Duration = Duration::from_secs(15);

/// A count below one token per this many counted bytes is not believed: text
/// runs about four bytes a token and JSON fewer, so a count this small means
/// the counter did not see the prompt we sent. Counted bytes leave out tools
/// declared with `defer_loading`: the provider does not put their
/// definitions in the prompt, and they can be most of the body.
const MAX_BYTES_PER_COUNTED_TOKEN: u64 = 16;

/// The same floor for an estimate, which is held for its count: an estimate
/// under one token per five counted bytes is not believed, so the prompt is
/// held uncounted (its bytes) rather than short.
const MAX_BYTES_PER_ESTIMATED_TOKEN: u64 = 5;

/// The serialized size of the `defer_loading` tool definitions in `body`.
fn deferred_tool_bytes(body: &Value) -> u64 {
    body.get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|tool| tool.get("defer_loading").and_then(Value::as_bool) == Some(true))
        .map(|tool| serde_json::to_vec(tool).map_or(0, |bytes| bytes.len()))
        .fold(0_u64, |sum, bytes| {
            sum.saturating_add(u64::try_from(bytes).unwrap_or(u64::MAX))
        })
}

/// Top-level request fields forwarded to the count: everything that adds
/// prompt tokens on a request this adapter funds.
const COUNTED_FIELDS: [&str; 6] = [
    "model",
    "messages",
    "system",
    "tools",
    "tool_choice",
    "thinking",
];

/// Top-level request fields that add no prompt tokens, so a counted request
/// may carry them. `output_config` is allowed only as `{effort}` (see
/// [`uncountable_field`]). Any field on neither list refuses the count: it
/// could add billed input the count would not see (an output schema, context
/// management, a container).
const UNCOUNTED_FIELDS: [&str; 9] = [
    "max_tokens",
    "stream",
    "temperature",
    "top_p",
    "top_k",
    "stop_sequences",
    "metadata",
    "service_tier",
    "cache_control",
];

/// The first top-level field of `body` a count would not cover, if any.
fn uncountable_field(body: &Value) -> Option<&str> {
    let object = body.as_object()?;
    object.iter().find_map(|(field, value)| {
        let field = field.as_str();
        let covered = COUNTED_FIELDS.contains(&field)
            || UNCOUNTED_FIELDS.contains(&field)
            // Effort adds nothing to the prompt; an output format does.
            || (field == "output_config"
                && value
                    .as_object()
                    .is_some_and(|config| config.keys().all(|key| key == "effort")));
        (!covered).then_some(field)
    })
}

/// HTTP adapter installed when building a Rig provider client. Attribution is
/// obtained from the request scope, never stored on this shared client.
#[derive(Debug, Clone)]
pub struct MeteredHttpClient<H = http_client::ReqwestClient> {
    inner: H,
    provider: String,
    protocol: WireProtocol,
    /// Every-feature Amalgament traffic must have a funded request scope.
    require_financial: bool,
    /// A provider key supplied by an agent pays outside the workspace ledger.
    external_payer: bool,
    /// Where requests go once metered. `None` sends them to the provider.
    gateway: Option<Gateway>,
    /// The routes gateway calls are checked against; `None` uses the ones
    /// installed at startup ([`super::gateway::set_gateway_routes`]).
    routes: Option<RoutesHandle>,
    /// Whether the key is Macro's own, so a suspended or out-of-credit
    /// response is a Macro outage worth alerting on.
    macro_account: bool,
}

/// Gateway routes held by a client, for tests that cannot use the global.
#[derive(Clone)]
struct RoutesHandle(Arc<dyn GatewayRoutes>);

impl std::fmt::Debug for RoutesHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GatewayRoutes")
    }
}

/// Puts the tier and effort the provider actually receives on the model-call
/// span (Rig's), so a trace shows what a session's settings turned into.
fn record_request_settings(span: &tracing::Span, protocol: WireProtocol, body: &Value) {
    let openai = matches!(
        protocol,
        WireProtocol::Responses | WireProtocol::ChatCompletions
    );
    if let Some(tier) = body
        .get("service_tier")
        .and_then(Value::as_str)
        .filter(|_| openai)
    {
        span.set_str(attr::OPENAI_REQUEST_SERVICE_TIER, tier);
    }
    if let Some(speed) = body.get("speed").and_then(Value::as_str) {
        span.set_str(attr::MACRO_REQUEST_SPEED, speed);
    }
    let effort = body
        .pointer("/reasoning/effort")
        .or_else(|| body.pointer("/output_config/effort"))
        .or_else(|| body.get("reasoning_effort"))
        .and_then(Value::as_str);
    if let Some(effort) = effort {
        span.set_str(attr::MACRO_REQUEST_REASONING_EFFORT, effort);
    }
}

// Required by Rig's CompletionModel bounds, even for explicitly built clients.
// An unconfigured default must fail closed for activated traffic.
impl<H: Default> Default for MeteredHttpClient<H> {
    fn default() -> Self {
        Self::new(H::default(), "", WireProtocol::Responses)
    }
}

impl<H> MeteredHttpClient<H> {
    /// Wrap a transport with no hidden execution retries. Rig retries above this
    /// boundary are supported; retries inside `inner` would bypass authorization.
    pub fn new(inner: H, provider: impl Into<String>, protocol: WireProtocol) -> Self {
        Self {
            inner,
            provider: provider.into(),
            protocol,
            require_financial: ai_usage::config::requires_prepaid_financial_scope(),
            external_payer: false,
            gateway: None,
            routes: None,
            macro_account: true,
        }
    }

    /// This client authenticating with an agent's own key: its account
    /// failures are the agent owner's billing, not a Macro outage.
    pub fn with_agent_api_key(mut self) -> Self {
        self.macro_account = false;
        self
    }

    /// Log a response that means Macro's account with the provider is
    /// suspended or out of credit (see [`genai_telemetry::provider_account`]).
    fn report_account_failure<T>(&self, result: &http_client::Result<T>) {
        if !self.macro_account {
            return;
        }

        if let Err(http_client::Error::InvalidStatusCodeWithMessage(status, body)) = result {
            genai_telemetry::provider_account::report_provider_error(
                &self.provider,
                Some(status.as_u16()),
                body,
            );
        }
    }

    /// A gateway answer meaning its own balance is spent, as
    /// [`MeteringError::GatewayUnavailable`]: the person is told AI is
    /// briefly unavailable, never that their chat is too long or their
    /// credit is gone. Logged `ai gateway out of credit` at error.
    fn gateway_out_of_credit_error<T>(
        &self,
        result: http_client::Result<T>,
    ) -> http_client::Result<T> {
        match result {
            Err(http_client::Error::InvalidStatusCodeWithMessage(status, body))
                if self.gateway.is_some() && gateway_out_of_credit(status.as_u16(), &body) =>
            {
                log_gateway_out_of_credit(&self.provider, "completion");
                Err(http_error(MeteringError::GatewayUnavailable))
            }
            // The catalog row pins providers the gateway no longer serves the
            // model from: every call to it fails the same way until a
            // migration repins the row, so it is logged at error (the
            // gateway's own text names the providers it does serve) and the
            // person is told to pick another model, not shown the raw text.
            Err(http_client::Error::InvalidStatusCodeWithMessage(status, body))
                if self.gateway.is_some() && gateway_route_unserved(&body) =>
            {
                tracing::error!(
                    provider = %self.provider,
                    status = status.as_u16(),
                    gateway_error = %count_error_excerpt(&body),
                    "ai gateway route has no serving provider: repin the model's ai_gateway_catalog provider_slugs"
                );
                Err(http_error(MeteringError::GatewayRouteUnserved))
            }
            other => other,
        }
    }

    /// A separately supplied provider key is charged to its owner, not the platform.
    pub(crate) fn with_external_payer(mut self) -> Self {
        self.external_payer = true;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_required_financial(mut self, required: bool) -> Self {
        self.require_financial = required;
        self
    }

    /// Send this provider's requests through `gateway`. Usage is recorded under
    /// the gateway's ids (`openrouter/anthropic/claude-haiku-4.5`), and only in
    /// a scope that records each call on its own row.
    pub fn with_gateway(mut self, gateway: Gateway) -> Self {
        self.gateway = Some(gateway);
        self
    }

    /// Check gateway calls against `routes` instead of the installed ones.
    #[cfg(test)]
    pub(crate) fn with_gateway_routes(mut self, routes: Arc<dyn GatewayRoutes>) -> Self {
        self.routes = Some(RoutesHandle(routes));
        self
    }

    /// The reviewed route for a gateway call, before anything is metered or
    /// sent. A call with no route, or with no routes installed, never runs.
    async fn gateway_route(
        &self,
        gateway: Gateway,
        request: &Request<Bytes>,
    ) -> http_client::Result<GatewayRoute> {
        let refuse = |error: GatewayError| http_client::Error::Instance(Box::new(error));
        let id = gateway.route_id(request).map_err(refuse)?;
        let routes = self
            .routes
            .as_ref()
            .map(|handle| handle.0.clone())
            .or_else(installed_gateway_routes);
        let Some(routes) = routes else {
            tracing::error!("gateway call refused: no gateway routes installed");
            return Err(refuse(GatewayError::NoRoute));
        };
        match routes.route(&id).await {
            Some(route) => Ok(route),
            None => {
                tracing::warn!(model = %id, "gateway call refused: no route for the model");
                Err(refuse(GatewayError::NoRoute))
            }
        }
    }
}

impl<H: HttpClientExt + Clone + 'static> MeteredHttpClient<H> {
    /// The prompt's size, from a free token count, or `None` when it cannot
    /// be counted: the attempt is then held for its bytes or window, never
    /// refused for it. A direct Anthropic Messages request is counted on
    /// Anthropic, where it is sent (exact). A request bound for Vercel is
    /// counted on Vercel's own `count_tokens`, next to the Messages endpoint,
    /// with the gateway key and Vercel's model id: exact only for a Claude
    /// profile marked as counted there whose answer says it is not an
    /// estimate; any other model's answer is held as an estimate.
    /// OpenRouter and other wire protocols are not counted.
    ///
    /// A request with a top-level field the count would not cover is not
    /// counted. The count has [`COUNT_TIMEOUT`] to answer, and an answer of
    /// zero, or under one token per [`MAX_BYTES_PER_COUNTED_TOKEN`] bytes
    /// ([`MAX_BYTES_PER_ESTIMATED_TOKEN`] for an estimate) of
    /// the body less its deferred tool definitions, is a failed count. Only
    /// a gateway that is out of credit ([`gateway_out_of_credit`]) is an
    /// error: [`MeteringError::GatewayUnavailable`].
    async fn count_prompt(
        &self,
        request: &Request<Bytes>,
        body: &Value,
        model: &ProviderModel,
        support: &ProviderSupport,
    ) -> Result<Option<PromptCount>, MeteringError> {
        if self.protocol != WireProtocol::Anthropic {
            return Ok(None);
        }
        let on_gateway = match self.gateway {
            None => false,
            Some(Gateway::VercelAnthropic) => true,
            Some(Gateway::OpenRouterAnthropic) => return Ok(None),
        };
        if let Some(field) = uncountable_field(body) {
            tracing::warn!(
                field,
                "funded prompt carries a field its count would not cover; held uncounted"
            );
            return Ok(None);
        }
        // Only a Claude profile's gateway count is held as exact.
        let exact_on_gateway = support.counts_on_gateway(model);
        // The counted fields exactly as the provider request carries them
        // (deferred tools and `tool_reference` blocks included), borrowed:
        // on some routes every request is counted, so nothing is copied.
        // Built from the request before the gateway rewrites it, so it never
        // carries `providerOptions`, which the count endpoint rejects.
        let gateway_model = on_gateway.then(|| Value::String(model.model().to_owned()));
        // `thinking` is counted without `block_binding` (opencode sends
        // adaptive thinking with it): the count endpoint rejects the field,
        // and it never changes how many tokens the prompt takes.
        let counted_thinking = body.get("thinking").map(count_thinking);
        let mut count_body = std::collections::BTreeMap::new();
        for key in COUNTED_FIELDS {
            let value = if key == "thinking" {
                counted_thinking.as_ref()
            } else {
                body.get(key)
            };
            if let Some(value) = value {
                count_body.insert(key, value);
            }
        }
        // The gateway names the model its own way (`anthropic/claude-haiku-4.5`).
        if let Some(model) = &gateway_model {
            count_body.insert("model", model);
        }
        let built = (|| {
            // The count endpoint sits next to the Messages endpoint the
            // request is bound for, on Anthropic and on the gateway alike.
            let uri = request.uri().to_string();
            let base = uri.strip_suffix("/messages").ok_or("uri")?;
            let mut count = Request::builder()
                .method("POST")
                .uri(format!("{base}/messages/count_tokens"));
            for name in ["anthropic-version", "anthropic-beta", "content-type"] {
                if let Some(value) = request.headers().get(name) {
                    count = count.header(name, value.clone());
                }
            }
            // The key the request itself carries: Anthropic takes it as
            // `x-api-key`, the gateway as a bearer token and in no other header.
            match (request.headers().get("x-api-key"), on_gateway) {
                (Some(key), false) => count = count.header("x-api-key", key.clone()),
                (Some(key), true) => {
                    let bearer = key
                        .to_str()
                        .ok()
                        .and_then(|key| {
                            format!("Bearer {key}")
                                .parse::<http_client::HeaderValue>()
                                .ok()
                        })
                        .map(|mut bearer| {
                            bearer.set_sensitive(true);
                            bearer
                        })
                        .ok_or("key")?;
                    count = count.header("authorization", bearer);
                }
                (None, true) => return Err("key"),
                (None, false) => {}
            }
            let count_bytes = serde_json::to_vec(&count_body).map_err(|_| "body")?;
            let body_bytes = u64::try_from(count_bytes.len()).unwrap_or(u64::MAX);
            let count = count
                .body(Bytes::from(count_bytes))
                .map_err(|_| "request")?;
            Ok((count, body_bytes))
        })();
        let (count, body_bytes) = match built {
            Ok(built) => built,
            Err(reason) => {
                tracing::warn!(reason, "funded prompt count not built; held uncounted");
                return Ok(None);
            }
        };
        let counted_bytes = body_bytes.saturating_sub(deferred_tool_bytes(body));
        // One span per count call: where it went, how big, how it ended.
        // Never the prompt or a key.
        let span = tracing::info_span!(
            "ai.count_prompt",
            model = ?model,
            gateway = on_gateway,
            body_bytes,
            input_tokens = tracing::field::Empty,
            exact = tracing::field::Empty,
            outcome = tracing::field::Empty,
        );
        let counted = async {
            let response =
                self.inner
                    .send::<_, Bytes>(count)
                    .await
                    .map_err(|error| match error {
                        http_client::Error::InvalidStatusCodeWithMessage(status, body)
                            if on_gateway && gateway_out_of_credit(status.as_u16(), &body) =>
                        {
                            GATEWAY_OUT_OF_CREDIT
                        }
                        // A refused count names its reason (the provider's
                        // error, never the prompt); it was hidden as
                        // "transport", which hid that every opencode count
                        // was refused.
                        http_client::Error::InvalidStatusCodeWithMessage(status, body) => {
                            tracing::warn!(
                                status = status.as_u16(),
                                error = %count_error_excerpt(&body),
                                "prompt count refused"
                            );
                            "status"
                        }
                        _ => "transport",
                    })?;
            let (parts, body) = response.into_parts();
            if !parts.status.is_success() {
                let body = body.await.unwrap_or_default();
                let body = String::from_utf8_lossy(&body);
                if on_gateway && gateway_out_of_credit(parts.status.as_u16(), &body) {
                    return Err(GATEWAY_OUT_OF_CREDIT);
                }
                return Err("status");
            }
            let bytes = body.await.map_err(|_| "body")?;
            let counted = serde_json::from_slice::<Value>(&bytes).map_err(|_| "not_json")?;
            // Anthropic's own count carries no marker and is exact. The
            // gateway's is exact only when it says so, and only for a Claude
            // profile; anything else is held as an estimate.
            let exact = if on_gateway {
                exact_on_gateway && count_is_exact(&counted)
            } else {
                !count_is_estimate(&counted)
            };
            let tokens = counted
                .get("input_tokens")
                .and_then(Value::as_u64)
                .ok_or("no_count")?;
            // Zero, or too few tokens for the bytes sent, is not a count of
            // this prompt.
            if tokens == 0 || tokens < counted_bytes / MAX_BYTES_PER_COUNTED_TOKEN {
                return Err("implausible");
            }
            if !exact && tokens < counted_bytes / MAX_BYTES_PER_ESTIMATED_TOKEN {
                return Err("implausible_estimate");
            }
            Ok(PromptCount {
                tokens,
                exact,
                // A local tokenizer's count joins here once the host has one.
                local: None,
            })
        };
        let counted = async {
            let counted = tokio::time::timeout(COUNT_TIMEOUT, counted)
                .await
                .unwrap_or(Err("timeout"));
            let span = tracing::Span::current();
            match counted {
                Ok(count) => {
                    span.record("input_tokens", count.tokens);
                    span.record("exact", count.exact);
                    span.record("outcome", "counted");
                }
                Err(reason) => {
                    span.record("outcome", reason);
                }
            }
            counted
        }
        .instrument(span)
        .await;
        match counted {
            Ok(count) => Ok(Some(count)),
            // Vercel answers every call this way until its balance is topped
            // up: the completion would fail the same way, so nothing is held
            // or sent, and the person is told AI is briefly unavailable.
            Err(GATEWAY_OUT_OF_CREDIT) => {
                log_gateway_out_of_credit(&self.provider, "count");
                Err(MeteringError::GatewayUnavailable)
            }
            Err(reason) => {
                tracing::warn!(
                    reason,
                    "prompt token count unavailable; funded request held uncounted"
                );
                Ok(None)
            }
        }
    }

    /// Meter `request`, then hand it to the gateway, if any.
    async fn prepare(
        &self,
        request: Request<Bytes>,
    ) -> http_client::Result<(Request<Bytes>, Option<Attempt>)> {
        let route = match self.gateway {
            Some(gateway) => Some(self.gateway_route(gateway, &request).await?),
            None => None,
        };
        // The hold reads the limits of the very route the call is sent on:
        // one catalog row, one cache read.
        let limits = route.as_ref().and_then(|route| route.limits);
        // Kept (cheap clones) only to name the model if metering refuses the
        // attempt unsent: that refusal is still a failed call in analytics.
        let started = std::time::Instant::now();
        let (path, body) = (request.uri().path().to_owned(), request.body().clone());
        let (request, attempt) = match self.meter(request, limits).await {
            Ok(metered) => metered,
            Err(error) => {
                self.observe_refusal(&error, &path, &body, started.elapsed());
                return Err(error);
            }
        };
        let (Some(gateway), Some(route)) = (self.gateway, route) else {
            return Ok((request, attempt));
        };
        match gateway.apply(request, &route) {
            Ok(request) => Ok((request, attempt)),
            Err(error) => {
                if let Some(attempt) = attempt {
                    let error = http_client::Error::Instance(Box::new(error));
                    finish_failure(attempt, &error).await?;
                    return Err(error);
                }
                Err(http_client::Error::Instance(Box::new(error)))
            }
        }
    }

    async fn meter(
        &self,
        mut request: Request<Bytes>,
        limits: Option<ModelLimits>,
    ) -> http_client::Result<(Request<Bytes>, Option<Attempt>)> {
        let sent = serde_json::from_slice::<Value>(request.body()).ok();
        if let Some(body) = &sent {
            record_request_settings(&tracing::Span::current(), self.protocol, body);
        }
        if self.external_payer {
            return Ok((request, None));
        }
        // Platform overhead (session names, activity lines) is the one
        // unfunded traffic a prepaid deployment sends: the platform pays.
        if self.require_financial
            && !MeteringContext::current()
                .is_some_and(|context| context.activated() || context.is_platform_overhead())
        {
            return Err(http_error(FinancialError::CapabilityUnavailable.into()));
        }
        if self.protocol == WireProtocol::Anthropic
            && sent
                .as_ref()
                .is_some_and(|body| body.get("speed").is_some_and(|speed| speed == "fast"))
        {
            let beta = "fast-mode-2026-02-01";
            let existing = request
                .headers()
                .get("anthropic-beta")
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default();
            if !existing.split(',').any(|value| value.trim() == beta) {
                let value = if existing.is_empty() {
                    beta.to_owned()
                } else {
                    format!("{existing},{beta}")
                };
                request.headers_mut().insert(
                    "anthropic-beta",
                    value
                        .parse()
                        .map_err(|_| http_error(MeteringError::Unsupported))?,
                );
            }
        }
        // A gateway call is recorded under its gateway id, which may carry a
        // per-request long tier: it runs only where each usage row is one
        // call, never in a turn that records one summed row.
        if self.gateway.is_some()
            && !MeteringContext::current().is_some_and(|context| context.records_each_call())
        {
            tracing::error!(provider = %self.provider, "gateway call outside a per-call usage scope refused");
            return Err(http_error(MeteringError::Unsupported));
        }
        let Some(context) = MeteringContext::current().filter(MeteringContext::enabled) else {
            return Ok((request, None));
        };
        let parsed = (|| {
            let body = sent.ok_or(MeteringError::Unsupported)?;
            let model = if self.protocol == WireProtocol::Gemini {
                request
                    .uri()
                    .path()
                    .split_once("/models/")
                    .and_then(|(_, model)| model.split_once(':').map(|(model, _)| model))
            } else {
                body.get("model").and_then(Value::as_str)
            }
            .ok_or(MeteringError::Unsupported)?;
            let model = match self.gateway {
                Some(gateway) => {
                    let (provider, model) = gateway.metered_identity(model);
                    ProviderModel::new(provider, model)?
                }
                None => ProviderModel::new(self.provider.clone(), model)?,
            };
            Ok::<_, MeteringError>((body, model))
        })();
        let (mut body, model) = match parsed {
            Ok(parsed) => parsed,
            Err(error) if !context.activated() && !context.records_per_call() => {
                tracing::error!(error = ?error, "cannot identify provider attempt; observation not persisted");
                return Ok((request, None));
            }
            Err(error) => return Err(http_error(error)),
        };
        // A funded prompt large by its bytes is counted first (counts are
        // free), so it is held near its real size. One that cannot be
        // counted is held for its bytes or its window, never refused for it.
        let measured_prompt = match context.funded_support(&model, self.protocol) {
            Some(support) if support.is_refusal() => {
                tracing::warn!(model = ?model, "funded call refused: the model has no funded profile");
                return Err(http_error(MeteringError::Unsupported));
            }
            Some(support) if support.needs_count(&body) => {
                // Anything that refuses this attempt without the network
                // comes first: a prompt that will not run is not sent out.
                context.funded_precheck().map_err(http_error)?;
                support
                    .refusal_before_count(&body, limits)
                    .map_err(http_error)?;
                self.count_prompt(&request, &body, &model, support)
                    .await
                    .map_err(http_error)?
            }
            _ => None,
        };
        // A large prompt for a model the gateway cannot count but whose
        // vendor publishes its tokenizer is counted locally, for the log
        // against what the provider bills; the count does not size the hold.
        let local_count = match context.funded_support(&model, self.protocol) {
            Some(support)
                if self.protocol == WireProtocol::Anthropic && support.needs_count(&body) =>
            {
                count_locally(&body, &model).await
            }
            _ => None,
        };
        let attempt = context
            .begin(model, self.protocol, &mut body, measured_prompt, limits)
            .await
            .map_err(http_error)?
            .with_local_count(local_count);
        if !context.activated() {
            // Preserve the exact body and headers, including all request budgets.
            return Ok((request, Some(attempt)));
        }
        let (parts, _) = request.into_parts();
        let mut request = Request::from_parts(
            parts,
            Bytes::from(
                serde_json::to_vec(&body).map_err(|_| http_error(MeteringError::Unsupported))?,
            ),
        );
        // The adapter changed max tokens; let the transport compute the length.
        request.headers_mut().remove("content-length");
        Ok((request, Some(attempt)))
    }
}

/// The local count of `body` for `model` ([`local_prompt_count`]), made on a
/// blocking thread (tokenizing a large prompt is CPU work), in one
/// `ai.count_prompt` span like a gateway count. `None` at once for a model
/// without a verified tokenizer, and when the count fails.
async fn count_locally(body: &Value, model: &ProviderModel) -> Option<LocalCount> {
    LocalTokenizer::for_model(model)?;
    let span = tracing::info_span!(
        "ai.count_prompt",
        model = ?model,
        local = true,
        input_tokens = tracing::field::Empty,
        bound_tokens = tracing::field::Empty,
        outcome = tracing::field::Empty,
    );
    let (body, owned_model) = (body.clone(), model.clone());
    let counted = tokio::task::spawn_blocking(move || local_prompt_count(&owned_model, &body))
        .instrument(span.clone())
        .await
        .ok()
        .flatten();
    match counted {
        Some(count) => {
            span.record("input_tokens", count.tokens);
            span.record("bound_tokens", count.bound);
            span.record("outcome", "counted");
        }
        None => {
            span.record("outcome", "failed");
            tracing::warn!(model = ?model, "local prompt count failed");
        }
    }
    counted
}

/// The count's failure reason when the gateway is out of credit.
const GATEWAY_OUT_OF_CREDIT: &str = "gateway_out_of_credit";

/// Whether a gateway's error answer means its own balance is spent: Vercel
/// answers 402 `insufficient_funds` ("A positive credit balance is
/// required...") to every call until it is topped up.
pub(crate) fn gateway_out_of_credit(status: u16, body: &str) -> bool {
    let body = body.to_lowercase();
    status == 402
        || body.contains("insufficient_funds")
        || body.contains("positive credit balance is required")
}

/// Whether a gateway's error answer means none of the route's pinned
/// providers serves the model: Vercel answers "No available providers match
/// the 'only' filter: anthropic. Available providers are: bedrock,
/// vertexAnthropic" when a catalog row's `provider_slugs` went stale.
pub(crate) fn gateway_route_unserved(body: &str) -> bool {
    let body = body.to_lowercase();
    body.contains("no available providers match")
}

/// The longest part of a refused count's error body that is logged.
const COUNT_ERROR_EXCERPT_CHARS: usize = 300;

/// A refused count's error body, cut short for the log: the provider's
/// error message names the rejected field, never the prompt.
fn count_error_excerpt(body: &str) -> String {
    body.chars().take(COUNT_ERROR_EXCERPT_CHARS).collect()
}

/// `thinking` as it is counted: without `block_binding`, which the count
/// endpoint rejects and which does not change the prompt's size. Anything
/// that is not an object is counted as it came.
fn count_thinking(thinking: &Value) -> Value {
    let mut thinking = thinking.clone();
    if let Some(object) = thinking.as_object_mut() {
        object.remove("block_binding");
    }
    thinking
}

/// The stable line an alarm matches: Macro's gateway balance is spent.
fn log_gateway_out_of_credit(provider: &str, call: &'static str) {
    tracing::error!(provider, call, "ai gateway out of credit");
}

fn http_error(error: MeteringError) -> http_client::Error {
    http_client::Error::Instance(Box::new(error))
}

fn request_id(headers: &http_client::HeaderMap) -> Option<ProviderRequestId> {
    ["request-id", "x-request-id", "x-goog-request-id"]
        .into_iter()
        .find_map(|name| {
            headers
                .get(name)
                .and_then(|id| id.to_str().ok())
                .and_then(|id| ProviderRequestId::new(id).ok())
        })
}

impl<H> MeteredHttpClient<H> {
    /// Record a metering refusal of an unsent attempt as a failed
    /// `$ai_generation`, named by the model the request asked for. Other
    /// errors, and calls outside a metering scope, record nothing here.
    fn observe_refusal(
        &self,
        error: &http_client::Error,
        path: &str,
        body: &Bytes,
        latency: std::time::Duration,
    ) {
        let http_client::Error::Instance(inner) = error else {
            return;
        };
        let Some(refusal) = inner.downcast_ref::<MeteringError>() else {
            return;
        };
        let Some(context) = MeteringContext::current() else {
            return;
        };
        let requested = if self.protocol == WireProtocol::Gemini {
            path.split_once("/models/")
                .and_then(|(_, model)| model.split_once(':').map(|(model, _)| model.to_owned()))
        } else {
            serde_json::from_slice::<Value>(body)
                .ok()
                .and_then(|body| body.get("model").and_then(Value::as_str).map(str::to_owned))
        };
        let model = requested.unwrap_or_else(|| "unknown".to_owned());
        let (provider, model) = match self.gateway {
            Some(gateway) => {
                let (provider, model) = gateway.metered_identity(&model);
                (provider.to_owned(), model)
            }
            None => (self.provider.clone(), model),
        };
        context.observe_refusal(&provider, &model, refusal, latency);
    }
}

impl<H: HttpClientExt + Clone + 'static> HttpClientExt for MeteredHttpClient<H> {
    fn send<T, U>(
        &self,
        request: Request<T>,
    ) -> impl Future<Output = http_client::Result<Response<LazyBody<U>>>> + Send + 'static
    where
        T: Into<Bytes> + Send,
        U: From<Bytes> + Send + 'static,
    {
        let client = self.clone();
        let request = request.map(Into::into);
        let context = MeteringContext::current();
        async move {
            let reporter = client.clone();
            let result = MeteringContext::carry(context, async move {
                let (request, attempt) = client.prepare(request).await?;
                let Some(attempt) = attempt else {
                    return client.inner.send(request).await;
                };
                // Complete the provider/evidence exchange independently of caller
                // cancellation, before Rig can reject tool arguments or JSON.
                let (caller_alive, cancelled) = tokio::sync::oneshot::channel::<()>();
                let result = tokio::spawn(async move {
                    let result = drain_after_cancellation(
                        async {
                            let response = client.inner.send::<_, Bytes>(request).await?;
                            let (parts, body) = response.into_parts();
                            Ok::<_, http_client::Error>((parts, body.await?))
                        },
                        cancelled,
                    )
                    .await;
                    match result {
                        Ok(Ok((parts, bytes))) => {
                            let mut facts = Facts::new(
                                attempt.protocol,
                                attempt.zero_usage_is_missing,
                                request_id(&parts.headers),
                            );
                            facts.response(&bytes);
                            facts.log_gateway_cost();
                            let attempt = attempt
                                .with_gateway_cost(facts.gateway_cost_usd())
                                .with_http_status(parts.status.as_u16());
                            attempt.report_window_overrun(&facts.evidence());
                            let pricing =
                                attempt.record_cost(facts.evidence(), facts.delivered_speed());
                            let finalized = attempt
                                .finish(facts.outcome, facts.evidence(), facts.request_id)
                                .await;
                            pricing.and(finalized).map_err(http_error)?;
                            let body: LazyBody<U> = Box::pin(async move { Ok(U::from(bytes)) });
                            Ok(Response::from_parts(parts, body))
                        }
                        other => {
                            let error = match other {
                                Ok(Err(error)) => error,
                                _ => http_error(MeteringError::Stopped),
                            };
                            finish_failure(attempt, &error).await?;
                            Err(error)
                        }
                    }
                })
                .await
                .map_err(|_| http_error(MeteringError::Stopped))?;
                // Keep this guard until the await completes; dropping the caller
                // future instead closes the channel and starts detached draining.
                drop(caller_alive);
                result
            })
            .await;
            reporter.report_account_failure(&result);
            reporter.gateway_out_of_credit_error(result)
        }
    }

    fn send_multipart<U>(
        &self,
        request: Request<MultipartForm>,
    ) -> impl Future<Output = http_client::Result<Response<LazyBody<U>>>> + Send + 'static
    where
        U: From<Bytes> + Send + 'static,
    {
        let context = MeteringContext::current();
        let activated = context.as_ref().is_some_and(MeteringContext::activated);
        if context.as_ref().is_some_and(MeteringContext::enabled) && !activated {
            tracing::warn!("multipart provider attempt is not covered by observational metering");
        }
        // A multipart request would skip the gateway's route check and send
        // the gateway's key ungated.
        let through_gateway = self.gateway.is_some();
        let client = self.clone();
        async move {
            if activated || through_gateway {
                return Err(http_error(MeteringError::Unsupported));
            }
            let result = client.inner.send_multipart(request).await;
            client.report_account_failure(&result);
            result
        }
    }

    async fn send_streaming<T>(&self, request: Request<T>) -> http_client::Result<StreamingResponse>
    where
        T: Into<Bytes> + Send,
    {
        let result = self.send_streaming_metered(request).await;
        self.report_account_failure(&result);
        self.gateway_out_of_credit_error(result)
    }
}

impl<H: HttpClientExt + Clone + 'static> MeteredHttpClient<H> {
    async fn send_streaming_metered<T>(
        &self,
        request: Request<T>,
    ) -> http_client::Result<StreamingResponse>
    where
        T: Into<Bytes> + Send,
    {
        // Rig sends from inside its `chat_streaming` span, so this is the
        // model call the stop reason belongs to.
        let call_span = tracing::Span::current();
        let (request, attempt) = self.prepare(request.map(Into::into)).await?;
        let Some(attempt) = attempt else {
            return self.inner.send_streaming(request).await;
        };
        let inner = self.inner.clone();
        // Keep connection establishment alive too: a timeout after provider
        // execution is unresolved evidence, not permission to release the hold.
        let (caller_alive, cancelled) = tokio::sync::oneshot::channel::<()>();
        let result = tokio::spawn(async move {
            let mut drain_deadline = None;
            let response = drain_after_cancellation(inner.send_streaming(request), async {
                let _ = cancelled.await;
                drain_deadline = Some(tokio::time::Instant::now() + DRAIN_TIMEOUT);
            })
            .await;
            let response = match response {
                Ok(Ok(response)) => response,
                other => {
                    let error = match other {
                        Ok(Err(error)) => error,
                        _ => http_error(MeteringError::Stopped),
                    };
                    finish_failure(attempt, &error).await?;
                    return Err(error);
                }
            };
            let (parts, mut body) = response.into_parts();
            let attempt = attempt.streamed().with_http_status(parts.status.as_u16());
            let mut facts = Facts::new(
                attempt.protocol,
                attempt.zero_usage_is_missing,
                request_id(&parts.headers),
            );
            let (tx, mut rx) = tokio::sync::mpsc::channel(8);
            tokio::spawn(async move {
                let mut attempt = Some(attempt);
                let mut decoder = SseDecoder::default();
                let drain = async {
                    while let Some(chunk) = body.next().await {
                        match &chunk {
                            Ok(bytes) => {
                                decoder.push(bytes, &mut facts);
                                if facts.terminal
                                    && let Some(attempt) = attempt.take()
                                {
                                    if let Some(reason) = &facts.stop_reason {
                                        call_span.set_str_array(
                                            attr::RESPONSE_FINISH_REASONS,
                                            [reason.as_str()],
                                        );
                                    }
                                    facts.log_gateway_cost();
                                    let attempt =
                                        attempt.with_gateway_cost(facts.gateway_cost_usd());
                                    attempt.report_window_overrun(&facts.evidence());
                                    let pricing = attempt
                                        .record_cost(facts.evidence(), facts.delivered_speed());
                                    let finalized = attempt
                                        .finish(
                                            facts.outcome,
                                            facts.evidence(),
                                            facts.request_id.clone(),
                                        )
                                        .await;
                                    if let Err(error) = pricing.and(finalized) {
                                        let _ = tx.send(Err(http_error(error))).await;
                                        return;
                                    }
                                }
                            }
                            Err(_) => {
                                let _ = tx.send(chunk).await;
                                break;
                            }
                        }
                        // When Rig rejects an invalid tool call, or the user drops
                        // the stream, continue bounded draining for terminal usage.
                        let _ = tx.send(chunk).await;
                    }
                };
                // Cancellation during connection establishment and body drain
                // share one budget, rather than resetting it after headers.
                let _ = match drain_deadline {
                    Some(deadline) => tokio::time::timeout_at(deadline, drain).await,
                    None => drain_after_cancellation(drain, tx.closed()).await,
                };
                if let Some(attempt) = attempt {
                    let activated = attempt.activated();
                    let result = attempt
                        .finish(
                            ProviderOutcome::Unknown,
                            UsageEvidence::Missing(UnresolvedReason::Interrupted),
                            facts.request_id,
                        )
                        .await;
                    if let Err(error) = result {
                        let _ = tx.send(Err(http_error(error))).await;
                    } else if activated {
                        let _ = tx.send(Err(http_error(MeteringError::Stopped))).await;
                    }
                }
            });
            let stream = async_stream::stream! {
                while let Some(chunk) = rx.recv().await { yield chunk; }
            };
            Ok(Response::from_parts(
                parts,
                Box::pin(stream) as http_client::sse::BoxedStream,
            ))
        })
        .await
        .map_err(|_| http_error(MeteringError::Stopped))?;
        drop(caller_alive);
        result
    }
}

/// Live consumers have no metering deadline. Only detached work is bounded.
async fn drain_after_cancellation<F: Future, C: Future>(
    execution: F,
    cancelled: C,
) -> Result<F::Output, tokio::time::error::Elapsed> {
    tokio::pin!(execution);
    tokio::select! {
        result = &mut execution => Ok(result),
        _ = cancelled => tokio::time::timeout(DRAIN_TIMEOUT, execution).await,
    }
}

/// Rig exposes non-success response bodies through this public error variant.
/// Retain reported usage even when HTTP status prevents SDK response parsing.
async fn finish_failure(attempt: Attempt, error: &http_client::Error) -> http_client::Result<()> {
    let mut facts = Facts::new(attempt.protocol, attempt.zero_usage_is_missing, None);
    let mut outcome = ProviderOutcome::Unknown;
    let mut evidence = UsageEvidence::Missing(UnresolvedReason::Interrupted);
    let attempt = match error {
        http_client::Error::InvalidStatusCodeWithMessage(status, _)
        | http_client::Error::InvalidStatusCode(status) => {
            attempt.with_http_status(status.as_u16())
        }
        _ => attempt,
    };
    if let http_client::Error::InvalidStatusCodeWithMessage(_, body) = error {
        facts.response(body.as_bytes());
        outcome = ProviderOutcome::Failed;
        if facts.usage.is_some() {
            evidence = facts.evidence();
        }
    }
    let attempt = attempt.with_gateway_cost(facts.gateway_cost_usd());
    attempt.report_window_overrun(&evidence);
    let pricing = attempt.record_cost(evidence, facts.delivered_speed());
    let finalized = attempt.finish(outcome, evidence, facts.request_id).await;
    pricing.and(finalized).map_err(http_error)
}

/// Raw provider facts: never use Rig's generic Usage defaults, which replace
/// absent counters with zeros and overlap cache/reasoning totals.
struct Facts {
    protocol: WireProtocol,
    zero_usage_is_missing: bool,
    request_id: Option<ProviderRequestId>,
    usage: Option<Value>,
    service_tier: Option<String>,
    /// Why the provider stopped generating, in its own words (`end_turn`,
    /// `refusal`, `max_output_tokens`, `STOP`, ...).
    stop_reason: Option<String>,
    /// The cost a gateway reported for the call (Vercel's
    /// `provider_metadata.gateway.cost`), kept only to log beside our own
    /// pricing for reconciliation. Never billed from.
    gateway_cost: Option<String>,
    terminal: bool,
    invalid: bool,
    outcome: ProviderOutcome,
}

impl Facts {
    fn new(
        protocol: WireProtocol,
        zero_usage_is_missing: bool,
        request_id: Option<ProviderRequestId>,
    ) -> Self {
        Self {
            protocol,
            zero_usage_is_missing,
            request_id,
            usage: None,
            service_tier: None,
            stop_reason: None,
            gateway_cost: None,
            terminal: false,
            invalid: false,
            outcome: ProviderOutcome::Succeeded,
        }
    }

    fn identify(&mut self, value: &Value) {
        if self.request_id.is_none() {
            self.request_id = value
                .get("id")
                .or_else(|| value.get("responseId"))
                .and_then(Value::as_str)
                .and_then(|id| ProviderRequestId::new(id).ok());
        }
    }

    fn response(&mut self, bytes: &[u8]) {
        match serde_json::from_slice::<Value>(bytes) {
            Ok(value) => {
                self.identify(&value);
                self.note_gateway_cost(&value);
                self.service_tier = value
                    .get("service_tier")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                self.usage = value
                    .get(if self.protocol == WireProtocol::Gemini {
                        "usageMetadata"
                    } else {
                        "usage"
                    })
                    .cloned();
                if value.get("error").is_some_and(|e| !e.is_null())
                    || value.get("status").is_some_and(|s| s == "failed")
                {
                    self.outcome = ProviderOutcome::Failed;
                }
                self.terminal = true;
            }
            Err(_) => self.invalid = true,
        }
    }

    fn event(&mut self, data: &[u8]) {
        if self.terminal {
            return;
        }
        if data == b"[DONE]" {
            // Only a usage-only Chat Completions event is a reliable final
            // snapshot. Earlier per-chunk counters may be incomplete.
            self.usage = None;
            self.terminal = true;
            return;
        }
        let Ok(value) = serde_json::from_slice::<Value>(data) else {
            self.invalid = true;
            return;
        };
        self.note_gateway_cost(&value);
        match self.protocol {
            WireProtocol::Anthropic => match value.get("type").and_then(Value::as_str) {
                Some("message_start") => {
                    self.identify(&value["message"]);
                    self.usage = value.pointer("/message/usage").cloned();
                    if let Some(usage) = self.usage.as_mut().and_then(Value::as_object_mut) {
                        // message_start output is provisional, not final usage.
                        usage.remove("output_tokens");
                    }
                }
                Some("message_delta") => {
                    self.note_stop_reason(value.pointer("/delta/stop_reason"));
                    // Cumulative counters, not deltas. Some endpoints include
                    // zero input/cache placeholders here: preserve start counts.
                    if let Some(update) = value.get("usage").and_then(Value::as_object)
                        && let Some(usage) = self.usage.as_mut().and_then(Value::as_object_mut)
                    {
                        for (key, value) in update {
                            if !value.is_null()
                                && (key == "output_tokens" || value.as_u64() != Some(0))
                            {
                                usage.insert(key.clone(), value.clone());
                            }
                        }
                    }
                }
                Some("message_stop") => self.terminal = true,
                Some("error") => {
                    // An error event arrives after the provider accepted the
                    // request and may have billed work; its counters are an
                    // incomplete snapshot (output is final only in
                    // message_delta). The outcome is unknown, so settlement
                    // charges the hold's maximum, never nothing. Only an
                    // error status before any stream settles at zero.
                    self.outcome = ProviderOutcome::Unknown;
                    self.usage = None;
                    self.terminal = true;
                }
                _ => {}
            },
            WireProtocol::Responses => {
                if let Some(response) = value.get("response") {
                    self.identify(response);
                }
                if matches!(
                    value.get("type").and_then(Value::as_str),
                    Some("response.completed" | "response.incomplete" | "response.failed")
                ) {
                    self.service_tier = value
                        .pointer("/response/service_tier")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    self.usage = value.pointer("/response/usage").cloned();
                    self.note_stop_reason(
                        value
                            .pointer("/response/incomplete_details/reason")
                            .or_else(|| value.pointer("/response/status")),
                    );
                    self.terminal = true;
                    if value["type"] == "response.failed" {
                        self.outcome = ProviderOutcome::Failed;
                    }
                }
            }
            WireProtocol::ChatCompletions => {
                self.identify(&value);
                self.note_stop_reason(value.pointer("/choices/0/finish_reason"));
                // The include_usage event is a cumulative, final snapshot. A
                // repeated snapshot is never added a second time.
                if value.get("usage").is_some_and(Value::is_object) {
                    self.usage = value.get("usage").cloned();
                    self.terminal = value
                        .get("choices")
                        .and_then(Value::as_array)
                        .is_some_and(Vec::is_empty);
                }
            }
            WireProtocol::Gemini => {
                self.identify(&value);
                if let Some(usage) = value.get("usageMetadata") {
                    self.usage = Some(usage.clone());
                }
                if let Some(reason) = value.pointer("/candidates/0/finishReason") {
                    self.note_stop_reason(Some(reason));
                    // Earlier chunks are cumulative but not necessarily complete.
                    self.usage = value.get("usageMetadata").cloned();
                    self.terminal = true;
                }
            }
        }
    }

    /// The gateway's reported cost as USD, when it reported a readable one.
    fn gateway_cost_usd(&self) -> Option<f64> {
        self.gateway_cost
            .as_deref()
            .and_then(|cost| cost.trim().parse::<f64>().ok())
            .filter(|cost| cost.is_finite() && *cost >= 0.0)
    }

    fn note_gateway_cost(&mut self, value: &Value) {
        if let Some(cost) = vercel_reported_cost(value) {
            self.gateway_cost = Some(cost);
        }
    }

    /// Log the gateway's own cost for the call beside the usage we price it
    /// from, so the two can be reconciled (by request id against the usage
    /// row's `usage.cost_usd`). Billing never reads it.
    fn log_gateway_cost(&self) {
        if let Some(cost) = &self.gateway_cost {
            tracing::info!(
                gateway_cost_usd = %cost,
                request_id = ?self.request_id,
                usage = ?self.usage,
                "gateway reported a cost; billed from our own pricing"
            );
        }
    }

    fn note_stop_reason(&mut self, reason: Option<&Value>) {
        if let Some(reason) = reason.and_then(Value::as_str) {
            self.stop_reason = Some(reason.to_owned());
        }
    }

    fn delivered_speed(&self) -> Option<&str> {
        if self.protocol == WireProtocol::Anthropic {
            self.usage
                .as_ref()
                .and_then(|usage| usage.get("speed"))
                .and_then(Value::as_str)
        } else {
            self.service_tier.as_deref()
        }
    }

    fn evidence(&self) -> UsageEvidence {
        if self.invalid {
            return UsageEvidence::Missing(UnresolvedReason::UnsupportedDimensions);
        }
        if !self.terminal {
            return UsageEvidence::Missing(UnresolvedReason::Interrupted);
        }
        let Some(usage) = &self.usage else {
            return UsageEvidence::Missing(UnresolvedReason::UsageNotReported);
        };
        match normalize(self.protocol, usage) {
            Some(tokens)
                if !(self.zero_usage_is_missing
                    && tokens == TrustedTokenUsage::from_disjoint(0, 0, 0, 0, 0)) =>
            {
                UsageEvidence::Reported(tokens)
            }
            _ => UsageEvidence::Missing(UnresolvedReason::UnsupportedDimensions),
        }
    }
}

fn count(value: &Value, key: &str) -> Option<u64> {
    value.get(key)?.as_u64()
}

// Omitted optional counters have zero semantics only for reviewed profiles.
// Required totals always retain absence, including SDK zero-default sentinels.
fn optional_count(value: &Value, key: &str) -> Option<u64> {
    match value.as_object()?.get(key) {
        None => Some(0),
        Some(value) => value.as_u64(),
    }
}

// Anthropic models these optional cache fields as nullable as well as omittable.
fn anthropic_optional_count(value: &Value, key: &str) -> Option<u64> {
    if value.get(key).is_some_and(Value::is_null) {
        return Some(0);
    }
    optional_count(value, key)
}

fn normalize(protocol: WireProtocol, usage: &Value) -> Option<TrustedTokenUsage> {
    let tokens = match protocol {
        WireProtocol::Anthropic => {
            // Anthropic input excludes cache reads/writes; output already bills
            // thinking at the output rate without a separate reasoning counter.
            if let Some(cache) = usage.get("cache_creation").filter(|cache| !cache.is_null())
                && anthropic_optional_count(cache, "ephemeral_1h_input_tokens")? != 0
            {
                return None;
            }
            Some(TrustedTokenUsage::from_disjoint(
                count(usage, "input_tokens")?,
                count(usage, "output_tokens")?,
                anthropic_optional_count(usage, "cache_read_input_tokens")?,
                anthropic_optional_count(usage, "cache_creation_input_tokens")?,
                0,
            ))
        }
        WireProtocol::Responses | WireProtocol::ChatCompletions => {
            let (input, output, input_details, output_details) =
                if protocol == WireProtocol::Responses {
                    (
                        "input_tokens",
                        "output_tokens",
                        "input_tokens_details",
                        "output_tokens_details",
                    )
                } else {
                    (
                        "prompt_tokens",
                        "completion_tokens",
                        "prompt_tokens_details",
                        "completion_tokens_details",
                    )
                };
            let cached = usage
                .get(input_details)
                .map_or(Some(0), |v| optional_count(v, "cached_tokens"))?;
            let cache_written = usage
                .get(input_details)
                .map_or(Some(0), |v| optional_count(v, "cache_write_tokens"))?;
            let reasoning = usage
                .get(output_details)
                .map_or(Some(0), |v| optional_count(v, "reasoning_tokens"))?;
            // Audio and prediction tokens need different rate provenance.
            for details in [input_details, output_details] {
                if let Some(object) = usage.get(details).and_then(Value::as_object)
                    && object.iter().any(|(key, value)| {
                        !matches!(
                            key.as_str(),
                            "cached_tokens" | "cache_write_tokens" | "reasoning_tokens"
                        ) && value.as_u64() != Some(0)
                    })
                {
                    return None;
                }
            }
            TrustedTokenUsage::from_inclusive_totals(
                count(usage, input)?,
                count(usage, output)?,
                cached,
                cache_written,
                reasoning,
            )
            .ok()
        }
        WireProtocol::Gemini => {
            // Gemini candidates EXCLUDE thoughts; prompt INCLUDES cache reads.
            // Server tool-use tokens do not belong to this token-only profile.
            if optional_count(usage, "toolUsePromptTokenCount")? != 0 {
                return None;
            }
            let cached = optional_count(usage, "cachedContentTokenCount")?;
            Some(TrustedTokenUsage::from_disjoint(
                count(usage, "promptTokenCount")?.checked_sub(cached)?,
                count(usage, "candidatesTokenCount")?,
                cached,
                0,
                optional_count(usage, "thoughtsTokenCount")?,
            ))
        }
    }?;
    let total_key = if protocol == WireProtocol::Gemini {
        "totalTokenCount"
    } else {
        "total_tokens"
    };
    if let Some(total) = usage.get(total_key) {
        let total = total.as_u64()?;
        // Some APIs/SDKs use zero for an absent total. Never replace explicit
        // dimensions with that sentinel, or invent a missing dimension from it.
        let disjoint_total = [
            tokens.input(),
            tokens.output(),
            tokens.cache_read(),
            tokens.cache_write(),
            tokens.reasoning(),
        ]
        .into_iter()
        .try_fold(0_u64, u64::checked_add)?;
        if total != 0 && total != disjoint_total {
            return None;
        }
    }
    Some(tokens)
}

#[derive(Default)]
struct SseDecoder {
    line: Vec<u8>,
    data: Vec<u8>,
    oversized: bool,
}

impl SseDecoder {
    fn push(&mut self, bytes: &[u8], facts: &mut Facts) {
        if self.oversized || facts.terminal {
            return;
        }
        for byte in bytes {
            if self.line.len() + self.data.len() >= MAX_EVENT_BYTES {
                self.oversized = true;
                facts.invalid = true;
                self.line.clear();
                self.data.clear();
                return;
            }
            if *byte != b'\n' {
                self.line.push(*byte);
                continue;
            }
            if self.line.last() == Some(&b'\r') {
                self.line.pop();
            }
            if self.line.is_empty() {
                if !self.data.is_empty() {
                    if self.data.last() == Some(&b'\n') {
                        self.data.pop();
                    }
                    facts.event(&self.data);
                }
                self.data.clear();
                if facts.terminal {
                    return;
                }
            } else if let Some(data) = self.line.strip_prefix(b"data:") {
                let data = data.strip_prefix(b" ").unwrap_or(data);
                self.data.extend_from_slice(data);
                self.data.push(b'\n');
            }
            self.line.clear();
        }
    }
}
