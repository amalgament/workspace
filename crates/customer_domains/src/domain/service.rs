//! The domain use cases: connect, check, make primary, remove, and the
//! background check that takes a hostname live once its DNS is ready.
//!
//! Rules this file holds:
//! - a hostname belongs to at most one business; an unproven claim lapses
//!   after [`PENDING_CLAIM_HOURS`];
//! - nothing is routed until Cloudflare serves the hostname with a
//!   certificate and our own challenge (when one is needed) is in DNS;
//! - a hostname that stops being proven stops being routed first;
//! - our own domains and platform names are never a business hostname.

#[cfg(test)]
mod test;

use chrono::{DateTime, Duration, Utc};
use entity_access::domain::models::{AdminTeamRole, EntityAccessReceipt};
use uuid::Uuid;

use super::dns_hosts::{DnsHostView, zone_candidates};
use super::models::{
    CHALLENGE_LABEL, Challenge, ChallengeHost, DnsRecord, DnsRecordKind, DomainError, DomainRecord,
    DomainState, DomainView, DomainsConfig, EdgeHostname, Hostname, MAX_DOMAINS_PER_TEAM,
    PENDING_CLAIM_HOURS, PLATFORM_SUFFIXES, RouteRecord, internal,
};
use super::ports::{Dns, DomainRepo, DomainService, Edge, TeamHosts};

/// Pending hostnames one background round checks.
const REFRESH_BATCH: i64 = 50;

/// [`DomainService`] over its ports.
pub struct Domains<Repo, Cloud, Lookup> {
    repo: Repo,
    edge: Cloud,
    dns: Lookup,
    config: DomainsConfig,
}

impl<Repo, Cloud, Lookup> Domains<Repo, Cloud, Lookup> {
    /// The service over these adapters.
    pub fn new(repo: Repo, edge: Cloud, dns: Lookup, config: DomainsConfig) -> Self {
        Self {
            repo,
            edge,
            dns,
            config,
        }
    }
}

/// The business and the person a team admin receipt names.
fn admin_parts(
    receipt: &EntityAccessReceipt<AdminTeamRole>,
) -> Result<(Uuid, String), DomainError> {
    let person = receipt
        .acting_user_id()
        .ok_or(DomainError::Forbidden)?
        .as_ref()
        .to_owned();
    let team = receipt
        .entity()
        .entity_id
        .parse::<Uuid>()
        .map_err(|_| DomainError::Forbidden)?;
    Ok((team, person))
}

fn parse(hostname: &str) -> Result<Hostname, DomainError> {
    Hostname::parse(hostname).ok_or(DomainError::Invalid)
}

fn report(error: rootcause::Report) -> DomainError {
    DomainError::Internal(error)
}

fn hostname_words(status: &str) -> String {
    match status {
        "pending" => "Waiting for the DNS record. Add it, give it a few minutes, and check again."
            .to_owned(),
        "active" | "active_redeploying" => "The hostname is verified.".to_owned(),
        "moved" => "The DNS record no longer points at us. Point it back, or remove the hostname."
            .to_owned(),
        "blocked" => "Cloudflare refused this hostname. It needs a person to look at it.".to_owned(),
        "deleted" => {
            "Cloudflare dropped this hostname because its DNS stopped pointing at us. Remove it and connect it again."
                .to_owned()
        }
        other => format!("Hostname status: {other}."),
    }
}

fn certificate_words(status: Option<&str>) -> String {
    match status {
        Some("initializing") => "The certificate request has started.".to_owned(),
        Some("pending_validation") => "The certificate is waiting for the DNS record.".to_owned(),
        Some("pending_issuance") => "The certificate is being issued.".to_owned(),
        Some("pending_deployment") => "The certificate is being put in place.".to_owned(),
        Some("active") => "The certificate is ready.".to_owned(),
        Some(other) => format!("Certificate status: {other}."),
        None => "The certificate has not started yet.".to_owned(),
    }
}

impl<Repo: DomainRepo, Cloud: Edge, Lookup: Dns> Domains<Repo, Cloud, Lookup> {
    fn enabled(&self) -> Result<(), DomainError> {
        if self.config.enabled {
            Ok(())
        } else {
            Err(DomainError::Disabled)
        }
    }

    fn refuse_ours(&self, hostname: &Hostname) -> Result<(), DomainError> {
        let ours = self
            .config
            .protected_suffixes
            .iter()
            .map(String::as_str)
            .chain(PLATFORM_SUFFIXES.iter().copied())
            .chain(std::iter::once(self.config.cname_target.as_str()));
        if ours.into_iter().any(|suffix| hostname.is_under(suffix)) {
            return Err(DomainError::NotAllowed);
        }
        Ok(())
    }

