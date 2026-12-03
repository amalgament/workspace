//! Whether the person controls a site, checked before anything is rendered.
//!
//! A site may be captured when one of these holds, in this order:
//!
//! 1. The business connected a live hostname (Domains) on the same domain:
//!    connecting `tools.example.com` proved control of `example.com`'s DNS,
//!    so `example.com` and every name under it count. A connected hostname on
//!    a shared host (`*.vercel.app`, `*.wixsite.com`...) or directly under a
//!    public suffix proves only itself.
//! 2. The DNS TXT record the business was asked to add is at
//!    `_amalgament-site.<domain>` with the value
//!    `amalgament-site=<token>`.
//! 3. The person says they own it, and it is on their own email's domain
//!    (never a free mail domain).
//!
//! Otherwise the capture is refused with the reason and the TXT record to
//! add. Every check, allowed or refused, is logged.

#[cfg(test)]
mod test;

use macro_user_id::user_id::MacroUserIdStr;
use uuid::Uuid;

use super::models::OwnershipProof;
use super::ports::{CaptureStore, OwnedHosts, OwnershipLog};

/// The label in front of the domain the TXT record goes at.
pub const TXT_LABEL: &str = "_amalgament-site";
/// What the TXT record's value starts with.
pub const TXT_PREFIX: &str = "amalgament-site=";

/// Providers that give many unrelated people names under one domain.
/// The Public Suffix List lists most of them as private suffixes; these are
/// held to exact-host proof whether it does or not.
const SHARED_PROVIDERS: &[&str] = &[
    "amplifyapp.com",
    "azurewebsites.net",
    "blogspot.com",
    "carrd.co",
    "cloudfront.net",
    "editorx.io",
    "firebaseapp.com",
    "fly.dev",
    "framer.app",
    "framer.website",
    "github.io",
    "gitlab.io",
    "godaddysites.com",
    "herokuapp.com",
    "myshopify.com",
    "netlify.app",
    "onrender.com",
    "pages.dev",
    "square.site",
    "squarespace.com",
    "vercel.app",
    "web.app",
    "webflow.io",
    "weebly.com",
    "wix.com",
    "wixsite.com",
    "wordpress.com",
    "workers.dev",
];

/// Names that never reach a public site: the machine itself, private
/// networks' own suffixes, and cloud metadata services.
const PRIVATE_SUFFIXES: &[&str] = &[
    "arpa",
    "corp",
    "home",
    "internal",
    "intranet",
    "invalid",
    "lan",
    "local",
    "localdomain",
    "localhost",
    "private",
    "test",
];

/// The DNS record a business adds to show it controls a site.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct TxtRecord {
    /// Always `TXT`.
    pub kind: &'static str,
    /// The full name it goes at.
    pub name: String,
    /// Its exact value.
    pub value: String,
}

/// Why a site may not be captured, with the record that would allow it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{reason}")]
pub struct NotOwned {
    /// In plain words.
    pub reason: String,
    /// The record that would prove control, when the business can add one.
    pub record: Option<TxtRecord>,
}

/// Why the check could not be finished.
#[derive(Debug, thiserror::Error)]
pub enum CheckError {
    /// It ran and the answer is no.
    #[error(transparent)]
    NotOwned(#[from] NotOwned),
    /// A lookup or the store failed.
    #[error("the site's ownership could not be checked")]
    Internal(rootcause::Report),
}

/// Why a host is not one a capture may visit.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0} is not a public website's name")]
pub struct NotPublic(pub String);

/// A host a capture may visit: a domain name (never an IP address) under a
/// public suffix the Public Suffix List knows, and never a local, private or
/// metadata name.
pub fn public_host(host: &str) -> Result<String, NotPublic> {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let refused = || NotPublic(host.clone());
    if host.is_empty()
        || !host.contains('.')
        || host.parse::<std::net::IpAddr>().is_ok()
        || host.starts_with('[')
        || host.chars().all(|c| c.is_ascii_digit() || c == '.')
        || !host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
    {
        return Err(refused());
    }
    let last = host.rsplit('.').next().unwrap_or_default();
    if PRIVATE_SUFFIXES.contains(&last) || host.starts_with("metadata.") {
        return Err(refused());
    }
    let known = psl::suffix(host.as_bytes()).is_some_and(|suffix| suffix.is_known());
    if !known || psl::domain(host.as_bytes()).is_none() {
        return Err(refused());
    }
    Ok(host)
}

/// The registrable domain of `host` (`www.example.co.uk` → `example.co.uk`,
/// `me.vercel.app` → `me.vercel.app`), from the Public Suffix List with its
/// private suffixes; the host itself when the list gives none.
pub fn registrable(host: &str) -> String {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    psl::domain_str(&host).map(str::to_owned).unwrap_or(host)
}

/// The site's domain: the registrable domain of its host.
pub fn site_of(host: &str) -> String {
    registrable(host)
}

/// Whether `host` is `domain` or a name under it.
pub fn within(host: &str, domain: &str) -> bool {
    host == domain
        || host
            .strip_suffix(domain)
            .is_some_and(|rest| rest.ends_with('.'))
}

/// Whether `host` is under a provider that shares one domain among
/// unrelated people.
fn on_shared_provider(host: &str) -> bool {
    SHARED_PROVIDERS
        .iter()
        .any(|provider| within(host, provider))
}

/// The domain a connected hostname proves control of: its registrable
/// domain, unless it sits on a shared provider, where it proves only itself.
pub fn proven_domain(connected: &str) -> String {
    let connected = connected.trim_end_matches('.').to_ascii_lowercase();
    if on_shared_provider(&connected) {
        return connected;
    }
    registrable(&connected)
}

/// The domain a proof covers for `host`: on a shared provider, only the
/// host itself; elsewhere its registrable domain.
pub fn covered_domain(host: &str) -> String {
    proven_domain(host)
}

/// The TXT record for `site` with `token`.
pub fn txt_record(site: &str, token: &str) -> TxtRecord {
    TxtRecord {
        kind: "TXT",
        name: format!("{TXT_LABEL}.{site}"),
        value: format!("{TXT_PREFIX}{token}"),
    }
}

/// The domain of the person's email, lower case.
fn email_domain(user: &MacroUserIdStr<'static>) -> Option<String> {
    user.email_str()
        .rsplit_once('@')
        .map(|(_, domain)| domain.to_ascii_lowercase())
}

/// What a passed check proves: how, and the domain it covers. Every page a
/// capture draws, after redirects, must be on that domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proven {
    /// How control was shown.
    pub proof: OwnershipProof,
    /// The domain the proof covers: `host` and every name under it.
    pub domain: String,
}

