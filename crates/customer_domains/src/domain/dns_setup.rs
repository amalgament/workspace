//! Adding a connected hostname's own DNS records at the person's DNS
//! provider, through the app they connected, so a subdomain goes live
//! without anyone typing a record.
//!
//! Rules this file holds (owner decision, 2026-11-25):
//! - only the records the hostname still needs, exactly as [`DomainService`]
//!   answers them, are written, and only when the caller names those same
//!   records (they are what the person's approval card shows);
//! - a record goes only at the hostname itself (its CNAME) or at an
//!   underscore label directly under it (TXT proofs); never at the zone's
//!   apex, never at another name, never an MX;
//! - a name that already holds something else is left alone and reported:
//!   nothing is ever changed or deleted ([`ProviderRecords`] cannot);
//! - records are added one at a time; a call that fails part way is safe to
//!   repeat, since records already in place with the right value are kept.

#[cfg(test)]
mod test;

use std::collections::BTreeSet;

use entity_access::domain::models::{AdminTeamRole, EntityAccessReceipt};
use serde::Serialize;

use super::dns_hosts::{DnsHostView, DnsProvider};
use super::models::{DnsRecord, DnsRecordKind, DomainError, DomainView, Hostname};
use super::ports::{
    DomainService, ExistingRecord, ProviderRecords, ProviderRecordsError, UNKNOWN_RECORD_KIND,
};

/// What adding the records did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct RecordsAdded {
    /// The provider written to.
    pub provider: String,
    /// Records added now.
    pub added: Vec<DnsRecord>,
    /// Records that were already there with the right value.
    pub already_there: Vec<DnsRecord>,
    /// The hostname, checked again after writing.
    pub domain: DomainView,
}

/// Why no record was added. Each says plainly what to do next.
#[derive(Debug, thiserror::Error)]
pub enum DnsSetupError {
    /// A domain refusal (not connected, not an admin, not a hostname...).
    #[error(transparent)]
    Domain(#[from] DomainError),
    /// The hostname is already live: nothing to add.
    #[error("{0} is already live; no DNS record is needed")]
    AlreadyLive(String),
    /// The records asked for are not the ones the hostname needs now.
    #[error(
        "those are not the records {hostname} needs. It needs exactly: {}. Ask again with exactly these records",
        describe(.needed)
    )]
    NotTheNeededRecords {
        /// The hostname.
        hostname: String,
        /// What it needs.
        needed: Vec<DnsRecord>,
    },
    /// The hostname is a zone's apex (or its zone is unknown): its records
    /// are never touched.
    #[error(
        "{0} is the domain itself, not a subdomain. Only a subdomain (like tools.example.com) can be set up this way, so its main site and email records are never touched"
    )]
    ApexRefused(String),
    /// A record would go somewhere other than the hostname's own names.
    #[error("refused: {0}")]
    OutsideTheHostname(String),
    /// DNS did not say which zone holds the hostname.
    #[error(
        "couldn't tell where the DNS for {0} is managed. Give the person the records to add themselves"
    )]
    UnknownZone(String),
    /// The DNS host is one the workspace can't write to.
    #[error(
        "the DNS for {hostname} is managed at {host}, which the workspace can't add records at yet. Give the person these records to add there: {}",
        describe(.records)
    )]
    Unsupported {
        /// The hostname.
        hostname: String,
        /// The DNS host's name, or "an unrecognized DNS provider".
        host: String,
        /// The records to add by hand.
        records: Vec<DnsRecord>,
    },
    /// The provider is supported but not connected.
    #[error(
        "{} is not connected. Call StartConnection with app {} and purpose keep, give the person the link in one sentence (so the AI can add the subdomain record for them), and call AddDomainRecords again once they say it is connected",
        .0.name(),
        .0.app_slug()
    )]
    NotConnected(DnsProvider),
    /// Something already sits at a record's name.
    #[error(
        "{name} already has a {kinds} record at {provider}. Nothing was changed or deleted. Tell the person; they can remove it themselves at {provider} if it is not needed, then ask again"
    )]
    NameTaken {
        /// The provider.
        provider: String,
        /// The record's name.
        name: String,
        /// The kinds already there.
        kinds: String,
    },
    /// The connected account has no such zone.
    #[error(
        "the connected {provider} account has no {zone} zone. Check that the person connected the account that holds {zone}"
    )]
    NoZone {
        /// The provider.
        provider: String,
        /// The zone.
        zone: String,
    },
    /// The provider refused.
    #[error("{provider} refused to add the record: {reason}")]
    Refused {
        /// The provider.
        provider: String,
        /// Its words.
        reason: String,
    },
    /// Anything else.
    #[error("adding the DNS record failed: {0:?}")]
    Internal(rootcause::Report),
}

