//! Ports for imports through an approved mapping: reading a connected app's
//! records, asking the model for a mapping, and storing the run.

use std::collections::HashMap;
use std::time::Duration;

use macro_user_id::user_id::MacroUserIdStr;
use thiserror::Error;
use uuid::Uuid;

use super::Result;
use crate::domain::models::mapped::{MappedRun, MappedRunStatus, ResourceProgress};

/// One of a connected app's tools, as its directory lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct AppTool {
    /// The tool's slug.
    pub slug: String,
    /// What it does.
    pub description: String,
    /// The JSON schema of its arguments.
    pub input_schema: serde_json::Value,
    /// The directory's tags (`readOnlyHint`, ...).
    pub tags: Vec<String>,
}

/// Why reading a connected app failed.
#[derive(Debug, Error)]
pub enum AppReadError {
    /// The person has not connected the app, or turned it off.
    #[error("{0} is not connected")]
    NotConnected(String),
    /// The app or Composio asked us to slow down.
    #[error("the app is rate limiting reads")]
    RateLimited {
        /// How long it asked us to wait, when it said.
        retry_after: Option<Duration>,
    },
    /// The app refused this read; retrying it will not help.
    #[error("the app refused the read: {0}")]
    Refused(String),
    /// Anything else; retrying may help.
    #[error(transparent)]
    Failed(#[from] anyhow::Error),
}

/// Reads a connected app's records through its own tools. Read-only: the
/// import never calls a tool the discovery did not pick as a listing.
#[async_trait::async_trait]
pub trait AppRecords: Send + Sync + 'static {
    /// The tools `toolkit` offers.
    async fn tools(
        &self,
        user: &MacroUserIdStr<'static>,
        toolkit: &str,
    ) -> std::result::Result<Vec<AppTool>, AppReadError>;

    /// The id of the person's connected account for `toolkit`: team CRM
    /// records carry it, so teammates importing different accounts of the
    /// same app never skip each other's records.
    async fn account(
        &self,
        user: &MacroUserIdStr<'static>,
        toolkit: &str,
    ) -> std::result::Result<String, AppReadError>;

    /// Run `tool` with `arguments` for the person's connected account and
    /// return what it answered. Each call is billed and counted.
    async fn read(
        &self,
        user: &MacroUserIdStr<'static>,
        toolkit: &str,
        tool: &str,
        arguments: serde_json::Value,
    ) -> std::result::Result<serde_json::Value, AppReadError>;
}

/// Why the model gave no mapping.
#[derive(Debug, Error)]
pub enum MappingModelError {
    /// The AI work was not funded: no credits, a spend limit, or no prepaid
    /// funding in this process. No model was called.
    #[error("AI is not available for this import: {0}")]
    Refused(String),
    /// The model failed or answered something unreadable.
    #[error(transparent)]
    Failed(#[from] anyhow::Error),
}

/// Asks the model for a mapping once, inside a funded run.
#[async_trait::async_trait]
pub trait MappingModel: Send + Sync + 'static {
    /// The model's proposed mapping for `prompt`, as JSON matching
    /// `schema`. `run_id` keys the funded run, so a retried proposal for the
    /// same run reuses it.
    async fn propose(
        &self,
        user: &MacroUserIdStr<'static>,
        run_id: Uuid,
        system: &str,
        prompt: &str,
        schema: serde_json::Value,
    ) -> std::result::Result<serde_json::Value, MappingModelError>;
}

/// One copied record, for the ledger.
#[derive(Debug, Clone, PartialEq)]
pub struct MappedLedgerRecord {
    /// `<tool>:<key>`.
    pub foreign_id: String,
    /// The Macro object it became.
    pub entity_id: String,
    /// What kind of object that is.
    pub entity_type: String,
    /// A label for lists.
    pub label: String,
    /// For a record in the team's CRM, the connected account it came from:
    /// it is recorded as the team's copy, and teammates importing the same
    /// account skip it.
    pub team_account: Option<String>,
}

/// A record about to be written whose write cannot be repeated safely (a
/// table row, a deal): recorded as pending first, so a replay after a stop
/// skips it rather than writing it twice.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingRecord {
    /// `<tool>:<key>`.
    pub foreign_id: String,
    /// A label for lists.
    pub label: String,
    /// For a record in the team's CRM, the connected account it comes from.
    pub team_account: Option<String>,
}

/// What the ledger knows of a record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LedgerState {
    /// Copied, as this Macro entity.
    Imported(String),
    /// Being written when a copy stopped; whether it was written is not
    /// known, so it is not written again.
    Pending,
    /// A teammate's copy of the same account's record is being written.
    HeldByTeammate,
}

