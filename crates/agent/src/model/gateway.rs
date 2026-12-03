//! Sending a provider's requests through a gateway instead of the provider.
//!
//! A gateway changes only the wire request, after metering has identified the
//! attempt. Metering, pricing and admission keep the provider's own model ids
//! (`claude-haiku-4-5`), so `ai_pricing` rows and usage records are the same
//! whichever way a request travels.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};

use bytes::Bytes;
use rig_core::http_client::Request;
use serde_json::{Value, json};

use super::metering::ModelLimits;

mod picker;
#[cfg(test)]
mod test;

pub(crate) use picker::published_models;
pub use picker::{GatewayModel, GatewayModels, gateway_models, model_offered, set_gateway_models};

/// OpenRouter's Anthropic Messages endpoint base. Rig appends `/v1/messages`.
pub const OPENROUTER_ANTHROPIC_BASE_URL: &str = "https://openrouter.ai/api";

/// The provider segment usage records for a call sent through OpenRouter.
pub(crate) const OPENROUTER_PROVIDER: &str = "openrouter";

/// What every OpenRouter model id is recorded under: `openrouter/` and
/// OpenRouter's own id. `ai_usage` prices these only from the model catalog,
/// by the whole id.
pub(crate) const OPENROUTER_METERED_PREFIX: &str = "openrouter/";

/// Vercel AI Gateway's Anthropic Messages endpoint base. Rig appends
/// `/v1/messages`, which is where Vercel serves the Messages API.
pub const VERCEL_ANTHROPIC_BASE_URL: &str = "https://ai-gateway.vercel.sh";

/// The provider segment usage records for a call sent through Vercel.
pub(crate) const VERCEL_PROVIDER: &str = "vercel";

/// What every Vercel model id is recorded under: `vercel/` and Vercel's own
/// id (`vercel/anthropic/claude-haiku-4.5`). `ai_usage` prices every such id
/// only from its own `ai_gateway_catalog` row, by the whole id: never from an
/// `ai_pricing` row, whatever the vendor.
pub(crate) const VERCEL_METERED_PREFIX: &str = "vercel/";

/// What Vercel's ids for Claude models start with (`anthropic/claude-haiku-4.5`).
pub(crate) const VERCEL_CLAUDE_PREFIX: &str = "anthropic/";

/// Whether `metered` is an id recorded for a call through a gateway
/// (`openrouter/...` or `vercel/...`). Such ids are priced whole and always
/// record one usage row per provider call.
pub(crate) fn is_gateway_metered(metered: &str) -> bool {
    metered.starts_with(OPENROUTER_METERED_PREFIX) || metered.starts_with(VERCEL_METERED_PREFIX)
}

/// The providers a gateway model may be served by, from the model catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayRoute {
    /// Provider slugs, cheapest first; the call goes to these and no others.
    pub providers: Vec<String>,
    /// Whether the model's data policy needs zero-data-retention providers.
    pub zdr: bool,
    /// The model's reviewed context window and output limit, from the same
    /// catalog row as the providers. A funded call's hold and its wire
    /// `max_tokens` are bounded by these; `None` keeps today's refusal of a
    /// prompt that cannot be counted.
    pub limits: Option<ModelLimits>,
}

/// The future [`GatewayRoutes::route`] returns.
pub type RouteFuture<'a> = Pin<Box<dyn Future<Output = Option<GatewayRoute>> + Send + 'a>>;

/// The reviewed routes for gateway models, by recorded id
/// (`openrouter/anthropic/claude-haiku-4.5`). `None` means the model may not
/// be called: unlisted, not allowed, or the catalog could not be read.
///
/// Object-safe so a composition root can install one ([`set_gateway_routes`]).
pub trait GatewayRoutes: Send + Sync {
    /// The route for `id`, or `None` when it may not be called.
    fn route<'a>(&'a self, id: &'a str) -> RouteFuture<'a>;
}

static GATEWAY_ROUTES: OnceLock<Arc<dyn GatewayRoutes>> = OnceLock::new();

/// Install the routes every gateway call is checked against, once, at startup.
/// Until it is called every gateway call is refused. Returns `false` if routes
/// were already installed.
pub fn set_gateway_routes(routes: Arc<dyn GatewayRoutes>) -> bool {
    GATEWAY_ROUTES.set(routes).is_ok()
}

pub(crate) fn installed_gateway_routes() -> Option<Arc<dyn GatewayRoutes>> {
    GATEWAY_ROUTES.get().cloned()
}

