//! Calling a provider's own API through Composio's proxy, which injects the
//! connected account's credentials.
//!
//! Docs: <https://docs.composio.dev/reference/api-reference/tools/postToolsExecuteProxy>.
//! The proxy takes a JSON body only, carries headers and query parameters in
//! `parameters`, and answers every provider response, whatever its status,
//! inside a successful envelope. A binary provider answer arrives as
//! `binary_data`, a short-lived URL the bytes are fetched from without auth.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use reqwest::ResponseBuilderExt;
use serde::Deserialize;
use uuid::Uuid;

use crate::credential::ComposioAccount;
use crate::error::TransportError;
use crate::usage::{ProxyPurpose, ProxyUsage, UsageRecorder, purpose_of};

mod tools;

pub use tools::{MAX_TOOL_ANSWER_BYTES, ToolExecution, ToolMetadata, ToolOutcome};

/// Base URL of Composio's REST API, version 3.1.
pub const DEFAULT_COMPOSIO_API_URL: &str = "https://backend.composio.dev/api/v3.1";

/// The largest request body sent through the proxy. Composio publishes no
/// limit; this conservative cap keeps a request (a Gmail send's base64url
/// `raw`, a Graph draft with inline attachments) from failing opaquely
/// upstream. Larger requests are refused with [`TransportError::TooLarge`]
/// before any call is made, so they cost nothing.
pub const COMPOSIO_MAX_BODY_BYTES: usize = 4 * 1024 * 1024;

/// The largest binary answer downloaded: Gmail's and Graph's largest
/// attachment, so nothing a mailbox can hold is refused.
pub const COMPOSIO_MAX_DOWNLOAD_BYTES: usize = 25 * 1024 * 1024;

const PROXY_PATH: &str = "/tools/execute/proxy";
const API_KEY_HEADER: &str = "x-api-key";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How much of a refusal is read to classify it. The body is never logged
/// or put in an error: it can echo request content.
const MAX_ERROR_BODY_CHARS: usize = 512;
/// The error code for a Composio refusal that is not an account or rate error.
const PROXY_REFUSED_CODE: &str = "composio_proxy_refused";

/// Composio's answers for an account it will not act for.
const ACCOUNT_ERROR_FRAGMENTS: [&str; 4] = [
    "connected account",
    "connected_account",
    "inactive",
    "expired",
];

/// Request headers that describe the original HTTP framing rather than the
/// provider request, so they are not forwarded.
const FRAMING_HEADERS: [http::HeaderName; 4] = [
    http::header::CONTENT_LENGTH,
    http::header::HOST,
    http::header::CONTENT_TYPE,
    http::header::TRANSFER_ENCODING,
];

/// Response headers the rebuilt response cannot honor: the body it carries
/// is decoded and re-encoded.
const DROPPED_RESPONSE_HEADERS: [http::HeaderName; 3] = [
    http::header::CONTENT_LENGTH,
    http::header::CONTENT_ENCODING,
    http::header::TRANSFER_ENCODING,
];

/// Configuration for [`ComposioProxy`].
#[derive(Clone)]
pub struct ComposioProxyConfig {
    /// The project API key, sent as `x-api-key`. Never logged.
    pub api_key: String,
    /// Base URL of the REST API; [`DEFAULT_COMPOSIO_API_URL`] outside tests.
    pub api_url: String,
}

impl fmt::Debug for ComposioProxyConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ComposioProxyConfig")
            .field("api_url", &self.api_url)
            .finish_non_exhaustive()
    }
}

/// One parameter of a proxy call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyParameter {
    /// A request header.
    Header {
        /// Header name.
        name: String,
        /// Header value.
        value: String,
    },
    /// A query-string parameter.
    Query {
        /// Parameter name.
        name: String,
        /// Parameter value.
        value: String,
    },
}

