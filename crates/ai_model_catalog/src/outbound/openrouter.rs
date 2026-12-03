//! OpenRouter's public model API: `GET /models` and
//! `GET /models/{id}/endpoints`. Neither needs a key.

use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;

use crate::domain::model_id::OpenRouterModelId;
use crate::domain::ports::{CatalogError, Listing, ModelSource};
use crate::domain::pricing::{EndpointPrice, Rates, parse_usd_per_token};

#[cfg(test)]
mod test;

/// OpenRouter's API base.
pub const OPENROUTER_API_BASE: &str = "https://openrouter.ai/api/v1";

/// How long one OpenRouter request may take.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// The parameter a model or endpoint lists when it accepts tool definitions.
const TOOLS_PARAMETER: &str = "tools";

/// Pricing keys that usage cannot see and that never apply to our requests:
/// 1-hour cache writes (the agent sends only 5-minute cache control), the
/// web search server tool (never sent), and the display-only discount.
const IGNORED_PRICES: &[&str] = &["input_cache_write_1h", "web_search", "discount"];

/// OpenRouter's model API.
pub struct OpenRouterSource {
    client: reqwest::Client,
    base: String,
}

impl OpenRouterSource {
    /// A source against OpenRouter.
    pub fn new() -> Result<Self, CatalogError> {
        Self::with_base(OPENROUTER_API_BASE)
    }

    /// A source against `base` (a test double).
    pub fn with_base(base: impl Into<String>) -> Result<Self, CatalogError> {
        let client = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|error| {
                CatalogError::SourceUnavailable(rootcause::Report::new(error).into_dynamic())
            })?;
        Ok(Self {
            client,
            base: base.into().trim_end_matches('/').to_owned(),
        })
    }

    async fn get<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T, CatalogError> {
        let mut headers = reqwest::header::HeaderMap::new();
        macro_tower_layers::inject_trace_headers(&mut headers);
        let response = self
            .client
            .get(format!("{}{path}", self.base))
            .headers(headers)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|error| {
                CatalogError::SourceUnavailable(rootcause::Report::new(error).into_dynamic())
            })?;
        response
            .json::<T>()
            .await
            .map_err(|_| CatalogError::SourceMalformed)
    }
}

#[derive(Deserialize)]
struct ModelsBody {
    data: Vec<ApiModel>,
}

#[derive(Deserialize)]
struct ApiModel {
    id: String,
    #[serde(default)]
    name: String,
    context_length: Option<u64>,
    #[serde(default)]
    supported_parameters: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct EndpointsBody {
    data: EndpointsData,
}

#[derive(Deserialize)]
struct EndpointsData {
    endpoints: Vec<ApiEndpoint>,
}

#[derive(Deserialize)]
struct ApiEndpoint {
    #[serde(default)]
    tag: String,
    #[serde(default)]
    quantization: Option<String>,
    #[serde(default)]
    service_tier: Option<String>,
    #[serde(default)]
    pricing: HashMap<String, Value>,
    #[serde(default)]
    supported_parameters: Option<Vec<String>>,
}

fn lists_tools(parameters: Option<&Vec<String>>) -> bool {
    parameters.is_some_and(|parameters| parameters.iter().any(|p| p == TOOLS_PARAMETER))
}

impl ModelSource for OpenRouterSource {
    async fn models(&self) -> Result<Vec<Listing>, CatalogError> {
        let body: ModelsBody = self.get("/models").await?;
        let mut listings = Vec::with_capacity(body.data.len());
        for model in body.data {
            let Ok(id) = OpenRouterModelId::new(model.id) else {
                continue;
            };
            listings.push(Listing {
                id,
                name: model.name,
                context_length: model.context_length.filter(|&length| length > 0),
                supports_tools: lists_tools(model.supported_parameters.as_ref()),
            });
        }
        Ok(listings)
    }