/// The reviewed limits (window, output, long price tier) of `model`'s
/// Vercel route, read from the catalog row its calls are sent and held on.
/// `model` is a catalog id (`anthropic/claude-haiku-5-5`), a Vercel id
/// (`openai/gpt-6.2-sol`), or either behind `vercel/`. `None` when no
/// routes are installed, the model has no route, or its row has no limits.
pub async fn vercel_route_limits(model: &str) -> Option<ModelLimits> {
    let model = model.strip_prefix(VERCEL_METERED_PREFIX).unwrap_or(model);
    // A Claude catalog id is written the way the request names it: bare,
    // then dotted (`claude-haiku-5-5` becomes `anthropic/claude-haiku-5.5`).
    let bare = model.strip_prefix(VERCEL_CLAUDE_PREFIX).unwrap_or(model);
    let id = format!("{VERCEL_METERED_PREFIX}{}", vercel_model_id(bare));
    installed_gateway_routes()?.route(&id).await?.limits
}

/// OpenRouter's own request fields that choose a model, provider or
/// processing: a caller's value could have OpenRouter serve something other
/// than the priced model on the priced providers. `provider` is always
/// replaced with the route's; these are removed.
const OPENROUTER_ROUTING_FIELDS: [&str; 6] = [
    "models",
    "route",
    "transforms",
    "preset",
    "plugins",
    "reasoning",
];

/// Request fields that choose a model, provider or region on Vercel: a
/// caller's value could have Vercel serve another model, the model from a
/// host we did not price, or at a regional price. `providerOptions` is always
/// replaced with ours; these are removed (`provider_options` is the
/// snake_case spelling some clients send, `inference_geo` Anthropic's region
/// field).
const VERCEL_ROUTING_FIELDS: [&str; 4] =
    ["models", "provider", "provider_options", "inference_geo"];

/// The top-level fields of an Anthropic Messages request. Any other field
/// reaching Vercel is logged (its name only), since it may be a gateway
/// option this adapter does not know.
const ANTHROPIC_MESSAGES_FIELDS: [&str; 22] = [
    "model",
    "messages",
    "system",
    "max_tokens",
    "metadata",
    "stop_sequences",
    "stream",
    "temperature",
    "top_p",
    "top_k",
    "tools",
    "tool_choice",
    "thinking",
    "service_tier",
    "speed",
    "cache_control",
    "container",
    "context_management",
    "mcp_servers",
    "output_config",
    "output_format",
    "providerOptions",
];

/// Where a provider client's requests go once metered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gateway {
    /// Claude through OpenRouter's Anthropic Messages endpoint. The body keeps
    /// Anthropic's shape, so prompt caching, `tool_reference` loading and
    /// thinking work as they do on Anthropic's API.
    OpenRouterAnthropic,
    /// Claude through Vercel AI Gateway's Anthropic Messages endpoint. The
    /// body keeps Anthropic's shape. Only models on the reviewed allowlist
    /// (`ai_gateway_catalog`, served as routes keyed `vercel/<id>`) run; every
    /// request asks for zero data retention and names the row's providers as
    /// the only ones that may serve it.
    VercelAnthropic,
}

/// Why a request could not be prepared for its gateway.
#[derive(Debug, thiserror::Error)]
pub enum GatewayError {
    /// The request body is not a JSON object with a string `model`.
    #[error("gateway request body has no model")]
    NoModel,
    /// The request carries no provider key to forward.
    #[error("gateway request has no api key")]
    NoKey,
    /// A rewritten header or body could not be encoded.
    #[error("gateway request could not be encoded")]
    Encode,
    /// Fast mode needs Anthropic's fast beta and echoes `usage.speed`, which
    /// is unverified through OpenRouter, so a fast call could go unbilled.
    #[error("fast mode is not available through the gateway")]
    FastUnsupported,
    /// The model has no reviewed route, or no routes are installed.
    #[error("the model has no route through the gateway")]
    NoRoute,
}

impl Gateway {
    /// The id `request`'s usage is recorded under, which its route is keyed by.
    pub(crate) fn route_id(self, request: &Request<Bytes>) -> Result<String, GatewayError> {
        let body: Value =
            serde_json::from_slice(request.body()).map_err(|_| GatewayError::NoModel)?;
        let model = body
            .get("model")
            .and_then(Value::as_str)
            .ok_or(GatewayError::NoModel)?;
        match self {
            Gateway::OpenRouterAnthropic => Ok(format!(
                "{OPENROUTER_METERED_PREFIX}{}",
                openrouter_model_id(model)
            )),
            Gateway::VercelAnthropic => {
                Ok(format!("{VERCEL_METERED_PREFIX}{}", vercel_model_id(model)))
            }
        }
    }

