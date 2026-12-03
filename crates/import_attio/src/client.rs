//! Attio API v2 reads. Every request is one of [`AttioRead`]: fixed paths
//! for the three standard objects; record lists are Attio's read-only query
//! POST whose body holds only the page offset.
//!
//! Attio has no pipeline object: a deal's stage is a status attribute, so
//! deals land in one pipeline whose stages are that attribute's statuses.
//!
//! Docs: <https://developers.attio.com/reference>.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use import_crm::model::{
    Company, Contact, CrmConnections, CrmError, Deal, ObjectId, Owner, Pipeline, Property,
    ReadOptions, Snapshot, Stage,
};
use import_crm::outbound::{Cursors, Reader};
use import_crm::read;
use import_tracker::outbound::pipedream::Connections;
use macro_user_id::user_id::MacroUserIdStr;
use pipedream_mcp::domain::ports::{ConnectedAppProxy, ConnectionStore};
use serde::Deserialize;
use serde_json::{Value, json};

#[cfg(test)]
mod test;

const API: &str = "https://api.attio.com/v2";
/// Records per page.
const PAGE: usize = 500;
/// The id of the single pipeline Attio's deals land in.
const DEALS_PIPELINE: &str = "deals";

/// An Attio standard object the import reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttioObject {
    /// Companies.
    Companies,
    /// People, imported as contacts.
    People,
    /// Deals.
    Deals,
}

impl AttioObject {
    fn slug(self) -> &'static str {
        match self {
            Self::Companies => "companies",
            Self::People => "people",
            Self::Deals => "deals",
        }
    }
}

/// Every read an import may issue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttioRead {
    /// The workspace's members.
    Members,
    /// An object's attribute definitions.
    Attributes(AttioObject),
    /// The deal stage attribute's statuses.
    DealStages,
    /// A page of an object's records.
    Records {
        /// The object.
        object: AttioObject,
        /// Offset.
        offset: usize,
    },
}

impl AttioRead {
    /// The fixed URL for this read.
    pub fn url(&self) -> String {
        match self {
            Self::Members => format!("{API}/workspace_members"),
            Self::Attributes(object) => format!("{API}/objects/{}/attributes", object.slug()),
            Self::DealStages => format!("{API}/objects/deals/attributes/stage/statuses"),
            Self::Records { object, .. } => {
                format!("{API}/objects/{}/records/query", object.slug())
            }
        }
    }

    /// The query body of a record page.
    pub fn body(&self) -> Option<Value> {
        match self {
            Self::Records { offset, .. } => Some(json!({"limit": PAGE, "offset": offset})),
            _ => None,
        }
    }
}

/// Opens Attio snapshots from enabled `attio` connections.
pub struct AttioConnections<Store, Proxy>(Connections<Store, Proxy>);

impl<Store: ConnectionStore, Proxy: ConnectedAppProxy> AttioConnections<Store, Proxy> {
    /// Attio allows 100 reads per second; one every 50ms stays under it, and a
    /// 429's `Retry-After` holds the whole account.
    pub fn new(store: Arc<Store>, proxy: Option<Arc<Proxy>>) -> Self {
        Self(Connections::new(
            store,
            proxy,
            "attio",
            Duration::from_millis(50),
        ))
    }
}

#[derive(Debug, Deserialize)]
struct Page {
    #[serde(default)]
    data: Vec<Value>,
}

#[derive(Debug, Deserialize)]
struct WireAttribute {
    api_slug: String,
    title: String,
    #[serde(default)]
    is_system_attribute: bool,
}

#[derive(Debug, Deserialize)]
struct WireStatus {
    id: WireStatusId,
    title: String,
    #[serde(default)]
    is_archived: bool,
}

#[derive(Debug, Deserialize)]
struct WireStatusId {
    #[serde(deserialize_with = "read::de_id")]
    status_id: ObjectId,
}

