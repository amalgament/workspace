//! HTTP clients for URLs a person typed: only public internet addresses.
//!
//! A custom MCP server's URL, and every OAuth endpoint its metadata names,
//! comes from outside. Without a guard, `https://redis:6379`,
//! `https://169.254.169.254/` or a hostname that resolves to a private
//! address would turn the workspace into a probe of its own network. A
//! [`PublicHttp`] client refuses, on every request and every redirect hop:
//!
//! - a hostname whose DNS answer holds no public address (the resolver drops
//!   private, loopback, link-local, metadata and other special addresses and
//!   fails when nothing is left), checked at connect time, so a rebinding
//!   answer cannot slip between check and use;
//! - a URL whose host is a literal non-public IP address, which never reaches
//!   a resolver (refused through the client's proxy hook, which sees every
//!   request URL, redirects included);
//! - a redirect to such a URL, a redirect from https to http, and more than
//!   [`MAX_REDIRECTS`] hops.
//!
//! [`PublicHttp::for_environment`] allows local addresses only when
//! `ENVIRONMENT=local`, for a developer's own MCP server.
#![deny(missing_docs)]

#[cfg(test)]
mod test;

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;

use macro_env::Environment;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::{ClientBuilder, Proxy, redirect};
use url::{Host, Url};

/// Most redirect hops a public client follows.
pub const MAX_REDIRECTS: usize = 5;

/// Where a refused request is sent: a proxy whose host can never resolve
/// (`.invalid` is reserved, and the public-only resolver would refuse any
/// answer anyway), so the connection fails before any byte is written. Not
/// an address: 0.0.0.0 reaches the local host, where a plain-http request
/// would be handed over whole, credentials included.
const REFUSED_PROXY: &str = "http://refused.invalid:9";

/// Why a URL is refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PublicUrlError {
    /// The URL has no host.
    #[error("the URL has no host")]
    NoHost,
    /// The host is an address on a private, local or reserved network.
    #[error("the URL points at a private or reserved address")]
    NonPublicAddress,
    /// No public address answers for the host.
    #[error("the host does not resolve to a public address")]
    NoPublicAddress,
}

/// Whether `ip` is an ordinary public internet address.
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => is_public_v6(v6),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local() // 169.254/16, including cloud metadata
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        || a == 0 // "this network"
        || (a == 100 && (64..128).contains(&b)) // shared address space (CGNAT)
        || (a == 192 && b == 0 && c == 0) // IETF protocol assignments
        || (a == 198 && (18..20).contains(&b)) // benchmarking
        || (a == 192 && b == 88 && c == 99) // old 6to4 relay anycast
        || a >= 240) // reserved
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_v4(v4);
    }
    let s = ip.segments();
    // NAT64 (64:ff9b::/96) carries an IPv4 address in its last 32 bits.
    if s[0] == 0x64 && s[1] == 0xff9b && s[2..6] == [0, 0, 0, 0] {
        return is_public_v4(Ipv4Addr::new(
            (s[6] >> 8) as u8,
            s[6] as u8,
            (s[7] >> 8) as u8,
            s[7] as u8,
        ));
    }
    // 6to4 (2002::/16) carries an IPv4 address in bits 16-48.
    if s[0] == 0x2002 {
        return is_public_v4(Ipv4Addr::new(
            (s[1] >> 8) as u8,
            s[1] as u8,
            (s[2] >> 8) as u8,
            s[2] as u8,
        ));
    }
    !(ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || (s[0] & 0xfe00) == 0xfc00 // unique local
        || (s[0] & 0xffc0) == 0xfe80 // link local
        || (s[0] & 0xffc0) == 0xfec0 // site local (deprecated, still routed)
        || (s[0] == 0x0100 && s[1..4] == [0, 0, 0]) // discard 100::/64
        || (s[0] == 0x2001 && s[1] == 0x0002 && s[2] == 0) // benchmarking 2001:2::/48
        || (s[0] == 0x2001 && s[1] == 0x0db8) // documentation
        || (s[0] == 0x2001 && s[1] == 0) // Teredo
        || s[..6] == [0, 0, 0, 0, 0, 0]) // IPv4-compatible, deprecated
}

/// Whether `url`'s host is acceptable before any lookup: a hostname (checked
/// when it resolves), or a literal public address.
pub fn check_host(url: &Url) -> Result<(), PublicUrlError> {
    match url.host() {
        None => Err(PublicUrlError::NoHost),
        Some(Host::Domain(_)) => Ok(()),
        Some(Host::Ipv4(ip)) if is_public_v4(ip) => Ok(()),
        Some(Host::Ipv6(ip)) if is_public_v6(ip) => Ok(()),
        Some(_) => Err(PublicUrlError::NonPublicAddress),
    }
}

