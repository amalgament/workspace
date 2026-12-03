//! Pipedrive API v1 reads. Every request is one of [`PipedriveRead`]: fixed
//! paths whose only variable is the page offset, so nothing a caller
//! supplies can reach another endpoint.
//!
//! Docs: <https://developers.pipedrive.com/docs/api/v1>.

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
use serde_json::{Map, Value};

#[cfg(test)]
mod test;

const API: &str = "https://api.pipedrive.com/v1";
/// Records per page, Pipedrive's maximum.
const PAGE: usize = 500;
/// Custom field names that hold an organization's website.
const WEBSITE_FIELDS: &[&str] = &["website", "domain", "web", "url", "web site"];

/// A Pipedrive record type the import reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipedriveObject {
    /// Organizations, imported as companies.
    Organizations,
    /// Persons, imported as contacts.
    Persons,
    /// Deals.
    Deals,
}

impl PipedriveObject {
    fn path(self) -> &'static str {
        match self {
            Self::Organizations => "organizations",
            Self::Persons => "persons",
            Self::Deals => "deals",
        }
    }

    fn fields(self) -> &'static str {
        match self {
            Self::Organizations => "organizationFields",
            Self::Persons => "personFields",
            Self::Deals => "dealFields",
        }
    }

    /// The record path in the Pipedrive app.
    fn app_path(self) -> &'static str {
        match self {
            Self::Organizations => "organization",
            Self::Persons => "person",
            Self::Deals => "deal",
        }
    }
}

/// Every read an import may issue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipedriveRead {
    /// The connected user, for the company's app domain.
    Me,
    /// The company's users.
    Users,
    /// A page of an object's field definitions.
    Fields {
        /// The object type.
        object: PipedriveObject,
        /// Offset.
        start: usize,
    },
    /// A page of records.
    Records {
        /// The object type.
        object: PipedriveObject,
        /// Offset.
        start: usize,
    },
    /// Every pipeline.
    Pipelines,
    /// Every stage of every pipeline.
    Stages,
}

impl PipedriveRead {
    /// The fixed URL for this read.
    pub fn url(&self) -> String {
        match self {
            Self::Me => format!("{API}/users/me"),
            Self::Users => format!("{API}/users"),
            Self::Fields { object, start } => {
                format!("{API}/{}?start={start}&limit={PAGE}", object.fields())
            }
            Self::Records {
                object: PipedriveObject::Deals,
                start,
            } => format!("{API}/deals?status=all_not_deleted&start={start}&limit={PAGE}"),
            Self::Records { object, start } => {
                format!("{API}/{}?start={start}&limit={PAGE}", object.path())
            }
            Self::Pipelines => format!("{API}/pipelines"),
            Self::Stages => format!("{API}/stages"),
        }
    }
}

/// Opens Pipedrive snapshots from enabled `pipedrive` connections.
pub struct PipedriveConnections<Store, Proxy>(Connections<Store, Proxy>);

impl<Store: ConnectionStore, Proxy: ConnectedAppProxy> PipedriveConnections<Store, Proxy> {
    /// Pipedrive's burst limit is tens of requests per two seconds per
    /// token; one every 150ms stays under the smallest plan's, and a 429's
    /// `Retry-After` holds the whole account.
    pub fn new(store: Arc<Store>, proxy: Option<Arc<Proxy>>) -> Self {
        Self(Connections::new(
            store,
            proxy,
            "pipedrive",
            Duration::from_millis(150),
        ))
    }
}

#[derive(Debug, Deserialize)]
struct Page {
    #[serde(default)]
    data: Option<Vec<Value>>,
    #[serde(default)]
    additional_data: Option<AdditionalData>,
}

#[derive(Debug, Deserialize)]
struct AdditionalData {
    pagination: Option<Pagination>,
}

#[derive(Debug, Deserialize)]
struct Pagination {
    #[serde(default)]
    more_items_in_collection: bool,
    next_start: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct WireField {
    key: String,
    name: String,
    /// Custom fields are editable; Pipedrive's own are not.
    #[serde(default)]
    edit_flag: bool,
    #[serde(default)]
    options: Vec<WireOption>,
}

#[derive(Debug, Deserialize)]
struct WireOption {
    id: Value,
    label: String,
}

#[derive(Debug, Deserialize)]
struct WireUser {
    #[serde(deserialize_with = "read::de_id")]
    id: ObjectId,
    name: String,
    email: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WirePipeline {
    #[serde(deserialize_with = "read::de_id")]
    id: ObjectId,
    name: String,
    #[serde(default)]
    order_nr: i64,
}

#[derive(Debug, Deserialize)]
struct WireStage {
    #[serde(deserialize_with = "read::de_id")]
    id: ObjectId,
    name: String,
    #[serde(deserialize_with = "read::de_id")]
    pipeline_id: ObjectId,
    #[serde(default)]
    order_nr: i64,
}

/// A record as Pipedrive returns it: standard fields by name, custom fields
/// by their hashed key.
#[derive(Debug, Deserialize)]
struct WireRecord {
    #[serde(deserialize_with = "read::de_id")]
    id: ObjectId,
    #[serde(flatten)]
    fields: Map<String, Value>,
}

/// A custom field: its name, and its options' labels by id.
struct CustomField {
    key: String,
    name: String,
    options: HashMap<String, String>,
}

impl CustomField {
    fn property(&self, record: &WireRecord) -> Option<Property> {
        let value = record.fields.get(&self.key)?;
        if self.options.is_empty() {
            return read::property(&self.name, value);
        }
        // Option fields hold option ids, several comma-separated for a set.
        let labels: Vec<String> = read::text(value)?
            .split(',')
            .map(str::trim)
            .filter_map(|id| self.options.get(id).cloned())
            .collect();
        (!labels.is_empty()).then(|| Property {
            label: self.name.clone(),
            value: labels.join(", "),
        })
    }
}

impl WireRecord {
    fn text(&self, name: &str) -> Option<String> {
        read::text(self.fields.get(name)?)
    }