impl Proven {
    /// Whether `host` is on the proven domain.
    pub fn covers(&self, host: &str) -> bool {
        within(
            &host.trim_end_matches('.').to_ascii_lowercase(),
            &self.domain,
        )
    }
}

/// Check that the person's business controls `host`, and log the outcome.
/// `confirmed` is the person's own statement that they own the site.
#[tracing::instrument(name = "site_capture.ownership", skip_all, fields(team_id = %team), err)]
pub async fn check(
    hosts: &dyn OwnedHosts,
    store: &dyn CaptureStore,
    team: Uuid,
    user: &MacroUserIdStr<'static>,
    host: &str,
    confirmed: bool,
) -> Result<Proven, CheckError> {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let site = covered_domain(&host);
    let decided = decide(hosts, store, team, user, &host, &site, confirmed).await;
    let (outcome, detail) = match &decided {
        Ok(Proven {
            proof: OwnershipProof::ConnectedDomain { hostname },
            ..
        }) => ("connected_domain", hostname.clone()),
        Ok(Proven {
            proof: OwnershipProof::DnsRecord,
            ..
        }) => ("dns_record", String::new()),
        Ok(Proven {
            proof: OwnershipProof::EmailDomain,
            ..
        }) => ("email_domain", String::new()),
        Err(CheckError::NotOwned(refusal)) => ("refused", refusal.reason.clone()),
        Err(CheckError::Internal(_)) => return decided,
    };
    store
        .log_ownership(&OwnershipLog {
            team_id: team,
            user_id: user.as_ref().to_owned(),
            host,
            outcome,
            detail,
        })
        .await
        .map_err(|error| CheckError::Internal(rootcause::Report::new(error).into_dynamic()))?;
    decided
}

async fn decide(
    hosts: &dyn OwnedHosts,
    store: &dyn CaptureStore,
    team: Uuid,
    user: &MacroUserIdStr<'static>,
    host: &str,
    site: &str,
    confirmed: bool,
) -> Result<Proven, CheckError> {
    let internal = |error: rootcause::Report| CheckError::Internal(error);

    let connected = hosts
        .live_hostnames(team)
        .await
        .map_err(|error| internal(rootcause::Report::new(error).into_dynamic()))?;
    if let Some(hostname) = connected
        .iter()
        .find(|connected| within(host, &proven_domain(connected)))
    {
        return Ok(Proven {
            proof: OwnershipProof::ConnectedDomain {
                hostname: hostname.to_ascii_lowercase(),
            },
            domain: proven_domain(hostname),
        });
    }

    let token = store
        .ownership_token(team, site)
        .await
        .map_err(|error| internal(rootcause::Report::new(error).into_dynamic()))?;
    let record = txt_record(site, &token);
    let published = hosts
        .txt(&record.name)
        .await
        .map_err(|error| internal(rootcause::Report::new(error).into_dynamic()))?;
    if published
        .iter()
        .any(|value| value.trim().trim_matches('"') == record.value)
    {
        return Ok(Proven {
            proof: OwnershipProof::DnsRecord,
            domain: site.to_owned(),
        });
    }

    let mail = email_domain(user);
    // A mail domain counts only when it is a business's own: not free mail,
    // not a public suffix, not on a shared provider.
    let on_mail_domain = mail.as_deref().is_some_and(|domain| {
        !generic_email_domains::is_generic_email_domain(domain)
            && psl::suffix_str(domain) != Some(domain)
            && !on_shared_provider(domain)
            && within(host, domain)
    });
    if confirmed && on_mail_domain {
        return Ok(Proven {
            proof: OwnershipProof::EmailDomain,
            domain: site.to_owned(),
        });
    }

    let reason = if on_mail_domain {
        format!(
            "I can only copy a site your business controls. {site} is on your email's domain: \
             ask the person to confirm they own it (then call again with confirmOwner true), or \
             add the DNS record below."
        )
    } else {
        format!(
            "I can only copy a site your business controls, and {site} is not connected to it. \
             To show you control it, add this DNS record where {site}'s DNS is managed (it can \
             take a few minutes to appear), or connect a hostname on {site} in Domains, then ask \
             again."
        )
    };
    Err(CheckError::NotOwned(NotOwned {
        reason,
        record: Some(record),
    }))
}
