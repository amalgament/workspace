//! Where a domain's DNS is managed, told from its nameservers, and which of
//! those DNS hosts the workspace can add a record at through a connected app.
//!
//! A DNS host the person can connect is a [`DnsProvider`]: its connected-app
//! slug (a Composio toolkit that connects with a pasted API token) and the
//! nameserver names it answers with. Every other well-known host is only
//! named, so the person hears where to add the record by hand. Checked
//! against Composio's toolkit catalog on 2026-11-25: Cloudflare
//! (`cloudflare_api_key`), Vercel, DigitalOcean and Linode have DNS record
//! tools and a one-field token sign-in; GoDaddy, Namecheap, Route 53,
//! Porkbun, Squarespace, IONOS, Hover and Wix have no DNS record tools there.

#[cfg(test)]
mod test;

use serde::Serialize;

use super::models::Hostname;

/// A DNS host the workspace adds records at through the person's own
/// connected app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum DnsProvider {
    /// Cloudflare DNS, with a scoped API token (toolkit `cloudflare_api_key`).
    Cloudflare,
    /// Vercel DNS, with a Vercel access token.
    Vercel,
    /// DigitalOcean DNS, with a personal access token.
    DigitalOcean,
    /// Linode (Akamai) DNS Manager, with a personal access token.
    Linode,
}

/// Every [`DnsProvider`], in the order the Domains page offers them.
pub const DNS_PROVIDERS: [DnsProvider; 4] = [
    DnsProvider::Cloudflare,
    DnsProvider::Vercel,
    DnsProvider::DigitalOcean,
    DnsProvider::Linode,
];

impl DnsProvider {
    /// The connected-app slug StartConnection and the connections list use.
    pub const fn app_slug(self) -> &'static str {
        match self {
            Self::Cloudflare => "cloudflare_api_key",
            Self::Vercel => "vercel",
            Self::DigitalOcean => "digital_ocean",
            Self::Linode => "linode",
        }
    }

    /// The name people know it by.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Cloudflare => "Cloudflare",
            Self::Vercel => "Vercel",
            Self::DigitalOcean => "DigitalOcean",
            Self::Linode => "Linode",
        }
    }

    /// The provider a connected-app slug names, if it is one.
    pub fn from_app_slug(slug: &str) -> Option<Self> {
        DNS_PROVIDERS
            .into_iter()
            .find(|provider| provider.app_slug().eq_ignore_ascii_case(slug.trim()))
    }

    /// The nameserver names this provider answers with.
    const fn nameservers(self) -> &'static [&'static str] {
        match self {
            Self::Cloudflare => &["ns.cloudflare.com"],
            Self::Vercel => &["vercel-dns.com"],
            Self::DigitalOcean => &["digitalocean.com"],
            Self::Linode => &["linode.com"],
        }
    }
}

/// A well-known DNS host the workspace cannot add records at: only its name,
/// so the person is told where to add the record themselves.
struct ManualHost {
    name: &'static str,
    /// Nameserver suffixes; one ending in `-` matches anywhere in the name
    /// (Route 53's `awsdns-NN`).
    nameservers: &'static [&'static str],
}

const MANUAL_HOSTS: &[ManualHost] = &[
    ManualHost {
        name: "GoDaddy",
        nameservers: &["domaincontrol.com"],
    },
    ManualHost {
        name: "Namecheap",
        nameservers: &["registrar-servers.com"],
    },
    ManualHost {
        name: "Amazon Route 53",
        nameservers: &["awsdns-"],
    },
    ManualHost {
        name: "Porkbun",
        nameservers: &["porkbun.com"],
    },
    ManualHost {
        name: "Squarespace",
        nameservers: &["googledomains.com", "squarespacedns.com"],
    },
    ManualHost {
        name: "IONOS",
        nameservers: &["ui-dns.com", "ui-dns.de", "ui-dns.org", "ui-dns.biz"],
    },
    ManualHost {
        name: "Hover",
        nameservers: &["hover.com"],
    },
    ManualHost {
        name: "Wix",
        nameservers: &["wixdns.net"],
    },
    ManualHost {
        name: "Hostinger",
        nameservers: &["dns-parking.com"],
    },
    ManualHost {
        name: "Network Solutions",
        nameservers: &["worldnic.com"],
    },
    ManualHost {
        name: "Bunny DNS",
        nameservers: &["bunny.net"],
    },
];