    fn id_of(&self, name: &str) -> Option<ObjectId> {
        read::id(self.fields.get(name)?)
    }

    fn custom(&self, fields: &[CustomField]) -> Vec<Property> {
        fields
            .iter()
            .filter_map(|field| field.property(self))
            .collect()
    }

    /// A person's primary email, or their first.
    fn primary_email(&self) -> Option<String> {
        match self.fields.get("email")? {
            Value::Array(emails) => emails
                .iter()
                .find(|email| email.get("primary").and_then(Value::as_bool) == Some(true))
                .or_else(|| emails.first())
                .and_then(read::text),
            other => read::text(other),
        }
    }
}

struct Client<Proxy> {
    reader: Reader<Proxy>,
}

impl<Proxy: ConnectedAppProxy> Client<Proxy> {
    /// Every page of an offset-paged listing.
    async fn pages(
        &self,
        kind: &str,
        read: impl Fn(usize) -> PipedriveRead,
        progress: &(dyn Fn(usize) + Send + Sync),
    ) -> Result<Vec<Value>, CrmError> {
        let mut items = Vec::new();
        let mut cursors = Cursors::default();
        let mut start = 0;
        loop {
            let page = self.page(kind, read(start)).await?;
            items.extend(page.data.unwrap_or_default());
            progress(items.len());
            if self.reader.reached_cap(kind, &mut items) {
                return Ok(items);
            }
            match page
                .additional_data
                .and_then(|data| data.pagination)
                .filter(|pagination| pagination.more_items_in_collection)
            {
                Some(Pagination {
                    next_start: Some(next),
                    ..
                }) => {
                    cursors.follow(&next.to_string())?;
                    start = next;
                }
                Some(_) => {
                    return Err(CrmError::Decode(format!(
                        "Pipedrive {kind} page has more items but no next start"
                    )));
                }
                None => return Ok(items),
            }
        }
    }

    async fn page(&self, kind: &str, read: PipedriveRead) -> Result<Page, CrmError> {
        serde_json::from_value(self.reader.get(&read.url()).await?)
            .map_err(|error| CrmError::Decode(format!("Pipedrive {kind} page: {error}")))
    }

    async fn custom_fields(&self, object: PipedriveObject) -> Result<Vec<CustomField>, CrmError> {
        let fields = self
            .pages(
                object.fields(),
                |start| PipedriveRead::Fields { object, start },
                &|_| {},
            )
            .await?;
        Ok(self
            .reader
            .decode::<WireField>("field", fields)
            .into_iter()
            .filter(|field| field.edit_flag)
            .map(|field| CustomField {
                key: field.key,
                name: field.name,
                options: field
                    .options
                    .into_iter()
                    .filter_map(|option| Some((read::text(&option.id)?, option.label)))
                    .collect(),
            })
            .collect())
    }

