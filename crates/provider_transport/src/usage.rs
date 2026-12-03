//! Counting Composio proxy calls, each of which Composio bills.

use uuid::Uuid;

/// One proxy call to count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyUsage {
    /// The email link the call served, when it served one.
    pub link_id: Option<Uuid>,
    /// The Composio toolkit (or app slug) the call ran under.
    pub toolkit: String,
    /// What the call was for, from [`purpose_of`].
    pub purpose: ProxyPurpose,
    /// Whether the call failed: Composio refused it, the network failed, or
    /// the provider answered a non-2xx status.
    pub failed: bool,
}

/// Where proxy calls are counted. Recording must not block or fail the call
/// it counts; implementations hand the write off.
pub trait UsageRecorder: Send + Sync + 'static {
    /// Count one call.
    fn record(&self, usage: ProxyUsage);
}

/// What a proxy call was for: a fixed category, never a path, since paths
/// carry ids, addresses and user names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyPurpose {
    /// Reading changes since a cursor (Gmail history, Graph delta).
    Poll,
    /// Listing or reading anything other than a message body.
    Metadata,
    /// Reading one message or thread.
    Body,
    /// Reading an attachment's bytes.
    Attachment,
    /// Sending a message.
    Send,
    /// Any other change.
    Write,
    /// Listing messages or threads page by page.
    Backfill,
    /// Reading a connected app's records for an import (tool executions).
    Import,
    /// Anything else, such as a connected app's request.
    Other,
}

impl ProxyPurpose {
    /// The label stored in `composio_proxy_usage_daily` and on spans.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Poll => "poll",
            Self::Metadata => "metadata",
            Self::Body => "body",
            Self::Attachment => "attachment",
            Self::Send => "send",
            Self::Write => "write",
            Self::Backfill => "backfill",
            Self::Import => "import",
            Self::Other => "other",
        }
    }
}

/// Mail and calendar collections whose next path segment is one item's id.
const ITEM_COLLECTIONS: [&str; 3] = ["messages", "threads", "events"];
/// Collections listed page by page during a backfill.
const BACKFILL_COLLECTIONS: [&str; 2] = ["messages", "threads"];
/// Mail and calendar resources that are neither bodies nor changes.
const METADATA_RESOURCES: [&str; 8] = [
    "events",
    "calendars",
    "calendarlist",
    "labels",
    "profile",
    "mailfolders",
    "drafts",
    "settings",
];

/// The category of a Gmail, Google Calendar or Microsoft Graph request,
/// from its method and the resource names in its path. A path the rules
/// don't recognise is [`ProxyPurpose::Other`].
pub fn purpose_of(method: &http::Method, endpoint: &str) -> ProxyPurpose {
    let path = url::Url::parse(endpoint)
        .map(|url| url.path().to_ascii_lowercase())
        .unwrap_or_default();
    let segments: Vec<&str> = path
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    let has = |names: &[&str]| segments.iter().any(|segment| names.contains(segment));
    if has(&["attachments", "$value"]) {
        return ProxyPurpose::Attachment;
    }
    let reads = matches!(*method, http::Method::GET | http::Method::HEAD);
    if !reads {
        if *method == http::Method::POST && matches!(segments.last(), Some(&"send" | &"sendmail")) {
            return ProxyPurpose::Send;
        }
        return ProxyPurpose::Write;
    }
    if has(&["history", "delta"]) {
        return ProxyPurpose::Poll;
    }
    let last_collection = segments
        .iter()
        .rposition(|segment| ITEM_COLLECTIONS.contains(segment));
    if let Some(index) = last_collection {
        let collection = segments[index];
        if index + 1 < segments.len() {
            return if collection == "events" {
                ProxyPurpose::Metadata
            } else {
                ProxyPurpose::Body
            };
        }
        if BACKFILL_COLLECTIONS.contains(&collection) {
            return ProxyPurpose::Backfill;
        }
    }
    if has(&METADATA_RESOURCES) {
        return ProxyPurpose::Metadata;
    }
    ProxyPurpose::Other
}

/// Postgres implementation over `composio_proxy_usage_daily`.
#[cfg(feature = "postgres")]
#[derive(Debug, Clone)]
pub struct PgUsageRecorder {
    pool: sqlx::PgPool,
}

#[cfg(feature = "postgres")]
impl PgUsageRecorder {
    /// Count into the MacroDB pool `pool`.
    pub fn new(pool: sqlx::PgPool) -> Self {
        Self { pool }
    }

    /// Add one call to its day's row (UTC), creating the row on first use.
    /// A retried call is counted again, as Composio bills it again.
    #[expect(
        clippy::disallowed_methods,
        reason = "runtime query: the table's migration is not in the offline cache yet"
    )]
    pub async fn add(&self, usage: &ProxyUsage) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"
            INSERT INTO composio_proxy_usage_daily
                (day, link_id, toolkit, purpose, calls, errors)
            VALUES ((now() AT TIME ZONE 'utc')::date, $1, $2, $3, 1, $4)
            ON CONFLICT (day, link_id, toolkit, purpose) DO UPDATE
            SET calls = composio_proxy_usage_daily.calls + 1,
                errors = composio_proxy_usage_daily.errors + EXCLUDED.errors
            "#,
        )
        .bind(usage.link_id)
        .bind(&usage.toolkit)
        .bind(usage.purpose.as_str())
        .bind(i64::from(usage.failed))
        .execute(&self.pool)
        .await
        .map(|_| ())
    }
}

#[cfg(feature = "postgres")]
impl UsageRecorder for PgUsageRecorder {
    fn record(&self, usage: ProxyUsage) {
        let recorder = self.clone();
        // Detached so a slow database never delays the provider call; a lost
        // count is logged, never retried into a double count.
        tokio::spawn(async move {
            if let Err(error) = recorder.add(&usage).await {
                tracing::warn!(
                    error = ?error,
                    toolkit = usage.toolkit,
                    purpose = usage.purpose.as_str(),
                    "failed to count a Composio proxy call"
                );
            }
        });
    }
}
