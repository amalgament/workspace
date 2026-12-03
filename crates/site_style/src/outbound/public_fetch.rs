//! [`PageFetcher`] over a public-only HTTP client (`public_http`): https to
//! public internet addresses only, on every hop; no cookies or credentials;
//! a size cap and a timeout.

use std::time::Duration;

use url::Url;

use crate::domain::ports::{FetchError, Fetched, PageFetcher};

/// Most bytes read from one page or stylesheet.
pub const MAX_BYTES: usize = 2 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(10);
/// A browser-like name, so sites that refuse unknown clients still answer.
const USER_AGENT: &str = "Mozilla/5.0 (compatible; WorkspaceSiteStyle/1.0)";

/// Couldn't build the client.
#[derive(Debug, thiserror::Error)]
#[error("site style client could not be built")]
pub struct BuildError(#[source] reqwest::Error);

/// The public fetcher.
#[derive(Debug, Clone)]
pub struct PublicFetch {
    client: reqwest::Client,
}

impl PublicFetch {
    /// A fetcher with the environment's policy (local addresses only when
    /// `ENVIRONMENT=local`).
    pub fn new() -> Result<Self, BuildError> {
        let builder = reqwest::Client::builder()
            .timeout(TIMEOUT)
            .user_agent(USER_AGENT);
        Ok(Self {
            client: public_http::PublicHttp::for_environment()
                .client(builder)
                .map_err(BuildError)?,
        })
    }
}

impl PageFetcher for PublicFetch {
    #[tracing::instrument(name = "site_style.fetch", skip_all, fields(host = url.host_str().unwrap_or_default()), err)]
    async fn fetch(&self, url: &Url) -> Result<Fetched, FetchError> {
        let mut response = self
            .client
            .get(url.clone())
            .header("accept", "text/html,text/css;q=0.9,*/*;q=0.5")
            .send()
            .await
            .map_err(|error| {
                tracing::debug!(error = ?error, "site fetch failed");
                FetchError(
                    "it did not answer, or its address is not a public https site".to_owned(),
                )
            })?;
        let status = response.status();
        if !status.is_success() {
            return Err(FetchError(format!("it answered {}", status.as_u16())));
        }
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(|value| {
                value
                    .split(';')
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .to_ascii_lowercase()
            });
        let final_url = response.url().clone();
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| FetchError("it stopped answering".to_owned()))?
        {
            let room = MAX_BYTES.saturating_sub(bytes.len());
            bytes.extend_from_slice(chunk.get(..room.min(chunk.len())).unwrap_or_default());
            if bytes.len() >= MAX_BYTES {
                break;
            }
        }
        Ok(Fetched {
            url: final_url,
            content_type,
            body: String::from_utf8_lossy(&bytes).into_owned(),
        })
    }
}
