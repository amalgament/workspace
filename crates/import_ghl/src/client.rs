//! HighLevel API v2 reads. Every request is one of [`GhlRead`]: fixed reads
//! whose only variables are a contact id the API itself returned and the
//! API's own page cursors.
//!
//! Reads run Composio's own `highlevel_mcp` tools ([`GhlRead::tool`]), which
//! Composio sends to HighLevel's API host for the connection's location.
//! Composio's proxy cannot reach that host for this toolkit: it refuses any
//! endpoint outside the toolkit's base domain (`ExternalProxy_OriginMismatch`).
//! The toolkit has no tool for users, businesses or contact notes, so those
//! reads come back empty with a plan warning ([`GhlTool::Unavailable`]).
//! A tool answer is unwrapped to HighLevel's own JSON
//! (`unwrap_answer`) before it is parsed, so the snapshot reads it as
//! HighLevel sent it.
//!
//! A private integration token is scoped to one location (sub-account) and
//! does not reveal which: the location id is recorded when the user connects
//! (`pipedream_mcp`'s `ProviderAccounts`) and names the snapshot's account.
//!
//! Docs: <https://marketplace.gohighlevel.com/docs/>, the OpenAPI specs at
//! <https://github.com/GoHighLevel/highlevel-api-docs/tree/main/apps>, and
//! the toolkit's tools at <https://docs.composio.dev/toolkits/highlevel_mcp>.
//! Rate limits: 100 requests per 10 seconds and 200,000 per day per location
//! (<https://marketplace.gohighlevel.com/docs/other/rate-limits>).
//!
//! Each page is kept as it arrives (`import_crm::checkpoint`), so a read that
//! stops part way resumes from its last page, and notes and tasks are read
//! for at most [`MAX_ACTIVITY_CONTACTS`] contacts, so one read stays well
//! inside the daily limit.
//!
//! A location's rate budget may be shared with production integrations, so
//! reads go at [`GhlSettings::interval`] (2 a second by default) and stop at
//! the first 429 instead of waiting it out; the pages kept so far let the
//! next attempt resume. A tool reports HighLevel's 429 in its answer, not
//! as an HTTP status, so that stops the read too. What is copied (custom
//! fields, notes and tasks) is the person's choice for each import,
//! [`ReadOptions`].

use std::sync::Arc;

use async_trait::async_trait;
use std::collections::{HashMap, HashSet, VecDeque};

use import_crm::checkpoint::{CheckpointPage, ReadCheckpoints, ReadId};
use import_crm::model::{
    Count, CrmConnections, CrmError, CrmPreview, ObjectId, ReadOptions, Snapshot,
};
use import_crm::outbound::{Cursors, MAX_RECORDS_PER_OBJECT, Reader};
use import_tracker::outbound::pipedream::{Connections, says_rate_limited};
use macro_user_id::user_id::MacroUserIdStr;
use pipedream_mcp::domain::ports::{ConnectedAppProxy, ConnectionStore, ProviderAccounts};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::settings::GhlSettings;
use crate::snapshot::{self, Records, WireContact, WireOpportunity};

#[cfg(test)]
mod test;

/// The connected-app slug: Composio's HighLevel toolkit that connects with
/// a private integration token (its `highlevel` toolkit is OAuth only, with
/// an OAuth app of our own).
pub const APP_SLUG: &str = "highlevel_mcp";
/// Records per page, HighLevel's maximum for contacts and opportunities.
const PAGE: usize = 100;
/// Notes and tasks kept per contact; the rest are counted in a warning.
pub(crate) const MAX_ACTIVITY: usize = 25;
/// Contacts whose notes and tasks are read, two requests each; the rest
/// keep their other fields and a plan warning says so.
pub const MAX_ACTIVITY_CONTACTS: usize = 5_000;
/// HighLevel's request limit per location per day.
const DAILY_REQUEST_LIMIT: usize = 200_000;
/// The most requests one read could make, retries aside: users, custom
/// fields and pipelines, every page of businesses, contacts and
/// opportunities up to the record cap, and notes and tasks for
/// [`MAX_ACTIVITY_CONTACTS`] contacts. Reads without a tool make none, so
/// this bounds the tool reads too.
const MAX_REQUESTS_PER_READ: usize =
    3 + 3 * (MAX_RECORDS_PER_OBJECT / PAGE + 1) + 2 * MAX_ACTIVITY_CONTACTS;
