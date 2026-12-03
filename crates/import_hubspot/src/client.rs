//! HubSpot CRM v3 reads. Every request is one of [`HubSpotRead`]: fixed
//! paths, with only cursors and property names the account itself listed
//! in the query, so nothing a caller supplies can reach another endpoint.
//!
//! Docs: <https://developers.hubspot.com/docs/api/crm/understanding-the-crm>.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use import_crm::model::{
    Company, Contact, CrmConnections, CrmError, Deal, ObjectId, Owner, Pipeline, Property,
    ReadOptions, Snapshot, Stage,
};
use import_crm::outbound::{Cursors, Reader, query};
use import_crm::read;
use import_tracker::outbound::pipedream::Connections;
use macro_user_id::user_id::MacroUserIdStr;
use pipedream_mcp::domain::ports::{ConnectedAppProxy, ConnectionStore};
use serde::Deserialize;
use serde_json::Value;

#[cfg(test)]
mod test;

const API: &str = "https://api.hubapi.com";
/// Records per page, HubSpot's maximum for object lists.
const PAGE: usize = 100;
/// Custom properties read per object type at most, keeping the request URL
/// within HubSpot's limit.
const MAX_CUSTOM_PROPERTIES: usize = 100;

/// A HubSpot CRM object type the import reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HubSpotObject {
    /// Companies.
    Companies,
    /// Contacts.
    Contacts,
    /// Deals.
    Deals,
}

impl HubSpotObject {
    fn path(self) -> &'static str {
        match self {
            Self::Companies => "companies",
            Self::Contacts => "contacts",
            Self::Deals => "deals",
        }
    }

    /// The standard properties the import maps to Macro fields.
    fn standard(self) -> &'static [&'static str] {
        match self {
            Self::Companies => &["name", "domain", "website", "hubspot_owner_id"],
            Self::Contacts => &["firstname", "lastname", "email", "hubspot_owner_id"],
            Self::Deals => &[
                "dealname",
                "amount",
                "pipeline",
                "dealstage",
                "closedate",
                "deal_currency_code",
                "hubspot_owner_id",
            ],
        }
    }

    fn associations(self) -> &'static str {
        match self {
            Self::Companies => "",
            Self::Contacts => "&associations=companies",
            Self::Deals => "&associations=companies,contacts",
        }
    }

    /// HubSpot's object type id, for record links.
    fn type_id(self) -> &'static str {
        match self {
            Self::Companies => "0-2",
            Self::Contacts => "0-1",
            Self::Deals => "0-3",
        }
    }
}

/// Every read an import may issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HubSpotRead {
    /// The portal id, scoping import keys and linking back to records.
    Account,
    /// A page of owners.
    Owners {
        /// Cursor from the previous page.
        after: Option<String>,
    },
    /// The property definitions of an object type.
    Properties(HubSpotObject),
    /// Deal pipelines with their stages.
    Pipelines,
    /// A page of objects with the given properties.
    Objects {
        /// The object type.
        object: HubSpotObject,
        /// Property names, each one HubSpot listed for this account.
        properties: Vec<String>,
        /// Cursor from the previous page.
        after: Option<String>,
    },
}

impl HubSpotRead {
    /// The fixed URL for this read.
    pub fn url(&self) -> String {
        let after = |after: &Option<String>| {
            after
                .as_deref()
                .map(|after| format!("&after={}", query(after)))
                .unwrap_or_default()
        };
        match self {
            Self::Account => format!("{API}/account-info/v3/details"),
            Self::Owners { after: cursor } => {
                format!("{API}/crm/v3/owners?limit={PAGE}{}", after(cursor))
            }
            Self::Properties(object) => format!("{API}/crm/v3/properties/{}", object.path()),
            Self::Pipelines => format!("{API}/crm/v3/pipelines/deals"),
            Self::Objects {
                object,
                properties,
                after: cursor,
            } => format!(
                "{API}/crm/v3/objects/{}?limit={PAGE}&archived=false&properties={}{}{}",
                object.path(),
                properties
                    .iter()
                    .map(|name| query(name))
                    .collect::<Vec<_>>()
                    .join(","),
                object.associations(),
                after(cursor),
            ),
        }
    }
}

