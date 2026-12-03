//! Prospecting tools for the internal AI and MCP clients: find companies,
//! local businesses and people into saved lists, refresh them, find work
//! emails, and read lists. Every search spends from the workspace's credits
//! within its limits; no tool ever says what a call or a row costs.

use std::sync::Arc;

use ai_toolset::{
    AsyncTool, AsyncToolCollection, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations,
    ToolCallError, ToolResult,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use macro_uuid::Uuid;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::domain::limits::DEFAULT_RUN_ROWS;
use crate::domain::models::{
    Caller, CompanyQuery, CrmSent, ListId, ListKind, LocalQuery, PeopleQuery, PipelineChoice,
    Prospect, ProspectList, ProspectingError, Recipe, RunReport,
};
use crate::domain::service::ProspectingApi;

#[cfg(test)]
mod test;

/// What the tools call.
#[derive(Clone)]
pub struct ProspectingToolContext {
    /// The prospecting service.
    pub service: Arc<dyn ProspectingApi>,
}

/// The prospecting tools.
#[must_use]
pub fn prospecting_toolset() -> AsyncToolCollection<ProspectingToolContext> {
    AsyncToolCollection::new()
        .add_tool::<FindCompanies, ProspectingToolContext>()
        .add_tool::<FindLocalBusinesses, ProspectingToolContext>()
        .add_tool::<FindPeople, ProspectingToolContext>()
        .add_tool::<FindWorkEmails, ProspectingToolContext>()
        .add_tool::<RefreshProspectList, ProspectingToolContext>()
        .add_tool::<ListProspectLists, ProspectingToolContext>()
        .add_tool::<ReadProspectList, ProspectingToolContext>()
        .add_tool::<SendListToCrm, ProspectingToolContext>()
        .add_tool::<ExportProspectList, ProspectingToolContext>()
}

fn tool_error(error: ProspectingError) -> ToolCallError {
    let description = match &error {
        ProspectingError::NotConfigured => {
            "Prospecting is not available on this workspace yet.".to_owned()
        }
        ProspectingError::NotFound => "No such list in this workspace.".to_owned(),
        ProspectingError::Invalid(message) => message.clone(),
        ProspectingError::RunInProgress => {
            "That run is still going; its list fills when it finishes.".to_owned()
        }
        ProspectingError::NotBillable => {
            "Prospecting needs a workspace with credits; this account has none.".to_owned()
        }
        ProspectingError::Internal(_) => "Prospecting failed; try again shortly.".to_owned(),
    };
    ToolCallError {
        internal_error: anyhow::anyhow!("{error}"),
        description,
    }
}

async fn caller(context: &ProspectingToolContext, request: RequestContext) -> ToolResult<Caller> {
    context
        .service
        .caller(request.user_id)
        .await
        .map_err(tool_error)
}

/// What a search did, for the AI to report: rows and calls, never credits.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    /// The list, which opens as a database.
    pub list: ListSummary,
    /// Rows added this time.
    pub added: u32,
    /// Matches the list already had.
    pub duplicates: u32,
    /// Why it stopped early, in words to pass on, if it did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl From<RunReport> for SearchResult {
    fn from(report: RunReport) -> Self {
        Self {
            list: report.list.into(),
            added: report.added,
            duplicates: report.duplicates,
            note: report.stopped.map(|stopped| stopped.message().to_owned()),
        }
    }
}

/// A list in a listing.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListSummary {
    /// The list's id, for the other prospecting tools.
    pub id: Uuid,
    /// Its name.
    pub name: String,
    /// What it holds.
    pub kind: ListKind,
    /// Its rows.
    pub rows: u32,
    /// The database holding its rows; database tools and views open it.
    pub database_id: Uuid,
    /// When it was last filled or refreshed.
    pub refreshed_at: DateTime<Utc>,
}

impl From<ProspectList> for ListSummary {
    fn from(list: ProspectList) -> Self {
        Self {
            id: list.id.0,
            name: list.name,
            kind: list.kind,
            rows: list.rows,
            database_id: list.database_id,
            refreshed_at: list.refreshed_at,
        }
    }
}