const _: () = assert!(
    MAX_REQUESTS_PER_READ * 10 < DAILY_REQUEST_LIMIT,
    "one read must stay far inside HighLevel's daily limit"
);
/// Contacts whose notes and tasks are kept together as one checkpoint page.
const ACTIVITY_BATCH: usize = 25;
/// The checkpoint listing for notes and tasks.
const ACTIVITY: &str = "activity";
/// Rate-limit (429) answers one read takes before it stops. One: the
/// location's budget may be shared with production integrations (a loan
/// sync, the desk, automations), and a 429 there drops their updates, so
/// the import backs off entirely at the first sign of pressure rather than
/// holding and retrying. The read keeps its pages and resumes next time.
const RATE_LIMITS_BEFORE_STOP: u32 = 1;
/// What a stopped read tells the person.
const RATE_LIMITED: &str = "GoHighLevel answered that this location is over its rate limit, \
     so the import stopped instead of retrying, to leave the location's other integrations \
     their share. What was read so far is kept; start the import again later to resume.";

/// A page position: HighLevel's `startAfter` timestamp and `startAfterId`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct After {
    /// `startAfter`, as the previous page's `meta` gave it.
    pub start_after: String,
    /// `startAfterId`, as the previous page's `meta` gave it.
    pub start_after_id: String,
}

/// Every read an import may issue, for one location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GhlRead {
    /// The location's users.
    Users,
    /// Custom field definitions for contacts and opportunities.
    CustomFields,
    /// A page of businesses.
    Businesses {
        /// Offset.
        skip: usize,
    },
    /// Opportunity pipelines with their stages.
    Pipelines,
    /// A page of contacts.
    Contacts {
        /// Position after the previous page.
        after: Option<After>,
    },
    /// A page of opportunities, every status.
    Opportunities {
        /// Position after the previous page.
        after: Option<After>,
    },
    /// One contact's notes.
    Notes {
        /// The contact, as the API returned it.
        contact: ObjectId,
    },
    /// One contact's tasks.
    Tasks {
        /// The contact, as the API returned it.
        contact: ObjectId,
    },
}