    async fn records(
        &self,
        object: PipedriveObject,
        progress: &(dyn Fn(usize) + Send + Sync),
    ) -> Result<(Vec<WireRecord>, Vec<CustomField>), CrmError> {
        let fields = self.custom_fields(object).await?;
        let records = self
            .pages(
                object.path(),
                |start| PipedriveRead::Records { object, start },
                progress,
            )
            .await?;
        Ok((self.reader.decode(object.path(), records), fields))
    }
}

/// The company's Pipedrive subdomain, when it is a plain host label.
fn app_domain(me: &Value) -> Option<String> {
    let domain = read::text(me.pointer("/data/company_domain")?)?;
    domain
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        .then_some(domain)
}

fn snapshot(
    users: Vec<WireUser>,
    organizations: (Vec<WireRecord>, Vec<CustomField>),
    persons: (Vec<WireRecord>, Vec<CustomField>),
    mut pipelines: Vec<WirePipeline>,
    mut stages: Vec<WireStage>,
    deals: (Vec<WireRecord>, Vec<CustomField>),
    app: Option<String>,
) -> Snapshot {
    let link = |object: PipedriveObject, id: &ObjectId| {
        app.as_ref().map(|app| {
            format!(
                "https://{app}.pipedrive.com/{}/{}",
                object.app_path(),
                id.as_str()
            )
        })
    };
    pipelines.sort_by_key(|pipeline| pipeline.order_nr);
    stages.sort_by_key(|stage| stage.order_nr);
    Snapshot {
        account: String::new(),
        owners: users
            .into_iter()
            .map(|user| Owner {
                id: user.id,
                name: user.name,
                email: user.email,
            })
            .collect(),
        companies: organizations
            .0
            .iter()
            .map(|organization| {
                let properties = organization.custom(&organizations.1);
                Company {
                    id: organization.id.clone(),
                    name: organization
                        .text("name")
                        .unwrap_or_else(|| format!("Organization {}", organization.id.as_str())),
                    domain: properties
                        .iter()
                        .find(|property| {
                            WEBSITE_FIELDS.contains(&property.label.to_lowercase().as_str())
                        })
                        .map(|property| property.value.clone()),
                    owner: organization.id_of("owner_id"),
                    url: link(PipedriveObject::Organizations, &organization.id),
                    properties: organization
                        .text("address")
                        .map(|address| Property {
                            label: "Address".into(),
                            value: address,
                        })
                        .into_iter()
                        .chain(properties)
                        .collect(),
                }
            })
            .collect(),
        contacts: persons
            .0
            .iter()
            .map(|person| Contact {
                id: person.id.clone(),
                name: person.text("name"),
                email: person.primary_email(),
                companies: person.id_of("org_id").into_iter().collect(),
                owner: person.id_of("owner_id"),
                url: link(PipedriveObject::Persons, &person.id),
                properties: person.custom(&persons.1),
                do_not_contact: None,
            })
            .collect(),
        pipelines: pipelines
            .into_iter()
            .map(|pipeline| Pipeline {
                stages: stages
                    .iter()
                    .filter(|stage| stage.pipeline_id == pipeline.id)
                    .map(|stage| Stage {
                        id: stage.id.clone(),
                        name: stage.name.clone(),
                    })
                    .collect(),
                id: pipeline.id,
                name: pipeline.name,
            })
            .collect(),
        deals: deals
            .0
            .iter()
            .map(|deal| Deal {
                id: deal.id.clone(),
                name: deal
                    .text("title")
                    .unwrap_or_else(|| format!("Deal {}", deal.id.as_str())),
                pipeline: deal.id_of("pipeline_id"),
                stage: deal.id_of("stage_id"),
                amount: deal.fields.get("value").and_then(read::number),
                currency: deal.text("currency"),
                close_date: deal
                    .text("close_time")
                    .or_else(|| deal.text("expected_close_date")),
                status: deal.text("status"),
                owner: deal.id_of("user_id"),
                companies: deal.id_of("org_id").into_iter().collect(),
                contacts: deal.id_of("person_id").into_iter().collect(),
                url: link(PipedriveObject::Deals, &deal.id),
                properties: deal.custom(&deals.1),
            })
            .collect(),
        warnings: Vec::new(),
    }
}

#[async_trait]
impl<Store: ConnectionStore, Proxy: ConnectedAppProxy> CrmConnections
    for PipedriveConnections<Store, Proxy>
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
            reader: Reader::new(self.0.open(user).await?, "Pipedrive"),
        };
        // The company scopes every record's import key, so it is required;
        // links are a convenience, and without the app domain records have none.
        let me = client.reader.get(&PipedriveRead::Me.url()).await?;
        let company = Snapshot::account_id(
            "Pipedrive",
            me.pointer("/data/company_id").and_then(read::text),
        )?;
        let app = app_domain(&me);
        let users = client.page("users", PipedriveRead::Users).await?;
        let users = client
            .reader
            .decode::<WireUser>("user", users.data.unwrap_or_default());
        let pipelines = client.page("pipelines", PipedriveRead::Pipelines).await?;
        let pipelines = client
            .reader
            .decode::<WirePipeline>("pipeline", pipelines.data.unwrap_or_default());
        let stages = client.page("stages", PipedriveRead::Stages).await?;
        let stages = client
            .reader
            .decode::<WireStage>("stage", stages.data.unwrap_or_default());
        let pipeline_count = pipelines.len();
        let organizations = client
            .records(PipedriveObject::Organizations, &|count| {
                progress(count, pipeline_count)
            })
            .await?;
        let found = organizations.0.len();
        let persons = client
            .records(PipedriveObject::Persons, &|count| {
                progress(found + count, pipeline_count)
            })
            .await?;
        let found = found + persons.0.len();
        let deals = client
            .records(PipedriveObject::Deals, &|count| {
                progress(found + count, pipeline_count)
            })
            .await?;
        let mut snapshot = snapshot(users, organizations, persons, pipelines, stages, deals, app);
        snapshot.account = company;
        snapshot.warnings = client.reader.warnings();
        Ok(snapshot)
    }
}