    /// The provider segment and model id usage for `model` is recorded under
    /// (`openrouter`, `anthropic/claude-haiku-4.5`).
    pub(crate) fn metered_identity(self, model: &str) -> (&'static str, String) {
        match self {
            Gateway::OpenRouterAnthropic => (OPENROUTER_PROVIDER, openrouter_model_id(model)),
            Gateway::VercelAnthropic => (VERCEL_PROVIDER, vercel_model_id(model)),
        }
    }

    /// The request as this gateway expects it, sent only to `route`'s providers.
    pub(crate) fn apply(
        self,
        request: Request<Bytes>,
        route: &GatewayRoute,
    ) -> Result<Request<Bytes>, GatewayError> {
        match self {
            Gateway::OpenRouterAnthropic => openrouter_anthropic(request, route),
            Gateway::VercelAnthropic => vercel_anthropic(request, route),
        }
    }
}

/// OpenRouter's provider preferences for `route`: its providers in order and
/// no others, no fallback outside them, and no provider that keeps prompts.
fn provider_preferences(route: &GatewayRoute) -> Result<Value, GatewayError> {
    if route.providers.is_empty() {
        return Err(GatewayError::NoRoute);
    }
    let mut provider = json!({
        "order": route.providers,
        "only": route.providers,
        "allow_fallbacks": false,
        "data_collection": "deny",
    });
    if route.zdr {
        provider["zdr"] = Value::Bool(true);
    }
    Ok(provider)
}

/// OpenRouter takes the key as a bearer token, names Claude models
/// `anthropic/claude-haiku-4.5`, and serves them only from the route's
/// providers, which the catalog sets to Anthropic itself for Claude: Bedrock
/// or Vertex would miss the prompt cache and price differently. Providers
/// that may store prompts are excluded.
fn openrouter_anthropic(
    request: Request<Bytes>,
    route: &GatewayRoute,
) -> Result<Request<Bytes>, GatewayError> {
    let (mut parts, body) = request.into_parts();
    let mut body: Value = serde_json::from_slice(&body).map_err(|_| GatewayError::NoModel)?;
    let object = body.as_object_mut().ok_or(GatewayError::NoModel)?;
    let model = object
        .get("model")
        .and_then(Value::as_str)
        .ok_or(GatewayError::NoModel)?;
    if object.get("speed").and_then(Value::as_str) == Some("fast") {
        return Err(GatewayError::FastUnsupported);
    }
    let model = openrouter_model_id(model);
    for field in OPENROUTER_ROUTING_FIELDS {
        if object.remove(field).is_some() {
            tracing::warn!(
                field,
                "removed an OpenRouter routing field from a gateway request"
            );
        }
    }
    object.insert("model".to_owned(), Value::String(model));
    object.insert("provider".to_owned(), provider_preferences(route)?);

    key_to_bearer(&mut parts.headers)?;
    let body = serde_json::to_vec(&body).map_err(|_| GatewayError::Encode)?;
    Ok(Request::from_parts(parts, Bytes::from(body)))
}

/// Move the provider key rig sends as `x-api-key` to a sensitive bearer
/// token, and drop the stale length (the body was rewritten).
fn key_to_bearer(headers: &mut rig_core::http_client::HeaderMap) -> Result<(), GatewayError> {
    let key = headers.remove("x-api-key").ok_or(GatewayError::NoKey)?;
    let key = key.to_str().map_err(|_| GatewayError::Encode)?;
    let mut bearer: rig_core::http_client::HeaderValue = format!("Bearer {key}")
        .parse()
        .map_err(|_| GatewayError::Encode)?;
    bearer.set_sensitive(true);
    headers.insert("authorization", bearer);
    headers.remove("content-length");
    Ok(())
}

/// Vercel's gateway options for `route`: its providers in order and no
/// others (`only` never falls back outside the list), and zero data
/// retention. A route without zero data retention is refused, whatever the
/// catalog says. Per-request ZDR has no surcharge on Vercel; only the
/// team-wide setting does. No region option is sent, so Vercel's global
/// (list) price applies, not its regional premium.
fn vercel_gateway_options(route: &GatewayRoute) -> Result<Value, GatewayError> {
    if route.providers.is_empty() || !route.zdr {
        return Err(GatewayError::NoRoute);
    }
    Ok(json!({
        "gateway": {
            "order": route.providers,
            "only": route.providers,
            "zeroDataRetention": true,
        }
    }))
}