/// Opens HubSpot snapshots from enabled `hubspot` connections.
pub struct HubSpotConnections<Store, Proxy>(Connections<Store, Proxy>);

impl<Store: ConnectionStore, Proxy: ConnectedAppProxy> HubSpotConnections<Store, Proxy> {
    /// HubSpot allows public apps 110 requests per 10 seconds per account;
    /// one every 100ms stays under it, and a 429's `Retry-After` holds the
    /// whole account.
    pub fn new(store: Arc<Store>, proxy: Option<Arc<Proxy>>) -> Self {
        Self(Connections::new(
            store,
            proxy,
            "hubspot",
            Duration::from_millis(100),
        ))
    }
}

#[derive(Debug, Deserialize)]
struct Page {
    #[serde(default)]
    results: Vec<Value>,
    #[serde(default)]
    paging: Option<Paging>,
}

#[derive(Debug, Deserialize)]
struct Paging {
    next: Option<Next>,
}

#[derive(Debug, Deserialize)]
struct Next {
    after: String,
}

#[derive(Debug, Deserialize)]
struct WireObject {
    id: ObjectId,
    #[serde(default)]
    properties: HashMap<String, Value>,
    #[serde(default)]
    associations: HashMap<String, WireAssociations>,
}

#[derive(Debug, Deserialize)]
struct WireAssociations {
    #[serde(default)]
    results: Vec<Value>,
}

#[derive(Debug, Deserialize)]
struct WireProperty {
    name: String,
    label: String,
    #[serde(default, rename = "hubspotDefined")]
    hubspot_defined: bool,
    #[serde(default)]
    hidden: bool,
}

#[derive(Debug, Deserialize)]
struct WirePipeline {
    id: ObjectId,
    label: String,
    #[serde(default, rename = "displayOrder")]
    display_order: i64,
    #[serde(default)]
    stages: Vec<WireStage>,
}

#[derive(Debug, Deserialize)]
struct WireStage {
    id: ObjectId,
    label: String,
    #[serde(default, rename = "displayOrder")]
    display_order: i64,
}

#[derive(Debug, Deserialize)]
struct WireOwner {
    id: ObjectId,
    email: Option<String>,
    #[serde(rename = "firstName")]
    first_name: Option<String>,
    #[serde(rename = "lastName")]
    last_name: Option<String>,
}

/// A property name HubSpot may put in a query: lowercase letters, digits
/// and underscores.
fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}

fn joined_name(first: Option<&str>, last: Option<&str>) -> Option<String> {
    let name = [first, last]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    (!name.is_empty()).then_some(name)
}

struct Client<Proxy> {
    reader: Reader<Proxy>,
}

impl<Proxy: ConnectedAppProxy> Client<Proxy> {
    /// Every page of a cursor-paged listing.
    async fn pages(
        &self,
        kind: &str,
        read: impl Fn(Option<String>) -> HubSpotRead,
        progress: &(dyn Fn(usize) + Send + Sync),
    ) -> Result<Vec<Value>, CrmError> {
        let mut items = Vec::new();
        let mut cursors = Cursors::default();
        let mut after = None;
        loop {
            let page: Page = serde_json::from_value(self.reader.get(&read(after).url()).await?)
                .map_err(|error| CrmError::Decode(format!("HubSpot {kind} page: {error}")))?;
            items.extend(page.results);
            progress(items.len());
            if self.reader.reached_cap(kind, &mut items) {
                return Ok(items);
            }
            match page.paging.and_then(|paging| paging.next) {
                Some(next) => {
                    cursors.follow(&next.after)?;
                    after = Some(next.after);
                }
                None => return Ok(items),
            }
        }
    }

