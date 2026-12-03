//! What the domain use cases need from storage, Cloudflare and DNS, and what
//! they offer.

use entity_access::domain::models::{AdminTeamRole, EntityAccessReceipt};
use uuid::Uuid;

use super::dns_hosts::{DnsHostView, DnsProvider};
use super::models::{
    ChallengeHost, DnsRecord, DomainError, DomainRecord, DomainState, DomainView, EdgeHostname,
    Hostname, RouteRecord,
};

/// Connected hostnames.
pub trait DomainRepo: Send + Sync + 'static {
    /// The adapter's error.
    type Err: std::error::Error + Send + Sync + 'static;

    /// Store the record unless the hostname is held; answers the holder.
    fn claim(
        &self,
        record: &DomainRecord,
    ) -> impl Future<Output = Result<DomainRecord, Self::Err>> + Send;

    /// The record for a hostname.
    fn get(
        &self,
        hostname: &Hostname,
    ) -> impl Future<Output = Result<Option<DomainRecord>, Self::Err>> + Send;

    /// A business's hostnames, oldest first.
    fn for_team(
        &self,
        team_id: Uuid,
    ) -> impl Future<Output = Result<Vec<DomainRecord>, Self::Err>> + Send;

    /// Hostnames still pending, oldest first, at most `limit`.
    fn pending(
        &self,
        limit: i64,
    ) -> impl Future<Output = Result<Vec<DomainRecord>, Self::Err>> + Send;

    /// Record Cloudflare's id for a hostname.
    fn set_custom_hostname_id(
        &self,
        hostname: &Hostname,
        id: &str,
    ) -> impl Future<Output = Result<(), Self::Err>> + Send;

    /// Change a hostname's state.
    fn set_state(
        &self,
        hostname: &Hostname,
        state: DomainState,
    ) -> impl Future<Output = Result<(), Self::Err>> + Send;

    /// Make `hostname` the business's one primary.
    fn set_primary(
        &self,
        team_id: Uuid,
        hostname: &Hostname,
    ) -> impl Future<Output = Result<(), Self::Err>> + Send;

    /// Forget a hostname.
    fn remove(&self, hostname: &Hostname) -> impl Future<Output = Result<(), Self::Err>> + Send;
}

/// Cloudflare: custom hostnames on our SaaS zone, the dispatcher's routing
/// table, and the Turnstile widget's hostname list.
pub trait Edge: Send + Sync + 'static {
    /// Ask Cloudflare to serve a hostname.
    fn create_hostname(
        &self,
        hostname: &Hostname,
    ) -> impl Future<Output = Result<EdgeHostname, rootcause::Report>> + Send;

    /// Where Cloudflare's hostname stands, or `None` when it is gone.
    fn hostname(
        &self,
        id: &str,
    ) -> impl Future<Output = Result<Option<EdgeHostname>, rootcause::Report>> + Send;

    /// Stop Cloudflare serving a hostname.
    fn delete_hostname(
        &self,
        id: &str,
    ) -> impl Future<Output = Result<(), rootcause::Report>> + Send;

    /// Route a hostname's traffic.
    fn put_route(
        &self,
        hostname: &Hostname,
        route: &RouteRecord,
    ) -> impl Future<Output = Result<(), rootcause::Report>> + Send;

    /// Stop routing a hostname's traffic.
    fn delete_route(
        &self,
        hostname: &Hostname,
    ) -> impl Future<Output = Result<(), rootcause::Report>> + Send;

    /// List a hostname on the Turnstile widget.
    fn list_challenge_host(
        &self,
        hostname: &Hostname,
    ) -> impl Future<Output = Result<ChallengeHost, rootcause::Report>> + Send;

    /// Take a hostname off the Turnstile widget.
    fn unlist_challenge_host(
        &self,
        hostname: &Hostname,
    ) -> impl Future<Output = Result<(), rootcause::Report>> + Send;
}

/// Public DNS answers.
pub trait Dns: Send + Sync + 'static {
    /// The CNAME chain from a name, nearest first; empty when there is none.
    fn cname_chain(
        &self,
        hostname: &Hostname,
    ) -> impl Future<Output = Result<Vec<String>, rootcause::Report>> + Send;

    /// The TXT values at a name.
    fn txt(
        &self,
        name: &str,
    ) -> impl Future<Output = Result<Vec<String>, rootcause::Report>> + Send;

    /// The nameservers of `name` when it is a zone's apex; empty otherwise.
    fn nameservers(
        &self,
        name: &str,
    ) -> impl Future<Output = Result<Vec<String>, rootcause::Report>> + Send;
}

