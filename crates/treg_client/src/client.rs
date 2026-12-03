use std::time::Duration;

use macro_env_var::maybe_env_var;
use reqwest::header::HeaderMap;

#[cfg(test)]
mod test;

maybe_env_var! {
    /// The platform's treg key. Without it every call fails as not
    /// configured and the research tools are hidden. Never logged or sent
    /// to clients.
    pub struct TregApiKey;
}

/// treg's own host; tests point a client elsewhere with
/// [`TregClient::with_base_url`].
const API_BASE: &str = "https://treg.to";
const KEY_NAME: &str = "TREG_API_KEY";
/// A curated research call answers in seconds; a slow provider is given up
/// on rather than holding a run open.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// The most of an error body kept in an error, for logs.
const ERROR_BODY_CHARS: usize = 300;

/// `key` when it is set and not blank.
fn usable_key(key: &TregApiKey) -> Option<String> {
    key.value()
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(str::to_owned)
}

/// Whether `TREG_API_KEY` is set and not blank in this process: whether
/// [`TregClient::from_env`] can make calls.
#[must_use]
pub fn key_configured() -> bool {
    usable_key(&TregApiKey::new().unwrap_or(TregApiKey::Unset)).is_some()
}

/// A treg endpoint name, such as `icypeas.companies.search`: lowercase
/// letters, digits, dots, underscores and hyphens, separated by dots.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TregEndpoint(String);

impl TregEndpoint {
    /// `name` when it is a well-formed endpoint name.
    pub fn new(name: &str) -> Result<Self, TregError> {
        let well_formed = !name.is_empty()
            && name.len() <= 128
            && name.contains('.')
            && !name.starts_with('.')
            && !name.ends_with('.')
            && !name.contains("..")
            && name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'));
        if well_formed {
            Ok(Self(name.to_owned()))
        } else {
            Err(TregError::BadEndpoint(name.to_owned()))
        }
    }

    /// The name as treg spells it.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// One call: a JSON body is sent with POST, none with GET.
#[derive(Debug, Clone)]
pub struct TregCall {
    /// The endpoint to call.
    pub endpoint: TregEndpoint,
    /// Query parameters.
    pub query: Vec<(String, String)>,
    /// The JSON body, if the endpoint takes one.
    pub body: Option<serde_json::Value>,
    /// For a routed `treg.*` endpoint, the most its providers together may
    /// charge, in micro-dollars (`X-Treg-Route-Max-Cost`). treg's own default
    /// is $1, so a routed call must always send one.
    pub route_max_cost_micros: Option<u64>,
}

/// What treg says a call cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Charge {
    /// treg charged this many micro-dollars (`X-Treg-Cost-Micro`).
    Reported(u64),
    /// An asynchronous call: treg reserved this many micro-dollars and
    /// settles later.
    Reserved(u64),
    /// treg said nothing about cost.
    NotReported,
}

/// A successful answer.
#[derive(Debug, Clone)]
pub struct TregAnswer {
    /// The provider's response body.
    pub body: serde_json::Value,
    /// What the call cost.
    pub charge: Charge,
    /// treg's record of the call, for its ledger.
    pub call_id: Option<String>,
}

/// Why a call failed.
#[derive(Debug, thiserror::Error)]
pub enum TregError {
    /// No key: nothing was sent.
    #[error("research is not configured: {KEY_NAME} is not set")]
    NotConfigured,
    /// Not an endpoint name: nothing was sent.
    #[error("not a treg endpoint name: {0}")]
    BadEndpoint(String),
    /// treg or the provider refused the call. A refusal may still be
    /// charged (some endpoints bill every call), so `charge` says what treg
    /// reported.
    #[error("treg refused the call ({status}): {message}")]
    Refused {
        /// The HTTP status.
        status: u16,
        /// treg's error, shortened.
        message: String,
        /// What treg reported the call cost.
        charge: Charge,
    },
    /// The request could not be completed. `sent` is false only when it
    /// provably never reached treg (the connection was not made).
    #[error("treg could not be reached: {message}")]
    Unavailable {
        /// Whether the request may have reached treg.
        sent: bool,
        /// What went wrong.
        message: String,
    },
    /// treg answered something that is not JSON.
    #[error("treg answered an unreadable body: {0}")]
    Decode(String),
}

/// treg over HTTPS with the platform key.
#[derive(Clone)]
pub struct TregClient {
    http: reqwest::Client,
    base_url: String,
    api_key: Option<String>,
}

impl std::fmt::Debug for TregClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TregClient")
            .field("base_url", &self.base_url)
            .field("configured", &self.api_key.is_some())
            .finish()
    }
}

