//! Ask first: the session owner's own say before the AI changes anything
//! (owner decision, 2026-11-20).
//!
//! Each person chooses, for the in-workspace AI acting in a turn they
//! prompted themselves, whether a call that changes things (creates, edits,
//! sends, writes to a connected app, moves money) waits for their card
//! first. It is on unless they turned it off. Reads never ask. Deletes ask
//! whatever the choice ([`super::deletes`]), and a turn somebody else
//! prompted keeps its own holds ([`super::spends_owner_access`]); neither is
//! decided here.
//!
//! This module only says which calls change things. Whether the owner asked
//! to be asked is the [`OwnerAskFirst`](crate::domain::ports::OwnerAskFirst)
//! port's answer, read only for a call this says changes things.

use serde_json::Value;

use super::{MACRO_SERVER_SLUG, reads_only, spends_owner_access};

/// Macro's tool that runs a program. Not itself a change: what the program
/// does is asked about call by call (`approval/program.rs`).
const EXECUTE_CODE: &str = "ExecuteCode";

/// The Macro tool that runs SQL against a workspace database.
const QUERY_DATABASE: &str = "QueryDatabase";

/// SQL statements that only read, by their first word.
const READING_SQL: [&str; 6] = ["SELECT", "WITH", "EXPLAIN", "SHOW", "DESCRIBE", "VALUES"];

/// SQL words that change something wherever they appear. `INTO` catches
/// `SELECT ... INTO`, which creates a table. A statement that starts with
/// any other word (`REPLACE INTO`) is not a read either.
const CHANGING_SQL: [&str; 17] = [
    "INSERT", "UPDATE", "DELETE", "DROP", "ALTER", "CREATE", "TRUNCATE", "MERGE", "GRANT",
    "REVOKE", "COPY", "CALL", "ATTACH", "DETACH", "VACUUM", "INTO", "PRAGMA",
];

/// Every Macro tool that only reads, by exact name (the public MCP registry,
/// 2026-11-06). There is no prefix rule: a tool not listed here, including
/// any added later, is a write until it is classified, so public MCP charges
/// it as one and Ask first asks before it. `QueryDatabase` is listed because
/// it can read; Ask first also reads its SQL ([`changes_things`]).
pub const MACRO_READS: &[&str] = &[
    "CalculateSpreadsheet",
    "ContentSearch",
    "DescribeCodeTools",
    "DescribeDatabase",
    // Lists a connected app's actions; runs none.
    "DescribeConnection",
    // Where a domain's DNS is managed, from public DNS; changes nothing.
    "FindDnsProvider",
    "FindPipelineEntries",
    "GetBookingInsights",
    "GetBookingRescheduleSlots",
    "GetBotWebhooks",
    "GetCompany",
    "GetContact",
    "GetEntityProperties",
    "GetTeamAvailability",
    "GetThread",
    "ListAgents",
    // Lists an app's actions and queries; runs none.
    "ListAppActions",
    "ListApps",
    "ListBookingLinks",
    "ListBookings",
    "ListBots",
    "ListCalendarEvents",
    "ListCalendars",
    "ListCodingAgents",
    "ListCompanies",
    "ListDatabases",
    "ListEntities",
    "ListForms",
    "ListImportEntities",
    "ListInboxes",
    "ListInitiatives",
    "ListLabels",
    "ListNotifications",
    "ListPipelines",
    "ListRoutines",
    "ListScheduledPosts",
    "ListConnections",
    // Lists open CRM review items; answering one is a write.
    "ListCrmReviews",
    // Lists the team's custom connections and what each may do; calls none.
    "ListCustomConnections",
    "ListSkills",
    "ListSocialAccounts",
    "ListTags",
    "ListTeamMembers",
    "ListWorkers",
    "NameSearch",
    "QueryDatabase",
    "ReadActivity",
    "ReadAgentSession",
    "ReadAgentSessionSharing",
    "ReadBookingSettings",
    "ReadCalendarEvent",
    "ReadCallRecord",
    "ReadCanvas",
    "ReadChannelMessageContext",
    "ReadChannelMessages",
    "ReadChannelThread",
    "ReadCodeDocs",
    "ReadContent",
    "ReadDesign",
    "ReadDiscussion",
    "ReadForm",
    "ReadIllustratorDocument",
    "ReadInitiative",
    "ReadInitiativeActivity",
    "ReadMetadata",
    "ReadPhotoshopDocument",
    "ReadPresentation",
    "ReadProject",
    "ReadRoutine",
    // A capture already made; no browser, no network.
    "ReadSiteCapture",
    // A public website's look; signs in to nothing.
    "ReadSiteStyle",
    "ReadSkill",
    "ReadSpreadsheet",
    "ReadWordDocument",
    "RenderCanvas",
    // Returns a link to the approval page; approving is the person's.
    "RequestImportApproval",
    "SearchContacts",
    "SearchSkills",
    "SelfKnowledge",
    // Records a connect link; nothing connects until the person opens it.
    "StartConnection",
    "WebFetch",
    "WebSearch",
];

/// Whether calling `tool` on `server_slug` with `arguments` changes
/// anything, and so waits for an owner who chose Ask first. Fails closed: a
/// tool that is neither listed in [`MACRO_READS`] nor named as a read
/// ([`reads_only`]) changes things.
#[must_use]
pub fn changes_things(server_slug: &str, tool: &str, arguments: &Value) -> bool {
    // A custom or shared server names its own tools: nothing it says makes
    // a call a read, so every call to one changes things.
    if is_custom_server_slug(server_slug) {
        return true;
    }
    if server_slug != MACRO_SERVER_SLUG {
        return !reads_only(tool, None);
    }
    if !spends_owner_access(server_slug, tool) || tool == EXECUTE_CODE {
        return false;
    }
    if tool == QUERY_DATABASE {
        return !sql_reads_only(arguments);
    }
    if tool == super::outward::CALL_CUSTOM_CONNECTION {
        return !super::outward::custom_call_reads(arguments);
    }
    // The in-app AI has tools public MCP does not list (`ListEmails`); their
    // names decide as a connected app's do, failing closed.
    !MACRO_READS.contains(&tool) && !reads_only(tool, None)
}

/// Whether `server_slug` names a custom MCP server (`custom-<key>`) or one
/// a teammate shared (`shared-<key>`), as the proxy names them on a card.
#[must_use]
pub fn is_custom_server_slug(server_slug: &str) -> bool {
    server_slug.starts_with("custom-") || server_slug.starts_with("shared-")
}

/// Whether a `QueryDatabase` call's SQL only reads: every statement starts
/// with a reading word and no changing word appears anywhere. Errs towards
/// asking: a quoted `'update'` asks too, and so does a call with no SQL.
fn sql_reads_only(arguments: &Value) -> bool {
    let Some(sql) = arguments.get("sql").and_then(Value::as_str) else {
        return false;
    };
    let words = |text: &str| -> Vec<String> {
        text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .filter(|word| !word.is_empty())
            .map(str::to_ascii_uppercase)
            .collect()
    };
    let statements: Vec<Vec<String>> = sql
        .split(';')
        .map(words)
        .filter(|statement| !statement.is_empty())
        .collect();
    !statements.is_empty()
        && statements.iter().all(|statement| {
            statement
                .first()
                .is_some_and(|first| READING_SQL.contains(&first.as_str()))
                && !statement
                    .iter()
                    .any(|word| CHANGING_SQL.contains(&word.as_str()))
        })
}