    /// The account's custom properties of `object`: name and label.
    async fn custom_properties(
        &self,
        object: HubSpotObject,
    ) -> Result<Vec<(String, String)>, CrmError> {
        let page: Page = serde_json::from_value(
            self.reader
                .get(&HubSpotRead::Properties(object).url())
                .await?,
        )
        .map_err(|error| CrmError::Decode(format!("HubSpot properties: {error}")))?;
        let mut custom: Vec<(String, String)> = self
            .reader
            .decode::<WireProperty>("property", page.results)
            .into_iter()
            .filter(|property| {
                !property.hubspot_defined && !property.hidden && plain_name(&property.name)
            })
            .map(|property| (property.name, property.label))
            .collect();
        if custom.len() > MAX_CUSTOM_PROPERTIES {
            self.reader.warn(format!(
                "Only the first {MAX_CUSTOM_PROPERTIES} custom {} properties were read.",
                object.path()
            ));
            custom.truncate(MAX_CUSTOM_PROPERTIES);
        }
        Ok(custom)
    }

    /// Every object of `object` with its standard and custom properties.
    async fn objects(
        &self,
        object: HubSpotObject,
        progress: &(dyn Fn(usize) + Send + Sync),
    ) -> Result<(Vec<WireObject>, Vec<(String, String)>), CrmError> {
        let custom = self.custom_properties(object).await?;
        let properties: Vec<String> = object
            .standard()
            .iter()
            .map(|name| (*name).to_owned())
            .chain(custom.iter().map(|(name, _)| name.clone()))
            .collect();
        let items = self
            .pages(
                object.path(),
                |after| HubSpotRead::Objects {
                    object,
                    properties: properties.clone(),
                    after,
                },
                progress,
            )
            .await?;
        Ok((self.reader.decode(object.path(), items), custom))
    }
}

impl WireObject {
    fn text(&self, name: &str) -> Option<String> {
        read::text(self.properties.get(name)?)
    }

    fn id_of(&self, name: &str) -> Option<ObjectId> {
        read::id(self.properties.get(name)?)
    }

    fn associated(&self, kind: &str) -> Vec<ObjectId> {
        self.associations
            .get(kind)
            .map(|found| found.results.iter().filter_map(read::id).collect())
            .unwrap_or_default()
    }

    fn custom(&self, custom: &[(String, String)]) -> Vec<Property> {
        custom
            .iter()
            .filter_map(|(name, label)| read::property(label, self.properties.get(name)?))
            .collect()
    }
}