/// A provider request in the proxy's vocabulary.
#[derive(Debug)]
pub struct ProxyCall<'a> {
    /// Composio's id for the connected account.
    pub connected_account_id: &'a str,
    /// The Composio user id the account belongs to.
    pub composio_user_id: &'a str,
    /// The toolkit, for usage accounting.
    pub toolkit: &'a str,
    /// The email link served, for usage accounting.
    pub link_id: Option<Uuid>,
    /// Provider HTTP method.
    pub method: &'a http::Method,
    /// Absolute provider URL without its query.
    pub endpoint: &'a str,
    /// Headers and query parameters.
    pub parameters: Vec<ProxyParameter>,
    /// JSON request body.
    pub body: Option<serde_json::Value>,
    /// What the call is for, when the caller knows; otherwise it is told
    /// from the path ([`purpose_of`]).
    pub purpose: Option<ProxyPurpose>,
}

/// The provider's answer as Composio relayed it.
#[derive(Debug)]
pub struct ProxyAnswer {
    /// The provider's HTTP status.
    pub status: http::StatusCode,
    /// The provider's response headers.
    pub headers: http::HeaderMap,
    /// The provider's decoded body, when it was not binary.
    pub data: Option<serde_json::Value>,
    /// Where a binary body can be fetched, when the provider answered one.
    pub binary_data: Option<BinaryData>,
}

/// A binary provider answer parked by Composio.
#[derive(Debug, Clone, Deserialize)]
pub struct BinaryData {
    /// Short-lived download URL; fetched without credentials.
    pub url: String,
    /// The provider's content type.
    #[serde(default, alias = "contentType")]
    pub content_type: Option<String>,
    /// Size in bytes, when Composio reports it.
    #[serde(default)]
    pub size: Option<u64>,
}

/// HTTP adapter for Composio's proxy endpoint.
#[derive(Clone)]
pub struct ComposioProxy {
    http: reqwest::Client,
    download: reqwest::Client,
    config: ComposioProxyConfig,
    usage: Option<Arc<dyn UsageRecorder>>,
}

impl fmt::Debug for ComposioProxy {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ComposioProxy")
            .field("config", &self.config)
            .field("usage", &self.usage.is_some())
            .finish_non_exhaustive()
    }
}

impl ComposioProxy {
    /// Build a proxy client. Fails only if an HTTP client can't be built.
    pub fn new(config: ComposioProxyConfig) -> Result<Self, TransportError> {
        let build = || {
            reqwest::Client::builder()
                .timeout(REQUEST_TIMEOUT)
                .connect_timeout(CONNECT_TIMEOUT)
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(TransportError::Build)
        };
        Ok(Self {
            http: build()?,
            download: build()?,
            config,
            usage: None,
        })
    }

    /// Count every call with `recorder`.
    pub fn with_usage(mut self, recorder: Arc<dyn UsageRecorder>) -> Self {
        self.usage = Some(recorder);
        self
    }

