//! [`Browser`] over Cloudflare Browser Run's Quick Actions REST API
//! (`/snapshot`: the rendered document and a screenshot in one call, billed
//! by browser time only). Each render loads the page at the width's
//! viewport, waits for the network to settle, runs the capture script,
//! waits for its outline element, and takes a full-page PNG.
//!
//! Settings (both, or the browser is off): `BROWSER_RUN_API_TOKEN`, a token
//! scoped to Browser Rendering Edit on the account and nothing else, and
//! `BROWSER_RUN_ACCOUNT_ID`.

#[cfg(test)]
mod test;

use std::time::{Duration, Instant};

use base64::Engine;
use serde::Deserialize;
use serde_json::json;

use crate::domain::models::Width;
use crate::domain::outline;
use crate::domain::ports::{Browser, BrowserError, RenderKind, RenderTarget, Rendered};

/// Cloudflare's API base.
pub const CLOUDFLARE_API: &str = "https://api.cloudflare.com/client/v4";
/// The longest one page may take to load, in milliseconds (the service's
/// maximum is 60 s).
const PAGE_TIMEOUT_MS: u64 = 45_000;
/// The longest one call may take, page and capture script together.
const CALL_TIMEOUT: Duration = Duration::from_secs(120);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// The header that reports the browser time a call used.
const BROWSER_MS_HEADER: &str = "x-browser-ms-used";
/// What the phone width presents as, so sites that pick a layout by browser
/// name show their phone layout.
const PHONE_USER_AGENT: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) \
    AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1";

/// Why the adapter could not be built.
#[derive(Debug, thiserror::Error)]
#[error("the Browser Run client could not be built")]
pub struct BuildError(#[source] reqwest::Error);

/// Where and as whom the adapter calls.
#[derive(Clone)]
pub struct BrowserRunSettings {
    /// The API base, [`CLOUDFLARE_API`] outside tests.
    pub api: String,
    /// The account.
    pub account_id: String,
    /// The token.
    pub token: String,
}

impl std::fmt::Debug for BrowserRunSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserRunSettings")
            .field("api", &self.api)
            .field("account_id", &self.account_id)
            .field("token", &"[redacted]")
            .finish()
    }
}

fn setting(name: &'static str) -> Option<String> {
    macro_env_var::maybe_read_env(name)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

impl BrowserRunSettings {
    /// The settings from the process settings, or `None` when either is
    /// missing (capturing is then off).
    pub fn from_env() -> Option<Self> {
        Some(Self {
            api: CLOUDFLARE_API.to_owned(),
            account_id: setting("BROWSER_RUN_ACCOUNT_ID")?,
            token: setting("BROWSER_RUN_API_TOKEN")?,
        })
    }
}

/// The Browser Run adapter.
#[derive(Debug, Clone)]
pub struct BrowserRun {
    client: reqwest::Client,
    settings: BrowserRunSettings,
}

impl BrowserRun {
    /// An adapter over `settings`.
    pub fn new(settings: BrowserRunSettings) -> Result<Self, BuildError> {
        let client = reqwest::Client::builder()
            .timeout(CALL_TIMEOUT)
            .connect_timeout(CONNECT_TIMEOUT)
            .build()
            .map_err(BuildError)?;
        Ok(Self { client, settings })
    }

    fn endpoint(&self) -> String {
        format!(
            "{}/accounts/{}/browser-rendering/snapshot",
            self.settings.api.trim_end_matches('/'),
            self.settings.account_id
        )
    }
}

/// Request types a page of the person's site may not make: a document
/// request is a navigation or a frame, and the page was handed over as
/// content, so none is its own.
pub const PAGE_REFUSED_TYPES: &[&str] = &["document"];

/// Request types an app's document never makes: everything but images,
/// fonts and stylesheets, which its content policy bounds to its image
/// hosts.
pub const APP_REFUSED_TYPES: &[&str] = &[
    "document",
    "script",
    "xhr",
    "fetch",
    "websocket",
    "eventsource",
    "media",
    "manifest",
    "texttrack",
    "prefetch",
    "ping",
    "signedexchange",
    "other",
];

/// The request for one render, whose outline goes in the element `mark`.
/// The browser is always handed the document as content (`html`), never an
/// address, and refuses requests by type only.
pub fn request_body(target: &RenderTarget, width: Width, mark: &str) -> serde_json::Value {
    let refused = match target.kind {
        RenderKind::Page => PAGE_REFUSED_TYPES,
        RenderKind::App => APP_REFUSED_TYPES,
    };
    let mut body = json!({
        "html": target.document,
        "viewport": {
            "width": width.pixels(),
            "height": width.viewport_height(),
            "deviceScaleFactor": 1
        },
        "gotoOptions": { "waitUntil": "networkidle2", "timeout": PAGE_TIMEOUT_MS },
        "addScriptTag": [{ "content": outline::script(mark) }],
        "waitForSelector": { "selector": outline::mark_selector(mark), "timeout": PAGE_TIMEOUT_MS },
        "rejectResourceTypes": refused,
        "screenshotOptions": { "fullPage": true, "type": "png" },
        "formats": ["content", "screenshot"]
    });
    if width == Width::Phone
        && let Some(object) = body.as_object_mut()
    {
        object.insert("userAgent".to_owned(), json!(PHONE_USER_AGENT));
    }
    body
}

/// What kind of failure a call that got no answer was, for logs: never the
/// request's address, which names the account.
pub fn failure_kind(error: &reqwest::Error) -> &'static str {
    if error.is_timeout() {
        "timeout"
    } else if error.is_connect() {
        "connect"
    } else if error.is_body() || error.is_decode() {
        "body"
    } else {
        "request"
    }
}

