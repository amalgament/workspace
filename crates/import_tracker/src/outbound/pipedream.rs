//! Shared pacing and retry transport for fixed provider reads.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use http::{HeaderMap, Method, StatusCode};
use macro_user_id::user_id::MacroUserIdStr;
use pipedream_mcp::domain::models::PipedreamConnection;
use pipedream_mcp::domain::ports::{ConnectedAppProxy, ConnectionStore, ProxyPurpose};
use provider_transport::TransportError;
use rootcause::compat::IntoRootcause;
use tokio::time::Instant;

use crate::domain::model::TrackerError;

/// One account's request budget, retained across clients and retry delays.
#[derive(Debug)]
pub struct RequestPacer {
    next: tokio::sync::Mutex<Instant>,
    interval: Duration,
}

impl RequestPacer {
    /// Space requests by `interval`.
    pub fn new(interval: Duration) -> Self {
        Self {
            next: tokio::sync::Mutex::new(Instant::now()),
            interval,
        }
    }

    /// Wait while holding the scheduling lock so a rate-limit hold affects
    /// requests already queued, too.
    pub async fn wait(&self) {
        let mut next = self.next.lock().await;
        tokio::time::sleep_until(*next).await;
        *next = Instant::now() + self.interval;
    }

    /// Delay every request on this account.
    pub async fn hold(&self, delay: Duration) {
        let mut next = self.next.lock().await;
        *next = (*next).max(Instant::now() + delay);
    }
}

/// Loads grants and shares rate budgets per connected account.
pub struct Connections<Store, Proxy> {
    store: Arc<Store>,
    proxy: Option<Arc<Proxy>>,
    pacers: Mutex<HashMap<String, Arc<RequestPacer>>>,
    app: &'static str,
    interval: Duration,
    headers: HeaderMap,
    rate_limit_stop: Option<u32>,
}

impl<Store: ConnectionStore, Proxy: ConnectedAppProxy> Connections<Store, Proxy> {
    /// Configure one provider's connection lookup and request budget.
    pub fn new(
        store: Arc<Store>,
        proxy: Option<Arc<Proxy>>,
        app: &'static str,
        interval: Duration,
    ) -> Self {
        Self {
            store,
            proxy,
            pacers: Mutex::new(HashMap::new()),
            app,
            interval,
            headers: HeaderMap::new(),
            rate_limit_stop: None,
        }
    }

    /// Stop a session's read with `TrackerError::Upstream` (status 429) once
    /// it has been rate limited `after` times, instead of holding and
    /// retrying. For providers whose rate budget is shared with production
    /// traffic, where waiting it out would still crowd the other callers.
    pub fn with_rate_limit_stop(mut self, after: u32) -> Self {
        self.rate_limit_stop = Some(after.max(1));
        self
    }

    /// Send `name: value` on every request, for providers that require a
    /// fixed header such as an API version.
    pub fn with_header(mut self, name: http::HeaderName, value: http::HeaderValue) -> Self {
        self.headers.insert(name, value);
        self
    }