/// Map HubSpot's wire objects into the snapshot.
fn snapshot(
    owners: Vec<WireOwner>,
    companies: (Vec<WireObject>, Vec<(String, String)>),
    contacts: (Vec<WireObject>, Vec<(String, String)>),
    mut pipelines: Vec<WirePipeline>,
    deals: (Vec<WireObject>, Vec<(String, String)>),
    portal: &str,
) -> Snapshot {
    let link = |object: HubSpotObject, id: &ObjectId| {
        Some(format!(
            "https://app.hubspot.com/contacts/{portal}/record/{}/{}",
            object.type_id(),
            id.as_str()
        ))
    };
    pipelines.sort_by_key(|pipeline| pipeline.display_order);
    Snapshot {
        account: String::new(),
        owners: owners
            .into_iter()
            .map(|owner| Owner {
                name: joined_name(owner.first_name.as_deref(), owner.last_name.as_deref())
                    .or_else(|| owner.email.clone())
                    .unwrap_or_else(|| owner.id.as_str().to_owned()),
                id: owner.id,
                email: owner.email,
            })
            .collect(),
        companies: companies
            .0
            .iter()
            .map(|company| Company {
                id: company.id.clone(),
                name: company
                    .text("name")
                    .or_else(|| company.text("domain"))
                    .unwrap_or_else(|| format!("Company {}", company.id.as_str())),
                domain: company.text("domain").or_else(|| company.text("website")),
                owner: company.id_of("hubspot_owner_id"),
                url: link(HubSpotObject::Companies, &company.id),
                properties: company.custom(&companies.1),
            })
            .collect(),
        contacts: contacts
            .0
            .iter()
            .map(|contact| Contact {
                id: contact.id.clone(),
                name: joined_name(
                    contact.text("firstname").as_deref(),
                    contact.text("lastname").as_deref(),
                ),
                email: contact.text("email"),
                companies: contact.associated("companies"),
                owner: contact.id_of("hubspot_owner_id"),
                url: link(HubSpotObject::Contacts, &contact.id),
                properties: contact.custom(&contacts.1),
                do_not_contact: None,
            })
            .collect(),
        pipelines: pipelines
            .into_iter()
            .map(|mut pipeline| {
                pipeline.stages.sort_by_key(|stage| stage.display_order);
                Pipeline {
                    id: pipeline.id,
                    name: pipeline.label,
                    stages: pipeline
                        .stages
                        .into_iter()
                        .map(|stage| Stage {
                            id: stage.id,
                            name: stage.label,
                        })
                        .collect(),
                }
            })
            .collect(),
        deals: deals
            .0
            .iter()
            .map(|deal| Deal {
                id: deal.id.clone(),
                name: deal
                    .text("dealname")
                    .unwrap_or_else(|| format!("Deal {}", deal.id.as_str())),
                pipeline: deal.id_of("pipeline"),
                stage: deal.id_of("dealstage"),
                amount: deal.properties.get("amount").and_then(read::number),
                currency: deal.text("deal_currency_code"),
                close_date: deal.text("closedate"),
                status: None,
                owner: deal.id_of("hubspot_owner_id"),
                companies: deal.associated("companies"),
                contacts: deal.associated("contacts"),
                url: link(HubSpotObject::Deals, &deal.id),
                properties: deal.custom(&deals.1),
            })
            .collect(),
        warnings: Vec::new(),
    }
}

#[async_trait]
impl<Store: ConnectionStore, Proxy: ConnectedAppProxy> CrmConnections
    for HubSpotConnections<Store, Proxy>
{
    #[tracing::instrument(skip_all, err)]
    async fn snapshot(
        &self,
        user: &MacroUserIdStr<'static>,
        // Only GoHighLevel has per-import choices so far.
        _options: &ReadOptions,
        progress: &(dyn Fn(usize, usize) + Send + Sync),
    ) -> Result<Snapshot, CrmError> {
        let client = Client {
            reader: Reader::new(self.0.open(user).await?, "HubSpot"),
        };
        // The portal scopes every record's import key, so it is required.
        let account = client.reader.get(&HubSpotRead::Account.url()).await?;
        let portal = Snapshot::account_id("HubSpot", account.get("portalId").and_then(read::text))?;
        let owners = client
            .pages("owners", |after| HubSpotRead::Owners { after }, &|_| {})
            .await?;
        let owners = client.reader.decode::<WireOwner>("owner", owners);
        let pipelines: Page =
            serde_json::from_value(client.reader.get(&HubSpotRead::Pipelines.url()).await?)
                .map_err(|error| CrmError::Decode(format!("HubSpot pipelines: {error}")))?;
        let pipelines = client
            .reader
            .decode::<WirePipeline>("pipeline", pipelines.results);
        let pipeline_count = pipelines.len();
        let companies = client
            .objects(HubSpotObject::Companies, &|count| {
                progress(count, pipeline_count)
            })
            .await?;
        let found = companies.0.len();
        let contacts = client
            .objects(HubSpotObject::Contacts, &|count| {
                progress(found + count, pipeline_count)
            })
            .await?;
        let found = found + contacts.0.len();
        let deals = client
            .objects(HubSpotObject::Deals, &|count| {
                progress(found + count, pipeline_count)
            })
            .await?;
        let mut snapshot = snapshot(owners, companies, contacts, pipelines, deals, &portal);
        snapshot.account = portal;
        snapshot.warnings = client.reader.warnings();
        Ok(snapshot)
    }
}