/// How a [`GhlRead`] runs.
#[derive(Debug, Clone, PartialEq)]
pub enum GhlTool {
    /// One of the `highlevel_mcp` toolkit's tools, with fixed arguments.
    Run {
        /// The tool's slug.
        slug: &'static str,
        /// Its arguments.
        arguments: Value,
    },
    /// The toolkit has no tool for this read: it comes back empty and the
    /// plan carries this warning.
    Unavailable(&'static str),
}

/// The toolkit's tools, by the HighLevel endpoint each one calls.
const TOOL_CUSTOM_FIELDS: &str = "HIGHLEVEL_MCP_LOCATIONS_GET_CUSTOM_FIELDS";
const TOOL_PIPELINES: &str = "HIGHLEVEL_MCP_OPPORTUNITIES_GET_PIPELINES";
const TOOL_CONTACTS: &str = "HIGHLEVEL_MCP_CONTACTS_GET_CONTACTS";
const TOOL_OPPORTUNITIES: &str = "HIGHLEVEL_MCP_OPPORTUNITIES_SEARCH_OPPORTUNITY";
const TOOL_TASKS: &str = "HIGHLEVEL_MCP_CONTACTS_GET_ALL_TASKS";

/// Why each read without a tool comes back empty.
pub(crate) const NO_USERS: &str = "GoHighLevel users were not read: the HighLevel \
     connection offers no user listing, so record owners are not matched to teammates.";
pub(crate) const NO_BUSINESSES: &str = "GoHighLevel businesses were not read: the HighLevel \
     connection offers no business listing, so companies come from contacts' email domains.";
pub(crate) const NO_NOTES: &str = "GoHighLevel contact notes were not read: the HighLevel \
     connection offers no notes listing. Contact tasks were read.";

impl GhlRead {
    /// The tool this read runs, with its arguments. The location is the
    /// connection's own, so no read names it.
    pub fn tool(&self) -> GhlTool {
        let run = |slug, arguments| GhlTool::Run { slug, arguments };
        match self {
            Self::Users => GhlTool::Unavailable(NO_USERS),
            Self::Businesses { .. } => GhlTool::Unavailable(NO_BUSINESSES),
            Self::Notes { .. } => GhlTool::Unavailable(NO_NOTES),
            Self::CustomFields => run(
                TOOL_CUSTOM_FIELDS,
                serde_json::json!({ "query_model": "all" }),
            ),
            Self::Pipelines => run(TOOL_PIPELINES, serde_json::json!({})),
            Self::Contacts { after } => {
                let mut arguments = serde_json::json!({ "query_limit": PAGE });
                if let Some(after) = after {
                    // The contacts tool takes `startAfter` as a number.
                    arguments["query_startAfter"] = after
                        .start_after
                        .parse::<u64>()
                        .map(Value::from)
                        .unwrap_or_else(|_| Value::from(after.start_after.clone()));
                    arguments["query_startAfterId"] = Value::from(after.start_after_id.clone());
                }
                run(TOOL_CONTACTS, arguments)
            }
            Self::Opportunities { after } => {
                let mut arguments = serde_json::json!({
                    "query_limit": PAGE,
                    "query_status": "all",
                    "query_getNotes": false,
                    "query_getTasks": false,
                });
                if let Some(after) = after {
                    arguments["query_startAfter"] = Value::from(after.start_after.clone());
                    arguments["query_startAfterId"] = Value::from(after.start_after_id.clone());
                }
                run(TOOL_OPPORTUNITIES, arguments)
            }
            Self::Tasks { contact } => run(
                TOOL_TASKS,
                serde_json::json!({ "path_contactId": contact.as_str() }),
            ),
        }
    }

    /// The list HighLevel's answer to this read holds.
    pub fn key(&self) -> &'static str {
        match self {
            Self::Users => "users",
            Self::CustomFields => "customFields",
            Self::Businesses { .. } => "businesses",
            Self::Pipelines => "pipelines",
            Self::Contacts { .. } => "contacts",
            Self::Opportunities { .. } => "opportunities",
            Self::Notes { .. } => "notes",
            Self::Tasks { .. } => "tasks",
        }
    }
}

/// How deep a tool answer is searched for HighLevel's own JSON.
const MAX_ENVELOPE_DEPTH: usize = 6;
/// Envelope fields a tool answer may wrap HighLevel's JSON in: Composio's
/// `data` (and `response_data`), an MCP result's `content` parts and their
/// `text`, `structuredContent`, and a `result` or `body`.
const ENVELOPE_FIELDS: [&str; 7] = [
    "data",
    "response_data",
    "structuredContent",
    "content",
    "text",
    "result",
    "body",
];
/// The most of an error message a tool answer keeps.
const MAX_ERROR_CHARS: usize = 300;

/// The object holding `key` in a tool's answer, HighLevel's own JSON,
/// whatever envelope the tool wrapped it in (fields in [`ENVELOPE_FIELDS`],
/// JSON sent as text). An error HighLevel answered inside the envelope (a
/// numeric `status` or `statusCode` of 400 or more, `success: false`, or an
/// MCP `isError`) is a [`CrmError::Upstream`] with its status, 429 for one
/// that says it was rate limited, so a rate limit stops the read.
pub(crate) fn unwrap_answer(key: &str, answer: Value) -> Result<Value, CrmError> {
    let top: Vec<String> = match &answer {
        Value::Object(map) => map.keys().take(10).cloned().collect(),
        _ => Vec::new(),
    };
    let mut queue = VecDeque::from([(answer, 0_usize)]);
    while let Some((value, depth)) = queue.pop_front() {
        if depth > MAX_ENVELOPE_DEPTH {
            continue;
        }
        match value {
            Value::String(text) => {
                if let Ok(parsed) = serde_json::from_str::<Value>(text.trim()) {
                    queue.push_back((parsed, depth + 1));
                }
            }
            Value::Array(items) => {
                queue.extend(items.into_iter().map(|item| (item, depth + 1)));
            }
            Value::Object(mut map) => {
                if map.contains_key(key) {
                    return Ok(Value::Object(map));
                }
                if let Some(error) = answered_error(&map) {
                    return Err(error);
                }
                for field in ENVELOPE_FIELDS {
                    if let Some(inner) = map.remove(field) {
                        queue.push_back((inner, depth + 1));
                    }
                }
            }
            _ => {}
        }
    }
    Err(CrmError::Decode(format!(
        "GoHighLevel: no `{key}` list in the tool answer (fields: {})",
        top.join(", ")
    )))
}