#[derive(Deserialize)]
struct Envelope {
    #[serde(default)]
    success: bool,
    #[serde(default)]
    result: Option<Snapshot>,
    #[serde(default)]
    errors: Vec<ApiMessage>,
}

#[derive(Deserialize)]
struct Snapshot {
    #[serde(default)]
    screenshot: Option<String>,
    #[serde(default)]
    content: Option<String>,
}

#[derive(Deserialize)]
struct ApiMessage {
    #[serde(default)]
    message: String,
}

fn first_message(errors: &[ApiMessage]) -> String {
    errors
        .iter()
        .map(|error| error.message.trim())
        .find(|message| !message.is_empty())
        .map(|message| message.chars().take(200).collect())
        .unwrap_or_else(|| "the browser could not load the page".to_owned())
}

#[async_trait::async_trait]
impl Browser for BrowserRun {
    #[tracing::instrument(name = "site_capture.browser_run", skip_all, fields(width = ?width, browser_ms = tracing::field::Empty, wall_ms = tracing::field::Empty, status = tracing::field::Empty), err)]
    async fn render(
        &self,
        target: &RenderTarget,
        width: Width,
        mark: &str,
    ) -> Result<Rendered, BrowserError> {
        let started = Instant::now();
        let response = self
            .client
            .post(self.endpoint())
            .bearer_auth(&self.settings.token)
            .json(&request_body(target, width, mark))
            .send()
            .await
            .map_err(|error| {
                tracing::warn!(kind = failure_kind(&error), "browser run did not answer");
                BrowserError::Unanswered("the browser service did not answer; try again".to_owned())
            })?;
        let status = response.status();
        let reported = response
            .headers()
            .get(BROWSER_MS_HEADER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse::<u64>().ok());
        // A body cut off after the browser reported its time is charged that
        // time; only an answer with no reported time keeps its reservation.
        let body = response.bytes().await.map_err(|error| {
            tracing::warn!(kind = failure_kind(&error), "browser run body was cut off");
            let message = "the browser service stopped answering; try again".to_owned();
            match reported {
                Some(browser_ms) => BrowserError::Failed {
                    message,
                    browser_ms,
                },
                None => BrowserError::Unanswered(message),
            }
        })?;
        // The whole call, sending to the last byte read: the browser cannot
        // have run longer, so it is what a render that reports no time costs.
        let wall_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let span = tracing::Span::current();
        span.record("browser_ms", reported.unwrap_or_default());
        span.record("wall_ms", wall_ms);
        span.record("status", status.as_u16());
        let failed = |message: &str| BrowserError::Failed {
            message: message.to_owned(),
            browser_ms: reported.unwrap_or(wall_ms),
        };

        let envelope: Option<Envelope> = serde_json::from_slice(&body).ok();
        match status.as_u16() {
            401 | 403 => {
                return Err(BrowserError::Internal(
                    rootcause::report!("browser run refused the token ({status})").into_dynamic(),
                ));
            }
            429 => return Err(failed("the browser service is busy; try again in a minute")),
            500..=599 => return Err(failed("the browser service failed; try again")),
            _ => {}
        }
        let envelope = envelope.ok_or_else(|| {
            BrowserError::Internal(
                rootcause::report!("browser run answered {status} without JSON").into_dynamic(),
            )
        })?;
        let snapshot = match envelope.result {
            Some(snapshot) if envelope.success && status.is_success() => snapshot,
            _ => return Err(failed(&first_message(&envelope.errors))),
        };
        let png = snapshot
            .screenshot
            .as_deref()
            .and_then(|data| base64::engine::general_purpose::STANDARD.decode(data).ok())
            .ok_or_else(|| failed("the browser took no screenshot"))?;
        Ok(Rendered {
            png,
            html: snapshot.content.unwrap_or_default(),
            browser_ms: reported,
            wall_ms,
        })
    }
}