    fn route_for(&self, record: &DomainRecord) -> RouteRecord {
        let target = &self.config.route;
        RouteRecord {
            script: target.script.clone(),
            team: record.team_id.to_string(),
            project: target.project.clone(),
            env: target.env.clone(),
            deployment: target.deployment.clone(),
            allow: target.allow.clone(),
        }
    }

    /// The records still needed for a pending hostname.
    fn records(&self, record: &DomainRecord, edge: Option<&EdgeHostname>) -> Vec<DnsRecord> {
        let mut records = vec![DnsRecord {
            kind: DnsRecordKind::Cname,
            name: record.hostname.to_string(),
            value: self.config.cname_target.clone(),
        }];
        for (name, value) in edge.map(|edge| edge.ssl_txt.as_slice()).unwrap_or_default() {
            records.push(DnsRecord {
                kind: DnsRecordKind::Txt,
                name: name.clone(),
                value: value.clone(),
            });
        }
        if let Some(challenge) = &record.challenge {
            records.push(DnsRecord {
                kind: DnsRecordKind::Txt,
                name: challenge.name.clone(),
                value: challenge.value.clone(),
            });
        }
        records
    }

    async fn release(&self, record: &DomainRecord) -> Result<(), DomainError> {
        // Stop serving first, then let go of the name.
        self.edge
            .delete_route(&record.hostname)
            .await
            .map_err(report)?;
        if let Some(id) = &record.custom_hostname_id {
            self.edge.delete_hostname(id).await.map_err(report)?;
        }
        self.edge
            .unlist_challenge_host(&record.hostname)
            .await
            .map_err(report)?;
        self.repo.remove(&record.hostname).await.map_err(internal)
    }

    /// Check one hostname with Cloudflare and DNS, take it live or off the
    /// air as it now stands, and say where it is.
    async fn check(&self, mut record: DomainRecord) -> Result<DomainView, DomainError> {
        let edge = match &record.custom_hostname_id {
            Some(id) => self.edge.hostname(id).await.map_err(report)?,
            None => None,
        };
        let mut lines = Vec::new();
        let mut ready = false;
        match &edge {
            None => lines.push(
                "Cloudflare no longer has this hostname. Remove it and connect it again."
                    .to_owned(),
            ),
            Some(edge) => {
                lines.push(hostname_words(&edge.status));
                lines.push(certificate_words(edge.ssl_status.as_deref()));
                lines.extend(edge.errors.iter().map(|error| {
                    format!(
                        "Cloudflare says: {}",
                        error.chars().take(200).collect::<String>()
                    )
                }));
                let challenge_ok = match &record.challenge {
                    None => true,
                    Some(challenge) => {
                        let found = self
                            .dns
                            .txt(&challenge.name)
                            .await
                            .map_err(report)?
                            .iter()
                            .any(|value| value == &challenge.value);
                        if !found {
                            lines.push(format!(
                                "Still needed: TXT {} = {}",
                                challenge.name, challenge.value
                            ));
                        }
                        found
                    }
                };
                ready = edge.is_ready() && challenge_ok;
            }
        }
        if ready && record.state != DomainState::Active {
            // Visitors' challenge must render on the hostname before it serves.
            if self
                .edge
                .list_challenge_host(&record.hostname)
                .await
                .map_err(report)?
                == ChallengeHost::Full
            {
                ready = false;
                lines.push(
                    "This hostname is verified, but the visitor check has no room for more hostnames yet. Ask support."
                        .to_owned(),
                );
            } else {
                self.edge
                    .put_route(&record.hostname, &self.route_for(&record))
                    .await
                    .map_err(report)?;
                self.repo
                    .set_state(&record.hostname, DomainState::Active)
                    .await
                    .map_err(internal)?;
                record.state = DomainState::Active;
            }
        } else if !ready && record.state == DomainState::Active {
            // It was served and is no longer proven: stop serving first.
            self.edge
                .delete_route(&record.hostname)
                .await
                .map_err(report)?;
            self.repo
                .set_state(&record.hostname, DomainState::Pending)
                .await
                .map_err(internal)?;
            record.state = DomainState::Pending;
        }
        if ready {
            lines.push("Live: published apps are served on this hostname.".to_owned());
        }
        Ok(DomainView {
            hostname: record.hostname.to_string(),
            state: record.state,
            primary: record.primary,
            ready,
            records: if ready {
                Vec::new()
            } else {
                self.records(&record, edge.as_ref())
            },
            lines,
        })
    }

