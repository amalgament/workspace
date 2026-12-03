//! Salesforce REST reads: fixed SOQL queries ([`SalesforceQuery`]) and the
//! `nextRecordsUrl` continuations Salesforce returns for them, accepted
//! only when they are query continuations of the same API version.
//!
//! Paths are relative: a Salesforce org lives on its own instance host,
//! which the connected-app proxy resolves from the user's connection.
//!
//! Salesforce has no pipeline object: opportunities move through the org's
//! opportunity stages, so they land in one pipeline with those stages.
//!
//! Docs: <https://developer.salesforce.com/docs/atlas.en-us.api_rest.meta/api_rest/>.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use import_crm::model::{
    Company, Contact, CrmConnections, CrmError, Deal, ObjectId, Owner, Pipeline, ReadOptions,
    Snapshot, Stage,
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

const QUERY_PATH: &str = "/services/data/v60.0/query";
/// The id of the single pipeline opportunities land in.
const OPPORTUNITIES_PIPELINE: &str = "opportunities";

/// Every SOQL query an import may issue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SalesforceQuery {
    /// The org, whose id scopes every record's import key.
    Organization,
    /// Active users.
    Users,
    /// Accounts.
    Accounts,
    /// Contacts.
    Contacts,
    /// Active opportunity stages in order.
    Stages,
    /// Opportunities.
    Opportunities,
    /// Opportunity contact roles, linking opportunities to contacts.
    ContactRoles,
}

impl SalesforceQuery {
    /// What the query lists, for warnings.
    fn kind(self) -> &'static str {
        match self {
            Self::Organization => "organization",
            Self::Users => "users",
            Self::Accounts => "accounts",
            Self::Contacts => "contacts",
            Self::Stages => "stages",
            Self::Opportunities => "opportunities",
            Self::ContactRoles => "contact roles",
        }
    }

    /// The fixed SOQL.
    pub fn soql(self) -> &'static str {
        match self {
            Self::Organization => "SELECT Id FROM Organization",
            Self::Users => "SELECT Id, Name, Email FROM User WHERE IsActive = true",
            Self::Accounts => "SELECT Id, Name, Website, OwnerId, Industry, Type FROM Account",
            Self::Contacts => "SELECT Id, Name, Email, AccountId, OwnerId, Title FROM Contact",
            Self::Stages => {
                "SELECT MasterLabel, SortOrder FROM OpportunityStage WHERE IsActive = true ORDER BY SortOrder"
            }
            Self::Opportunities => {
                "SELECT Id, Name, StageName, Amount, CloseDate, IsClosed, IsWon, OwnerId, AccountId FROM Opportunity"
            }
            Self::ContactRoles => "SELECT OpportunityId, ContactId FROM OpportunityContactRole",
        }
    }

    /// The query's path.
    pub fn url(self) -> String {
        format!("{QUERY_PATH}?q={}", query(self.soql()))
    }
}

