//! Close API v1 reads. Every request is one of [`CloseRead`]: fixed paths
//! whose only variable is the page offset.
//!
//! Close has no separate company object: a lead is the organization, with
//! its contacts embedded, so leads become companies and their contacts
//! become contacts of that company.
//!
//! Docs: <https://developer.close.com/>.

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
use serde_json::{Map, Value};

#[cfg(test)]
mod test;

const API: &str = "https://api.close.com/api/v1";
/// Records per page, Close's maximum.
const PAGE: usize = 100;

/// Every read an import may issue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseRead {
    /// A page of the organization's users.
    Users {
        /// Offset.
        skip: usize,
    },
    /// Every opportunity pipeline with its statuses.
    Pipelines,
    /// A page of leads with their contacts and custom fields.
    Leads {
        /// Offset.
        skip: usize,
    },
    /// A page of opportunities.
    Opportunities {
        /// Offset.
        skip: usize,
    },
}

impl CloseRead {
    /// The fixed URL for this read.
    pub fn url(&self) -> String {
        match self {
            Self::Users { skip } => format!("{API}/user/?_limit={PAGE}&_skip={skip}"),
            Self::Pipelines => format!("{API}/pipeline/"),
            Self::Leads { skip } => format!(
                "{API}/lead/?_limit={PAGE}&_skip={skip}&_fields=id,display_name,url,contacts,custom"
            ),
            Self::Opportunities { skip } => {
                format!("{API}/opportunity/?_limit={PAGE}&_skip={skip}")
            }
        }
    }
}

/// Opens Close snapshots from enabled `close` connections.
pub struct CloseConnections<Store, Proxy>(Connections<Store, Proxy>);

impl<Store: ConnectionStore, Proxy: ConnectedAppProxy> CloseConnections<Store, Proxy> {
    /// Close allows a few requests per second per key; one every 250ms stays
    /// under it, and a 429's `Retry-After` holds the whole account.
    pub fn new(store: Arc<Store>, proxy: Option<Arc<Proxy>>) -> Self {
        Self(Connections::new(
            store,
            proxy,
            "close",
            Duration::from_millis(250),
        ))
    }
}

#[derive(Debug, Deserialize)]
struct Page {
    #[serde(default)]
    data: Vec<Value>,
    #[serde(default)]
    has_more: bool,
}

