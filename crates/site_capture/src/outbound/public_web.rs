//! [`PublicWeb`] over a public-only HTTP client (`public_http`): https to
//! public internet addresses only, on every redirect hop; no cookies or
//! credentials; a size cap and a timeout. Used for robots.txt, stylesheets
//! and the assets a capture copies.

use std::time::Duration;

use url::Url;

use crate::domain::ports::{FetchError, Fetched, Hop, PublicWeb};

const TIMEOUT: Duration = Duration::from_secs(20);
/// What the crawler calls itself; `AmalgamentSiteCapture` is the product
/// token robots.txt rules name.
const USER_AGENT: &str = "Mozilla/5.0 (compatible; AmalgamentSiteCapture/1.0)";

/// Couldn't build the client.
#[derive(Debug, thiserror::Error)]
#[error("the site capture client could not be built")]
pub struct BuildError(#[source] reqwest::Error);

/// The public fetcher.
#[derive(Debug, Clone)]
pub struct PublicWebFetch {
    client: reqwest::Client,
    /// The same policy, but following no redirect, for checking each hop.
    single_hop: reqwest::Client,
}

impl PublicWebFetch {
    /// A fetcher with the environment's policy (local addresses only when
    /// `ENVIRONMENT=local`).
    pub fn new() -> Result<Self, BuildError> {
        let builder = || {
            reqwest::Client::builder()
                .timeout(TIMEOUT)
                .user_agent(USER_AGENT)
        };
        Ok(Self {
            client: public_http::PublicHttp::for_environment()
                .client(builder())
                .map_err(BuildError)?,
            single_hop: public_http::PublicHttp::for_environment()
                .apply(builder())
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(BuildError)?,
        })
    }
}

#[async_trait::async_trait]
impl PublicWeb for PublicWebFetch {
    #[tracing::instrument(name = "site_capture.fetch", skip_all, fields(host = url.host_str().unwrap_or_default(), status = tracing::field::Empty), err)]
    async fn get(&self, url: &Url, max_bytes: usize) -> Result<Fetched, FetchError> {
        read(&self.client, url, max_bytes).await
    }

    #[tracing::instrument(name = "site_capture.fetch_direct", skip_all, fields(host = url.host_str().unwrap_or_default(), status = tracing::field::Empty), err)]
    async fn get_direct(&self, url: &Url, max_bytes: usize) -> Result<Fetched, FetchError> {
        let fetched = read(&self.single_hop, url, max_bytes).await?;
        if (300..400).contains(&fetched.status) {
            return Ok(Fetched {
                bytes: Vec::new(),
                truncated: false,
                ..fetched
            });
        }
        Ok(fetched)
    }

    #[tracing::instrument(name = "site_capture.hop", skip_all, fields(host = url.host_str().unwrap_or_default(), status = tracing::field::Empty), err)]
    async fn hop(&self, url: &Url) -> Result<Hop, FetchError> {
        let response = self
            .single_hop
            .get(url.clone())
            .send()
            .await
            .map_err(|error| {
                tracing::debug!(timeout = error.is_timeout(), "redirect check failed");
                FetchError("it did not answer, or it is not a public address".to_owned())
            })?;
        let status = response.status().as_u16();
        tracing::Span::current().record("status", status);
        let location = response
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        Ok(Hop { status, location })
    }
}

/// GET `url` with `client`, reading at most `max_bytes`.
async fn read(
    client: &reqwest::Client,
    url: &Url,
    max_bytes: usize,
) -> Result<Fetched, FetchError> {
    let mut response = client.get(url.clone()).send().await.map_err(|error| {
        tracing::debug!(error = ?error, "public fetch failed");
        FetchError("it did not answer, or it is not a public address".to_owned())
    })?;
    let status = response.status().as_u16();
    tracing::Span::current().record("status", status);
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
    let mut truncated = false;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| FetchError("it stopped answering".to_owned()))?
    {
        let room = max_bytes.saturating_sub(bytes.len());
        if chunk.len() > room {
            bytes.extend_from_slice(chunk.get(..room).unwrap_or_default());
            truncated = true;
            break;
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(Fetched {
        url: final_url,
        status,
        content_type,
        bytes,
        truncated,
    })
}
