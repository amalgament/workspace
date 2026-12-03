//! What a published app may do, and the judgement of each visitor call.
//!
//! A visitor controls the page, so nothing the page sends is trusted: a
//! publication may run only the named queries its owner ticked (fixed in the
//! version), add rows only to the tables and columns its owner chose, and
//! reach no one's personal records. Workspace AI is never used (owner
//! decision 2026-11-19): AI only on the business's own key. Outside actions
//! are not representable here at all.

#[cfg(test)]
mod test;

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use workspace_apps::domain::models::{AppManifest, DeclaredDatabase, NamedQuery};
use workspace_query::RecordSource;

/// The most named queries one publication may run.
pub const MAX_QUERIES: usize = 20;
/// The most tables one publication may add rows to.
pub const MAX_INSERT_TABLES: usize = 10;
/// The most columns a visitor may fill in one table (named in
/// [`PublishError::InsertColumns`]).
pub const MAX_INSERT_COLUMNS: usize = 50;
/// The most AI calls a day a business may allow on its own key (named in
/// [`PublishError::AiCap`]).
pub const MAX_DAILY_AI_CALLS: u32 = 10_000;

/// Who may open a published app.
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Audience {
    /// Anyone with the link.
    Public,
    /// Listed email addresses, each proved with a one-time code. No longer
    /// offered: publishing refuses it, and only publications stored before
    /// apps went public only carry it.
    Invite,
}

/// AI for a published app. Never the workspace's credits or gateway.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AiAccess {
    /// No AI.
    Off,
    /// The business's own provider key, stored encrypted and used only
    /// server-side, at most `daily_calls` calls a day for this publication.
    #[serde(rename_all = "camelCase")]
    OwnKey {
        /// The stored key.
        key_id: Uuid,
        /// The publication's daily cap on that key.
        daily_calls: u32,
    },
}

/// Rows a visitor may add to one table: insert only, these columns only.
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsertGrant {
    /// The database.
    pub database_id: Uuid,
    /// The table.
    pub table_id: Uuid,
    /// The column names a visitor may fill.
    pub columns: BTreeSet<String>,
}

/// What the owner asks to publish, from the Publish card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublishRequest {
    /// Who may open it.
    pub audience: Audience,
    /// The version's named queries visitors may run, by name.
    pub queries: BTreeSet<String>,
    /// The tables visitors may add rows to.
    pub inserts: Vec<InsertGrant>,
    /// AI, if any.
    pub ai: AiAccess,
}

/// What a publication holds: exactly what its owner approved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicationPolicy {
    /// Who may open it.
    pub audience: Audience,
    /// The named queries visitors may run.
    pub queries: BTreeSet<String>,
    /// The tables visitors may add rows to.
    pub inserts: Vec<InsertGrant>,
    /// AI, if any.
    pub ai: AiAccess,
}

/// A manifest right that reaches a person's own records. In the workspace
/// it reads or writes the viewer's; a visitor has none, and the owner's
/// would leak.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PersonalRight {
    /// Reading contacts.
    Contacts,
    /// Reading companies.
    Companies,
    /// Reading tasks.
    Tasks,
    /// Creating tasks.
    CreateTasks,
    /// Named queries over documents.
    Documents,
    /// Named queries over projects.
    Projects,
}

/// A manifest right that is not personal but that a published app still
/// can't hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WithheldRight {
    /// Creating documents (`createDocument`): it would write workspace items
    /// for strangers.
    CreateDocuments,
    /// Showing workspace files (`showFile`). Allowed later only for files
    /// the owner marks public; that read path is not built, so refused.
    Files,
}

/// What a manifest holds that publishing has to judge, split by how.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManifestRights {
    /// Rights that reach personal records; any one blocks publishing.
    pub personal: Vec<PersonalRight>,
    /// Other rights a published app can't hold; any one blocks publishing.
    pub withheld: Vec<WithheldRight>,
    /// Whether the app shows images from outside hosts, which can carry
    /// what it reads to those hosts.
    pub image_hosts: bool,
}

