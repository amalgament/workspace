//! Prospect lists, the searches that fill them, and their rows.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use macro_uuid::Uuid;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A saved list's id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct ListId(pub Uuid);

/// What a list holds.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    JsonSchema,
    strum::Display,
    strum::EnumString,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum ListKind {
    /// Companies (or local businesses).
    Companies,
    /// People.
    People,
}

/// A column every list of its kind has. Names are what people see.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    JsonSchema,
    strum::EnumIter,
)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    /// Company or person name (the title column).
    Name,
    /// A person's job title.
    Title,
    /// A person's employer.
    Company,
    /// Website or company domain.
    Website,
    /// Work email.
    Email,
    /// Phone.
    Phone,
    /// LinkedIn profile or company page.
    Linkedin,
    /// City, region or address.
    Location,
    /// Industry.
    Industry,
    /// Employee count.
    Employees,
    /// Google rating, for local businesses.
    Rating,
    /// Short description.
    Description,
    /// Where the row came from (the provider).
    Source,
    /// When the row was fetched.
    FetchedAt,
}

impl Field {
    /// The column's display name.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Title => "Title",
            Self::Company => "Company",
            Self::Website => "Website",
            Self::Email => "Email",
            Self::Phone => "Phone",
            Self::Linkedin => "LinkedIn",
            Self::Location => "Location",
            Self::Industry => "Industry",
            Self::Employees => "Employees",
            Self::Rating => "Rating",
            Self::Description => "Description",
            Self::Source => "Source",
            Self::FetchedAt => "Fetched at",
        }
    }

    /// The columns a list of `kind` has, in display order. Source and
    /// Fetched at are provenance, kept on every row.
    #[must_use]
    pub const fn columns(kind: ListKind) -> &'static [Self] {
        match kind {
            ListKind::Companies => &[
                Self::Name,
                Self::Website,
                Self::Industry,
                Self::Employees,
                Self::Location,
                Self::Phone,
                Self::Rating,
                Self::Linkedin,
                Self::Description,
                Self::Source,
                Self::FetchedAt,
            ],
            ListKind::People => &[
                Self::Name,
                Self::Title,
                Self::Company,
                Self::Website,
                Self::Email,
                Self::Linkedin,
                Self::Location,
                Self::Source,
                Self::FetchedAt,
            ],
        }
    }
}

/// One row of a list: the fields a provider gave, by column.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Prospect(pub BTreeMap<Field, String>);

impl Prospect {
    /// The value of `field`, if set and not blank.
    #[must_use]
    pub fn get(&self, field: Field) -> Option<&str> {
        self.0
            .get(&field)
            .map(String::as_str)
            .filter(|value| !value.trim().is_empty())
    }

    /// Set `field` when `value` is not blank.
    pub fn set(&mut self, field: Field, value: impl Into<String>) {
        let value = value.into();
        let value = value.trim();
        if !value.is_empty() {
            self.0.insert(field, value.to_owned());
        }
    }

    /// What makes this row the same as another of its kind, for refresh: a
    /// person's LinkedIn profile, a company's domain, or failing those the
    /// name with its company or place, lowercased.
    #[must_use]
    pub fn key(&self, kind: ListKind) -> Option<String> {
        let lower = |value: &str| value.trim().to_lowercase();
        match kind {
            ListKind::People => self.get(Field::Linkedin).map(lower).or_else(|| {
                Some(format!(
                    "{}|{}",
                    lower(self.get(Field::Name)?),
                    lower(self.get(Field::Company).unwrap_or(""))
                ))
            }),
            ListKind::Companies => self.get(Field::Website).and_then(domain_of).or_else(|| {
                Some(format!(
                    "{}|{}",
                    lower(self.get(Field::Name)?),
                    lower(self.get(Field::Location).unwrap_or(""))
                ))
            }),
        }
    }
}

/// The bare domain of a website or URL: `https://www.Acme.com/jobs` is
/// `acme.com`. `None` when there is no host.
#[must_use]
pub fn domain_of(website: &str) -> Option<String> {
    let rest = website.trim();
    let rest = rest.split_once("://").map_or(rest, |(_, after)| after);
    let host = rest.split(['/', '?', '#']).next()?.split('@').next_back()?;
    let host = host.split(':').next()?.trim_end_matches('.').to_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host).to_owned();
    (host.contains('.') && !host.starts_with('.')).then_some(host)
}