    /// Run one provider request through the proxy and return Composio's
    /// envelope. Every call is counted, failures included.
    #[tracing::instrument(
        name = "composio.proxy",
        skip_all,
        err,
        fields(
            otel.kind = "client",
            toolkit = call.toolkit,
            link_id = call.link_id.map(tracing::field::display),
            connected_account_id = call.connected_account_id,
            http.request.method = %call.method,
            purpose = tracing::field::Empty,
            composio.status = tracing::field::Empty,
            http.response.status_code = tracing::field::Empty,
            binary = tracing::field::Empty,
            duration_ms = tracing::field::Empty,
        )
    )]
    pub async fn call(&self, call: ProxyCall<'_>) -> Result<ProxyAnswer, TransportError> {
        let purpose = call
            .purpose
            .unwrap_or_else(|| purpose_of(call.method, call.endpoint));
        let span = tracing::Span::current();
        span.record("purpose", purpose.as_str());
        let started = Instant::now();
        let result = self.send(&call).await;
        span.record("duration_ms", started.elapsed().as_millis() as u64);
        if let Ok(answer) = &result {
            span.record("http.response.status_code", answer.status.as_u16());
            span.record("binary", answer.binary_data.is_some());
        }
        if let Some(usage) = &self.usage {
            usage.record(ProxyUsage {
                link_id: call.link_id,
                toolkit: call.toolkit.to_owned(),
                purpose,
                failed: result
                    .as_ref()
                    .map_or(true, |answer| !answer.status.is_success()),
            });
        }
        result
    }

    async fn send(&self, call: &ProxyCall<'_>) -> Result<ProxyAnswer, TransportError> {
        let mut parameters = Vec::with_capacity(call.parameters.len());
        for parameter in &call.parameters {
            let (name, value, kind) = match parameter {
                ProxyParameter::Header { name, value } => (name, value, "header"),
                ProxyParameter::Query { name, value } => (name, value, "query"),
            };
            if kind == "header" && name.eq_ignore_ascii_case(http::header::AUTHORIZATION.as_str()) {
                return Err(TransportError::Unsupported("an Authorization header"));
            }
            parameters.push(serde_json::json!({ "name": name, "value": value, "type": kind }));
        }
        let mut request = serde_json::json!({
            "endpoint": call.endpoint,
            "method": call.method.as_str(),
            "connected_account_id": call.connected_account_id,
            "user_id": call.composio_user_id,
            "parameters": parameters,
        });
        if let Some(body) = &call.body {
            request["body"] = body.clone();
        }
        let request = serde_json::to_vec(&request)
            .map_err(|error| TransportError::Proxy(format!("encoding the proxy call: {error}")))?;
        if request.len() > COMPOSIO_MAX_BODY_BYTES {
            return Err(TransportError::TooLarge {
                size: request.len(),
                limit: COMPOSIO_MAX_BODY_BYTES,
            });
        }

        let response = self
            .http
            .post(format!(
                "{}{PROXY_PATH}",
                self.config.api_url.trim_end_matches('/')
            ))
            .header(API_KEY_HEADER, &self.config.api_key)
            .header(http::header::CONTENT_TYPE, "application/json")
            .body(request)
            .send()
            .await
            .map_err(|error| TransportError::Send(error.without_url()))?;
        let status = response.status();
        tracing::Span::current().record("composio.status", status.as_u16());
        if !status.is_success() {
            return Err(composio_failure(response).await);
        }
        let envelope: Envelope = response.json().await.map_err(|error| {
            TransportError::Proxy(format!("decoding the proxy answer: {error}"))
        })?;

        let mut headers = http::HeaderMap::new();
        for (name, value) in envelope.headers {
            let serde_json::Value::String(value) = value else {
                continue;
            };
            if let (Ok(name), Ok(value)) = (
                http::HeaderName::from_bytes(name.as_bytes()),
                http::HeaderValue::from_str(&value),
            ) {
                headers.append(name, value);
            }
        }
        Ok(ProxyAnswer {
            status: http::StatusCode::from_u16(envelope.status).map_err(|_| {
                TransportError::Proxy(format!(
                    "the proxy relayed an invalid status {}",
                    envelope.status
                ))
            })?,
            headers,
            data: envelope.data,
            binary_data: envelope.binary_data,
        })
    }

    /// Rewrite a built provider request into a proxy call for `account` and
    /// rebuild the provider's answer as a [`reqwest::Response`]: its status
    /// and headers are the provider's, its body the provider's body (fetched
    /// from `binary_data` when the provider answered bytes).
    pub async fn execute(
        &self,
        account: &ComposioAccount,
        request: reqwest::Request,
    ) -> Result<reqwest::Response, TransportError> {
        let method = request.method().clone();
        let original_url = request.url().clone();
        let mut endpoint = original_url.clone();
        endpoint.set_query(None);
        endpoint.set_fragment(None);

        let mut parameters: Vec<ProxyParameter> = original_url
            .query_pairs()
            .map(|(name, value)| ProxyParameter::Query {
                name: name.into_owned(),
                value: value.into_owned(),
            })
            .collect();
        if request.headers().contains_key(http::header::AUTHORIZATION) {
            return Err(TransportError::Unsupported("an Authorization header"));
        }
        if let Some(content_type) = request.headers().get(http::header::CONTENT_TYPE)
            && !content_type
                .to_str()
                .is_ok_and(|value| value.starts_with("application/json"))
        {
            return Err(TransportError::Unsupported("a non-JSON request body"));
        }
        for (name, value) in request.headers() {
            if FRAMING_HEADERS.contains(name) {
                continue;
            }
            let value = value
                .to_str()
                .map_err(|_| TransportError::Unsupported("a non-text request header"))?;
            parameters.push(ProxyParameter::Header {
                name: name.as_str().to_owned(),
                value: value.to_owned(),
            });
        }
        let body = match request.body() {
            None => None,
            Some(body) => match body.as_bytes() {
                None => return Err(TransportError::Unsupported("a streamed request body")),
                Some([]) => None,
                Some(bytes) if bytes.len() > COMPOSIO_MAX_BODY_BYTES => {
                    return Err(TransportError::TooLarge {
                        size: bytes.len(),
                        limit: COMPOSIO_MAX_BODY_BYTES,
                    });
                }
                Some(bytes) => Some(
                    serde_json::from_slice(bytes)
                        .map_err(|_| TransportError::Unsupported("a non-JSON request body"))?,
                ),
            },
        };

        let answer = self
            .call(ProxyCall {
                connected_account_id: &account.connected_account_id,
                composio_user_id: &account.composio_user_id,
                toolkit: account.toolkit.as_str(),
                link_id: account.link_id,
                method: &method,
                endpoint: endpoint.as_str(),
                parameters,
                body,
                purpose: None,
            })
            .await?;

        let mut builder = http::Response::builder()
            .status(answer.status)
            .url(original_url);
        for (name, value) in &answer.headers {
            if !DROPPED_RESPONSE_HEADERS.contains(name) {
                builder = builder.header(name, value);
            }
        }
        let body = match (&answer.binary_data, answer.data) {
            (Some(binary), _) => {
                let (bytes, content_type) = self.download(binary).await?;
                if let (Some(content_type), Some(headers)) = (
                    content_type.and_then(|value| http::HeaderValue::from_str(&value).ok()),
                    builder.headers_mut(),
                ) {
                    headers.insert(http::header::CONTENT_TYPE, content_type);
                }
                bytes
            }
            (None, None | Some(serde_json::Value::Null)) => Vec::new(),
            (None, Some(serde_json::Value::String(text))) => text.into_bytes(),
            (None, Some(data)) => {
                if !answer.headers.contains_key(http::header::CONTENT_TYPE) {
                    builder = builder.header(http::header::CONTENT_TYPE, "application/json");
                }
                serde_json::to_vec(&data).map_err(|error| {
                    TransportError::Proxy(format!("re-encoding the provider answer: {error}"))
                })?
            }
        };
        let response = builder
            .body(body)
            .map_err(|error| TransportError::Proxy(format!("rebuilding the response: {error}")))?;
        Ok(reqwest::Response::from(response))
    }

    #[tracing::instrument(name = "composio.binary_download", skip_all, err, fields(size = binary.size))]
    async fn download(
        &self,
        binary: &BinaryData,
    ) -> Result<(Vec<u8>, Option<String>), TransportError> {
        let url = url::Url::parse(&binary.url)
            .ok()
            .filter(|url| url.scheme() == "https" || cfg!(test))
            .ok_or_else(|| TransportError::Proxy("binary_data url is not https".into()))?;
        let response = self
            .download
            .get(url)
            .send()
            .await
            .map_err(|error| TransportError::Send(error.without_url()))?;
        if !response.status().is_success() {
            return Err(TransportError::Proxy(format!(
                "binary_data download returned {}",
                response.status()
            )));
        }
        let content_type = binary.content_type.clone().or_else(|| {
            response
                .headers()
                .get(http::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned)
        });
        let too_large = |size: usize| TransportError::TooLarge {
            size,
            limit: COMPOSIO_MAX_DOWNLOAD_BYTES,
        };
        if let Some(length) = response.content_length()
            && length > COMPOSIO_MAX_DOWNLOAD_BYTES as u64
        {
            return Err(too_large(usize::try_from(length).unwrap_or(usize::MAX)));
        }
        let mut response = response;
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| TransportError::Send(error.without_url()))?
        {
            if bytes.len() + chunk.len() > COMPOSIO_MAX_DOWNLOAD_BYTES {
                return Err(too_large(bytes.len() + chunk.len()));
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok((bytes, content_type))
    }
}