    /// Open the enabled grant for this user.
    pub async fn open(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> Result<Session<Proxy>, TrackerError> {
        let proxy = self.proxy.clone().ok_or(TrackerError::NotConnected)?;
        let connection = self
            .store
            .load(user, self.app)
            .await
            .map_err(|error| {
                TrackerError::Transport(rootcause::report!("loading tracker connection: {error:?}"))
            })?
            .filter(|connection| connection.enabled)
            .ok_or(TrackerError::NotConnected)?;
        let pacer = self
            .pacers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(connection.account_id.clone())
            .or_insert_with(|| Arc::new(RequestPacer::new(self.interval)))
            .clone();
        Ok(Session {
            proxy,
            connection,
            pacer,
            headers: self.headers.clone(),
            rate_limit_stop: self.rate_limit_stop,
            rate_limits: AtomicU32::new(0),
        })
    }
}

/// A provider request through one grant. Provider clients keep this private and
/// expose only a closed enum of read requests.
pub struct Session<Proxy> {
    proxy: Arc<Proxy>,
    connection: PipedreamConnection,
    /// Shared account budget, including GraphQL complexity exhaustion.
    pub pacer: Arc<RequestPacer>,
    headers: HeaderMap,
    rate_limit_stop: Option<u32>,
    /// Rate-limit answers this session has had.
    rate_limits: AtomicU32,
}

impl<Proxy: ConnectedAppProxy> Session<Proxy> {
    /// Send a fixed provider read, retrying transient and rate-limit failures.
    #[tracing::instrument(skip_all, fields(attempts, status), err)]
    pub async fn read(
        &self,
        method: Method,
        url: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<serde_json::Value, TrackerError> {
        let mut headers = self.headers.clone();
        headers.insert(
            http::header::CONTENT_TYPE,
            http::HeaderValue::from_static("application/json"),
        );
        headers.insert(
            http::header::ACCEPT,
            http::HeaderValue::from_static("application/json"),
        );
        for attempt in 0..5_u32 {
            self.pacer.wait().await;
            let response = self
                .proxy
                .proxy(
                    &self.connection,
                    method.clone(),
                    url,
                    &headers,
                    body,
                    // Every read through this transport is an import's.
                    Some(ProxyPurpose::Import),
                )
                .await;
            tracing::Span::current().record("attempts", attempt + 1);
            let response = match response {
                Ok(response) => response,
                Err(error) if attempt == 4 || refused_for_good(&*error) => {
                    return Err(TrackerError::Transport(error.into_rootcause()));
                }
                Err(_) => {
                    self.pacer.hold(Duration::from_secs(1 << attempt)).await;
                    continue;
                }
            };
            tracing::Span::current().record("status", response.status.as_u16());
            let value: serde_json::Value = serde_json::from_str(&response.body).unwrap_or_default();
            let graphql_limited = value
                .get("errors")
                .and_then(serde_json::Value::as_array)
                .is_some_and(|errors| {
                    errors.iter().any(|error| {
                        error
                            .pointer("/extensions/code")
                            .and_then(serde_json::Value::as_str)
                            == Some("RATELIMITED")
                    })
                });
            let rate_limited = response.status == StatusCode::TOO_MANY_REQUESTS || graphql_limited;
            if rate_limited
                && let Some(stop) = self.rate_limit_stop
                && self.rate_limits.fetch_add(1, Ordering::Relaxed) + 1 >= stop
            {
                let wait = response
                    .retry_after()
                    .map(|wait| format!(" Retry-After {}s.", wait.as_secs()))
                    .unwrap_or_default();
                return Err(TrackerError::Upstream {
                    status: StatusCode::TOO_MANY_REQUESTS.as_u16(),
                    message: format!("rate limited; the read stopped instead of retrying.{wait}"),
                });
            }
            if rate_limited || response.status.is_server_error() {
                if attempt < 4 {
                    // Linear returns millisecond epoch resets for both request
                    // and complexity budgets; never immediately retry a 200 rate error.
                    let reset = ["x-ratelimit-requests-reset", "x-ratelimit-complexity-reset"]
                        .iter()
                        .filter_map(|header| {
                            response
                                .headers
                                .get(*header)?
                                .to_str()
                                .ok()?
                                .parse::<u64>()
                                .ok()
                        })
                        .filter_map(|millis| {
                            std::time::UNIX_EPOCH
                                .checked_add(Duration::from_millis(millis))?
                                .duration_since(std::time::SystemTime::now())
                                .ok()
                        })
                        .max();
                    self.pacer
                        .hold(
                            response
                                .retry_after()
                                .or(reset)
                                .unwrap_or(Duration::from_secs(1 << attempt)),
                        )
                        .await;
                    continue;
                }
            } else if response.status.is_success() {
                return serde_json::from_str(&response.body)
                    .map_err(|error| TrackerError::Decode(error.to_string()));
            }
            if matches!(
                response.status,
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
            ) {
                return Err(TrackerError::Forbidden(response.status.as_u16()));
            }
            return Err(TrackerError::Upstream {
                status: response.status.as_u16(),
                message: response.body.chars().take(500).collect(),
            });
        }
        Err(TrackerError::Decode(
            "request retry budget exhausted".into(),
        ))
    }

    /// Run one of the app's own tools (a fixed Composio tool slug with fixed
    /// arguments), paced like a read. A failed call to the provider is
    /// retried like a proxy failure; a tool whose error says it was rate
    /// limited is handled like a 429 (stopping the read when the transport
    /// stops on rate limits). Any other failed tool is an
    /// [`TrackerError::Upstream`] with status 502 and the tool's bounded
    /// message. A successful tool answers its `data` as Composio gave it.
    #[tracing::instrument(skip(self, arguments), fields(attempts), err)]
    pub async fn tool(
        &self,
        tool: &str,
        arguments: &serde_json::Value,
    ) -> Result<serde_json::Value, TrackerError> {
        for attempt in 0..5_u32 {
            self.pacer.wait().await;
            let answer = self
                .proxy
                .execute_tool(&self.connection, tool, arguments, ProxyPurpose::Import)
                .await;
            tracing::Span::current().record("attempts", attempt + 1);
            let answer = match answer {
                Ok(answer) => answer,
                Err(error) if attempt == 4 || refused_for_good(&*error) => {
                    return Err(TrackerError::Transport(error.into_rootcause()));
                }
                Err(_) => {
                    self.pacer.hold(Duration::from_secs(1 << attempt)).await;
                    continue;
                }
            };
            if answer.successful {
                return Ok(answer.data);
            }
            let message = answer.error.unwrap_or_default();
            if !says_rate_limited(&message) {
                return Err(TrackerError::Upstream {
                    status: StatusCode::BAD_GATEWAY.as_u16(),
                    message: format!(
                        "the tool {tool} failed: {}",
                        message
                            .chars()
                            .take(MAX_TOOL_ERROR_CHARS)
                            .collect::<String>()
                    ),
                });
            }
            if let Some(stop) = self.rate_limit_stop
                && self.rate_limits.fetch_add(1, Ordering::Relaxed) + 1 >= stop
            {
                return Err(TrackerError::Upstream {
                    status: StatusCode::TOO_MANY_REQUESTS.as_u16(),
                    message: "rate limited; the read stopped instead of retrying.".to_owned(),
                });
            }
            self.pacer.hold(Duration::from_secs(1 << attempt)).await;
        }
        Err(TrackerError::Decode(
            "request retry budget exhausted".into(),
        ))
    }
}

/// Whether a proxy or tool error is Composio refusing the call in a way
/// sending it again cannot change (an endpoint off the toolkit's domain, an
/// unusable account): it is returned at once, so it is neither retried nor
/// counted again against the import's limits.
fn refused_for_good(error: &(dyn std::error::Error + 'static)) -> bool {
    std::iter::successors(Some(error), |cause| cause.source()).any(|cause| {
        cause
            .downcast_ref::<TransportError>()
            .is_some_and(|transport| !transport.is_transient())
    })
}

/// The most of a failed tool's message kept in an error.
const MAX_TOOL_ERROR_CHARS: usize = 300;

/// Whether a failed tool's message says the app rate limited it: tools
/// report the app's 429 in their text, not as an HTTP status.
pub fn says_rate_limited(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    message.contains("429")
        || message.contains("rate limit")
        || message.contains("too many requests")
}

#[cfg(test)]
mod test;
