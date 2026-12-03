//! Telling a connected app's reads from its writes.

/// Words in a connected app's tool name that say it only looks something up.
const READ_WORDS: &str = "\
    get list search read fetch find retrieve describe query lookup view show count";

/// Words in a tool name that say it may change something. One of them makes
/// the tool a write even beside a read word (`get_or_create_label`).
const WRITE_WORDS: &str = "\
    create update delete remove add send post put patch set edit write upload move merge \
    archive unarchive star unstar fork invite transfer close reopen approve reject dismiss \
    cancel submit run trigger execute dispatch rename assign unassign lock unlock publish \
    deploy revoke grant enable disable install uninstall follow unfollow block unblock mark \
    sync import copy restore trash replace insert append reply comment react share subscribe \
    unsubscribe save apply accept toggle modify push";

/// Whether a connected app's `tool` only reads. Its own MCP annotations
/// decide when it has them: `destructiveHint: true` is a write, otherwise
/// `readOnlyHint` says. Without one, its name decides, failing closed: a read
/// word and no write word (`github_get_a_repository`, `list_issues`); a name
/// that says neither is a write. Used only to spare a second card for a read
/// on an app the owner already approved in the same turn.
#[must_use]
pub fn reads_only(tool: &str, annotations: Option<&serde_json::Value>) -> bool {
    if let Some(annotations) = annotations {
        let hint = |name: &str| annotations.get(name).and_then(serde_json::Value::as_bool);
        if hint("destructiveHint") == Some(true) {
            return false;
        }
        if let Some(read_only) = hint("readOnlyHint") {
            return read_only;
        }
    }

    let mut words = Vec::new();
    let mut word = String::new();
    let mut previous_lower = false;
    for character in tool.chars() {
        let boundary = !character.is_ascii_alphanumeric()
            || (character.is_ascii_uppercase() && previous_lower);
        if boundary && !word.is_empty() {
            words.push(std::mem::take(&mut word));
        }
        if character.is_ascii_alphanumeric() {
            word.push(character.to_ascii_lowercase());
        }
        previous_lower = character.is_ascii_lowercase() || character.is_ascii_digit();
    }
    if !word.is_empty() {
        words.push(word);
    }

    let names = |list: &str, word: &str| list.split_whitespace().any(|listed| listed == word);
    let writes = words.iter().any(|word| names(WRITE_WORDS, word));
    let reads = words.iter().any(|word| names(READ_WORDS, word));
    reads && !writes
}

/// A connected app's tools that only look something up, by app (the
/// server slug) and exact action name (lowercase, `-` as `_`). Nothing else
/// is a read for [`known_read`]: an unlisted action, or a listed name on
/// another app, needs the person's approval. Add a pair here only once
/// that provider documents the action as a lookup.
const KNOWN_READS: &[(&str, &str)] = &[
    ("datadog", "list_monitors"),
    ("datadog", "get_monitor"),
    ("github", "github_get_a_repository"),
    ("github", "github_get_the_authenticated_user"),
    (
        "github",
        "github_list_repositories_for_the_authenticated_user",
    ),
    ("github", "github_list_repository_issues"),
    ("github", "github_get_an_issue"),
    ("github", "github_list_pull_requests"),
    ("github", "github_get_a_pull_request"),
    ("github", "github_get_repository_content"),
    ("github", "github_search_repositories"),
    ("github", "github_search_issues_and_pull_requests"),
    ("github", "get_me"),
    ("github", "get_issue"),
    ("linear", "get_issue"),
    ("github", "list_issues"),
    ("linear", "list_issues"),
    ("github", "search_issues"),
    ("github", "get_pull_request"),
    ("github", "list_pull_requests"),
    ("github", "get_file_contents"),
    ("github", "search_repositories"),
    ("github", "search_code"),
    ("github", "list_commits"),
    ("linear", "linear_list_projects"),
    ("linear", "linear_list_issues"),
    ("linear", "linear_get_issue"),
    ("linear", "linear_list_teams"),
    ("linear", "list_projects"),
    ("linear", "list_teams"),
    ("linear", "list_users"),
    ("gmail", "gmail_fetch_emails"),
    ("gmail", "gmail_fetch_message_by_message_id"),
    ("gmail", "gmail_list_threads"),
    ("gmail", "gmail_list_labels"),
    ("gmail", "gmail_get_profile"),
    ("googlecalendar", "googlecalendar_events_list"),
    ("googlecalendar", "googlecalendar_find_event"),
    ("googlecalendar", "googlecalendar_list_calendars"),
    ("googledrive", "googledrive_find_file"),
    ("googledrive", "googledrive_list_files"),
    ("googlesheets", "googlesheets_batch_get"),
    ("slack", "slack_list_all_channels"),
    ("slack", "slack_fetch_conversation_history"),
    ("slack", "slack_search_messages"),
    ("slack", "slack_find_users"),
    ("gohighlevel", "gohighlevel_get_contacts"),
    ("gohighlevel", "gohighlevel_get_contact"),
    ("gohighlevel", "gohighlevel_search_contacts"),
    ("gohighlevel", "gohighlevel_get_opportunities"),
    ("gohighlevel", "gohighlevel_get_calendars"),
    ("notion", "notion_search"),
    ("notion", "notion_fetch"),
    ("notion", "notion_fetch_database"),
    ("notion", "notion_get_page"),
    ("notion", "notion_query_database"),
];

/// Whether `tool` on the connected app `server_slug` is one we know only reads
/// ([`KNOWN_READS`]). Its own annotations can only make it a write
/// (`destructiveHint: true` or `readOnlyHint: false`); its name or a
/// `readOnlyHint: true` never make an unlisted tool a read. Fails closed.
#[must_use]
pub fn known_read(server_slug: &str, tool: &str, annotations: Option<&serde_json::Value>) -> bool {
    let hint = |name: &str| {
        annotations
            .and_then(|annotations| annotations.get(name))
            .and_then(serde_json::Value::as_bool)
    };
    if hint("destructiveHint") == Some(true) || hint("readOnlyHint") == Some(false) {
        return false;
    }
    let name = tool.to_ascii_lowercase().replace(['-', ' '], "_");
    // `google_drive` and `googledrive` name one app.
    let app: String = server_slug
        .to_ascii_lowercase()
        .chars()
        .filter(|character| *character != '_' && *character != '-')
        .collect();
    KNOWN_READS
        .iter()
        .any(|(listed_app, listed)| *listed_app == app && *listed == name)
}