/// Companies by industry, place, size and keywords.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CompanyQuery {
    /// Industries, as LinkedIn names them ("Dentists", "Software Development").
    #[serde(default)]
    pub industries: Vec<String>,
    /// Places: a country code ("US") or a city with its country ("Denver, US").
    #[serde(default)]
    pub locations: Vec<String>,
    /// Words the company's description should contain.
    #[serde(default)]
    pub keywords: Vec<String>,
    /// Fewest employees.
    #[serde(default)]
    pub min_employees: Option<u32>,
    /// Most employees.
    #[serde(default)]
    pub max_employees: Option<u32>,
}

/// Local businesses from Google Maps for a search, such as "dentists in
/// Denver, CO".
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LocalQuery {
    /// What and where, as one would type it into Google Maps.
    pub search: String,
    /// Two-letter country code; "us" when omitted.
    #[serde(default)]
    pub country: Option<String>,
}

/// People by title at companies or across a market.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PeopleQuery {
    /// Job titles, any of which matches ("Owner", "Office Manager").
    #[serde(default)]
    pub titles: Vec<String>,
    /// Employers' websites or domains, any of which matches.
    #[serde(default)]
    pub company_domains: Vec<String>,
    /// Where they work: a country code or a city with its country.
    #[serde(default)]
    pub locations: Vec<String>,
}

/// The search a list came from, kept so a refresh reruns it exactly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Recipe {
    /// Companies from a company database.
    Companies {
        /// The filters.
        query: CompanyQuery,
        /// Rows to look for.
        rows: u16,
    },
    /// Local businesses from Google Maps.
    LocalBusinesses {
        /// The search.
        query: LocalQuery,
    },
    /// People.
    People {
        /// The filters.
        query: PeopleQuery,
        /// Rows to look for.
        rows: u16,
    },
}

impl Recipe {
    /// What a list from this recipe holds.
    #[must_use]
    pub const fn kind(&self) -> ListKind {
        match self {
            Self::Companies { .. } | Self::LocalBusinesses { .. } => ListKind::Companies,
            Self::People { .. } => ListKind::People,
        }
    }
}

/// A saved list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProspectList {
    /// The list.
    pub id: ListId,
    /// The workspace it belongs to.
    pub team_id: Uuid,
    /// Its name.
    pub name: String,
    /// What it holds.
    pub kind: ListKind,
    /// The database that holds its rows; it opens in the database views.
    pub database_id: Uuid,
    /// How many rows it has.
    pub rows: u32,
    /// The search it came from.
    pub recipe: Recipe,
    /// When it was made.
    pub created_at: DateTime<Utc>,
    /// When it was last filled or refreshed.
    pub refreshed_at: DateTime<Utc>,
}

/// A row of a list as stored, with its row id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredProspect {
    /// The database row.
    pub row_id: Uuid,
    /// Its fields.
    pub prospect: Prospect,
}

/// A page of a list's rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProspectPage {
    /// The rows.
    pub rows: Vec<StoredProspect>,
    /// Where the next page starts, if there is one.
    pub next: Option<Uuid>,
}

/// Why a run stopped before finding everything it looked for.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    JsonSchema,
    strum::Display,
    strum::EnumString,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum Stopped {
    /// The run reached its spending limit.
    RunLimit,
    /// The workspace reached its daily research limit.
    DayLimit,
    /// No credit left.
    OutOfCredit,
    /// The workspace's monthly spending limit has no room.
    SpendLimit,
    /// The provider had no more results.
    Exhausted,
    /// The data provider refused or could not be reached.
    ProviderFailed,
}

impl Stopped {
    /// What the person is told, in plain words and with no amounts.
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::RunLimit => "Stopped at this run's research limit.",
            Self::DayLimit => {
                "Stopped at the workspace's daily research limit; it resets at midnight UTC."
            }
            Self::OutOfCredit => {
                "Stopped: there isn't enough credit left. Add credits to continue."
            }
            Self::SpendLimit => {
                "Stopped: this workspace has reached its monthly spending limit. An owner can raise it at https://account.amalgament.com/billing."
            }
            Self::Exhausted => "The data source has no more matches.",
            Self::ProviderFailed => {
                "The data source failed partway; what was found so far is saved."
            }
        }
    }
}

/// What a run did. Calls and rows, never credits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunReport {
    /// The research run it was funded on; its entry in the run history.
    pub run_id: Uuid,
    /// The list it filled.
    pub list: ProspectList,
    /// Rows it added.
    pub added: u32,
    /// Rows it found that the list already had.
    pub duplicates: u32,
    /// Data calls it made.
    pub calls: u32,
    /// Why it stopped early, if it did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stopped: Option<Stopped>,
}