/// Vercel takes the key as a bearer token, names Claude models
/// `anthropic/claude-haiku-4.5` (its catalog at `/v1/models`), and reads its
/// own options from a top-level `providerOptions` field of the Messages body.
/// Everything else is Anthropic's body unchanged, so caching, thinking and
/// `tool_reference` behave as on Anthropic's API.
fn vercel_anthropic(
    request: Request<Bytes>,
    route: &GatewayRoute,
) -> Result<Request<Bytes>, GatewayError> {
    let (mut parts, body) = request.into_parts();
    let mut body: Value = serde_json::from_slice(&body).map_err(|_| GatewayError::NoModel)?;
    let object = body.as_object_mut().ok_or(GatewayError::NoModel)?;
    let model = object
        .get("model")
        .and_then(Value::as_str)
        .ok_or(GatewayError::NoModel)?;
    // Vercel lists fast variants, but whether it echoes `usage.speed` (which
    // bills the fast rate) is unverified, so a fast call could go unbilled.
    if object.get("speed").and_then(Value::as_str) == Some("fast") {
        return Err(GatewayError::FastUnsupported);
    }
    let model = vercel_model_id(model);
    for field in VERCEL_ROUTING_FIELDS {
        if object.remove(field).is_some() {
            tracing::warn!(
                field,
                "removed a Vercel routing field from a gateway request"
            );
        }
    }
    // `tool_choice` passes through untouched: the agent loop never sets it,
    // and some models behind Vercel refuse `{"type": "any"}`. Keep it unset.
    let other_vendor = !model.starts_with(VERCEL_CLAUDE_PREFIX);
    object.insert("model".to_owned(), Value::String(model));
    object.insert("providerOptions".to_owned(), vercel_gateway_options(route)?);
    for field in object.keys() {
        if !ANTHROPIC_MESSAGES_FIELDS.contains(&field.as_str()) {
            tracing::warn!(field = %field, "unexpected top-level field in a Vercel gateway request");
        }
    }
    if other_vendor {
        strip_anthropic_only(object);
        parts.headers.remove("anthropic-beta");
    }

    key_to_bearer(&mut parts.headers)?;
    let body = serde_json::to_vec(&body).map_err(|_| GatewayError::Encode)?;
    Ok(Request::from_parts(parts, Bytes::from(body)))
}

/// Remove what only Anthropic's models understand from a Messages body bound
/// for another vendor's model: cache breakpoints (`cache_control`, top level
/// and on system, message content and tool blocks), thinking configuration
/// and replayed thinking blocks, effort (`output_config`), deferred tool
/// loading (`defer_loading`, `tool_reference` blocks, which become the tool
/// names as text) and context management. The conversation itself is kept.
fn strip_anthropic_only(object: &mut serde_json::Map<String, Value>) {
    for field in [
        "cache_control",
        "thinking",
        "output_config",
        "context_management",
    ] {
        object.remove(field);
    }
    if let Some(Value::Array(system)) = object.get_mut("system") {
        system.iter_mut().for_each(strip_block);
    }
    if let Some(Value::Array(tools)) = object.get_mut("tools") {
        for tool in tools.iter_mut().filter_map(Value::as_object_mut) {
            tool.remove("cache_control");
            tool.remove("defer_loading");
        }
    }
    if let Some(Value::Array(messages)) = object.get_mut("messages") {
        for message in messages.iter_mut().filter_map(Value::as_object_mut) {
            if let Some(Value::Array(content)) = message.get_mut("content") {
                content.retain(|block| !is_thinking_block(block));
                content.iter_mut().for_each(strip_block);
            }
        }
    }
}

fn is_thinking_block(block: &Value) -> bool {
    matches!(
        block.get("type").and_then(Value::as_str),
        Some("thinking" | "redacted_thinking")
    )
}