fn rows_or_default(rows: Option<u16>) -> u16 {
    rows.unwrap_or(DEFAULT_RUN_ROWS)
}

/// Find companies by industry, place, size or keywords into a new list.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "FindCompanies",
    description = "Find companies by industry, location, headcount or description keywords and save them as a new prospecting list (a workspace database the team can open). Name at least an industry, a location or a keyword. Spends research credits within the workspace's limits; never tell the user a cost per row or per call. For local shops and practices (dentists, plumbers, restaurants) prefer FindLocalBusinesses."
)]
pub struct FindCompanies {
    /// The new list's name.
    pub list_name: String,
    /// Industries as LinkedIn names them, e.g. "Dentists", "Software Development".
    #[serde(default)]
    pub industries: Vec<String>,
    /// Locations: a two-letter country code ("US") or a city with its country ("Denver, US").
    #[serde(default)]
    pub locations: Vec<String>,
    /// Words the company description should contain.
    #[serde(default)]
    pub keywords: Vec<String>,
    /// Fewest employees.
    pub min_employees: Option<u32>,
    /// Most employees.
    pub max_employees: Option<u32>,
    /// How many companies to find, 1 to 500 (100 when omitted).
    pub rows: Option<u16>,
}

/// Find local businesses on Google Maps into a new list.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "FindLocalBusinesses",
    description = "Find local businesses from Google Maps, with address, phone, website and rating, and save them as a new prospecting list. One search returns about 20 places; run more searches (other neighborhoods or wordings) for more. Spends research credits within the workspace's limits."
)]
pub struct FindLocalBusinesses {
    /// The new list's name.
    pub list_name: String,
    /// What and where, as typed into Google Maps: "dentists in Denver, CO".
    pub search: String,
    /// Two-letter country code; "us" when omitted.
    pub country: Option<String>,
}

/// Find people by title at companies or across a market into a new list.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "FindPeople",
    description = "Find people by job title, employer website or location and save them as a new prospecting list with name, title, company and LinkedIn profile. Name at least a title or a company website. Emails are not included; run FindWorkEmails on the list next. Spends research credits within the workspace's limits."
)]
pub struct FindPeople {
    /// The new list's name.
    pub list_name: String,
    /// Job titles, any of which matches: "Owner", "Office Manager".
    #[serde(default)]
    pub titles: Vec<String>,
    /// Employers' websites or domains: "acme.com".
    #[serde(default)]
    pub company_domains: Vec<String>,
    /// Where they work: a country code or a city with its country.
    #[serde(default)]
    pub locations: Vec<String>,
    /// How many people to find, 1 to 500 (100 when omitted).
    pub rows: Option<u16>,
}

/// Find work emails for people in a list.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "FindWorkEmails",
    description = "Find verified work emails for people in a prospecting list who have a LinkedIn profile and no email yet, and write them into the list. Many people have none to find. Spends research credits within the workspace's limits."
)]
pub struct FindWorkEmails {
    /// The people list.
    pub list_id: Uuid,
    /// Look up at most this many people, 1 to 500 (100 when omitted).
    pub max_people: Option<u16>,
}

/// Rerun a list's search for new matches.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "RefreshProspectList",
    description = "Rerun a prospecting list's saved search and add only matches the list does not have yet. Spends research credits within the workspace's limits. To refresh a list on a schedule, create a routine (CreateRoutine) whose step runs this tool for the list."
)]
pub struct RefreshProspectList {
    /// The list.
    pub list_id: Uuid,
}

/// The workspace's prospecting lists.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[schemars(
    title = "ListProspectLists",
    description = "List the workspace's saved prospecting lists: id, name, kind, rows and when each was last refreshed."
)]
pub struct ListProspectLists {}

/// A page of a list's rows.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "ReadProspectList",
    description = "Read a prospecting list's rows, a page at a time. Pass `after` from the previous page to continue."
)]
pub struct ReadProspectList {
    /// The list.
    pub list_id: Uuid,
    /// Continue after this row.
    pub after: Option<Uuid>,
    /// Rows to read, 1 to 200 (50 when omitted).
    pub limit: Option<u16>,
}

