//! Databases and their tables in NameSearch. They are not in the search
//! index, so a model looking for "the loan tracker" by name finds nothing
//! and starts listing and guessing. NameSearch matches the query against the
//! names of the databases the person can reach and of their tables, the way
//! it matches a document's name, and returns each hit with the ids the
//! database tools take.

use databases::domain::models::{ListedDatabase, Viewer};
use databases::domain::ports::DatabasesService as _;
use macro_user_id::user_id::MacroUserIdStr;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::types::SearchMatchType;
use crate::tool_context::ToolDatabasesToolContext;

#[cfg(test)]
mod test;

/// Most database results one search returns.
const DATABASE_RESULTS: usize = 10;

/// What to do with a database result.
const NEXT_STEP: &str =
    "DescribeDatabase with this databaseId for its columns, then QueryDatabase.";

/// A database whose name, or one of whose tables' names, matched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseSearchResult {
    /// The database's id, as DescribeDatabase and QueryDatabase take it.
    pub database_id: String,
    /// Its display name.
    pub name: String,
    /// Every table in it, in tab order.
    pub tables: Vec<DatabaseTableResult>,
    /// The tables whose names matched; empty when the database's name did.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matched_tables: Vec<String>,
    /// What to call next.
    pub next: String,
}

/// A table of a database result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseTableResult {
    /// The table's id.
    pub table_id: String,
    /// Its display name.
    pub name: String,
}

/// A database as the search compares it.
pub(super) struct Candidate {
    pub(super) id: String,
    pub(super) name: String,
    /// Each table's id and name, in tab order.
    pub(super) tables: Vec<(String, String)>,
}

impl From<ListedDatabase> for Candidate {
    fn from(listed: ListedDatabase) -> Self {
        Self {
            id: listed.database.id.to_string(),
            name: listed.database.name,
            tables: listed
                .tables
                .into_iter()
                .map(|table| (table.id.to_string(), table.name))
                .collect(),
        }
    }
}

/// Lowercase words, so quotes and punctuation in a query or name never
/// decide a match.
pub(super) fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Whether every term matches a word of `name`: as a prefix when partial,
/// whole when exact.
pub(super) fn name_matches(terms: &[String], name: &str, match_type: SearchMatchType) -> bool {
    if terms.is_empty() {
        return false;
    }
    let name_words = words(name);
    terms.iter().all(|term| {
        name_words.iter().any(|word| match match_type {
            SearchMatchType::Partial => word.starts_with(term.as_str()),
            SearchMatchType::Exact => word == term,
        })
    })
}

/// The databases among `databases`, in the order given, whose name or a
/// table's name matches `query`, at most [`DATABASE_RESULTS`].
pub(super) fn matching(
    databases: Vec<Candidate>,
    query: &str,
    match_type: SearchMatchType,
) -> Vec<DatabaseSearchResult> {
    let terms = words(query);
    databases
        .into_iter()
        .filter_map(|database| {
            let by_name = name_matches(&terms, &database.name, match_type);
            let matched_tables: Vec<String> = database
                .tables
                .iter()
                .filter(|(_, name)| name_matches(&terms, name, match_type))
                .map(|(_, name)| name.clone())
                .collect();
            if !by_name && matched_tables.is_empty() {
                return None;
            }
            Some(DatabaseSearchResult {
                database_id: database.id,
                name: database.name,
                tables: database
                    .tables
                    .into_iter()
                    .map(|(table_id, name)| DatabaseTableResult { table_id, name })
                    .collect(),
                matched_tables: if by_name { Vec::new() } else { matched_tables },
                next: NEXT_STEP.to_owned(),
            })
        })
        .take(DATABASE_RESULTS)
        .collect()
}

/// The person's databases matching `query`. A failed listing is logged and
/// answers none: the rest of the search still stands.
pub(super) async fn search(
    context: &ToolDatabasesToolContext,
    user: &MacroUserIdStr<'static>,
    query: &str,
    match_type: SearchMatchType,
) -> Vec<DatabaseSearchResult> {
    match context
        .service
        .list_databases(Viewer {
            user_id: user.clone(),
            acting_bot: Some(context.actor),
        })
        .await
    {
        Ok(mut databases) => {
            databases.retain(|listed| listed.database.trashed_at.is_none());
            databases.sort_by(|a, b| b.database.created_at.cmp(&a.database.created_at));
            matching(
                databases.into_iter().map(Candidate::from).collect(),
                query,
                match_type,
            )
        }
        Err(error) => {
            tracing::warn!(error = ?error, "name search could not list databases");
            Vec::new()
        }
    }
}
