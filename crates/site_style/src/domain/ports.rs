//! What reading a site needs: a public fetch.

use url::Url;

/// A fetched resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetched {
    /// Where it was read from, after redirects.
    pub url: Url,
    /// Its media type, lower case, without parameters.
    pub content_type: Option<String>,
    /// Its text, cut at the fetcher's size limit.
    pub body: String,
}

/// Why a fetch failed, in words safe to show.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct FetchError(pub String);

/// Fetches public web pages and stylesheets: only public internet
/// addresses, no cookies, no credentials.
pub trait PageFetcher: Send + Sync + 'static {
    /// GET `url`.
    fn fetch(&self, url: &Url) -> impl Future<Output = Result<Fetched, FetchError>> + Send;
}