impl TregClient {
    /// A client for `api_key`, or one whose calls fail as not configured
    /// when it is unset or blank.
    #[must_use]
    pub fn new(api_key: &TregApiKey) -> Self {
        Self::with_base_url(usable_key(api_key), API_BASE)
    }

    /// Read `TREG_API_KEY`. Its absence is normal (research is off), so it
    /// is logged once, quietly.
    #[must_use]
    pub fn from_env() -> Self {
        let client = Self::new(&TregApiKey::new().unwrap_or(TregApiKey::Unset));
        if client.api_key.is_none() {
            tracing::info!("{KEY_NAME} is not set; research tools are off");
        }
        client
    }

    /// A client against another base URL, for tests.
    #[must_use]
    pub fn with_base_url(api_key: Option<String>, base_url: &str) -> Self {
        Self {
            // A builder with only a timeout cannot fail; fall back to the
            // default client rather than panic if it ever does.
            http: reqwest::Client::builder()
                .timeout(REQUEST_TIMEOUT)
                .build()
                .unwrap_or_default(),
            base_url: base_url.trim_end_matches('/').to_owned(),
            api_key,
        }
    }

    /// Whether calls can be made.
    #[must_use]
    pub fn configured(&self) -> bool {
        self.api_key.is_some()
    }

    /// Make one call.
    #[tracing::instrument(
        name = "treg.call",
        err,
        skip_all,
        fields(treg.endpoint = %call.endpoint.as_str(), treg.cost_micros = tracing::field::Empty, http.status = tracing::field::Empty)
    )]
    pub async fn call(&self, call: &TregCall) -> Result<TregAnswer, TregError> {
        let Some(key) = self.api_key.as_deref() else {
            return Err(TregError::NotConfigured);
        };
        let url = format!("{}/call/{}", self.base_url, call.endpoint.as_str());
        let mut request = match &call.body {
            Some(body) => self.http.post(&url).json(body),
            None => self.http.get(&url),
        }
        .header("X-Treg-Token", key)
        .header("X-Treg-Client", "amalgament-workspace");
        if !call.query.is_empty() {
            request = request.query(&call.query);
        }
        if let Some(micros) = call.route_max_cost_micros {
            request = request.header("X-Treg-Route-Max-Cost", dollars(micros));
        }
        let response = request.send().await.map_err(|error| TregError::Unavailable {
            // A refused connection never reached treg; a timeout or a reset
            // after sending may have.
            sent: !error.is_connect() && !error.is_builder(),
            message: error.to_string(),
        })?;
        let status = response.status();
        let span = tracing::Span::current();
        span.record("http.status", status.as_u16());
        let headers = response.headers().clone();
        let charge = charge_of(&headers);
        if let Charge::Reported(micros) | Charge::Reserved(micros) = charge {
            span.record("treg.cost_micros", micros);
        }
        let call_id = header(&headers, "X-Treg-Call-Id").map(str::to_owned);
        let text = response.text().await.map_err(|error| TregError::Unavailable {
            sent: true,
            message: error.to_string(),
        })?;
        if !status.is_success() {
            let message = header(&headers, "X-Treg-Error")
                .map(str::to_owned)
                .unwrap_or_else(|| text.chars().take(ERROR_BODY_CHARS).collect());
            if status.is_server_error() {
                // An outage, not a refusal. A charge treg reported still
                // counts; otherwise the call may or may not have run.
                if charge == Charge::NotReported {
                    return Err(TregError::Unavailable { sent: true, message });
                }
            }
            return Err(TregError::Refused {
                status: status.as_u16(),
                message,
                charge,
            });
        }
        let body = if text.trim().is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_str(&text).map_err(|error| TregError::Decode(error.to_string()))?
        };
        Ok(TregAnswer {
            body,
            charge,
            call_id,
        })
    }
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

/// The call's charge from treg's headers. A replay reports the original
/// call's charge separately and nothing new; this reads the new charge.
fn charge_of(headers: &HeaderMap) -> Charge {
    let micros = header(headers, "X-Treg-Cost-Micro").and_then(|value| value.trim().parse::<u64>().ok());
    match (micros, header(headers, "X-Treg-Async").is_some()) {
        (Some(micros), true) => Charge::Reserved(micros),
        (Some(micros), false) => Charge::Reported(micros),
        (None, _) => Charge::NotReported,
    }
}

/// Micro-dollars as treg's dollar header value, e.g. 50000 as "0.05".
fn dollars(micros: u64) -> String {
    let whole = micros / 1_000_000;
    let fraction = micros % 1_000_000;
    if fraction == 0 {
        whole.to_string()
    } else {
        format!("{whole}.{}", format!("{fraction:06}").trim_end_matches('0'))
    }
}