/// Why a version cannot be published as asked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PublishError {
    /// The version reaches personal records, so it needs a version without
    /// them before it can be published.
    #[error("{}", personal_words(.0))]
    PersonalData(Vec<PersonalRight>),
    /// A ticked query is not one of the version's named queries.
    #[error("the version has no query named {0}")]
    UnknownQuery(String),
    /// A ticked query reads something other than a table the version
    /// declares it reads.
    #[error("the query {0} reads more than a declared table, so it can't be published")]
    QueryNotOnDeclaredTable(String),
    /// A ticked query filters by the viewer, which a visitor is not.
    #[error("the query {0} depends on who is viewing, so it can't be published")]
    QueryDependsOnViewer(String),
    /// An insert names a table the version does not declare it writes.
    #[error("the version does not write to that table")]
    InsertNotDeclared,
    /// An insert has no columns, too many, or names one twice.
    #[error("choose between 1 and 50 columns visitors may fill")]
    InsertColumns,
    /// The same table is granted twice.
    #[error("each table can be granted once")]
    DuplicateInsert,
    /// Too many queries or tables.
    #[error("too many queries or tables for one publication")]
    TooMany,
    /// The AI cap is zero or past the limit.
    #[error("the daily AI cap must be between 1 and 10,000")]
    AiCap,
    /// The version holds a right a published app can't hold.
    #[error("{}", withheld_words(.0))]
    Withheld(Vec<WithheldRight>),
    /// An invite-only publication runs queries and shows images from
    /// outside hosts, which could carry what it reads to those hosts.
    #[error("an invite-only app that shows images from other sites can't run queries")]
    ImageHostsWithInviteQueries,
}

impl PersonalRight {
    /// What the app does with people's own records, in plain words.
    pub fn words(self) -> &'static str {
        match self {
            Self::Contacts => "reads your CRM contacts",
            Self::Companies => "reads your CRM companies",
            Self::Tasks => "reads your tasks",
            Self::CreateTasks => "creates tasks",
            Self::Documents => "reads your documents",
            Self::Projects => "reads your projects",
        }
    }
}

impl WithheldRight {
    /// What the app does that a published app can't, in plain words.
    pub fn words(self) -> &'static str {
        match self {
            Self::CreateDocuments => "creates documents",
            Self::Files => "shows files from the workspace",
        }
    }
}

