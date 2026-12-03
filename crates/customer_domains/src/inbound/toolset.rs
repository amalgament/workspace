//! AI tools over the same [`DomainService`] port and team admin receipts as
//! the HTTP routes, so chat, the coder and MCP can connect and manage a
//! business's hostnames. `FindDnsProvider` says where a hostname's DNS is
//! managed; `AddDomainRecords` adds the hostname's own records at the
//! person's connected DNS provider (it changes their live domain, so the
//! person approves the exact records on its card first).

use std::sync::Arc;

use ai_toolset::{
    AsyncTool, AsyncToolCollection, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations,
    ToolCallError, ToolResult,
};
use async_trait::async_trait;
use entity_access::domain::models::{
    AdminTeamRole, Entity, EntityAccessReceipt, EntityPermission, EntityType,
};
use entity_access::domain::ports::EntityAccessService;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::domain::dns_hosts::DnsHostView;
use crate::domain::dns_setup::{DnsSetupError, RecordsAdded, add_records};
use crate::domain::models::{DnsRecord, DnsRecordKind, DomainError, DomainView};
use crate::domain::ports::{DomainService, ProviderRecords};

/// How a page goes live on the business's own subdomain, end to end; the
/// in-app prompts and the MCP server instructions carry it.
pub const DOMAINS_NOTE: &str = include_str!("domains_guide.md");

/// Service context for the domain tools.
pub struct DomainsToolContext<Service, EntityAccess, Records> {
    /// The domains service.
    pub service: Arc<Service>,
    /// Finds the caller's team and role.
    pub entity_access_service: Arc<EntityAccess>,
    /// Records at the person's own connected DNS provider.
    pub records: Arc<Records>,
}

impl<Service, EntityAccess, Records> Clone for DomainsToolContext<Service, EntityAccess, Records> {
    fn clone(&self) -> Self {
        Self {
            service: self.service.clone(),
            entity_access_service: self.entity_access_service.clone(),
            records: self.records.clone(),
        }
    }
}

impl<Service: DomainService, EntityAccess: EntityAccessService, Records: ProviderRecords>
    DomainsToolContext<Service, EntityAccess, Records>
{
    /// A context over the domains service, entity access and the person's
    /// DNS provider records.
    pub fn new(
        service: Arc<Service>,
        entity_access_service: Arc<EntityAccess>,
        records: Arc<Records>,
    ) -> Self {
        Self {
            service,
            entity_access_service,
            records,
        }
    }

    async fn admin(
        &self,
        request: &RequestContext,
    ) -> Result<EntityAccessReceipt<AdminTeamRole>, ToolCallError> {
        let team = self
            .entity_access_service
            .get_user_team(&request.user_id)
            .await
            .map_err(|error| ToolCallError {
                description: "The user's business could not be checked. Retry the call.".to_owned(),
                internal_error: error.into(),
            })?
            .ok_or_else(|| ToolCallError {
                description: "The user is not on a business, so it has no domains.".to_owned(),
                internal_error: anyhow::anyhow!("user is not on a team"),
            })?;
        EntityAccessReceipt::try_new_authenticated_user(
            request.user_id.clone(),
            Entity {
                entity_id: team.team_id.to_string(),
                entity_type: EntityType::Team,
            },
            EntityPermission::TeamRole { role: team.role },
        )
        .map_err(|error| ToolCallError {
            description: "Only the business's owners and admins can manage its domains.".to_owned(),
            internal_error: error.into(),
        })
    }
}

fn tool_error(error: DomainError) -> ToolCallError {
    ToolCallError {
        description: error.to_string(),
        internal_error: anyhow::Error::new(error),
    }
}

/// The business's hostnames.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolDomains {
    /// Each hostname, checked now.
    pub domains: Vec<DomainView>,
}

/// List the business's hostnames.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "ListDomains",
    description = "List the hostnames the user's business has connected, each checked now: \
        whether it is live, which is primary, and any DNS records still to add."
)]
pub struct ListDomains {}

impl ToolAnnotated for ListDomains {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::read_only("List domains");
}

#[async_trait]
impl<Service: DomainService, EntityAccess: EntityAccessService, Records: ProviderRecords>
    AsyncTool<DomainsToolContext<Service, EntityAccess, Records>> for ListDomains
{
    type Output = ToolDomains;

    #[tracing::instrument(skip_all, err)]
    async fn call(
        &self,
        context: ServiceContext<DomainsToolContext<Service, EntityAccess, Records>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let receipt = context.admin(&request).await?;
        context
            .service
            .list(receipt)
            .await
            .map(|domains| ToolDomains { domains })
            .map_err(tool_error)
    }
}

/// Connect a hostname.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "ConnectDomain",
    description = "Connect a hostname on the business's own domain (e.g. tools.example.com) so its \
        published apps can be served there. Answers the DNS records to add: add them with \
        AddDomainRecords when FindDnsProvider says the DNS provider is connected, otherwise give \
        them to the person. Connecting the same hostname again only checks it. A hostname of another business, or one of Amalgament's, is refused."
)]
pub struct ConnectDomain {
    /// The hostname, without https:// or a path.
    pub hostname: String,
}