/// Lists, compact.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ListsResult {
    /// The lists, newest first.
    pub lists: Vec<ListSummary>,
}

/// A page of rows.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RowsResult {
    /// The list.
    pub list: ListSummary,
    /// The rows.
    pub rows: Vec<ListRow>,
    /// Pass as `after` for the next page, when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<Uuid>,
}

/// One row.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListRow {
    /// The database row.
    pub row_id: Uuid,
    /// Its fields.
    pub fields: Prospect,
}

const SEARCH: ToolAnnotations = ToolAnnotations::additive("Find prospects").with_open_world();

impl ToolAnnotated for FindCompanies {
    const ANNOTATIONS: ToolAnnotations = SEARCH;
}
impl ToolAnnotated for FindLocalBusinesses {
    const ANNOTATIONS: ToolAnnotations = SEARCH;
}
impl ToolAnnotated for FindPeople {
    const ANNOTATIONS: ToolAnnotations = SEARCH;
}
impl ToolAnnotated for FindWorkEmails {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::additive("Find work emails").with_open_world();
}
impl ToolAnnotated for RefreshProspectList {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::additive("Refresh a prospect list").with_open_world();
}
impl ToolAnnotated for ListProspectLists {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::read_only("List prospect lists").with_idempotent();
}
impl ToolAnnotated for ReadProspectList {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::read_only("Read a prospect list").with_idempotent();
}

#[async_trait]
impl AsyncTool<ProspectingToolContext> for FindCompanies {
    type Output = SearchResult;
    async fn call(
        &self,
        context: ServiceContext<ProspectingToolContext>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let caller = caller(&context, request).await?;
        let recipe = Recipe::Companies {
            query: CompanyQuery {
                industries: self.industries.clone(),
                locations: self.locations.clone(),
                keywords: self.keywords.clone(),
                min_employees: self.min_employees,
                max_employees: self.max_employees,
            },
            rows: rows_or_default(self.rows),
        };
        context
            .service
            .find(&caller, &self.list_name, recipe, None)
            .await
            .map(Into::into)
            .map_err(tool_error)
    }
}

#[async_trait]
impl AsyncTool<ProspectingToolContext> for FindLocalBusinesses {
    type Output = SearchResult;
    async fn call(
        &self,
        context: ServiceContext<ProspectingToolContext>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let caller = caller(&context, request).await?;
        let recipe = Recipe::LocalBusinesses {
            query: LocalQuery {
                search: self.search.clone(),
                country: self.country.clone(),
            },
        };
        context
            .service
            .find(&caller, &self.list_name, recipe, None)
            .await
            .map(Into::into)
            .map_err(tool_error)
    }
}

#[async_trait]
impl AsyncTool<ProspectingToolContext> for FindPeople {
    type Output = SearchResult;
    async fn call(
        &self,
        context: ServiceContext<ProspectingToolContext>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let caller = caller(&context, request).await?;
        let recipe = Recipe::People {
            query: PeopleQuery {
                titles: self.titles.clone(),
                company_domains: self.company_domains.clone(),
                locations: self.locations.clone(),
            },
            rows: rows_or_default(self.rows),
        };
        context
            .service
            .find(&caller, &self.list_name, recipe, None)
            .await
            .map(Into::into)
            .map_err(tool_error)
    }
}

#[async_trait]
impl AsyncTool<ProspectingToolContext> for FindWorkEmails {
    type Output = SearchResult;
    async fn call(
        &self,
        context: ServiceContext<ProspectingToolContext>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let caller = caller(&context, request).await?;
        context
            .service
            .enrich_emails(
                &caller,
                ListId(self.list_id),
                rows_or_default(self.max_people),
                None,
            )
            .await
            .map(Into::into)
            .map_err(tool_error)
    }
}