/// A `nextRecordsUrl` this client follows: a continuation of a query on the
/// same API version, made only of path characters.
fn continuation(next: &str) -> Option<&str> {
    let rest = next.strip_prefix(QUERY_PATH)?.strip_prefix('/')?;
    (!rest.is_empty() && rest.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'))
        .then_some(next)
}

/// Opens Salesforce snapshots from enabled `salesforce` connections.
pub struct SalesforceConnections<Store, Proxy>(Connections<Store, Proxy>);

impl<Store: ConnectionStore, Proxy: ConnectedAppProxy> SalesforceConnections<Store, Proxy> {
    /// Salesforce budgets API calls per org per day; queries return up to
    /// 2,000 records each, so a snapshot takes few calls. One every 200ms
    /// keeps bursts gentle, and a 429's `Retry-After` holds the account.
    pub fn new(store: Arc<Store>, proxy: Option<Arc<Proxy>>) -> Self {
        Self(Connections::new(
            store,
            proxy,
            "salesforce",
            Duration::from_millis(200),
        ))
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueryPage {
    #[serde(default)]
    records: Vec<Value>,
    #[serde(default)]
    done: bool,
    next_records_url: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct WireUser {
    id: ObjectId,
    name: String,
    email: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct WireAccount {
    id: ObjectId,
    name: Option<String>,
    website: Option<String>,
    owner_id: Option<ObjectId>,
    industry: Option<String>,
    #[serde(rename = "Type")]
    kind: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct WireContact {
    id: ObjectId,
    name: Option<String>,
    email: Option<String>,
    account_id: Option<ObjectId>,
    owner_id: Option<ObjectId>,
    title: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct WireStage {
    master_label: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct WireOpportunity {
    id: ObjectId,
    name: Option<String>,
    stage_name: Option<String>,
    amount: Option<f64>,
    close_date: Option<String>,
    #[serde(default)]
    is_closed: bool,
    #[serde(default)]
    is_won: bool,
    owner_id: Option<ObjectId>,
    account_id: Option<ObjectId>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct WireContactRole {
    opportunity_id: ObjectId,
    contact_id: ObjectId,
}

struct Client<Proxy> {
    reader: Reader<Proxy>,
}

impl<Proxy: ConnectedAppProxy> Client<Proxy> {
    /// Every record a query returns, following its continuations.
    async fn all(
        &self,
        soql: SalesforceQuery,
        progress: &(dyn Fn(usize) + Send + Sync),
    ) -> Result<Vec<Value>, CrmError> {
        let mut items = Vec::new();
        let mut cursors = Cursors::default();
        let mut url = soql.url();
        loop {
            let page: QueryPage = serde_json::from_value(self.reader.get(&url).await?)
                .map_err(|error| CrmError::Decode(format!("Salesforce query page: {error}")))?;
            items.extend(page.records);
            progress(items.len());
            if page.done || self.reader.reached_cap(soql.kind(), &mut items) {
                return Ok(items);
            }
            let next = page
                .next_records_url
                .as_deref()
                .and_then(continuation)
                .ok_or_else(|| {
                    CrmError::Decode(
                        "Salesforce query has more records but no usable next page".into(),
                    )
                })?;
            cursors.follow(next)?;
            url = next.to_owned();
        }
    }

    async fn decoded<T: serde::de::DeserializeOwned>(
        &self,
        soql: SalesforceQuery,
        kind: &str,
        progress: &(dyn Fn(usize) + Send + Sync),
    ) -> Result<Vec<T>, CrmError> {
        Ok(self.reader.decode(kind, self.all(soql, progress).await?))
    }
}

fn property(label: &str, value: Option<String>) -> Option<import_crm::model::Property> {
    let value = value?.trim().to_owned();
    (!value.is_empty()).then(|| import_crm::model::Property {
        label: label.to_owned(),
        value,
    })
}

fn snapshot(
    users: Vec<WireUser>,
    accounts: Vec<WireAccount>,
    contacts: Vec<WireContact>,
    stages: Vec<WireStage>,
    opportunities: Vec<WireOpportunity>,
    roles: Vec<WireContactRole>,
) -> Snapshot {
    let pipeline = ObjectId::parse(OPPORTUNITIES_PIPELINE).expect("a fixed valid id");
    // Stage labels hold spaces, so stages take positional ids.
    let stages: Vec<Stage> = stages
        .into_iter()
        .enumerate()
        .filter_map(|(index, stage)| {
            Some(Stage {
                id: ObjectId::parse(format!("stage-{index}")).ok()?,
                name: stage.master_label,
            })
        })
        .collect();
    let stage_ids: HashMap<String, ObjectId> = stages
        .iter()
        .map(|stage| (stage.name.to_lowercase(), stage.id.clone()))
        .collect();
    let mut people: HashMap<&str, Vec<ObjectId>> = HashMap::new();
    for role in &roles {
        people
            .entry(role.opportunity_id.as_str())
            .or_default()
            .push(role.contact_id.clone());
    }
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
        companies: accounts
            .into_iter()
            .map(|account| Company {
                name: account
                    .name
                    .unwrap_or_else(|| format!("Account {}", account.id.as_str())),
                domain: account.website,
                owner: account.owner_id,
                url: None,
                properties: [
                    property("Industry", account.industry),
                    property("Type", account.kind),
                ]
                .into_iter()
                .flatten()
                .collect(),
                id: account.id,
            })
            .collect(),
        contacts: contacts
            .into_iter()
            .map(|contact| Contact {
                id: contact.id,
                name: contact.name,
                email: contact.email,
                companies: contact.account_id.into_iter().collect(),
                owner: contact.owner_id,
                url: None,
                properties: property("Title", contact.title).into_iter().collect(),
                do_not_contact: None,
            })
            .collect(),
        pipelines: if opportunities.is_empty() {
            Vec::new()
        } else {
            vec![Pipeline {
                id: pipeline.clone(),
                name: "Opportunities".into(),
                stages,
            }]
        },
        deals: opportunities
            .into_iter()
            .map(|opportunity| Deal {
                name: opportunity
                    .name
                    .unwrap_or_else(|| format!("Opportunity {}", opportunity.id.as_str())),
                pipeline: Some(pipeline.clone()),
                stage: opportunity
                    .stage_name
                    .as_ref()
                    .and_then(|stage| stage_ids.get(&stage.to_lowercase()).cloned()),
                amount: opportunity.amount,
                currency: None,
                close_date: opportunity.close_date,
                status: Some(
                    match (opportunity.is_closed, opportunity.is_won) {
                        (true, true) => "won",
                        (true, false) => "lost",
                        (false, _) => "open",
                    }
                    .into(),
                ),
                owner: opportunity.owner_id,
                companies: opportunity.account_id.into_iter().collect(),
                contacts: people
                    .get(opportunity.id.as_str())
                    .cloned()
                    .unwrap_or_default(),
                url: None,
                properties: Vec::new(),
                id: opportunity.id,
            })
            .collect(),
        warnings: Vec::new(),
    }
}

#[async_trait]
impl<Store: ConnectionStore, Proxy: ConnectedAppProxy> CrmConnections
    for SalesforceConnections<Store, Proxy>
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
            reader: Reader::new(self.0.open(user).await?, "Salesforce"),
        };
        let organization = client.all(SalesforceQuery::Organization, &|_| {}).await?;
        let organization = Snapshot::account_id(
            "Salesforce",
            organization
                .first()
                .and_then(|organization| organization.get("Id"))
                .and_then(read::text),
        )?;
        let users = client
            .decoded::<WireUser>(SalesforceQuery::Users, "user", &|_| {})
            .await?;
        let stages = client
            .decoded::<WireStage>(SalesforceQuery::Stages, "stage", &|_| {})
            .await?;
        let accounts = client
            .decoded::<WireAccount>(SalesforceQuery::Accounts, "account", &|count| {
                progress(count, 1)
            })
            .await?;
        let found = accounts.len();
        let contacts = client
            .decoded::<WireContact>(SalesforceQuery::Contacts, "contact", &|count| {
                progress(found + count, 1)
            })
            .await?;
        let found = found + contacts.len();
        let opportunities = client
            .decoded::<WireOpportunity>(SalesforceQuery::Opportunities, "opportunity", &|count| {
                progress(found + count, 1)
            })
            .await?;
        let roles = client
            .decoded::<WireContactRole>(SalesforceQuery::ContactRoles, "contact role", &|_| {})
            .await?;
        let mut snapshot = snapshot(users, accounts, contacts, stages, opportunities, roles);
        snapshot.account = organization;
        snapshot.warnings = client.reader.warnings();
        Ok(snapshot)
    }
}