impl ToolAnnotated for ConnectDomain {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::additive("Connect domain").with_idempotent();
}

#[async_trait]
impl<Service: DomainService, EntityAccess: EntityAccessService, Records: ProviderRecords>
    AsyncTool<DomainsToolContext<Service, EntityAccess, Records>> for ConnectDomain
{
    type Output = DomainView;

    #[tracing::instrument(skip_all, err)]
    async fn call(
        &self,
        context: ServiceContext<DomainsToolContext<Service, EntityAccess, Records>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let receipt = context.admin(&request).await?;
        context
            .service
            .connect(receipt, &self.hostname)
            .await
            .map_err(tool_error)
    }
}

/// Check one hostname now.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "DomainStatus",
    description = "Check one connected hostname now: whether it is live, and if not, the DNS \
        records still missing and what Cloudflare says."
)]
pub struct DomainStatus {
    /// The hostname.
    pub hostname: String,
}

impl ToolAnnotated for DomainStatus {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::read_only("Check domain");
}

#[async_trait]
impl<Service: DomainService, EntityAccess: EntityAccessService, Records: ProviderRecords>
    AsyncTool<DomainsToolContext<Service, EntityAccess, Records>> for DomainStatus
{
    type Output = DomainView;

    #[tracing::instrument(skip_all, err)]
    async fn call(
        &self,
        context: ServiceContext<DomainsToolContext<Service, EntityAccess, Records>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let receipt = context.admin(&request).await?;
        context
            .service
            .status(receipt, &self.hostname)
            .await
            .map_err(tool_error)
    }
}

/// Make a live hostname the primary.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "SetPrimaryDomain",
    description = "Make a live hostname the business's primary: new published app links use it."
)]
pub struct SetPrimaryDomain {
    /// The hostname.
    pub hostname: String,
}

impl ToolAnnotated for SetPrimaryDomain {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::additive("Set primary domain").with_idempotent();
}

#[async_trait]
impl<Service: DomainService, EntityAccess: EntityAccessService, Records: ProviderRecords>
    AsyncTool<DomainsToolContext<Service, EntityAccess, Records>> for SetPrimaryDomain
{
    type Output = DomainView;

    #[tracing::instrument(skip_all, err)]
    async fn call(
        &self,
        context: ServiceContext<DomainsToolContext<Service, EntityAccess, Records>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let receipt = context.admin(&request).await?;
        context
            .service
            .set_primary(receipt, &self.hostname)
            .await
            .map_err(tool_error)
    }
}

/// Disconnect a hostname.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "RemoveDomain",
    description = "Disconnect a hostname: published apps stop being served on it at once. \
        The DNS record at the provider is left as it is. Confirm with the person first."
)]
pub struct RemoveDomain {
    /// The hostname.
    pub hostname: String,
}

impl ToolAnnotated for RemoveDomain {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::destructive("Remove domain").with_idempotent();
}

/// The answer to disconnecting a hostname.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolRemoved {
    /// The hostname disconnected.
    pub removed: String,
}

#[async_trait]
impl<Service: DomainService, EntityAccess: EntityAccessService, Records: ProviderRecords>
    AsyncTool<DomainsToolContext<Service, EntityAccess, Records>> for RemoveDomain
{
    type Output = ToolRemoved;

    #[tracing::instrument(skip_all, err)]
    async fn call(
        &self,
        context: ServiceContext<DomainsToolContext<Service, EntityAccess, Records>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let receipt = context.admin(&request).await?;
        context
            .service
            .remove(receipt, &self.hostname)
            .await
            .map(|()| ToolRemoved {
                removed: self.hostname.trim().to_lowercase(),
            })
            .map_err(tool_error)
    }
}

/// Where a hostname's DNS is managed.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "FindDnsProvider",
    description = "Find where a hostname's DNS is managed (from its domain's nameservers), \
        whether the workspace can add its record there, and whether the person has that DNS \
        provider connected. Use it before AddDomainRecords. Reads only."
)]
pub struct FindDnsProvider {
    /// The hostname, without https:// or a path.
    pub hostname: String,
}

impl ToolAnnotated for FindDnsProvider {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::read_only("Find DNS provider");
}

/// Where a hostname's DNS is managed, and what to do next.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolDnsHost {
    /// The DNS host, as told from the nameservers.
    #[serde(flatten)]
    pub host: DnsHostView,
    /// Whether the person has that provider connected.
    pub connected: bool,
    /// What to do next, in plain words.
    pub next: String,
}

fn next_step(host: &DnsHostView, connected: bool) -> String {
    match (&host.provider, &host.zone) {
        (_, None) => "DNS did not say where this domain is managed. Give the person the records \
            to add at their DNS provider."
            .to_owned(),
        (_, Some(zone)) if zone == &host.hostname => "This is the domain itself, not a \
            subdomain. Only a subdomain (like tools.example.com) can be set up for published \
            apps, so the main site and email are never touched. Suggest a subdomain."
            .to_owned(),
        (Some(provider), Some(_)) if connected => format!(
            "{} is connected. Call ConnectDomain if the hostname is not connected yet, then \
             AddDomainRecords with exactly the records it answers; the person approves them on \
             the card.",
            provider.name
        ),
        (Some(provider), Some(_)) => format!(
            "{} is not connected. Call StartConnection with app {} and purpose keep, and give \
             the person the link in one sentence: connecting lets the AI add the subdomain \
             record for them. Continue once they say it is connected.",
            provider.name, provider.app_slug
        ),
        (None, Some(_)) => format!(
            "The workspace can't add records at {} yet. After ConnectDomain, give the person \
             the records it answers to add there themselves.",
            host.host_name.as_deref().unwrap_or("this DNS provider")
        ),
    }
}