#[derive(Debug, Deserialize)]
struct WireMember {
    id: WireMemberId,
    first_name: Option<String>,
    last_name: Option<String>,
    email_address: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WireMemberId {
    #[serde(deserialize_with = "read::de_id")]
    workspace_member_id: ObjectId,
}

/// A record: its id and each attribute's values, newest first.
#[derive(Debug, Deserialize)]
struct WireRecord {
    id: WireRecordId,
    #[serde(default)]
    values: HashMap<String, Vec<Value>>,
    web_url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WireRecordId {
    #[serde(deserialize_with = "read::de_id")]
    record_id: ObjectId,
}

impl WireRecord {
    fn first(&self, slug: &str) -> Option<&Value> {
        self.values.get(slug)?.first()
    }

    fn text(&self, slug: &str, field: &str) -> Option<String> {
        read::text(self.first(slug)?.get(field)?)
    }

    /// Records a reference attribute points at.
    fn targets(&self, slug: &str) -> Vec<ObjectId> {
        self.values
            .get(slug)
            .map(|values| {
                values
                    .iter()
                    .filter_map(|value| read::id(value.get("target_record_id")?))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn custom(&self, custom: &[(String, String)]) -> Vec<Property> {
        custom
            .iter()
            .filter_map(|(slug, title)| {
                let values: Vec<Value> = self.values.get(slug)?.clone();
                read::property(title, &Value::Array(values))
            })
            .collect()
    }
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
    async fn list(&self, kind: &str, read: AttioRead) -> Result<Vec<Value>, CrmError> {
        let page: Page = serde_json::from_value(self.reader.get(&read.url()).await?)
            .map_err(|error| CrmError::Decode(format!("Attio {kind}: {error}")))?;
        Ok(page.data)
    }

    async fn records(
        &self,
        object: AttioObject,
        progress: &(dyn Fn(usize) + Send + Sync),
    ) -> Result<(Vec<WireRecord>, Vec<(String, String)>), CrmError> {
        let attributes = self
            .list("attributes", AttioRead::Attributes(object))
            .await?;
        let custom: Vec<(String, String)> = self
            .reader
            .decode::<WireAttribute>("attribute", attributes)
            .into_iter()
            .filter(|attribute| !attribute.is_system_attribute)
            .map(|attribute| (attribute.api_slug, attribute.title))
            .collect();
        let mut items = Vec::new();
        let mut cursors = Cursors::default();
        loop {
            let read = AttioRead::Records {
                object,
                offset: items.len(),
            };
            let body = read.body().unwrap_or_default();
            let page: Page = serde_json::from_value(self.reader.post(&read.url(), &body).await?)
                .map_err(|error| {
                    CrmError::Decode(format!("Attio {} page: {error}", object.slug()))
                })?;
            let full = page.data.len() == PAGE;
            items.extend(page.data);
            progress(items.len());
            if !full || self.reader.reached_cap(object.slug(), &mut items) {
                return Ok((self.reader.decode(object.slug(), items), custom));
            }
            cursors.follow(&items.len().to_string())?;
        }
    }
}

fn snapshot(
    members: Vec<WireMember>,
    companies: (Vec<WireRecord>, Vec<(String, String)>),
    people: (Vec<WireRecord>, Vec<(String, String)>),
    stages: Vec<WireStatus>,
    deals: (Vec<WireRecord>, Vec<(String, String)>),
) -> Snapshot {
    let deals_pipeline = ObjectId::parse(DEALS_PIPELINE).expect("a fixed valid id");
    Snapshot {
        account: String::new(),
        owners: members
            .into_iter()
            .map(|member| Owner {
                name: joined_name(member.first_name.as_deref(), member.last_name.as_deref())
                    .or_else(|| member.email_address.clone())
                    .unwrap_or_else(|| member.id.workspace_member_id.as_str().to_owned()),
                id: member.id.workspace_member_id,
                email: member.email_address,
            })
            .collect(),
        companies: companies
            .0
            .iter()
            .map(|company| Company {
                id: company.id.record_id.clone(),
                name: company
                    .text("name", "value")
                    .unwrap_or_else(|| format!("Company {}", company.id.record_id.as_str())),
                domain: company.text("domains", "domain"),
                owner: None,
                url: company.web_url.clone(),
                properties: company.custom(&companies.1),
            })
            .collect(),
        contacts: people
            .0
            .iter()
            .map(|person| Contact {
                id: person.id.record_id.clone(),
                name: person.text("name", "full_name"),
                email: person.text("email_addresses", "email_address"),
                companies: person.targets("company"),
                owner: None,
                url: person.web_url.clone(),
                properties: person.custom(&people.1),
                do_not_contact: None,
            })
            .collect(),
        pipelines: if deals.0.is_empty() {
            Vec::new()
        } else {
            vec![Pipeline {
                id: deals_pipeline.clone(),
                name: "Deals".into(),
                stages: stages
                    .into_iter()
                    .filter(|status| !status.is_archived)
                    .map(|status| Stage {
                        id: status.id.status_id,
                        name: status.title,
                    })
                    .collect(),
            }]
        },
        deals: deals
            .0
            .iter()
            .map(|deal| Deal {
                id: deal.id.record_id.clone(),
                name: deal
                    .text("name", "value")
                    .unwrap_or_else(|| format!("Deal {}", deal.id.record_id.as_str())),
                pipeline: Some(deals_pipeline.clone()),
                stage: deal
                    .first("stage")
                    .and_then(|stage| read::id(stage.pointer("/status/id/status_id")?)),
                amount: deal
                    .first("value")
                    .and_then(|value| read::number(value.get("currency_value")?)),
                currency: deal.text("value", "currency_code"),
                close_date: None,
                status: None,
                owner: deal
                    .first("owner")
                    .and_then(|owner| read::id(owner.get("referenced_actor_id")?)),
                companies: deal.targets("associated_company"),
                contacts: deal.targets("associated_people"),
                url: deal.web_url.clone(),
                properties: deal.custom(&deals.1),
            })
            .collect(),
        warnings: Vec::new(),
    }
}

#[async_trait]
impl<Store: ConnectionStore, Proxy: ConnectedAppProxy> CrmConnections
    for AttioConnections<Store, Proxy>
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
            reader: Reader::new(self.0.open(user).await?, "Attio"),
        };
        let members = client.list("members", AttioRead::Members).await?;
        // Every member's id names the workspace, which scopes every record's
        // import key; a workspace always has the connecting member.
        let workspace = Snapshot::account_id(
            "Attio",
            members
                .first()
                .and_then(|member| member.pointer("/id/workspace_id"))
                .and_then(read::text),
        )?;
        let members = client.reader.decode::<WireMember>("member", members);
        // Deals are an object a workspace may not have turned on.
        let stages = match client.list("deal stages", AttioRead::DealStages).await {
            Ok(stages) => Some(client.reader.decode::<WireStatus>("deal stage", stages)),
            Err(CrmError::Forbidden(_) | CrmError::Upstream { status: 404, .. }) => {
                client
                    .reader
                    .warn("Deals are not enabled in this Attio workspace.".into());
                None
            }
            Err(error) => return Err(error),
        };
        let companies = client
            .records(AttioObject::Companies, &|count| progress(count, 1))
            .await?;
        let found = companies.0.len();
        let people = client
            .records(AttioObject::People, &|count| progress(found + count, 1))
            .await?;
        let found = found + people.0.len();
        let deals = match &stages {
            Some(_) => {
                client
                    .records(AttioObject::Deals, &|count| progress(found + count, 1))
                    .await?
            }
            None => (Vec::new(), Vec::new()),
        };
        let mut snapshot = snapshot(
            members,
            companies,
            people,
            stages.unwrap_or_default(),
            deals,
        );
        snapshot.account = workspace;
        snapshot.warnings = client.reader.warnings();
        Ok(snapshot)
    }
}