#[derive(Debug, Deserialize)]
struct WireUser {
    id: ObjectId,
    first_name: Option<String>,
    last_name: Option<String>,
    email: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WirePipeline {
    id: ObjectId,
    /// The organization, which scopes every record's import key.
    organization_id: Option<String>,
    name: String,
    #[serde(default)]
    statuses: Vec<WireStatus>,
}

#[derive(Debug, Deserialize)]
struct WireStatus {
    id: ObjectId,
    label: String,
}

#[derive(Debug, Deserialize)]
struct WireLead {
    id: ObjectId,
    display_name: Option<String>,
    url: Option<String>,
    #[serde(default)]
    contacts: Vec<WireContact>,
    #[serde(default)]
    custom: Map<String, Value>,
}

#[derive(Debug, Deserialize)]
struct WireContact {
    id: ObjectId,
    name: Option<String>,
    #[serde(default)]
    emails: Vec<WireEmail>,
}

#[derive(Debug, Deserialize)]
struct WireEmail {
    email: String,
}

#[derive(Debug, Deserialize)]
struct WireOpportunity {
    id: ObjectId,
    lead_id: Option<ObjectId>,
    contact_id: Option<ObjectId>,
    lead_name: Option<String>,
    pipeline_id: Option<ObjectId>,
    status_id: Option<ObjectId>,
    status_type: Option<String>,
    /// In the currency's smallest unit (cents).
    value: Option<f64>,
    value_currency: Option<String>,
    date_won: Option<String>,
    user_id: Option<ObjectId>,
    note: Option<String>,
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
    /// Every page of an offset-paged listing.
    async fn pages(
        &self,
        kind: &str,
        read: impl Fn(usize) -> CloseRead,
        progress: &(dyn Fn(usize) + Send + Sync),
    ) -> Result<Vec<Value>, CrmError> {
        let mut items = Vec::new();
        let mut cursors = Cursors::default();
        loop {
            let skip = items.len();
            let page: Page = serde_json::from_value(self.reader.get(&read(skip).url()).await?)
                .map_err(|error| CrmError::Decode(format!("Close {kind} page: {error}")))?;
            let empty = page.data.is_empty();
            items.extend(page.data);
            progress(items.len());
            if !page.has_more || self.reader.reached_cap(kind, &mut items) {
                return Ok(items);
            }
            if empty {
                return Err(CrmError::Decode(format!(
                    "Close {kind} page is empty but has more"
                )));
            }
            cursors.follow(&items.len().to_string())?;
        }
    }
}

fn snapshot(
    users: Vec<WireUser>,
    pipelines: Vec<WirePipeline>,
    leads: Vec<WireLead>,
    opportunities: Vec<WireOpportunity>,
) -> Snapshot {
    let lead_url = |id: &ObjectId| format!("https://app.close.com/lead/{}/", id.as_str());
    Snapshot {
        account: String::new(),
        owners: users
            .into_iter()
            .map(|user| Owner {
                name: joined_name(user.first_name.as_deref(), user.last_name.as_deref())
                    .or_else(|| user.email.clone())
                    .unwrap_or_else(|| user.id.as_str().to_owned()),
                id: user.id,
                email: user.email,
            })
            .collect(),
        contacts: leads
            .iter()
            .flat_map(|lead| {
                lead.contacts.iter().map(|contact| Contact {
                    id: contact.id.clone(),
                    name: contact.name.clone().filter(|name| !name.trim().is_empty()),
                    email: contact.emails.first().map(|email| email.email.clone()),
                    companies: vec![lead.id.clone()],
                    owner: None,
                    url: Some(lead_url(&lead.id)),
                    properties: Vec::new(),
                    do_not_contact: None,
                })
            })
            .collect(),
        companies: leads
            .iter()
            .map(|lead| Company {
                id: lead.id.clone(),
                name: lead
                    .display_name
                    .clone()
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or_else(|| format!("Lead {}", lead.id.as_str())),
                domain: lead.url.clone(),
                owner: None,
                url: Some(lead_url(&lead.id)),
                properties: lead
                    .custom
                    .iter()
                    .filter_map(|(label, value)| read::property(label, value))
                    .collect(),
            })
            .collect(),
        pipelines: pipelines
            .into_iter()
            .map(|pipeline| Pipeline {
                id: pipeline.id,
                name: pipeline.name,
                stages: pipeline
                    .statuses
                    .into_iter()
                    .map(|status| Stage {
                        id: status.id,
                        name: status.label,
                    })
                    .collect(),
            })
            .collect(),
        deals: opportunities
            .into_iter()
            .map(|opportunity| Deal {
                name: opportunity
                    .lead_name
                    .clone()
                    .map(|lead| format!("{lead} opportunity"))
                    .unwrap_or_else(|| format!("Opportunity {}", opportunity.id.as_str())),
                url: opportunity.lead_id.as_ref().map(lead_url),
                id: opportunity.id,
                pipeline: opportunity.pipeline_id,
                stage: opportunity.status_id,
                amount: opportunity.value.map(|cents| cents / 100.0),
                currency: opportunity.value_currency,
                close_date: opportunity.date_won,
                status: opportunity.status_type,
                owner: opportunity.user_id,
                companies: opportunity.lead_id.into_iter().collect(),
                contacts: opportunity.contact_id.into_iter().collect(),
                properties: opportunity
                    .note
                    .filter(|note| !note.trim().is_empty())
                    .map(|note| Property {
                        label: "Note".into(),
                        value: note,
                    })
                    .into_iter()
                    .collect(),
            })
            .collect(),
        warnings: Vec::new(),
    }
}

#[async_trait]
impl<Store: ConnectionStore, Proxy: ConnectedAppProxy> CrmConnections
    for CloseConnections<Store, Proxy>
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
            reader: Reader::new(self.0.open(user).await?, "Close"),
        };
        let users = client
            .pages("users", |skip| CloseRead::Users { skip }, &|_| {})
            .await?;
        let users = client.reader.decode::<WireUser>("user", users);
        let pipelines: Page =
            serde_json::from_value(client.reader.get(&CloseRead::Pipelines.url()).await?)
                .map_err(|error| CrmError::Decode(format!("Close pipelines: {error}")))?;
        let pipelines = client
            .reader
            .decode::<WirePipeline>("pipeline", pipelines.data);
        // Every organization has a pipeline, and each names its organization.
        let organization = Snapshot::account_id(
            "Close",
            pipelines
                .iter()
                .find_map(|pipeline| pipeline.organization_id.clone()),
        )?;
        let pipeline_count = pipelines.len();
        let leads = client
            .pages("leads", |skip| CloseRead::Leads { skip }, &|count| {
                progress(count, pipeline_count)
            })
            .await?;
        let leads = client.reader.decode::<WireLead>("lead", leads);
        let found = leads.len() + leads.iter().map(|lead| lead.contacts.len()).sum::<usize>();
        let opportunities = client
            .pages(
                "opportunities",
                |skip| CloseRead::Opportunities { skip },
                &|count| progress(found + count, pipeline_count),
            )
            .await?;
        let opportunities = client
            .reader
            .decode::<WireOpportunity>("opportunity", opportunities);
        let mut snapshot = snapshot(users, pipelines, leads, opportunities);
        snapshot.account = organization;
        snapshot.warnings = client.reader.warnings();
        Ok(snapshot)
    }
}