    async fn tool_endpoints(
        &self,
        id: &OpenRouterModelId,
    ) -> Result<Vec<EndpointPrice>, CatalogError> {
        let body: EndpointsBody = self.get(&format!("/models/{id}/endpoints")).await?;
        body.data
            .endpoints
            .into_iter()
            .filter(|endpoint| lists_tools(endpoint.supported_parameters.as_ref()))
            .map(|endpoint| {
                let mut price = endpoint_price(&endpoint.pricing)?;
                price.provider = endpoint.tag;
                price.quantization = endpoint.quantization;
                price.service_tier = endpoint.service_tier;
                Ok(price)
            })
            .collect()
    }
}

/// A rate in a pricing object: a decimal string, or a JSON number.
fn rate(value: &Value) -> Option<u64> {
    match value {
        Value::String(text) => parse_usd_per_token(text).ok(),
        Value::Number(number) => parse_usd_per_token(&number.to_string()).ok(),
        _ => None,
    }
}

fn is_zero(value: &Value) -> bool {
    rate(value) == Some(0)
}

/// Rates from a pricing object, each missing key taken from `fallback`.
fn rates(
    pricing: &serde_json::Map<String, Value>,
    fallback: Option<Rates>,
) -> Result<Rates, CatalogError> {
    let get = |key: &str| {
        pricing
            .get(key)
            .map(|value| rate(value).ok_or(CatalogError::SourceMalformed))
    };
    let prompt = match (get("prompt"), fallback) {
        (Some(prompt), _) => prompt?,
        (None, Some(fallback)) => fallback.prompt,
        (None, None) => return Err(CatalogError::SourceMalformed),
    };
    let mut completion = match (get("completion"), fallback) {
        (Some(completion), _) => completion?,
        (None, Some(fallback)) => fallback.completion,
        (None, None) => return Err(CatalogError::SourceMalformed),
    };
    // Reasoning is recorded as output, so bill it at the dearer of the two.
    if let Some(reasoning) = get("internal_reasoning") {
        completion = completion.max(reasoning?);
    }
    let cache_read = get("input_cache_read")
        .transpose()?
        .or(fallback.and_then(|rates| rates.cache_read));
    let cache_write = get("input_cache_write")
        .transpose()?
        .or(fallback.and_then(|rates| rates.cache_write));
    Ok(Rates {
        prompt,
        completion,
        cache_read,
        cache_write,
    })
}

const RATE_KEYS: &[&str] = &[
    "prompt",
    "completion",
    "internal_reasoning",
    "input_cache_read",
    "input_cache_write",
    "overrides",
];

/// One endpoint's price. A rate that cannot be read fails the whole model,
/// so it is skipped rather than priced low; any other nonzero charge is
/// recorded as unbilled, which keeps the model from being allowed.
fn endpoint_price(pricing: &HashMap<String, Value>) -> Result<EndpointPrice, CatalogError> {
    let object: serde_json::Map<String, Value> = pricing
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    let base = rates(&object, None)?;
    let mut overrides = Vec::new();
    if let Some(list) = pricing.get("overrides") {
        let list = list.as_array().ok_or(CatalogError::SourceMalformed)?;
        for entry in list {
            let entry = entry.as_object().ok_or(CatalogError::SourceMalformed)?;
            let min_prompt_tokens = entry
                .get("min_prompt_tokens")
                .and_then(Value::as_u64)
                .ok_or(CatalogError::SourceMalformed)?;
            overrides.push((min_prompt_tokens, rates(entry, Some(base))?));
        }
    }
    let unbilled: BTreeSet<String> = pricing
        .iter()
        .filter(|(key, _)| {
            !RATE_KEYS.contains(&key.as_str()) && !IGNORED_PRICES.contains(&key.as_str())
        })
        .filter(|(_, value)| !is_zero(value))
        .map(|(key, _)| key.clone())
        .collect();
    Ok(EndpointPrice {
        base,
        overrides,
        unbilled,
        ..EndpointPrice::default()
    })
}
