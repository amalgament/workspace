//! The outside call over reqwest: https only, no redirects followed, no
//! proxy, a time limit, a response size cap, and a resolver that connects
//! only to public addresses, so a hostname pointed at a private or metadata
//! address is refused when the call connects.

#[cfg(test)]
mod test;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};

use crate::domain::hosts::is_public_address;
use crate::domain::models::FetchMethod;
use crate::domain::ports::{HttpTransport, OutboundRequest, OutboundResponse, TransportError};

/// The time limit of one call.
pub const TIMEOUT: Duration = Duration::from_secs(20);
/// The largest response read, in bytes.
pub const MAX_RESPONSE_BYTES: usize = 1024 * 1024;

/// The resolver refused every address of a name.
#[derive(Debug, thiserror::Error)]
#[error("the name resolves to no public address")]
struct NoPublicAddress;

/// Looks names up. Object-safe so tests can answer for a fake host.
pub trait Lookup: Send + Sync + 'static {
    /// The addresses of `host`.
    fn lookup(
        &self,
        host: String,
    ) -> std::pin::Pin<Box<dyn Future<Output = std::io::Result<Vec<SocketAddr>>> + Send>>;
}

/// The system resolver.
struct SystemLookup;

impl Lookup for SystemLookup {
    fn lookup(
        &self,
        host: String,
    ) -> std::pin::Pin<Box<dyn Future<Output = std::io::Result<Vec<SocketAddr>>> + Send>> {
        Box::pin(async move { Ok(tokio::net::lookup_host((host, 0)).await?.collect()) })
    }
}

/// A resolver that keeps only the addresses `allow` lets through.
struct GuardedResolver {
    lookup: Arc<dyn Lookup>,
    allow: fn(std::net::IpAddr) -> bool,
}

impl Resolve for GuardedResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let lookup = self.lookup.clone();
        let allow = self.allow;
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let addresses: Vec<SocketAddr> = lookup
                .lookup(host)
                .await?
                .into_iter()
                .filter(|address| allow(address.ip()))
                .collect();
            if addresses.is_empty() {
                return Err(Box::new(NoPublicAddress) as Box<dyn std::error::Error + Send + Sync>);
            }
            Ok(Box::new(addresses.into_iter()) as Addrs)
        })
    }
}

/// Why the transport could not be built.
#[derive(Debug, thiserror::Error)]
#[error("could not build the outside call client")]
pub struct TransportBuildError(#[source] reqwest::Error);

/// [`HttpTransport`] over one reqwest client.
pub struct ReqwestTransport {
    client: reqwest::Client,
    timeout: Duration,
    max_bytes: usize,
    plain_http: bool,
}

impl ReqwestTransport {
    /// The production transport: https only, public addresses only, 20 s,
    /// 1 MiB.
    pub fn new() -> Result<Self, TransportBuildError> {
        Self::build(
            Arc::new(SystemLookup),
            is_public_address,
            TIMEOUT,
            MAX_RESPONSE_BYTES,
            false,
        )
    }

    /// A transport against a local fake server: plain http, `lookup` for
    /// every name, `allow` deciding addresses. Tests only.
    #[cfg(test)]
    pub(crate) fn for_tests(
        lookup: Arc<dyn Lookup>,
        allow: fn(std::net::IpAddr) -> bool,
        timeout: Duration,
        max_bytes: usize,
    ) -> Result<Self, TransportBuildError> {
        Self::build(lookup, allow, timeout, max_bytes, true)
    }

    fn build(
        lookup: Arc<dyn Lookup>,
        allow: fn(std::net::IpAddr) -> bool,
        timeout: Duration,
        max_bytes: usize,
        plain_http: bool,
    ) -> Result<Self, TransportBuildError> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .https_only(!plain_http)
            .timeout(timeout)
            .connect_timeout(timeout.min(Duration::from_secs(10)))
            .dns_resolver(GuardedResolver { lookup, allow })
            .build()
            .map_err(TransportBuildError)?;
        Ok(Self {
            client,
            timeout,
            max_bytes,
            plain_http,
        })
    }
}

/// Whether the resolver refused the name somewhere in `error`'s causes.
fn refused_address(error: &reqwest::Error) -> bool {
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(cause) = source {
        if cause.is::<NoPublicAddress>() {
            return true;
        }
        source = cause.source();
    }
    false
}

fn send_error(error: &reqwest::Error) -> TransportError {
    if refused_address(error) {
        TransportError::AddressNotAllowed
    } else if error.is_timeout() {
        TransportError::Timeout
    } else {
        TransportError::Unreachable
    }
}

fn method(method: FetchMethod) -> reqwest::Method {
    match method {
        FetchMethod::Get => reqwest::Method::GET,
        FetchMethod::Head => reqwest::Method::HEAD,
        FetchMethod::Post => reqwest::Method::POST,
        FetchMethod::Put => reqwest::Method::PUT,
        FetchMethod::Patch => reqwest::Method::PATCH,
        FetchMethod::Delete => reqwest::Method::DELETE,
    }
}

impl HttpTransport for ReqwestTransport {
    async fn send(&self, request: OutboundRequest) -> Result<OutboundResponse, TransportError> {
        let mut url = request.url.clone();
        if self.plain_http && url.set_scheme("http").is_err() {
            return Err(TransportError::Unreachable);
        }
        let mut builder = self.client.request(method(request.method), url);
        for (name, value) in &request.headers {
            builder = builder.header(name.as_str(), value.as_str());
        }
        if let Some(form) = &request.form {
            builder = builder.form(form);
        }
        if let Some((content_type, body)) = &request.body {
            builder = builder
                .header(reqwest::header::CONTENT_TYPE, content_type.as_str())
                .body(body.clone());
        }
        let response = builder.send().await.map_err(|error| send_error(&error))?;
        let status = response.status().as_u16();
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        if response
            .content_length()
            .is_some_and(|length| length > self.max_bytes as u64)
        {
            return Err(TransportError::TooLarge(self.max_bytes));
        }
        let mut body = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|error| send_error(&error))?;
            if body.len() + chunk.len() > self.max_bytes {
                return Err(TransportError::TooLarge(self.max_bytes));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(OutboundResponse {
            status,
            content_type,
            body,
        })
    }

    fn max_response_bytes(&self) -> usize {
        self.max_bytes
    }

    fn timeout(&self) -> Duration {
        self.timeout
    }
}