/// `a`, `a and b`, `a, b and c`.
fn joined(parts: &[&str]) -> String {
    match parts {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// Why a version that reaches people's own records can't be published, in
/// words an owner reads at once, never the right names.
pub fn personal_words(rights: &[PersonalRight]) -> String {
    let parts: Vec<&str> = rights.iter().map(|right| right.words()).collect();
    format!(
        "This app can't be published because it {}. Those only work for someone signed in to \
         your workspace, and visitors are not. Make a version without them to publish it.",
        joined(&parts)
    )
}

/// Why a version holding a withheld right can't be published yet.
pub fn withheld_words(rights: &[WithheldRight]) -> String {
    let parts: Vec<&str> = rights.iter().map(|right| right.words()).collect();
    format!(
        "This app can't be published yet because it {}, which a published app can't do. \
         Make a version without it to publish it.",
        joined(&parts)
    )
}

/// The rights of a manifest that publishing judges.
///
/// The manifest is taken apart field by field, with no rest pattern: a right
/// added to `AppManifest` stops this crate compiling until someone decides
/// what a published app does with it, so a new right is never published by
/// accident.
pub fn manifest_rights(manifest: &AppManifest) -> ManifestRights {
    let AppManifest {
        // Judged per ticked query and insert in `policy_for`.
        reads: _,
        writes: _,
        contacts,
        companies,
        tasks,
        create_tasks,
        documents,
        projects,
        files,
        image_hosts,
        // They don't block publishing, but visitors don't get them: the
        // published runtime does not offer download, print or copyText yet,
        // so those calls reject with code 'not_available', and the owner is
        // told before publishing (`visitor_reach`).
        downloads: _,
        print: _,
        clipboard: _,
        create_documents,
        // The cell shape readRows hands the code; not a right, carried as is.
        cells: _,
        // Named actions write only declared tables, so they are not rights;
        // visitors run only a row add the inserts grant (`visitor_actions`),
        // and `visitor_reach` tells the owner about the rest.
        actions: _,
        // A site's addresses and titles; the published runtime serves them.
        pages: _,
    } = manifest;
    let personal = [
        (*contacts, PersonalRight::Contacts),
        (*companies, PersonalRight::Companies),
        (*tasks, PersonalRight::Tasks),
        (*create_tasks, PersonalRight::CreateTasks),
        (*documents, PersonalRight::Documents),
        (*projects, PersonalRight::Projects),
    ]
    .into_iter()
    .filter_map(|(set, right)| set.then_some(right))
    .collect();
    let withheld = [
        (*create_documents, WithheldRight::CreateDocuments),
        (!files.is_empty(), WithheldRight::Files),
    ]
    .into_iter()
    .filter_map(|(set, right)| set.then_some(right))
    .collect();
    ManifestRights {
        personal,
        withheld,
        image_hosts: !image_hosts.is_empty(),
    }
}

/// The rights of a manifest that reach personal records, in a fixed order.
pub fn personal_rights(manifest: &AppManifest) -> Vec<PersonalRight> {
    manifest_rights(manifest).personal
}

fn declares_table(declared: &[DeclaredDatabase], table_id: Uuid) -> bool {
    declared
        .iter()
        .any(|database| database.table_ids.contains(&table_id))
}

fn declares_in(declared: &[DeclaredDatabase], database_id: Uuid, table_id: Uuid) -> bool {
    declared.iter().any(|database| {
        database.database_id == database_id && database.table_ids.contains(&table_id)
    })
}

/// Check one ticked query against the version.
fn check_query(
    name: &str,
    manifest: &AppManifest,
    queries: &[NamedQuery],
) -> Result<(), PublishError> {
    let query = queries
        .iter()
        .find(|query| query.name == name)
        .ok_or_else(|| PublishError::UnknownQuery(name.to_owned()))?;
    let RecordSource::DatabaseRows { table_id } = &query.query.source else {
        return Err(PublishError::QueryNotOnDeclaredTable(name.to_owned()));
    };
    if !declares_table(&manifest.reads, *table_id) {
        return Err(PublishError::QueryNotOnDeclaredTable(name.to_owned()));
    }
    if query.query.filters.assigned_to_me {
        return Err(PublishError::QueryDependsOnViewer(name.to_owned()));
    }
    Ok(())
}

fn check_insert(grant: &InsertGrant, manifest: &AppManifest) -> Result<(), PublishError> {
    if !declares_in(&manifest.writes, grant.database_id, grant.table_id) {
        return Err(PublishError::InsertNotDeclared);
    }
    if grant.columns.is_empty()
        || grant.columns.len() > MAX_INSERT_COLUMNS
        || grant.columns.iter().any(|column| column.trim().is_empty())
    {
        return Err(PublishError::InsertColumns);
    }
    Ok(())
}

/// The policy for publishing a version as asked, or why it can't be.
pub fn policy_for(
    manifest: &AppManifest,
    queries: &[NamedQuery],
    request: PublishRequest,
) -> Result<PublicationPolicy, PublishError> {
    let rights = manifest_rights(manifest);
    if !rights.personal.is_empty() {
        return Err(PublishError::PersonalData(rights.personal));
    }
    if !rights.withheld.is_empty() {
        return Err(PublishError::Withheld(rights.withheld));
    }
    if request.queries.len() > MAX_QUERIES || request.inserts.len() > MAX_INSERT_TABLES {
        return Err(PublishError::TooMany);
    }
    // Nothing ticked is a static page: it publishes with no data at all.
    for name in &request.queries {
        check_query(name, manifest, queries)?;
    }
    let mut tables = BTreeSet::new();
    for grant in &request.inserts {
        check_insert(grant, manifest)?;
        if !tables.insert((grant.database_id, grant.table_id)) {
            return Err(PublishError::DuplicateInsert);
        }
    }
    // An image URL can carry read data to a third-party host. Anyone may
    // read a public app's data anyway, so only invite-only apps that read
    // are refused.
    if rights.image_hosts && request.audience == Audience::Invite && !request.queries.is_empty() {
        return Err(PublishError::ImageHostsWithInviteQueries);
    }
    if let AiAccess::OwnKey { daily_calls, .. } = request.ai
        && !(1..=MAX_DAILY_AI_CALLS).contains(&daily_calls)
    {
        return Err(PublishError::AiCap);
    }
    Ok(PublicationPolicy {
        audience: request.audience,
        queries: request.queries,
        inserts: request.inserts,
        ai: request.ai,
    })
}

/// One call a visitor's page makes, as the publication sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VisitorCall {
    /// Run a named query.
    RunQuery {
        /// Its name.
        name: String,
    },
    /// Add a row with these columns filled.
    AddRow {
        /// The database.
        database_id: Uuid,
        /// The table.
        table_id: Uuid,
        /// The columns the row fills.
        columns: BTreeSet<String>,
    },
    /// Change an existing row.
    UpdateRow,
    /// A SELECT the page wrote itself.
    ReadRowsSql,
    /// Read or write a person's own records (contacts, companies, tasks).
    PersonalData,
    /// Ask AI.
    Ai,
    /// Act in an app outside the workspace.
    OutsideAction,
}

/// Why a visitor call is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    /// The publication does not hold this.
    #[error("this published app can't do that")]
    NotPublished,
    /// The row fills a column visitors may not fill.
    #[error("that field can't be filled here")]
    Column,
    /// AI is off for this publication.
    #[error("AI is not available here")]
    NoAi,
}