    /// A hostname as last stored, for when it can't be checked just now.
    fn stored_view(&self, record: &DomainRecord) -> DomainView {
        let ready = record.state == DomainState::Active;
        DomainView {
            hostname: record.hostname.to_string(),
            state: record.state,
            primary: record.primary,
            ready,
            records: if ready {
                Vec::new()
            } else {
                self.records(record, None)
            },
            lines: vec![
                "Couldn't check this hostname just now. Check it again in a minute.".to_owned(),
            ],
        }
    }

    async fn owned(&self, team: Uuid, hostname: &str) -> Result<DomainRecord, DomainError> {
        let hostname = parse(hostname)?;
        self.repo
            .get(&hostname)
            .await
            .map_err(internal)?
            // Another business's hostname looks the same as one not connected.
            .filter(|record| record.team_id == team)
            .ok_or(DomainError::NotConnected)
    }

    fn lapsed(record: &DomainRecord, now: DateTime<Utc>) -> bool {
        record.state == DomainState::Pending
            && now - record.added_at >= Duration::hours(PENDING_CLAIM_HOURS)
    }
}

impl<Repo: DomainRepo, Cloud: Edge, Lookup: Dns> DomainService for Domains<Repo, Cloud, Lookup> {
    async fn list(
        &self,
        receipt: EntityAccessReceipt<AdminTeamRole>,
    ) -> Result<Vec<DomainView>, DomainError> {
        let (team, _) = admin_parts(&receipt)?;
        let mut views = Vec::new();
        for record in self.repo.for_team(team).await.map_err(internal)? {
            // One hostname Cloudflare or DNS can't answer for right now
            // shows as stored, so the list still loads.
            let stored = record.clone();
            match self.check(record).await {
                Ok(view) => views.push(view),
                Err(error) => {
                    tracing::warn!(hostname = %stored.hostname, ?error, "couldn't check a hostname for the list");
                    views.push(self.stored_view(&stored));
                }
            }
        }
        Ok(views)
    }

    #[tracing::instrument(name = "customer_domains.connect", skip_all, fields(team_id = %receipt.entity().entity_id), err)]
    async fn connect(
        &self,
        receipt: EntityAccessReceipt<AdminTeamRole>,
        hostname: &str,
    ) -> Result<DomainView, DomainError> {
        self.enabled()?;
        let (team, person) = admin_parts(&receipt)?;
        let hostname = parse(hostname)?;
        self.refuse_ours(&hostname)?;
        let now = Utc::now();
        if let Some(held) = self.repo.get(&hostname).await.map_err(internal)? {
            if held.team_id == team {
                return self.check(held).await;
            }
            if !Self::lapsed(&held, now) {
                return Err(DomainError::Taken);
            }
            self.release(&held).await?;
        }
        let existing = self.repo.for_team(team).await.map_err(internal)?;
        if existing.len() >= MAX_DOMAINS_PER_TEAM {
            return Err(DomainError::TooMany);
        }
        // A name that already points at us validates at once at Cloudflare,
        // so the DNS record proves nothing: ask for our own TXT record too.
        let points_at_us = self
            .dns
            .cname_chain(&hostname)
            .await
            .map_err(report)?
            .iter()
            .filter_map(|name| Hostname::parse(name))
            .any(|name| name.is_under(&self.config.cname_target));
        let wanted = DomainRecord {
            hostname: hostname.clone(),
            team_id: team,
            state: DomainState::Pending,
            primary: !existing.iter().any(|record| record.primary),
            custom_hostname_id: None,
            challenge: points_at_us.then(|| Challenge {
                name: format!("{CHALLENGE_LABEL}.{hostname}"),
                value: Uuid::now_v7().simple().to_string(),
            }),
            added_at: now,
            added_by: person,
        };
        let mut record = self.repo.claim(&wanted).await.map_err(internal)?;
        if record.team_id != team {
            return Err(DomainError::Taken);
        }
        let edge = match self.edge.create_hostname(&hostname).await {
            Ok(edge) => edge,
            Err(error) => {
                self.repo.remove(&hostname).await.map_err(internal)?;
                return Err(DomainError::Internal(error));
            }
        };
        self.repo
            .set_custom_hostname_id(&hostname, &edge.id)
            .await
            .map_err(internal)?;
        record.custom_hostname_id = Some(edge.id);
        self.check(record).await
    }

    async fn status(
        &self,
        receipt: EntityAccessReceipt<AdminTeamRole>,
        hostname: &str,
    ) -> Result<DomainView, DomainError> {
        let (team, _) = admin_parts(&receipt)?;
        let record = self.owned(team, hostname).await?;
        self.check(record).await
    }