fn serves(nameserver: &str, suffix: &str) -> bool {
    let nameserver = nameserver.trim_end_matches('.').to_ascii_lowercase();
    if suffix.ends_with('-') {
        return nameserver.contains(suffix);
    }
    nameserver == suffix || nameserver.ends_with(&format!(".{suffix}"))
}

/// Who runs a domain's DNS, as told from its nameservers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DnsHostKind {
    /// A provider the workspace can add the record at once it is connected.
    Connectable(DnsProvider),
    /// A known host the person adds the record at themselves.
    Manual(&'static str),
    /// Nameservers we don't recognize.
    Unknown,
}

/// The host behind `nameservers`.
pub fn host_of(nameservers: &[String]) -> DnsHostKind {
    if let Some(provider) = DNS_PROVIDERS.into_iter().find(|provider| {
        nameservers.iter().any(|ns| {
            provider
                .nameservers()
                .iter()
                .any(|suffix| serves(ns, suffix))
        })
    }) {
        return DnsHostKind::Connectable(provider);
    }
    MANUAL_HOSTS
        .iter()
        .find(|host| {
            nameservers
                .iter()
                .any(|ns| host.nameservers.iter().any(|suffix| serves(ns, suffix)))
        })
        .map_or(DnsHostKind::Unknown, |host| DnsHostKind::Manual(host.name))
}

/// The names that could be the zone holding `hostname`, nearest first: the
/// hostname itself, then each parent down to two labels.
pub fn zone_candidates(hostname: &Hostname) -> Vec<String> {
    let labels: Vec<&str> = hostname.as_str().split('.').collect();
    (0..labels.len().saturating_sub(1))
        .map(|start| labels.get(start..).unwrap_or_default().join("."))
        .collect()
}

/// A provider as a client shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct DnsProviderView {
    /// Which provider.
    pub provider: DnsProvider,
    /// Its name.
    pub name: String,
    /// The connected-app slug to connect it with.
    pub app_slug: String,
}

impl From<DnsProvider> for DnsProviderView {
    fn from(provider: DnsProvider) -> Self {
        Self {
            provider,
            name: provider.name().to_owned(),
            app_slug: provider.app_slug().to_owned(),
        }
    }
}

/// Where a hostname's DNS is managed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct DnsHostView {
    /// The hostname asked about.
    pub hostname: String,
    /// The zone that holds it (e.g. example.com), when DNS answered.
    pub zone: Option<String>,
    /// The zone's nameservers.
    pub nameservers: Vec<String>,
    /// The DNS host's name, when we recognize it (GoDaddy, Cloudflare...).
    pub host_name: Option<String>,
    /// The provider the workspace can add the record at, when it can.
    pub provider: Option<DnsProviderView>,
    /// Every provider the workspace can connect for DNS.
    pub connectable: Vec<DnsProviderView>,
}

impl DnsHostView {
    /// The view for `hostname` in `zone` served by `nameservers`.
    pub fn new(hostname: &Hostname, zone: Option<String>, nameservers: Vec<String>) -> Self {
        let (host_name, provider) = match host_of(&nameservers) {
            DnsHostKind::Connectable(provider) => {
                (Some(provider.name().to_owned()), Some(provider.into()))
            }
            DnsHostKind::Manual(name) => (Some(name.to_owned()), None),
            DnsHostKind::Unknown => (None, None),
        };
        Self {
            hostname: hostname.to_string(),
            zone,
            nameservers,
            host_name,
            provider,
            connectable: DNS_PROVIDERS.into_iter().map(Into::into).collect(),
        }
    }
}