/// What an authorized AI call must use: the business's own key, under the
/// publication's cap. Never the workspace's credits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permit {
    /// A data call within the policy.
    Data,
    /// An AI call on this key, counted against this cap.
    AiOnOwnKey {
        /// The stored key.
        key_id: Uuid,
        /// The publication's daily cap on it.
        daily_calls: u32,
    },
}

/// Judge one visitor call against the publication's policy.
pub fn authorize(policy: &PublicationPolicy, call: &VisitorCall) -> Result<Permit, Refusal> {
    match call {
        VisitorCall::RunQuery { name } => {
            if policy.queries.contains(name) {
                Ok(Permit::Data)
            } else {
                Err(Refusal::NotPublished)
            }
        }
        VisitorCall::AddRow {
            database_id,
            table_id,
            columns,
        } => {
            let grant = policy
                .inserts
                .iter()
                .find(|grant| grant.database_id == *database_id && grant.table_id == *table_id)
                .ok_or(Refusal::NotPublished)?;
            if columns.is_empty() || !columns.is_subset(&grant.columns) {
                return Err(Refusal::Column);
            }
            Ok(Permit::Data)
        }
        VisitorCall::Ai => match policy.ai {
            AiAccess::Off => Err(Refusal::NoAi),
            AiAccess::OwnKey {
                key_id,
                daily_calls,
            } => Ok(Permit::AiOnOwnKey {
                key_id,
                daily_calls,
            }),
        },
        VisitorCall::UpdateRow
        | VisitorCall::ReadRowsSql
        | VisitorCall::PersonalData
        | VisitorCall::OutsideAction => Err(Refusal::NotPublished),
    }
}