    async fn set_primary(
        &self,
        receipt: EntityAccessReceipt<AdminTeamRole>,
        hostname: &str,
    ) -> Result<DomainView, DomainError> {
        let (team, _) = admin_parts(&receipt)?;
        let record = self.owned(team, hostname).await?;
        if record.state != DomainState::Active {
            return Err(DomainError::NotReady);
        }
        self.repo
            .set_primary(team, &record.hostname)
            .await
            .map_err(internal)?;
        let record = DomainRecord {
            primary: true,
            ..record
        };
        self.check(record).await
    }

    #[tracing::instrument(name = "customer_domains.remove", skip_all, fields(team_id = %receipt.entity().entity_id), err)]
    async fn remove(
        &self,
        receipt: EntityAccessReceipt<AdminTeamRole>,
        hostname: &str,
    ) -> Result<(), DomainError> {
        let (team, _) = admin_parts(&receipt)?;
        let record = self.owned(team, hostname).await?;
        self.release(&record).await?;
        if record.primary {
            let mut rest = self.repo.for_team(team).await.map_err(internal)?;
            rest.sort_by_key(|other| other.state != DomainState::Active);
            if let Some(next) = rest.first() {
                self.repo
                    .set_primary(team, &next.hostname)
                    .await
                    .map_err(internal)?;
            }
        }
        Ok(())
    }

    #[tracing::instrument(name = "customer_domains.dns_host", skip_all, fields(team_id = %receipt.entity().entity_id), err)]
    async fn dns_host(
        &self,
        receipt: EntityAccessReceipt<AdminTeamRole>,
        hostname: &str,
    ) -> Result<DnsHostView, DomainError> {
        admin_parts(&receipt)?;
        let hostname = parse(hostname)?;
        self.refuse_ours(&hostname)?;
        // The nearest name with nameservers of its own is the zone.
        for candidate in zone_candidates(&hostname) {
            let nameservers = self.dns.nameservers(&candidate).await.map_err(report)?;
            if !nameservers.is_empty() {
                return Ok(DnsHostView::new(&hostname, Some(candidate), nameservers));
            }
        }
        Ok(DnsHostView::new(&hostname, None, Vec::new()))
    }

    #[tracing::instrument(name = "customer_domains.refresh_pending", skip_all, err)]
    async fn refresh_pending(&self) -> Result<usize, DomainError> {
        if !self.config.enabled {
            return Ok(0);
        }
        let mut live = 0;
        for record in self.repo.pending(REFRESH_BATCH).await.map_err(internal)? {
            match self.check(record).await {
                Ok(view) if view.ready => live += 1,
                Ok(_) => {}
                Err(error) => tracing::warn!(error = ?error, "pending hostname check failed"),
            }
        }
        Ok(live)
    }
}

/// The business's live primary hostname, or its oldest live one.
pub async fn primary_host_in<Repo: DomainRepo>(
    repo: &Repo,
    team_id: Uuid,
) -> Result<Option<Hostname>, DomainError> {
    let records = repo.for_team(team_id).await.map_err(internal)?;
    let live = |record: &&DomainRecord| record.state == DomainState::Active;
    Ok(records
        .iter()
        .filter(live)
        .find(|record| record.primary)
        .or_else(|| records.iter().find(live))
        .map(|record| record.hostname.clone()))
}

/// Whether `hostname` is a live hostname of the business.
pub async fn serves_in<Repo: DomainRepo>(
    repo: &Repo,
    team_id: Uuid,
    hostname: &Hostname,
) -> Result<bool, DomainError> {
    Ok(repo
        .get(hostname)
        .await
        .map_err(internal)?
        .is_some_and(|record| record.team_id == team_id && record.state == DomainState::Active))
}

/// [`TeamHosts`] read straight from storage: no Cloudflare, no receipt.
pub struct RepoTeamHosts<Repo>(pub std::sync::Arc<Repo>);

impl<Repo> Clone for RepoTeamHosts<Repo> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<Repo: DomainRepo> TeamHosts for RepoTeamHosts<Repo> {
    async fn primary_host(&self, team_id: Uuid) -> Result<Option<Hostname>, DomainError> {
        primary_host_in(self.0.as_ref(), team_id).await
    }

    async fn serves(&self, team_id: Uuid, hostname: &Hostname) -> Result<bool, DomainError> {
        serves_in(self.0.as_ref(), team_id, hostname).await
    }

    async fn team_of(&self, hostname: &Hostname) -> Result<Option<Uuid>, DomainError> {
        Ok(self
            .0
            .get(hostname)
            .await
            .map_err(internal)?
            .filter(|record| record.state == DomainState::Active)
            .map(|record| record.team_id))
    }
}