/// The kind of a listed record whose type the provider did not give as text:
/// treated as blocking any record at its name.
pub const UNKNOWN_RECORD_KIND: &str = "UNKNOWN";

/// A record already at a name at the person's DNS provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingRecord {
    /// Its type in upper case (`CNAME`, `TXT`, `A`, `MX`...).
    pub kind: String,
    /// Its value as the provider gives it.
    pub value: String,
}

/// Why a provider would not list or add a record.
#[derive(Debug, thiserror::Error)]
pub enum ProviderRecordsError {
    /// The person has no connection to that provider.
    #[error("the DNS provider is not connected")]
    NotConnected,
    /// The connected account has no zone by that name.
    #[error("the DNS provider has no zone {0}")]
    NoZone(String),
    /// The provider refused, in its own words (trimmed).
    #[error("the DNS provider refused: {0}")]
    Refused(String),
    /// Anything else.
    #[error("the DNS provider could not be reached: {0:?}")]
    Internal(rootcause::Report),
}

/// DNS records at the person's own provider, through the app they connected.
/// Lists and adds only: there is no way to change or delete a record here,
/// so nothing built on it can.
pub trait ProviderRecords: Send + Sync + 'static {
    /// The DNS providers `user` has connected.
    fn connected(
        &self,
        user: &str,
    ) -> impl Future<Output = Result<Vec<DnsProvider>, ProviderRecordsError>> + Send;

    /// The records at exactly `name` in `zone`.
    fn records_at(
        &self,
        user: &str,
        provider: DnsProvider,
        zone: &str,
        name: &str,
    ) -> impl Future<Output = Result<Vec<ExistingRecord>, ProviderRecordsError>> + Send;

    /// Add one record in `zone`.
    fn create(
        &self,
        user: &str,
        provider: DnsProvider,
        zone: &str,
        record: &DnsRecord,
    ) -> impl Future<Output = Result<(), ProviderRecordsError>> + Send;
}

/// Which hostnames a business serves on, for publishing: no receipt, only
/// facts about a team another use case already authorized.
pub trait TeamHosts: Send + Sync + 'static {
    /// The business's live primary hostname, if it has one.
    fn primary_host(
        &self,
        team_id: Uuid,
    ) -> impl Future<Output = Result<Option<Hostname>, DomainError>> + Send;

    /// Whether `hostname` is a live hostname of the business.
    fn serves(
        &self,
        team_id: Uuid,
        hostname: &Hostname,
    ) -> impl Future<Output = Result<bool, DomainError>> + Send;

    /// The business whose live hostname `hostname` is, if any.
    fn team_of(
        &self,
        hostname: &Hostname,
    ) -> impl Future<Output = Result<Option<Uuid>, DomainError>> + Send;
}

/// The domain use cases. Each takes the team admin receipt its access check
/// minted.
pub trait DomainService: Send + Sync + 'static {
    /// The business's hostnames, each checked with Cloudflare.
    fn list(
        &self,
        receipt: EntityAccessReceipt<AdminTeamRole>,
    ) -> impl Future<Output = Result<Vec<DomainView>, DomainError>> + Send;

    /// Connect a hostname; answers the DNS records to add.
    fn connect(
        &self,
        receipt: EntityAccessReceipt<AdminTeamRole>,
        hostname: &str,
    ) -> impl Future<Output = Result<DomainView, DomainError>> + Send;

    /// Check a hostname now; it goes live as soon as it is proven.
    fn status(
        &self,
        receipt: EntityAccessReceipt<AdminTeamRole>,
        hostname: &str,
    ) -> impl Future<Output = Result<DomainView, DomainError>> + Send;

    /// Make a live hostname the one links use.
    fn set_primary(
        &self,
        receipt: EntityAccessReceipt<AdminTeamRole>,
        hostname: &str,
    ) -> impl Future<Output = Result<DomainView, DomainError>> + Send;

    /// Disconnect a hostname: it stops being served at once.
    fn remove(
        &self,
        receipt: EntityAccessReceipt<AdminTeamRole>,
        hostname: &str,
    ) -> impl Future<Output = Result<(), DomainError>> + Send;

    /// Where a hostname's DNS is managed, from its zone's nameservers, and
    /// whether the workspace can add its record there.
    fn dns_host(
        &self,
        receipt: EntityAccessReceipt<AdminTeamRole>,
        hostname: &str,
    ) -> impl Future<Output = Result<DnsHostView, DomainError>> + Send;

    /// Check pending hostnames in the background, so one goes live on its
    /// own once its DNS is ready. Answers how many went live.
    fn refresh_pending(&self) -> impl Future<Output = Result<usize, DomainError>> + Send;
}
