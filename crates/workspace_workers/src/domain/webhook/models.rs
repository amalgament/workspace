//! A worker's inbound webhook, what a call to it may carry, and why a call
//! is refused.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Most bytes a webhook call's body may hold; a bigger one is refused
/// before more of it is read.
pub const MAX_WEBHOOK_BODY_BYTES: usize = 256 * 1024;
/// Calls one worker's webhook takes per minute; more answer 429. The run
/// limits (`PgRunRepo::admit`) still apply to every call it takes.
pub const WEBHOOK_CALLS_PER_MINUTE: i32 = 60;
/// The content types a webhook call may carry.
pub const WEBHOOK_CONTENT_TYPES: [&str; 3] = [
    "application/json",
    "application/x-www-form-urlencoded",
    "text/plain",
];

/// How long a call's record, raw body included, is kept.
pub const DELIVERY_RETENTION: chrono::TimeDelta = chrono::TimeDelta::days(7);
/// How long a body with no idempotency header counts as a repeat of the
/// same body.
pub const BODY_KEY_WINDOW: chrono::TimeDelta = chrono::TimeDelta::minutes(10);
/// The headers a sender names a call by, first present wins (lowercase).
pub const IDEMPOTENCY_HEADERS: [&str; 3] = ["idempotency-key", "x-request-id", "x-event-id"];
/// Longest idempotency header kept; a longer one is hashed instead.
pub const MAX_IDEMPOTENCY_KEY_CHARS: usize = 200;
/// Calls a status lists.
pub const RECENT_DELIVERIES: i64 = 10;
/// How long a call's run keeps being tried while nothing can start yet
/// (the team runs as many workers as it can, or the platform cannot
/// answer), as for an event run; then its key is let go so a retry runs.
pub const DEFERRAL_WINDOW: chrono::TimeDelta = chrono::TimeDelta::hours(1);
/// How long a host holds a starting run before another may take it over:
/// past the longest run, and short of the sweeper's abandoned-run cutoff.
pub const RUN_LEASE: chrono::TimeDelta = chrono::TimeDelta::minutes(6);
/// Queued runs one pass hands out.
pub const DUE_BATCH: i64 = 20;

/// What came of the last call that reached a webhook with a live token.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, strum::AsRefStr, strum::EnumString,
)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum DeliveryOutcome {
    /// A run was started.
    Accepted,
    /// The team's workers are paused.
    Paused,
    /// The current version is not the one the webhook's owner approved to
    /// run on its own.
    NotApproved,
    /// The owner can no longer run the worker (left the team, lost access,
    /// or is a support seat).
    Refused,
    /// Too many calls this minute.
    RateLimited,
}

/// A worker's live webhook, as its managers see it. The token is never
/// part of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct WorkerWebhook {
    /// The webhook.
    pub id: Uuid,
    /// The worker.
    pub worker_id: Uuid,
    /// A random id to tell addresses apart; never any part of the token.
    pub display_id: String,
    /// Who turned it on; its runs use their rights and their approval.
    pub created_by: String,
    /// When it was turned on.
    pub created_at: DateTime<Utc>,
    /// When its token was last replaced.
    pub rotated_at: Option<DateTime<Utc>>,
    /// The last call that reached it with its token.
    pub last_delivery_at: Option<DateTime<Utc>>,
    /// What came of that call.
    pub last_delivery_outcome: Option<DeliveryOutcome>,
}

/// Whether a worker takes webhook calls, its webhook when it does, and
/// the calls it took lately.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct WebhookStatus {
    /// Whether a live webhook exists.
    pub enabled: bool,
    /// The live webhook.
    pub webhook: Option<WorkerWebhook>,
    /// The worker's last calls, newest first; never their bodies.
    pub recent: Vec<DeliveryRecord>,
}

/// What came of one recorded call.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, strum::AsRefStr, strum::EnumString,
)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum RecordOutcome {
    /// Taken; its run waits to start.
    Queued,
    /// Its run is starting on a host.
    Starting,
    /// Its run started (whatever came of the run, which its run record
    /// says, a refusal included).
    Accepted,
    /// Queued, then not run: its webhook was turned off or its address
    /// replaced, the team paused, or the version no longer approved. It
    /// keeps its key, so a repeat is not run either.
    Withdrawn,
    /// Its run could not start within [`DEFERRAL_WINDOW`]; its key was let
    /// go, so the sender's retry runs.
    NotStarted,
    /// A repeat of a call that holds its key; nothing new ran.
    Duplicate,
    /// The team's workers are paused.
    Paused,
    /// The version is not approved to run on its own.
    NotApproved,
    /// The owner can no longer run the worker.
    Refused,
}

/// One recorded call as a status lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct DeliveryRecord {
    /// When it came in.
    pub received_at: DateTime<Utc>,
    /// Its body's size.
    pub size_bytes: i32,
    /// What came of it.
    pub outcome: RecordOutcome,
}

/// Where a call's idempotency key came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::AsRefStr, strum::EnumString)]
#[strum(serialize_all = "snake_case")]
pub enum KeySource {
    /// The sender's header; a repeat for as long as records are kept.
    Header,
    /// The body's SHA-256; a repeat only within [`BODY_KEY_WINDOW`].
    Body,
}