/// Why a copy could not start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartCopy {
    /// It started; the run is now `copying` under this process's lease.
    Started,
    /// No such proposed run for this person and review.
    NotProposed,
    /// Another copy of the same app is running.
    Busy,
    /// A teammate is copying the same app into the team's CRM.
    TeammateCopying,
}

/// Where mapped import runs and their ledger rows are stored.
#[async_trait::async_trait]
pub trait MappedImportRepo: Send + Sync + 'static {
    /// Store a freshly proposed run.
    async fn insert_proposed(&self, run: &MappedRun) -> Result<()>;

    /// The person's run `id`.
    async fn get(&self, user: &MacroUserIdStr<'static>, id: Uuid) -> Result<Option<MappedRun>>;

    /// Tie a proposed run to the review presenting it. Refused (false) once
    /// it is tied to another review or no longer proposed.
    async fn attach_review(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
        review_id: Uuid,
    ) -> Result<bool>;

    /// Move a proposed run tied to `review_id` to `copying`, held by
    /// `owner` until `lease` from now. A run writing the team's CRM does not
    /// start while a teammate's run of the same app that writes it copies.
    async fn start_copy(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
        review_id: Uuid,
        owner: Uuid,
        lease: Duration,
    ) -> Result<StartCopy>;

    /// Save progress, and record `records` in the ledger under `source`, in
    /// one transaction, while `owner` still holds the copying run; renews
    /// the lease. False when the run was cancelled or taken over.
    async fn save_progress(
        &self,
        id: Uuid,
        owner: Uuid,
        lease: Duration,
        progress: &[ResourceProgress],
        root_folder_id: Option<Uuid>,
        records: &[MappedLedgerRecord],
    ) -> Result<bool>;

    /// Extend `owner`'s lease on a copying run by `lease` from now. False
    /// when it no longer holds the run (taken over or cancelled).
    async fn renew_lease(&self, id: Uuid, owner: Uuid, lease: Duration) -> Result<bool>;

    /// End the run as `status` while `owner` holds it.
    async fn finish(
        &self,
        id: Uuid,
        owner: Uuid,
        status: MappedRunStatus,
        error: Option<&str>,
    ) -> Result<()>;

    /// Dismiss a proposed or copying run. Returns whether it changed.
    async fn cancel(&self, user: &MacroUserIdStr<'static>, id: Uuid) -> Result<bool>;

    /// Take over copying runs whose lease lapsed (the person's only, when
    /// `user` is given), at most `limit`. A run adopted too often fails.
    async fn adopt_stalled(
        &self,
        owner: Uuid,
        lease: Duration,
        user: Option<&MacroUserIdStr<'static>>,
        limit: i64,
    ) -> Result<Vec<MappedRun>>;

    /// What the ledger knows of `foreign_ids` under `source`: the person's
    /// own rows whatever account they came from (a reconnect issues a new
    /// account id), and with `team_account`, the team copies teammates
    /// imported from that same account.
    async fn imported(
        &self,
        user: &MacroUserIdStr<'static>,
        source: &str,
        foreign_ids: &[String],
        team_account: Option<&str>,
    ) -> Result<HashMap<String, LedgerState>>;

    /// Record `records` as pending while `owner` holds the copying run.
    /// False when it no longer does.
    async fn mark_pending(&self, id: Uuid, owner: Uuid, records: &[PendingRecord]) -> Result<bool>;

    /// Forget the pending rows among `foreign_ids` of the run's ledger
    /// source, while `owner` holds it: their writes definitely failed.
    async fn release_pending(&self, id: Uuid, owner: Uuid, foreign_ids: &[String]) -> Result<()>;

    /// Forget every pending row of the person's imports from `toolkit`, so
    /// the next run writes those records again, unless a copy of it is
    /// running. Returns how many were forgotten, or `None` while one runs.
    async fn release_unconfirmed(
        &self,
        user: &MacroUserIdStr<'static>,
        toolkit: &str,
    ) -> Result<Option<u64>>;

    /// Count one Composio call for the person's connection to `toolkit`
    /// today (UTC) at `limits.price`, against the same limits as every other
    /// import call: `cap` calls a day per connection, the organization's day,
    /// its free allowance when it never bought credits, and, for a copy
    /// (`run`), the run's ceiling, which fails the run.
    async fn reserve_call(
        &self,
        user: &MacroUserIdStr<'static>,
        toolkit: &str,
        cap: u64,
        run: Option<uuid::Uuid>,
        limits: crate::domain::models::calls::CallLimits,
    ) -> Result<crate::domain::models::calls::ImportCall>;
}