#[async_trait]
impl<Service: DomainService, EntityAccess: EntityAccessService, Records: ProviderRecords>
    AsyncTool<DomainsToolContext<Service, EntityAccess, Records>> for FindDnsProvider
{
    type Output = ToolDnsHost;

    #[tracing::instrument(skip_all, err)]
    async fn call(
        &self,
        context: ServiceContext<DomainsToolContext<Service, EntityAccess, Records>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let receipt = context.admin(&request).await?;
        let host = context
            .service
            .dns_host(receipt, &self.hostname)
            .await
            .map_err(tool_error)?;
        let connected = match &host.provider {
            Some(provider) => context
                .records
                .connected(request.user_id.as_ref())
                .await
                .map_err(|error| ToolCallError {
                    description: "The person's connections could not be read. Retry the call."
                        .to_owned(),
                    internal_error: anyhow::Error::new(error),
                })?
                .contains(&provider.provider),
            None => false,
        };
        let next = next_step(&host, connected);
        Ok(ToolDnsHost {
            host,
            connected,
            next,
        })
    }
}

/// One DNS record, as the card shows it.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolDnsRecord {
    /// CNAME or TXT.
    pub kind: DnsRecordKind,
    /// The record's full name.
    pub name: String,
    /// Its value.
    pub value: String,
}

/// Add a connected hostname's own DNS records at the person's DNS provider.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(
    title = "AddDomainRecords",
    description = "Add a connected hostname's DNS records at the person's own DNS provider \
        (Cloudflare, Vercel, DigitalOcean or Linode, connected as an app), so the hostname goes \
        live without them typing anything. This changes their live domain, so the person \
        approves the exact records on the card first. Give `records` exactly as ConnectDomain \
        or DomainStatus answered them; any other record is refused. Only the hostname's own \
        CNAME and TXT proofs under it are ever written: never the domain itself, never email \
        or other records, and nothing is ever changed or deleted. If the provider is not \
        connected, the answer says which StartConnection to offer. Afterwards call \
        DomainStatus; the hostname goes live a few minutes after the records are in place."
)]
pub struct AddDomainRecords {
    /// The connected hostname, e.g. tools.example.com.
    pub hostname: String,
    /// The records to add, exactly as the hostname needs them.
    pub records: Vec<ToolDnsRecord>,
}

impl ToolAnnotated for AddDomainRecords {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::additive("Add DNS records").with_idempotent();
}

fn setup_error(error: DnsSetupError) -> ToolCallError {
    ToolCallError {
        description: error.to_string(),
        internal_error: anyhow::Error::new(error),
    }
}

#[async_trait]
impl<Service: DomainService, EntityAccess: EntityAccessService, Records: ProviderRecords>
    AsyncTool<DomainsToolContext<Service, EntityAccess, Records>> for AddDomainRecords
{
    type Output = RecordsAdded;

    #[tracing::instrument(skip_all, fields(records = self.records.len()), err)]
    async fn call(
        &self,
        context: ServiceContext<DomainsToolContext<Service, EntityAccess, Records>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let receipt = context.admin(&request).await?;
        let asked: Vec<DnsRecord> = self
            .records
            .iter()
            .map(|record| DnsRecord {
                kind: record.kind,
                name: record.name.clone(),
                value: record.value.clone(),
            })
            .collect();
        add_records(
            context.service.as_ref(),
            context.records.as_ref(),
            receipt,
            &self.hostname,
            &asked,
        )
        .await
        .map_err(setup_error)
    }
}

/// The domain tools, for every host.
pub fn domains_toolset<
    Service: DomainService,
    EntityAccess: EntityAccessService,
    Records: ProviderRecords,
>() -> AsyncToolCollection<DomainsToolContext<Service, EntityAccess, Records>> {
    AsyncToolCollection::new()
        .add_tool::<ListDomains, DomainsToolContext<Service, EntityAccess, Records>>()
        .add_tool::<ConnectDomain, DomainsToolContext<Service, EntityAccess, Records>>()
        .add_tool::<DomainStatus, DomainsToolContext<Service, EntityAccess, Records>>()
        .add_tool::<SetPrimaryDomain, DomainsToolContext<Service, EntityAccess, Records>>()
        .add_tool::<RemoveDomain, DomainsToolContext<Service, EntityAccess, Records>>()
        .add_tool::<FindDnsProvider, DomainsToolContext<Service, EntityAccess, Records>>()
        .add_tool::<AddDomainRecords, DomainsToolContext<Service, EntityAccess, Records>>()
}