/// Resolve `url`'s host and refuse it unless it has a public address: for a
/// check when a person enters the URL, so they hear about it at once. Every
/// request a [`PublicHttp`] client sends checks again at connect time.
pub async fn check_url(url: &Url) -> Result<(), PublicUrlError> {
    check_host(url)?;
    let Some(Host::Domain(host)) = url.host() else {
        return Ok(());
    };
    let port = url.port_or_known_default().unwrap_or(443);
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|_| PublicUrlError::NoPublicAddress)?
        .collect();
    if addrs.is_empty() || addrs.iter().any(|addr| !is_public_ip(addr.ip())) {
        // Any non-public answer refuses: a name that mixes public and private
        // answers is a rebinding setup, not a server to trust.
        return Err(PublicUrlError::NoPublicAddress);
    }
    Ok(())
}

/// A DNS resolver that keeps only public answers and fails when none is left.
#[derive(Debug, Clone, Copy, Default)]
pub struct PublicOnlyResolver;

impl Resolve for PublicOnlyResolver {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let host = name.as_str().to_owned();
            let answers = tokio::net::lookup_host((host.as_str(), 0)).await?;
            let public: Vec<SocketAddr> = answers.filter(|addr| is_public_ip(addr.ip())).collect();
            if public.is_empty() {
                tracing::warn!(host = %host, "refused a host with no public address");
                return Err(Box::new(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("{host} does not resolve to a public address"),
                ))
                    as Box<dyn std::error::Error + Send + Sync>);
            }
            let addrs: Addrs = Box::new(public.into_iter());
            Ok(addrs)
        })
    }
}

/// Which addresses a client may reach.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublicHttp {
    /// Public internet addresses only.
    PublicOnly,
    /// Anything, for `ENVIRONMENT=local` and tests against local servers.
    AllowLocal,
}

impl PublicHttp {
    /// Public only, unless `ENVIRONMENT=local`.
    pub fn for_environment() -> Self {
        match Environment::new_or_prod() {
            Environment::Local => Self::AllowLocal,
            Environment::Production | Environment::Develop => Self::PublicOnly,
        }
    }

    /// Whether `url` may be requested at all: a public-only policy refuses a
    /// literal non-public address and anything but https.
    fn refuses(self, url: &Url) -> bool {
        self == Self::PublicOnly && (url.scheme() != "https" || check_host(url).is_err())
    }

    /// Whether to follow a redirect to `next` after `previous` hops: at most
    /// [`MAX_REDIRECTS`], never from https to http, never to a refused URL.
    fn follows(self, previous: &[Url], next: &Url) -> bool {
        let downgrade = previous
            .last()
            .is_some_and(|prev| prev.scheme() == "https" && next.scheme() != "https");
        previous.len() < MAX_REDIRECTS && !downgrade && !self.refuses(next)
    }

    /// `builder` with this policy applied: the public-only resolver, the
    /// literal-address refusal on every request, and the redirect rules.
    pub fn apply(self, builder: ClientBuilder) -> ClientBuilder {
        self.apply_refusing_to(builder, REFUSED_PROXY)
    }

    /// [`Self::apply`], sending refused requests to the proxy `refused`.
    fn apply_refusing_to(self, builder: ClientBuilder, refused: &'static str) -> ClientBuilder {
        let policy = Arc::new(self);
        let redirects = {
            let policy = Arc::clone(&policy);
            redirect::Policy::custom(move |attempt| {
                if policy.follows(attempt.previous(), attempt.url()) {
                    attempt.follow()
                } else {
                    attempt.error("redirect refused")
                }
            })
        };
        let builder = builder.redirect(redirects);
        match self {
            Self::AllowLocal => builder,
            Self::PublicOnly => {
                // The proxy hook sees every request URL, literal addresses
                // included, which a resolver never does. A refused one is
                // sent to a proxy nothing listens on, so it fails.
                let refuse = Proxy::custom(move |url| {
                    policy
                        .refuses(url)
                        .then(|| refused.parse::<Url>().ok())
                        .flatten()
                });
                // No proxy from the environment: every request goes direct
                // to the address the resolver allowed, or to the refusal.
                builder
                    .no_proxy()
                    .dns_resolver(Arc::new(PublicOnlyResolver))
                    .proxy(refuse)
            }
        }
    }

    /// A client with this policy and `builder`'s other settings.
    pub fn client(self, builder: ClientBuilder) -> reqwest::Result<reqwest::Client> {
        self.apply(builder).build()
    }
}