/// Composio refused the call itself, before reaching the provider.
async fn composio_failure(response: reqwest::Response) -> TransportError {
    let status = response.status();
    let retry_after = response
        .headers()
        .get(http::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .map(Duration::from_secs);
    let body: String = response
        .text()
        .await
        .unwrap_or_default()
        .chars()
        .take(MAX_ERROR_BODY_CHARS)
        .collect();
    // Checked before the account fragments: its message can name the
    // connected account, but the account is fine; the endpoint is not.
    if status == reqwest::StatusCode::BAD_REQUEST
        && let Some(message) = origin_mismatch(&body)
    {
        tracing::warn!(
            status = status.as_u16(),
            code = ORIGIN_MISMATCH_SLUG,
            "Composio refused a proxy endpoint outside the toolkit's domain"
        );
        return TransportError::Refused {
            status: status.as_u16(),
            message: format!("{ORIGIN_MISMATCH_SLUG}: {message}"),
        };
    }
    let lowered = body.to_ascii_lowercase();
    match status.as_u16() {
        429 => TransportError::RateLimited { retry_after },
        401 | 403 | 404 | 410 => TransportError::AuthRequired,
        400 | 422
            if ACCOUNT_ERROR_FRAGMENTS
                .iter()
                .any(|fragment| lowered.contains(fragment)) =>
        {
            TransportError::AuthRequired
        }
        _ => {
            tracing::warn!(
                status = status.as_u16(),
                code = PROXY_REFUSED_CODE,
                "Composio refused a proxy call"
            );
            // A 4xx other than a timeout or rate limit is the same answer
            // however often it is sent; anything else may pass later.
            if status.is_client_error() && status != reqwest::StatusCode::REQUEST_TIMEOUT {
                TransportError::Refused {
                    status: status.as_u16(),
                    message: refusal_code(&body).unwrap_or_else(|| PROXY_REFUSED_CODE.to_owned()),
                }
            } else {
                TransportError::Proxy(format!("Composio returned {status} ({PROXY_REFUSED_CODE})"))
            }
        }
    }
}

/// Composio's error code for a proxy endpoint whose host is not on the
/// toolkit's registrable domain.
const ORIGIN_MISMATCH_CODE: u64 = 2810;
/// Its slug.
const ORIGIN_MISMATCH_SLUG: &str = "ExternalProxy_OriginMismatch";
/// The most of Composio's origin-mismatch message kept in the error. The
/// message names hosts only, never credentials or request content.
const MAX_ORIGIN_MESSAGE_CHARS: usize = 300;

/// Composio's message when `body` is its origin-mismatch refusal (code
/// [`ORIGIN_MISMATCH_CODE`] or slug [`ORIGIN_MISMATCH_SLUG`], under `error`
/// or at the top level), bounded.
fn origin_mismatch(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let error = value
        .get("error")
        .filter(|error| error.is_object())
        .unwrap_or(&value);
    let code = error.get("code").and_then(|code| match code {
        serde_json::Value::Number(number) => number.as_u64(),
        serde_json::Value::String(text) => text.trim().parse().ok(),
        _ => None,
    });
    let slug = error.get("slug").and_then(serde_json::Value::as_str);
    if code != Some(ORIGIN_MISMATCH_CODE) && slug != Some(ORIGIN_MISMATCH_SLUG) {
        return None;
    }
    let message = error
        .get("message")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("the endpoint is outside the toolkit's domain");
    Some(message.chars().take(MAX_ORIGIN_MESSAGE_CHARS).collect())
}

/// Composio's error slug and numeric code from a refusal body (under
/// `error` or at the top level), when it names one. Only these identifiers
/// are kept: the rest of the body can echo request content.
fn refusal_code(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let error = value
        .get("error")
        .filter(|error| error.is_object())
        .unwrap_or(&value);
    let slug = error
        .get("slug")
        .and_then(serde_json::Value::as_str)
        .filter(|slug| {
            slug.len() <= MAX_SLUG_CHARS
                && slug
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
        });
    let code = error.get("code").and_then(serde_json::Value::as_u64);
    match (slug, code) {
        (Some(slug), Some(code)) => Some(format!("{slug} (code {code})")),
        (Some(slug), None) => Some(slug.to_owned()),
        (None, Some(code)) => Some(format!("code {code}")),
        (None, None) => None,
    }
}

/// The longest Composio error slug kept.
const MAX_SLUG_CHARS: usize = 80;

#[derive(Deserialize)]
struct Envelope {
    #[serde(default)]
    data: Option<serde_json::Value>,
    status: u16,
    #[serde(default)]
    headers: HashMap<String, serde_json::Value>,
    #[serde(default)]
    binary_data: Option<BinaryData>,
}
