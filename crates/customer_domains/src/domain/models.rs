//! A connected hostname, the records that prove it, and what each use case
//! takes and answers.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Most hostnames one business may connect.
pub const MAX_DOMAINS_PER_TEAM: usize = 20;
/// Hours an unproven claim holds a hostname before another business may
/// take it.
pub const PENDING_CLAIM_HOURS: i64 = 72;
/// The label of our own TXT challenge, used when a hostname already points
/// at us and so proves nothing by itself.
pub const CHALLENGE_LABEL: &str = "_amalgament-challenge";
/// Names a business hostname can never be under: the platforms our own
/// infrastructure runs on.
pub const PLATFORM_SUFFIXES: &[&str] = &[
    "workers.dev",
    "pages.dev",
    "cloudflare.com",
    "cloudflare.net",
];

/// A public DNS hostname in lower case: no IP literal, single label,
/// wildcard, port or underscore.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Hostname(String);

impl Hostname {
    /// The hostname, or `None` when `input` is not one.
    pub fn parse(input: &str) -> Option<Self> {
        let host = input.trim().to_lowercase();
        let host = host.strip_suffix('.').unwrap_or(&host).to_owned();
        if host.len() < 4 || host.len() > 253 {
            return None;
        }
        let labels: Vec<&str> = host.split('.').collect();
        if labels.len() < 2 || !labels.iter().all(|label| is_label(label)) {
            return None;
        }
        // The last label is a name, never a number, so 10.0.0.1 is refused.
        let last = labels.last()?;
        if !last.starts_with(|c: char| c.is_ascii_lowercase()) {
            return None;
        }
        Some(Self(host))
    }

    /// The hostname as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether this is `suffix` or a name under it.
    pub fn is_under(&self, suffix: &str) -> bool {
        let suffix = suffix.trim().trim_start_matches('.').to_lowercase();
        !suffix.is_empty() && (self.0 == suffix || self.0.ends_with(&format!(".{suffix}")))
    }
}

fn is_label(label: &str) -> bool {
    let bytes = label.as_bytes();
    let edge = |b: &u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    !bytes.is_empty()
        && bytes.len() <= 63
        && bytes.first().is_some_and(edge)
        && bytes.last().is_some_and(edge)
        && bytes.iter().all(|b| edge(b) || *b == b'-')
}

impl TryFrom<String> for Hostname {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value).ok_or_else(|| format!("{value:?} is not a hostname"))
    }
}

impl From<Hostname> for String {
    fn from(host: Hostname) -> Self {
        host.0
    }
}

impl std::fmt::Display for Hostname {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Where a hostname stands with us.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum DomainState {
    /// Waiting for its DNS record and certificate.
    Pending,
    /// Proven, with a certificate: served.
    Active,
}

/// Our own TXT record, asked for when the hostname already points at us.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Challenge {
    /// The record's name.
    pub name: String,
    /// Its value.
    pub value: String,
}

/// A connected hostname as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainRecord {
    /// The hostname.
    pub hostname: Hostname,
    /// The business that connected it.
    pub team_id: Uuid,
    /// Where it stands.
    pub state: DomainState,
    /// Whether links use it.
    pub primary: bool,
    /// Cloudflare's id for it.
    pub custom_hostname_id: Option<String>,
    /// Our own TXT record, when one is needed.
    pub challenge: Option<Challenge>,
    /// When it was connected.
    pub added_at: DateTime<Utc>,
    /// Who connected it.
    pub added_by: String,
}

/// The kind of a DNS record to add.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "UPPERCASE")]
pub enum DnsRecordKind {
    /// Points the hostname at us.
    Cname,
    /// Proves control or validates the certificate.
    Txt,
}

/// One DNS record the business adds where its DNS is managed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct DnsRecord {
    /// CNAME or TXT.
    pub kind: DnsRecordKind,
    /// The record's name.
    pub name: String,
    /// Its value.
    pub value: String,
}