/// Drop a content block's cache breakpoint, and inside a tool result turn
/// `tool_reference` blocks into text naming the tool.
fn strip_block(block: &mut Value) {
    let Some(block) = block.as_object_mut() else {
        return;
    };
    block.remove("cache_control");
    if let Some(Value::Array(content)) = block.get_mut("content") {
        for inner in content.iter_mut() {
            if inner.get("type").and_then(Value::as_str) == Some("tool_reference") {
                let name = inner
                    .get("tool_name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                *inner = json!({ "type": "text", "text": format!("Loaded tool: {name}") });
            } else if let Some(inner) = inner.as_object_mut() {
                inner.remove("cache_control");
            }
        }
    }
}

/// Vercel's id for a model id. Vercel's catalog uses the same dotted form as
/// OpenRouter for Claude (`anthropic/claude-haiku-4.5`, checked against
/// `https://ai-gateway.vercel.sh/v1/models` on 2026-11-14); an id that
/// already names its vendor (`openai/gpt-5.5`) is Vercel's id as it is.
pub(crate) fn vercel_model_id(model: &str) -> String {
    openrouter_model_id(model)
}

/// Anthropic's own id for a Claude model named the way Vercel's catalog names
/// it: the inverse of [`vercel_model_id`]. `anthropic/claude-haiku-4.5`
/// becomes `claude-haiku-4-5`; `anthropic/claude-opus-5` becomes
/// `claude-opus-5`. `None` for another vendor's model or an id that is not
/// in Vercel's form, so only ids [`vercel_model_id`] could have written map
/// back.
pub(crate) fn direct_anthropic_id(vercel_id: &str) -> Option<String> {
    let name = vercel_id
        .strip_prefix("anthropic/")
        .filter(|name| !name.is_empty())?;
    let direct = match name.rsplit_once('.') {
        Some((head, minor)) => format!("{head}-{minor}"),
        None => name.to_owned(),
    };
    (vercel_model_id(&direct) == vercel_id).then_some(direct)
}

/// Whether a `count_tokens` answer is only an estimate: Vercel marks counts
/// for models without an Anthropic endpoint
/// (`provider_metadata.gateway.countTokens.estimated`, either spelling). An
/// estimate never stands in for a measured prompt.
pub(crate) fn count_is_estimate(value: &Value) -> bool {
    [
        "/provider_metadata/gateway/countTokens/estimated",
        "/providerMetadata/gateway/countTokens/estimated",
    ]
    .into_iter()
    .any(|pointer| value.pointer(pointer).and_then(Value::as_bool) == Some(true))
}

/// Whether a gateway's `count_tokens` answer says it is exact: the marker
/// (`provider_metadata.gateway.countTokens.estimated`, either spelling) is
/// present and false. Vercel sets it false when it passed the count to the
/// model's own endpoint. An answer without the marker is not known to be
/// exact, so it never stands in for a measured prompt on the gateway.
pub(crate) fn count_is_exact(value: &Value) -> bool {
    !count_is_estimate(value)
        && [
            "/provider_metadata/gateway/countTokens/estimated",
            "/providerMetadata/gateway/countTokens/estimated",
        ]
        .into_iter()
        .any(|pointer| value.pointer(pointer).and_then(Value::as_bool) == Some(false))
}

/// The cost Vercel reports for a call, if its response carries one
/// (`provider_metadata.gateway.cost` or `providerMetadata.gateway.cost`, as a
/// string or number). Only logged next to our own pricing for reconciliation;
/// never billed from.
pub(crate) fn vercel_reported_cost(value: &Value) -> Option<String> {
    [
        "/provider_metadata/gateway/cost",
        "/providerMetadata/gateway/cost",
    ]
    .into_iter()
    .find_map(|pointer| value.pointer(pointer))
    .and_then(|cost| match cost {
        Value::String(cost) => Some(cost.clone()),
        Value::Number(cost) => Some(cost.to_string()),
        _ => None,
    })
}

/// OpenRouter's id for an Anthropic model id: `anthropic/` in front, and a
/// trailing `-<major>-<minor>` version written `-<major>.<minor>`.
/// `claude-haiku-4-5` becomes `anthropic/claude-haiku-4.5`; `claude-opus-5`
/// becomes `anthropic/claude-opus-5`. An id that already has a provider
/// segment is kept as it is.
pub(crate) fn openrouter_model_id(model: &str) -> String {
    if model.contains('/') {
        return model.to_owned();
    }
    let segments: Vec<&str> = model.split('-').collect();
    let is_version = |segment: &str| {
        !segment.is_empty() && segment.len() <= 2 && segment.bytes().all(|b| b.is_ascii_digit())
    };
    let name = match segments.as_slice() {
        [head @ .., major, minor] if head.len() >= 2 && is_version(major) && is_version(minor) => {
            format!("{}-{major}.{minor}", head.join("-"))
        }
        _ => model.to_owned(),
    };
    format!("anthropic/{name}")
}