/// The error an envelope object reports, if it reports one.
fn answered_error(map: &serde_json::Map<String, Value>) -> Option<CrmError> {
    let status = ["statusCode", "status", "code"].iter().find_map(|field| {
        let status = match map.get(*field)? {
            Value::Number(number) => number.as_u64()?,
            Value::String(text) => text.trim().parse().ok()?,
            _ => return None,
        };
        (400..600).contains(&status).then_some(status)
    });
    let failed = status.is_some()
        || map.get("success") == Some(&Value::Bool(false))
        || map.get("isError") == Some(&Value::Bool(true));
    if !failed {
        return None;
    }
    let message = error_text(map);
    let status = if status == Some(429) || says_rate_limited(&message) {
        429
    } else {
        status
            .and_then(|status| u16::try_from(status).ok())
            .unwrap_or(502)
    };
    Some(CrmError::Upstream {
        status,
        message: message.chars().take(MAX_ERROR_CHARS).collect(),
    })
}

/// An envelope's error text: its `message` or `error`, or its MCP text parts.
fn error_text(map: &serde_json::Map<String, Value>) -> String {
    for field in ["message", "error", "msg"] {
        match map.get(field) {
            Some(Value::String(text)) => return text.clone(),
            Some(Value::Object(inner)) => {
                if let Some(Value::String(text)) = inner.get("message") {
                    return text.clone();
                }
            }
            _ => {}
        }
    }
    map.get("content")
        .and_then(Value::as_array)
        .map(|parts| {
            parts
                .iter()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default()
}

/// Opens HighLevel snapshots from enabled `highlevel_mcp` connections.
pub struct GhlConnections<Store, Proxy> {
    connections: Connections<Store, Proxy>,
    store: Arc<Store>,
    checkpoints: Arc<dyn ReadCheckpoints>,
}

impl<Store, Proxy> GhlConnections<Store, Proxy>
where
    Store: ConnectionStore + ProviderAccounts,
    Proxy: ConnectedAppProxy,
{
    /// Reads paced by `settings`; what each read copies is its own
    /// [`ReadOptions`]. The first 429 stops
    /// a read ([`RATE_LIMITS_BEFORE_STOP`]). Pages are kept in
    /// `checkpoints` while a read runs.
    pub fn new(
        store: Arc<Store>,
        proxy: Option<Arc<Proxy>>,
        checkpoints: Arc<dyn ReadCheckpoints>,
        settings: GhlSettings,
    ) -> Self {
        Self {
            checkpoints,
            connections: Connections::new(store.clone(), proxy, APP_SLUG, settings.interval)
                .with_rate_limit_stop(RATE_LIMITS_BEFORE_STOP),
            store,
        }
    }

    /// The location the user's enabled grant was connected for.
    async fn location(&self, user: &MacroUserIdStr<'static>) -> Result<String, CrmError> {
        let connection = self
            .store
            .load(user, APP_SLUG)
            .await
            .map_err(|error| CrmError::Transport(format!("loading connection: {error:?}")))?
            .filter(|connection| connection.enabled)
            .ok_or(CrmError::NotConnected)?;
        let location = self
            .store
            .provider_account(user, APP_SLUG, &connection.account_id)
            .await
            .map_err(|error| CrmError::Transport(format!("loading location: {error:?}")))?;
        // A grant without its location cannot name one in any request;
        // connecting again with the location id fixes it.
        Snapshot::account_id("GoHighLevel", location).map_err(|_| CrmError::NotConnected)
    }
}

#[derive(Debug, Deserialize)]
struct Meta {
    #[serde(default, rename = "startAfter")]
    start_after: Option<Value>,
    #[serde(default, rename = "startAfterId")]
    start_after_id: Option<String>,
    #[serde(default, rename = "nextPageUrl")]
    next_page_url: Option<String>,
}

impl Meta {
    /// The next page's position, or `None` on the last page.
    fn next(&self) -> Option<After> {
        self.next_page_url
            .as_deref()
            .filter(|url| !url.is_empty())?;
        let start_after = match self.start_after.as_ref()? {
            Value::Number(number) => number.to_string(),
            Value::String(text) => text.clone(),
            _ => return None,
        };
        Some(After {
            start_after,
            start_after_id: self.start_after_id.clone()?,
        })
    }
}

/// What an earlier, unfinished read kept of one listing.
#[derive(Debug, Default)]
struct Kept {
    items: Vec<Value>,
    next: Option<After>,
    done: bool,
}

/// One contact's notes and tasks, as kept between attempts.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Activity {
    contact: String,
    notes: Vec<Value>,
    tasks: Vec<Value>,
}

/// The pages an earlier attempt kept, by listing.
#[derive(Debug, Default)]
struct Resume {
    listings: HashMap<String, Kept>,
    activity: HashMap<String, Activity>,
}

impl Resume {
    fn from_pages(pages: Vec<CheckpointPage>) -> Self {
        let mut resume = Self::default();
        for page in pages {
            if page.listing == ACTIVITY {
                for item in page.items {
                    if let Ok(activity) = serde_json::from_value::<Activity>(item) {
                        resume.activity.insert(activity.contact.clone(), activity);
                    }
                }
                continue;
            }
            let kept = resume.listings.entry(page.listing).or_default();
            kept.items.extend(page.items);
            kept.next = page
                .next
                .as_deref()
                .and_then(|next| serde_json::from_str(next).ok());
            kept.done = page.next.is_none();
        }
        resume
    }
}

struct Client<'a, Proxy> {
    reader: Reader<Proxy>,
    location: String,
    checkpoints: &'a dyn ReadCheckpoints,
    /// This read's claim on its pages; `None` when none could be taken, or
    /// once a newer read of the same location took over.
    read: std::sync::Mutex<Option<ReadId>>,
}