fn describe(records: &[DnsRecord]) -> String {
    records
        .iter()
        .map(|record| {
            let kind = match record.kind {
                DnsRecordKind::Cname => "CNAME",
                DnsRecordKind::Txt => "TXT",
            };
            format!("{kind} {} = {}", record.name, record.value)
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// A record in the form two records compare by.
fn key(record: &DnsRecord) -> (DnsRecordKind, String, String) {
    (
        record.kind,
        bare(&record.name),
        normalized_value(record.kind, &record.value),
    )
}

fn bare(name: &str) -> String {
    name.trim().trim_end_matches('.').to_ascii_lowercase()
}

fn normalized_value(kind: DnsRecordKind, value: &str) -> String {
    match kind {
        DnsRecordKind::Cname => bare(value),
        DnsRecordKind::Txt => value.trim().trim_matches('"').to_owned(),
    }
}

/// Whether `record` stays on the hostname's own names: its CNAME at the
/// hostname, a TXT at `_label.<hostname>`.
fn within_hostname(record: &DnsRecord, hostname: &Hostname) -> bool {
    let name = bare(&record.name);
    match record.kind {
        DnsRecordKind::Cname => name == hostname.as_str(),
        DnsRecordKind::Txt => name
            .strip_suffix(&format!(".{hostname}"))
            .is_some_and(|label| {
                label.starts_with('_')
                    && !label.contains('.')
                    && label.len() > 1
                    && label
                        .bytes()
                        .all(|byte| byte == b'_' || byte == b'-' || byte.is_ascii_alphanumeric())
            }),
    }
}

fn provider_error(provider: DnsProvider, zone: &str, error: ProviderRecordsError) -> DnsSetupError {
    match error {
        ProviderRecordsError::NotConnected => DnsSetupError::NotConnected(provider),
        ProviderRecordsError::NoZone(_) => DnsSetupError::NoZone {
            provider: provider.name().to_owned(),
            zone: zone.to_owned(),
        },
        ProviderRecordsError::Refused(reason) => DnsSetupError::Refused {
            provider: provider.name().to_owned(),
            reason,
        },
        ProviderRecordsError::Internal(report) => DnsSetupError::Internal(report),
    }
}

/// Whether `existing` is `record` with the right value.
fn same(existing: &ExistingRecord, record: &DnsRecord) -> bool {
    let kind = match record.kind {
        DnsRecordKind::Cname => "CNAME",
        DnsRecordKind::Txt => "TXT",
    };
    existing.kind.eq_ignore_ascii_case(kind)
        && normalized_value(record.kind, &existing.value)
            == normalized_value(record.kind, &record.value)
}

/// Add `asked`, the records a connected hostname still needs, at the
/// person's connected DNS provider. See the module rules.
#[tracing::instrument(name = "customer_domains.add_records", skip_all, fields(team_id = %receipt.entity().entity_id, records = asked.len()), err)]
pub async fn add_records<Service: DomainService, Records: ProviderRecords>(
    service: &Service,
    records: &Records,
    receipt: EntityAccessReceipt<AdminTeamRole>,
    hostname: &str,
    asked: &[DnsRecord],
) -> Result<RecordsAdded, DnsSetupError> {
    let person = receipt
        .acting_user_id()
        .ok_or(DomainError::Forbidden)?
        .as_ref()
        .to_owned();
    let host = Hostname::parse(hostname).ok_or(DomainError::Invalid)?;
    let view = service.status(receipt.clone(), host.as_str()).await?;
    if view.ready {
        return Err(DnsSetupError::AlreadyLive(host.to_string()));
    }
    let needed = view.records.clone();
    let wanted: BTreeSet<_> = needed.iter().map(key).collect();
    let named: BTreeSet<_> = asked.iter().map(key).collect();
    if wanted != named || asked.len() != named.len() {
        return Err(DnsSetupError::NotTheNeededRecords {
            hostname: host.to_string(),
            needed,
        });
    }
    if let Some(outside) = needed.iter().find(|record| !within_hostname(record, &host)) {
        return Err(DnsSetupError::OutsideTheHostname(format!(
            "{} is not one of {host}'s own names",
            outside.name
        )));
    }

    let dns: DnsHostView = service.dns_host(receipt.clone(), host.as_str()).await?;
    let Some(zone) = dns.zone.clone() else {
        return Err(DnsSetupError::UnknownZone(host.to_string()));
    };
    // The zone's apex holds the main site and email: never written.
    if zone == host.as_str() || !host.is_under(&zone) {
        return Err(DnsSetupError::ApexRefused(host.to_string()));
    }
    let Some(provider) = dns.provider.as_ref().map(|view| view.provider) else {
        return Err(DnsSetupError::Unsupported {
            hostname: host.to_string(),
            host: dns
                .host_name
                .clone()
                .unwrap_or_else(|| "a DNS provider we don't recognize".to_owned()),
            records: needed,
        });
    };
    let connected = records
        .connected(&person)
        .await
        .map_err(|error| provider_error(provider, &zone, error))?;
    if !connected.contains(&provider) {
        return Err(DnsSetupError::NotConnected(provider));
    }

    // Look at every name first, so a taken name stops before anything is
    // written.
    let mut to_add = Vec::new();
    let mut already_there = Vec::new();
    for record in &needed {
        let name = bare(&record.name);
        let existing = records
            .records_at(&person, provider, &zone, &name)
            .await
            .map_err(|error| provider_error(provider, &zone, error))?;
        if existing.iter().any(|found| same(found, record)) {
            already_there.push(record.clone());
            continue;
        }
        // A CNAME can't share its name with anything; a TXT can't share one
        // with a CNAME, nor with a record whose type the provider didn't say.
        let blocking: Vec<&ExistingRecord> = existing
            .iter()
            .filter(|found| {
                record.kind == DnsRecordKind::Cname
                    || found.kind.eq_ignore_ascii_case("CNAME")
                    || found.kind == UNKNOWN_RECORD_KIND
            })
            .collect();
        if !blocking.is_empty() {
            let kinds: BTreeSet<String> = blocking
                .iter()
                .map(|found| found.kind.to_ascii_uppercase())
                .collect();
            return Err(DnsSetupError::NameTaken {
                provider: provider.name().to_owned(),
                name,
                kinds: kinds.into_iter().collect::<Vec<_>>().join(" and "),
            });
        }
        to_add.push(DnsRecord {
            kind: record.kind,
            name,
            value: normalized_value(record.kind, &record.value),
        });
    }
    // One at a time, in order. A failure part way leaves the records added
    // so far in place: calling again finds them already there with the right
    // value (a present CNAME to us is not a taken name) and adds the rest.
    for record in &to_add {
        records
            .create(&person, provider, &zone, record)
            .await
            .map_err(|error| provider_error(provider, &zone, error))?;
    }
    let domain = service.status(receipt, host.as_str()).await?;
    Ok(RecordsAdded {
        provider: provider.name().to_owned(),
        added: to_add,
        already_there,
        domain,
    })
}