/// Who asks: a person in a workspace.
#[derive(Debug, Clone)]
pub struct Caller {
    /// The person.
    pub user: macro_user_id::user_id::MacroUserIdStr<'static>,
    /// Their workspace.
    pub team_id: Uuid,
}

/// Why a prospecting request failed.
#[derive(Debug, thiserror::Error)]
pub enum ProspectingError {
    /// Research is not configured on this deployment.
    #[error("research is not available yet")]
    NotConfigured,
    /// No such list in the caller's workspace.
    #[error("no such list")]
    NotFound,
    /// The request is not one a recipe can run.
    #[error("{0}")]
    Invalid(String),
    /// A run with the requested id is still going (or belongs to another
    /// request): it is not run, or paid for, again.
    #[error("This run is still going; its list fills when it finishes.")]
    RunInProgress,
    /// The person is not billable (not in a paying organization).
    #[error("research is not available for this account")]
    NotBillable,
    /// Storage or funding could not answer. Fail closed.
    #[error("prospecting is unavailable: {0}")]
    Internal(rootcause::Report),
}

/// Which pipeline a CRM send fills.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PipelineChoice {
    /// An existing pipeline.
    Existing {
        /// The pipeline.
        id: Uuid,
    },
    /// A new company pipeline shared with the team.
    New {
        /// Its name.
        name: String,
    },
}

/// What a CRM send did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CrmSent {
    /// Records created.
    pub created: u32,
    /// Records the workspace already had (left as they were).
    pub existing: u32,
    /// Pipeline entries added.
    pub added_to_pipeline: u32,
    /// The pipeline filled, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pipeline_id: Option<Uuid>,
    /// Rows left out: no domain (companies) or no email (people).
    pub skipped: u32,
    /// People left out because the workspace marks their email do not
    /// contact (or holds it as not known to allow contact).
    pub do_not_contact: u32,
}

/// What a run in the history was.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    JsonSchema,
    strum::Display,
    strum::EnumString,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum RunAction {
    /// A new list's first search.
    Find,
    /// A list's search rerun.
    Refresh,
    /// Work emails looked up for a people list.
    Emails,
}

/// Where a run in the history stands.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    JsonSchema,
    strum::Display,
    strum::EnumString,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum RunStatus {
    /// Started; it may be spending.
    Running,
    /// Its funding could not be opened: nothing was spent, and the same
    /// request may run it again.
    Failed,
    /// Paid for and settled; its rows are not saved (yet, or ever).
    Settled,
    /// Paid for and its rows saved.
    Done,
}

/// One run in a workspace's history: what it found and what it charged.
/// Written before the run spends anything, so a repeated request finds it
/// and never pays twice. Shown in the app's run history; the tools never
/// carry it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunRecord {
    /// The research run.
    pub run_id: Uuid,
    /// The list it filled.
    pub list_id: ListId,
    /// The workspace.
    pub team_id: Uuid,
    /// What it was.
    pub action: RunAction,
    /// Where it stands.
    pub status: RunStatus,
    /// Rows it added (or emails it found).
    pub added: u32,
    /// Rows it found that the list already had.
    pub duplicates: u32,
    /// Data calls it made.
    pub calls: u32,
    /// Why it stopped early, if it did.
    pub stopped: Option<Stopped>,
    /// Credits (cents) its settlement charged, read from the billing
    /// ledger; `None` until it is settled (at once, or by recovery).
    pub charged_minor: Option<u64>,
    /// When it started.
    pub started_at: DateTime<Utc>,
    /// When it settled or failed.
    pub finished_at: Option<DateTime<Utc>>,
}

/// The research limits a workspace runs under, and what it spent today.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Limits {
    /// The most one run may spend, in micro-dollars.
    pub run_micros: u64,
    /// The most the workspace may spend on research in a UTC day.
    pub day_micros: u64,
    /// Credits (cents) the workspace's runs charged since midnight UTC.
    pub charged_today_minor: u64,
}

/// What a search may cost before it runs: its worst case, at most the run
/// limit. The charge is what the data source reports, usually less.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Estimate {
    /// Rows it looks for.
    pub rows: u16,
    /// Data calls it makes at most.
    pub calls: u32,
    /// The most it can spend, in micro-dollars.
    pub max_micros: u64,
    /// Whether the run limit caps it (it may stop before finding every row).
    pub capped: bool,
}