/// A hostname as the business sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct DomainView {
    /// The hostname.
    pub hostname: String,
    /// Where it stands.
    pub state: DomainState,
    /// Whether links use it.
    pub primary: bool,
    /// Whether it is served now.
    pub ready: bool,
    /// The records still to add, empty once it is ready.
    pub records: Vec<DnsRecord>,
    /// Plain sentences: what is still missing, or that it is live.
    pub lines: Vec<String>,
}

/// A hostname as Cloudflare for SaaS holds it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EdgeHostname {
    /// Cloudflare's id.
    pub id: String,
    /// The hostname's status, e.g. `pending` or `active`.
    pub status: String,
    /// The certificate's status, e.g. `pending_validation` or `active`.
    pub ssl_status: Option<String>,
    /// TXT records the certificate asks for, as (name, value).
    pub ssl_txt: Vec<(String, String)>,
    /// What Cloudflare says is wrong, if anything.
    pub errors: Vec<String>,
}

impl EdgeHostname {
    /// Whether Cloudflare serves it with a certificate.
    pub fn is_ready(&self) -> bool {
        matches!(self.status.as_str(), "active" | "active_redeploying")
            && self.ssl_status.as_deref() == Some("active")
    }
}

/// What a served hostname's route says: the one runtime script that serves
/// published apps on every business hostname.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteTarget {
    /// The script, e.g. `p-published-apps`.
    pub script: String,
    /// The script's project.
    pub project: String,
    /// The environment.
    pub env: String,
    /// The live deployment id.
    pub deployment: String,
    /// Hosts the script may call.
    pub allow: Vec<String>,
}

/// The route record written for one hostname.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RouteRecord {
    /// The script.
    pub script: String,
    /// The business, as the dispatcher's team tag.
    pub team: String,
    /// The project.
    pub project: String,
    /// The environment.
    pub env: String,
    /// The deployment.
    pub deployment: String,
    /// Hosts the script may call.
    pub allow: Vec<String>,
}

/// Whether a hostname fits the one Turnstile widget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChallengeHost {
    /// It is listed (now or already).
    Listed,
    /// The widget is full.
    Full,
}

/// How this server connects hostnames.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainsConfig {
    /// Whether connecting is on.
    pub enabled: bool,
    /// The name every business hostname points its CNAME at.
    pub cname_target: String,
    /// Our own domains: never a business hostname.
    pub protected_suffixes: Vec<String>,
    /// Where an active hostname's traffic goes.
    pub route: RouteTarget,
}

/// Why a domain request was refused or failed.
#[derive(Debug, thiserror::Error)]
pub enum DomainError {
    /// Connecting domains is off on this server.
    #[error("connecting domains isn't available yet")]
    Disabled,
    /// The caller is not an owner or admin of a business.
    #[error("only a business's owners and admins can manage its domains")]
    Forbidden,
    /// Not a hostname.
    #[error(
        "that is not a hostname. Use a name like tools.example.com, without https:// or a path"
    )]
    Invalid,
    /// One of our own names, or a platform's.
    #[error("that hostname can't be used. Use a hostname on your own domain")]
    NotAllowed,
    /// Another business holds it.
    #[error("this hostname is already connected to another business")]
    Taken,
    /// The business has as many hostnames as it may.
    #[error("a business can connect up to 20 hostnames")]
    TooMany,
    /// Not connected to this business.
    #[error("that hostname is not connected")]
    NotConnected,
    /// Only a live hostname can be the primary.
    #[error("only a live hostname can be the primary")]
    NotReady,
    /// Something else failed.
    #[error("domains failed: {0:?}")]
    Internal(rootcause::Report),
}

/// An internal failure from any error.
pub fn internal<E: std::error::Error + Send + Sync + 'static>(error: E) -> DomainError {
    DomainError::Internal(rootcause::Report::new(error).into_dynamic())
}
