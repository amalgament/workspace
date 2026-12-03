//! Public DNS answers over HTTPS (Cloudflare's resolver, JSON form).

#[cfg(test)]
mod test;

use std::time::Duration;

use serde::Deserialize;

use crate::domain::models::Hostname;
use crate::domain::ports::Dns;

/// The resolver.
pub const RESOLVER: &str = "https://cloudflare-dns.com/dns-query";
const TIMEOUT: Duration = Duration::from_secs(5);
/// DNS record type numbers.
const CNAME: u16 = 5;
const TXT: u16 = 16;
const NS: u16 = 2;
/// Most hops followed.
const MAX_HOPS: usize = 8;

/// A lookup that failed.
#[derive(Debug, thiserror::Error)]
#[error("dns lookup failed")]
pub struct DnsError(#[source] reqwest::Error);

/// The resolver answered with a failure (SERVFAIL, REFUSED...), which is not
/// the same as "no such records".
#[derive(Debug, thiserror::Error)]
#[error("dns lookup failed with response code {0}")]
pub struct DnsFailed(u16);

/// Response codes that are answers: NOERROR, and NXDOMAIN (the name does not
/// exist yet, as a new subdomain's often doesn't).
const ANSWERED: [u16; 2] = [0, 3];

/// [`Dns`] over DNS over HTTPS.
#[derive(Debug, Clone)]
pub struct DnsOverHttps {
    client: reqwest::Client,
    resolver: String,
}

#[derive(Deserialize)]
struct Answer {
    #[serde(rename = "Status")]
    status: u16,
    #[serde(rename = "Answer", default)]
    answer: Vec<Record>,
}

#[derive(Deserialize)]
struct Record {
    #[serde(rename = "type")]
    kind: u16,
    data: String,
}

impl DnsOverHttps {
    /// The adapter over `resolver` ([`RESOLVER`] outside tests).
    pub fn new(resolver: &str) -> Result<Self, DnsError> {
        Ok(Self {
            client: reqwest::Client::builder()
                .timeout(TIMEOUT)
                .build()
                .map_err(DnsError)?,
            resolver: resolver.to_owned(),
        })
    }

    async fn ask(&self, name: &str, kind: &str) -> Result<Vec<Record>, rootcause::Report> {
        let answer: Answer = self
            .client
            .get(&self.resolver)
            .query(&[("name", name), ("type", kind)])
            .header("accept", "application/dns-json")
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|error| rootcause::Report::new(DnsError(error)).into_dynamic())?
            .json()
            .await
            .map_err(|error| rootcause::Report::new(DnsError(error)).into_dynamic())?;
        if !ANSWERED.contains(&answer.status) {
            return Err(rootcause::Report::new(DnsFailed(answer.status)).into_dynamic());
        }
        Ok(answer.answer)
    }
}

fn bare(name: &str) -> String {
    name.trim_end_matches('.').to_lowercase()
}

impl Dns for DnsOverHttps {
    async fn cname_chain(&self, hostname: &Hostname) -> Result<Vec<String>, rootcause::Report> {
        let mut chain = Vec::new();
        let mut name = hostname.to_string();
        for _ in 0..MAX_HOPS {
            let Some(next) = self
                .ask(&name, "CNAME")
                .await?
                .into_iter()
                .find(|record| record.kind == CNAME)
                .map(|record| bare(&record.data))
            else {
                break;
            };
            if chain.contains(&next) {
                break;
            }
            chain.push(next.clone());
            name = next;
        }
        Ok(chain)
    }

    async fn txt(&self, name: &str) -> Result<Vec<String>, rootcause::Report> {
        Ok(self
            .ask(name, "TXT")
            .await?
            .into_iter()
            .filter(|record| record.kind == TXT)
            .map(|record| record.data.trim_matches('"').to_owned())
            .collect())
    }

    async fn nameservers(&self, name: &str) -> Result<Vec<String>, rootcause::Report> {
        // Only NS answers count: a name that is not a zone's apex answers
        // none (or a CNAME), and its zone's NS sit in the authority section,
        // which this reads past.
        Ok(self
            .ask(name, "NS")
            .await?
            .into_iter()
            .filter(|record| record.kind == NS)
            .map(|record| bare(&record.data))
            .collect())
    }
}