/// A call past its size, content type and token checks, as received.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncomingCall {
    /// Its media type.
    pub content_type: String,
    /// Its body, exactly as sent.
    pub raw_body: String,
    /// Its headers as the run's `input` carries them.
    pub headers: serde_json::Value,
    /// The first idempotency header it carried, if any.
    pub header_key: Option<String>,
}

/// A call's record about to be stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewDelivery {
    /// The record.
    pub id: Uuid,
    /// The webhook.
    pub webhook_id: Uuid,
    /// The worker.
    pub worker_id: Uuid,
    /// The worker's team.
    pub team_id: Uuid,
    /// Its media type.
    pub content_type: String,
    /// Its body's size.
    pub size_bytes: i32,
    /// SHA-256 of its body.
    pub body_sha256: [u8; 32],
    /// What names it as a repeat.
    pub idempotency_key: String,
    /// Where that came from.
    pub key_source: KeySource,
    /// Its body and headers, only on a call whose run is to happen; a
    /// refused or repeated call keeps its hash and size alone.
    pub raw_body: Option<String>,
    /// Its headers, as the run's `input` carries them.
    pub headers: Option<serde_json::Value>,
    /// The run it will start if it is taken.
    pub run_id: Uuid,
}

/// A queued call a host took to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeasedDelivery {
    /// The record.
    pub id: Uuid,
    /// The webhook.
    pub webhook_id: Uuid,
    /// The worker.
    pub worker_id: Uuid,
    /// The worker's team when the call was taken.
    pub team_id: Uuid,
    /// Who turned the webhook on.
    pub created_by: String,
    /// Whether the webhook still takes this call: not turned off, and its
    /// token not replaced since the call came in.
    pub webhook_live: bool,
    /// The run it starts.
    pub run_id: Uuid,
    /// When it came in.
    pub received_at: DateTime<Utc>,
    /// Its media type.
    pub content_type: String,
    /// Its body's size.
    pub size_bytes: i32,
    /// SHA-256 of its body.
    pub body_sha256: [u8; 32],
    /// Its body; gone only if it already ran.
    pub raw_body: Option<String>,
    /// Its headers.
    pub headers: Option<serde_json::Value>,
    /// How often its run could not start yet.
    pub deferrals: i16,
    /// Whether its run already started on a host that stopped: it is not
    /// started twice.
    pub already_started: bool,
    /// Whether it holds a sealed body that could not be opened this time
    /// (the key service failed): it is tried again, never dropped.
    pub payload_unreadable: bool,
}

/// What storing a call's record found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Claim {
    /// It holds its key: it is the call that may run.
    Claimed,
    /// A call holding the same key already started this run.
    Duplicate {
        /// The original call's run.
        run_id: Uuid,
    },
}

/// A webhook just turned on or rotated, with the token its URL carries.
/// The token is shown only here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedWebhook {
    /// The webhook.
    pub webhook: WorkerWebhook,
    /// The secret.
    pub token: String,
}

/// A webhook about to be stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewWebhook {
    /// The webhook.
    pub id: Uuid,
    /// The worker.
    pub worker_id: Uuid,
    /// The worker's team.
    pub team_id: Uuid,
    /// SHA-256 of the token.
    pub token_hash: [u8; 32],
    /// A random id to tell addresses apart.
    pub display_id: String,
    /// Who turned it on.
    pub created_by: String,
}

/// The live webhook a token names, as a call needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveWebhook {
    /// The webhook.
    pub id: Uuid,
    /// The worker.
    pub worker_id: Uuid,
    /// The worker's team when it was turned on.
    pub team_id: Uuid,
    /// Who turned it on.
    pub created_by: String,
}

/// A call the webhook took: the run to start in the background, or for a
/// repeat the run the original call started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcceptedCall {
    /// The call's record, which holds its queued run.
    pub delivery_id: Uuid,
    /// The run's id, answered to the sender before it starts.
    pub run_id: Uuid,
    /// A repeat: nothing new starts.
    pub duplicate: bool,
    /// The worker.
    pub worker_id: Uuid,
    /// The webhook.
    pub webhook_id: Uuid,
    /// Whose rights and approval the run uses.
    pub owner: macro_user_id::user_id::MacroUserIdStr<'static>,
}

/// Why a webhook call was not taken. Nothing ran and no run was stored.
#[derive(Debug, thiserror::Error)]
pub enum WebhookRefusal {
    /// No live webhook has this token: unknown, rotated away, turned off
    /// and malformed tokens all answer alike.
    #[error("not found")]
    NotFound,
    /// The team's workers are paused.
    #[error("workers are paused for this team")]
    Paused,
    /// The current version is not approved to run on its own.
    #[error("the webhook's owner has not approved this version to run on its own")]
    NotApproved,
    /// The owner can no longer run the worker.
    #[error("this webhook's owner can no longer run this worker")]
    Refused,
    /// Too many calls this minute.
    #[error("too many calls to this webhook; try again in a minute")]
    RateLimited,
    /// This server cannot store calls right now (its sealing key is not
    /// set); nothing was taken.
    #[error("this webhook cannot take calls right now; try again later")]
    Unavailable,
    /// Something failed on the server.
    #[error("internal error: {0:?}")]
    Internal(rootcause::Report),
}