#[async_trait]
impl AsyncTool<ProspectingToolContext> for RefreshProspectList {
    type Output = SearchResult;
    async fn call(
        &self,
        context: ServiceContext<ProspectingToolContext>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let caller = caller(&context, request).await?;
        context
            .service
            .refresh(&caller, ListId(self.list_id), None)
            .await
            .map(Into::into)
            .map_err(tool_error)
    }
}

#[async_trait]
impl AsyncTool<ProspectingToolContext> for ListProspectLists {
    type Output = ListsResult;
    async fn call(
        &self,
        context: ServiceContext<ProspectingToolContext>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let caller = caller(&context, request).await?;
        let lists = context.service.lists(&caller).await.map_err(tool_error)?;
        Ok(ListsResult {
            lists: lists.into_iter().map(Into::into).collect(),
        })
    }
}

#[async_trait]
impl AsyncTool<ProspectingToolContext> for ReadProspectList {
    type Output = RowsResult;
    async fn call(
        &self,
        context: ServiceContext<ProspectingToolContext>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let caller = caller(&context, request).await?;
        let (list, page) = context
            .service
            .rows(
                &caller,
                ListId(self.list_id),
                self.after,
                self.limit.unwrap_or(50),
            )
            .await
            .map_err(tool_error)?;
        Ok(RowsResult {
            list: list.into(),
            rows: page
                .rows
                .into_iter()
                .map(|row| ListRow {
                    row_id: row.row_id,
                    fields: row.prospect,
                })
                .collect(),
            next: page.next,
        })
    }
}

/// Send a list to the CRM.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "SendListToCrm",
    description = "Send a prospecting list's rows to the CRM. Companies are matched by website domain and people by email: records the workspace already has are left as they are, new ones are created. Optionally put them in a pipeline (an existing one by id, or a new company pipeline by name) at a stage. People need an existing people pipeline. Rows without a domain (companies) or an email (people) are skipped; run FindWorkEmails first for people. People the workspace marks do not contact are left out and counted in doNotContact."
)]
pub struct SendListToCrm {
    /// The list.
    pub list_id: Uuid,
    /// An existing pipeline to add them to.
    pub pipeline_id: Option<Uuid>,
    /// Or a new company pipeline, by name.
    pub new_pipeline_name: Option<String>,
    /// The pipeline stage to put them at, by its name.
    pub stage: Option<String>,
}

/// Save a list as a CSV file.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "ExportProspectList",
    description = "Save a prospecting list as a CSV file in the user's files and return the file's id. To email the list, attach that file to a draft (CreateDraft); to share it, mention the list's database or the file in a channel (SendChannelMessage)."
)]
pub struct ExportProspectList {
    /// The list.
    pub list_id: Uuid,
}

/// The saved file.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExportResult {
    /// The CSV document.
    pub document_id: Uuid,
}

impl ToolAnnotated for SendListToCrm {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::additive("Send a list to the CRM");
}
impl ToolAnnotated for ExportProspectList {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::additive("Export a list as CSV");
}

#[async_trait]
impl AsyncTool<ProspectingToolContext> for SendListToCrm {
    type Output = CrmSent;
    async fn call(
        &self,
        context: ServiceContext<ProspectingToolContext>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let caller = caller(&context, request).await?;
        let pipeline = match (
            self.pipeline_id,
            self.new_pipeline_name.as_deref().map(str::trim),
        ) {
            (Some(id), _) => Some(PipelineChoice::Existing { id }),
            (None, Some(name)) if !name.is_empty() => Some(PipelineChoice::New {
                name: name.to_owned(),
            }),
            _ => None,
        };
        context
            .service
            .send_to_crm(&caller, ListId(self.list_id), pipeline, self.stage.clone())
            .await
            .map_err(tool_error)
    }
}

#[async_trait]
impl AsyncTool<ProspectingToolContext> for ExportProspectList {
    type Output = ExportResult;
    async fn call(
        &self,
        context: ServiceContext<ProspectingToolContext>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let caller = caller(&context, request).await?;
        context
            .service
            .export_csv(&caller, ListId(self.list_id))
            .await
            .map(|document_id| ExportResult { document_id })
            .map_err(tool_error)
    }
}