impl<Proxy: ConnectedAppProxy> Client<'_, Proxy> {
    /// One read through its tool, unwrapped to HighLevel's own JSON (the
    /// object holding the read's list). A 429, from the transport or inside
    /// the tool's answer, becomes [`CrmError::Stopped`], which no caller
    /// turns into a warning; the transport never retries one here. A read
    /// without a tool answers `None` and keeps its warning.
    async fn get(&self, read: &GhlRead) -> Result<Option<Value>, CrmError> {
        let (slug, arguments) = match read.tool() {
            GhlTool::Run { slug, arguments } => (slug, arguments),
            GhlTool::Unavailable(warning) => {
                self.reader.warn(warning.to_owned());
                return Ok(None);
            }
        };
        let answer = self
            .reader
            .tool(slug, &arguments)
            .await
            .and_then(|answer| unwrap_answer(read.key(), answer));
        match answer {
            Err(CrmError::Upstream {
                status: 429,
                message,
            }) => {
                tracing::warn!(%message, "GoHighLevel rate limited the import; stopping the read");
                Err(CrmError::Stopped(RATE_LIMITED.to_owned()))
            }
            other => other.map(Some),
        }
    }

    /// The list `read` answers, empty for a read without a tool.
    async fn list(&self, kind: &str, read: &GhlRead) -> Result<Vec<Value>, CrmError> {
        match self.get(read).await? {
            Some(value) => Self::items(kind, read.key(), value),
            None => Ok(Vec::new()),
        }
    }

    /// `key`'s array in `value`, failing when it is missing.
    fn items(kind: &str, key: &str, mut value: Value) -> Result<Vec<Value>, CrmError> {
        match value.get_mut(key).map(Value::take) {
            Some(Value::Array(items)) => Ok(items),
            _ => Err(CrmError::Decode(format!(
                "GoHighLevel {kind}: no `{key}` list"
            ))),
        }
    }

    /// Keep `page` for a later attempt. Keeping is best effort: a read that
    /// cannot keep its pages still finishes, it just could not resume.
    /// A newer read of the same location stops this one keeping pages, so
    /// the two never mix.
    async fn keep(&self, page: CheckpointPage) {
        let Some(read) = *self
            .read
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        else {
            return;
        };
        match self.checkpoints.add(read, &page).await {
            Ok(true) => {}
            Ok(false) => {
                tracing::warn!("a newer GoHighLevel read took over; this one keeps no more pages");
                *self
                    .read
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            }
            Err(error) => {
                tracing::warn!(error = ?error, listing = %page.listing, "failed to keep a GoHighLevel page");
            }
        }
    }

    /// Every page of a cursor-paged listing (`meta.startAfter`/`startAfterId`),
    /// starting where `kept` stopped and keeping each page as it arrives.
    async fn pages(
        &self,
        kind: &str,
        key: &str,
        kept: Kept,
        read: impl Fn(Option<After>) -> GhlRead,
        progress: &(dyn Fn(usize) + Send + Sync),
    ) -> Result<Vec<Value>, CrmError> {
        let mut items = kept.items;
        progress(items.len());
        if kept.done {
            return Ok(items);
        }
        let mut cursors = Cursors::default();
        let mut after = kept.next;
        loop {
            let Some(mut page) = self.get(&read(after)).await? else {
                return Ok(items);
            };
            let meta: Option<Meta> = page
                .get_mut("meta")
                .map(Value::take)
                .map(serde_json::from_value)
                .transpose()
                .map_err(|error| CrmError::Decode(format!("GoHighLevel {kind} page: {error}")))?;
            let found = Self::items(kind, key, page)?;
            let empty = found.is_empty();
            after = meta.as_ref().and_then(Meta::next);
            self.keep(CheckpointPage {
                listing: kind.to_owned(),
                next: after
                    .as_ref()
                    .map(|after| serde_json::to_string(after).unwrap_or_default()),
                items: found.clone(),
            })
            .await;
            items.extend(found);
            progress(items.len());
            if self.reader.reached_cap(kind, &mut items) {
                return Ok(items);
            }
            let Some(next) = &after else {
                return Ok(items);
            };
            if empty {
                return Err(CrmError::Decode(format!(
                    "GoHighLevel {kind} page is empty but has more"
                )));
            }
            cursors.follow(&format!("{}:{}", next.start_after, next.start_after_id))?;
        }
    }

    /// Every business, offset-paged until a short page.
    async fn businesses(&self) -> Result<Vec<Value>, CrmError> {
        let mut items = Vec::new();
        loop {
            let Some(page) = self.get(&GhlRead::Businesses { skip: items.len() }).await? else {
                return Ok(items);
            };
            let found = Self::items("businesses", "businesses", page)?;
            let full = found.len() >= PAGE;
            items.extend(found);
            if !full || self.reader.reached_cap("businesses", &mut items) {
                return Ok(items);
            }
        }
    }

    /// One contact's notes or tasks. A contact the API no longer has (or
    /// another one-off refusal, a failed tool included) keeps a warning
    /// instead of failing the snapshot; rate limits, access and transport
    /// failures still fail it. A read without a tool reads nothing.
    async fn activity(&self, kind: &str, key: &str, read: GhlRead) -> Result<Vec<Value>, CrmError> {
        match self.get(&read).await {
            Ok(Some(value)) => Self::items(kind, key, value),
            Ok(None) => Ok(Vec::new()),
            Err(CrmError::Upstream { status, .. }) => {
                self.reader.warn(format!(
                    "Some GoHighLevel {kind} could not be read (status {status})."
                ));
                Ok(Vec::new())
            }
            Err(error) => Err(error),
        }
    }

    /// Notes and tasks for the first [`MAX_ACTIVITY_CONTACTS`] contacts,
    /// those an earlier attempt kept read from the checkpoint, the rest
    /// kept in batches as they are read. Contacts past the limit get none.
    async fn contact_activity(
        &self,
        contacts: &[WireContact],
        mut kept: HashMap<String, Activity>,
    ) -> Result<Vec<Activity>, CrmError> {
        if contacts.len() > MAX_ACTIVITY_CONTACTS {
            self.reader.warn(format!(
                "Notes and tasks were read for the first {MAX_ACTIVITY_CONTACTS} GoHighLevel \
                 contacts only, to stay inside GoHighLevel's daily request limit."
            ));
        }
        let mut read = Vec::with_capacity(contacts.len().min(MAX_ACTIVITY_CONTACTS));
        let mut batch = Vec::new();
        for contact in contacts.iter().take(MAX_ACTIVITY_CONTACTS) {
            if let Some(activity) = kept.remove(contact.id.as_str()) {
                read.push(activity);
                continue;
            }
            let read_one = async {
                Ok::<_, CrmError>(Activity {
                    contact: contact.id.as_str().to_owned(),
                    notes: self
                        .activity(
                            "notes",
                            "notes",
                            GhlRead::Notes {
                                contact: contact.id.clone(),
                            },
                        )
                        .await?,
                    tasks: self
                        .activity(
                            "tasks",
                            "tasks",
                            GhlRead::Tasks {
                                contact: contact.id.clone(),
                            },
                        )
                        .await?,
                })
            };
            let activity = match read_one.await {
                Ok(activity) => activity,
                Err(error) => {
                    // Keep the contacts already read, so a stopped read
                    // does not ask for them again.
                    if !batch.is_empty() {
                        self.keep_activity(batch).await;
                    }
                    return Err(error);
                }
            };
            batch.push(serde_json::to_value(&activity).unwrap_or_default());
            read.push(activity);
            if batch.len() >= ACTIVITY_BATCH {
                self.keep_activity(std::mem::take(&mut batch)).await;
            }
        }
        if !batch.is_empty() {
            self.keep_activity(batch).await;
        }
        Ok(read)
    }

    /// What the location holds, counted cheaply: the custom field and
    /// pipeline listings, and the first page of contacts and of
    /// opportunities, whose `meta` gives the total. Field names only, never
    /// a value; nothing is kept.
    async fn preview(&self) -> Result<CrmPreview, CrmError> {
        let fields: Vec<snapshot::WireField> = self.reader.decode(
            "custom field",
            self.list("custom fields", &GhlRead::CustomFields).await?,
        );
        let pipelines = self.list("pipelines", &GhlRead::Pipelines).await?.len();
        let (contacts, more_contacts) = self
            .total("contacts", GhlRead::Contacts { after: None })
            .await?;
        let (deals, more_deals) = self
            .total("opportunities", GhlRead::Opportunities { after: None })
            .await?;
        Ok(CrmPreview {
            contacts: Count {
                found: contacts,
                more: more_contacts,
            },
            deals: Count {
                found: deals,
                more: more_deals,
            },
            pipelines,
            custom_fields: fields.iter().map(snapshot::WireField::previewed).collect(),
            notes_and_tasks: true,
        })
    }

    /// A listing's total from its first page's `meta.total`, or the page's
    /// own count and whether more follow when the total is missing.
    async fn total(&self, kind: &str, read: GhlRead) -> Result<(usize, bool), CrmError> {
        let Some(mut page) = self.get(&read).await? else {
            return Ok((0, false));
        };
        let meta = page.get_mut("meta").map(Value::take).unwrap_or_default();
        let found = Self::items(kind, kind, page)?.len();
        if let Some(total) = meta.get("total").and_then(Value::as_u64) {
            return Ok((usize::try_from(total).unwrap_or(usize::MAX), false));
        }
        let more = meta
            .get("nextPageUrl")
            .and_then(Value::as_str)
            .is_some_and(|url| !url.is_empty());
        Ok((found, more))
    }

    async fn keep_activity(&self, items: Vec<Value>) {
        self.keep(CheckpointPage {
            listing: ACTIVITY.to_owned(),
            next: None,
            items,
        })
        .await;
    }
}

#[async_trait]
impl<Store, Proxy> CrmConnections for GhlConnections<Store, Proxy>
where
    Store: ConnectionStore + ProviderAccounts,
    Proxy: ConnectedAppProxy,
{
    #[tracing::instrument(skip_all, err)]
    async fn preview(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> Result<Option<CrmPreview>, CrmError> {
        let location = self.location(user).await?;
        // A preview claims no checkpoint, so pages an earlier read kept stay
        // for it to resume from.
        let client = Client {
            reader: Reader::new(self.connections.open(user).await?, "GoHighLevel"),
            location,
            checkpoints: self.checkpoints.as_ref(),
            read: std::sync::Mutex::new(None),
        };
        client.preview().await.map(Some)
    }

    #[tracing::instrument(skip_all, err)]
    async fn snapshot(
        &self,
        user: &MacroUserIdStr<'static>,
        options: &ReadOptions,
        progress: &(dyn Fn(usize, usize) + Send + Sync),
    ) -> Result<Snapshot, CrmError> {
        let location = self.location(user).await?;
        let custom_fields: HashSet<String> = options
            .custom_fields
            .iter()
            .map(|field| field.trim().to_owned())
            .filter(|field| !field.is_empty())
            .collect();
        let (read, resume) = match self.checkpoints.start(user, APP_SLUG, &location).await {
            Ok(started) => (Some(started.id), Resume::from_pages(started.pages)),
            Err(error) => {
                tracing::warn!(error = ?error, "failed to read kept GoHighLevel pages; starting over");
                (None, Resume::default())
            }
        };
        let Resume {
            mut listings,
            activity,
        } = resume;
        let client = Client {
            reader: Reader::new(self.connections.open(user).await?, "GoHighLevel"),
            location,
            checkpoints: self.checkpoints.as_ref(),
            read: std::sync::Mutex::new(read),
        };
        let users = client.list("users", &GhlRead::Users).await?;
        let fields = client.list("custom fields", &GhlRead::CustomFields).await?;
        let pipelines = client.list("pipelines", &GhlRead::Pipelines).await?;
        let pipeline_count = pipelines.len();
        let businesses = client.businesses().await?;
        let found = businesses.len();
        progress(found, pipeline_count);
        let contacts = client
            .pages(
                "contacts",
                "contacts",
                listings.remove("contacts").unwrap_or_default(),
                |after| GhlRead::Contacts { after },
                &|count| progress(found + count, pipeline_count),
            )
            .await?;
        let contacts: Vec<WireContact> = client.reader.decode("contact", contacts);
        let found = found + contacts.len();
        let opportunities = client
            .pages(
                "opportunities",
                "opportunities",
                listings.remove("opportunities").unwrap_or_default(),
                |after| GhlRead::Opportunities { after },
                &|count| progress(found + count, pipeline_count),
            )
            .await?;
        let opportunities: Vec<WireOpportunity> =
            client.reader.decode("opportunity", opportunities);

        let activity = if options.notes_and_tasks {
            client.contact_activity(&contacts, activity).await?
        } else {
            client.reader.warn(
                "GoHighLevel notes and tasks were not copied; choose to include them on the import to copy them."
                    .to_owned(),
            );
            Vec::new()
        };
        let (notes, tasks) = activity
            .into_iter()
            .map(|activity| {
                (
                    client.reader.decode("note", activity.notes),
                    client.reader.decode("task", activity.tasks),
                )
            })
            .unzip();

        let mut snapshot = snapshot::build(
            &client.location,
            Records {
                users: client.reader.decode("user", users),
                fields: client.reader.decode("custom field", fields),
                pipelines: client.reader.decode("pipeline", pipelines),
                businesses: client.reader.decode("business", businesses),
                contacts,
                notes,
                tasks,
                opportunities,
            },
            &custom_fields,
            &|warning| client.reader.warn(warning),
        );
        // The read is whole: its kept pages are no longer needed.
        let read = *client
            .read
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(read) = read
            && let Err(error) = self.checkpoints.finish(read).await
        {
            tracing::warn!(error = ?error, "failed to drop kept GoHighLevel pages");
        }
        snapshot.account = client.location;
        snapshot.warnings = client.reader.warnings();
        Ok(snapshot)
    }
}
