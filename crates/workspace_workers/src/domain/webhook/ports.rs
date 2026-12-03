//! What a worker's webhook needs from storage, and what it offers.

use macro_user_id::user_id::MacroUserIdStr;
use uuid::Uuid;

use chrono::{DateTime, Utc};

use super::models::{
    AcceptedCall, Claim, CreatedWebhook, DeliveryOutcome, DeliveryRecord, IncomingCall,
    LeasedDelivery, LiveWebhook, NewDelivery, NewWebhook, RecordOutcome, WebhookRefusal,
    WebhookStatus, WorkerWebhook,
};
use crate::domain::models::WorkerError;

/// Worker webhook persistence.
pub trait WorkerWebhookRepo: Send + Sync + 'static {
    /// The adapter's error.
    type Err: std::error::Error + Send + Sync + 'static;

    /// Whether calls' bodies can be stored sealed; when not, no call is
    /// taken at all.
    fn stores_bodies(&self) -> bool {
        true
    }

    /// The worker's live webhook, if it has one.
    fn live(
        &self,
        worker: Uuid,
    ) -> impl Future<Output = Result<Option<WorkerWebhook>, Self::Err>> + Send;

    /// Store a new live webhook; false when the worker already has one.
    fn create(&self, webhook: &NewWebhook) -> impl Future<Output = Result<bool, Self::Err>> + Send;

    /// Replace the live webhook's token and display id, so the old token
    /// stops at once;
    /// `None` when the worker has no live webhook.
    fn rotate(
        &self,
        worker: Uuid,
        token_hash: [u8; 32],
        display_id: &str,
    ) -> impl Future<Output = Result<Option<WorkerWebhook>, Self::Err>> + Send;

    /// Turn off the worker's live webhook for good; false when it had none.
    fn revoke(&self, worker: Uuid) -> impl Future<Output = Result<bool, Self::Err>> + Send;

    /// The live, enabled webhook whose token hashes to `token_hash`.
    fn by_token_hash(
        &self,
        token_hash: [u8; 32],
    ) -> impl Future<Output = Result<Option<LiveWebhook>, Self::Err>> + Send;

    /// Record what came of the last call with a live token.
    fn record_outcome(
        &self,
        webhook: Uuid,
        outcome: DeliveryOutcome,
    ) -> impl Future<Output = Result<(), Self::Err>> + Send;

    /// Count a call in the webhook's one-minute window; false, with nothing
    /// written, when the window already holds `limit`. Every call the
    /// webhook records is counted first, so this also caps its records.
    fn take_call(
        &self,
        webhook: Uuid,
        limit: i32,
    ) -> impl Future<Output = Result<bool, Self::Err>> + Send;

    /// Store the outline of a call refused after its token (no body).
    fn record_refused(
        &self,
        call: &NewDelivery,
        outcome: RecordOutcome,
    ) -> impl Future<Output = Result<(), Self::Err>> + Send;

    /// Store a taken call with its body, queued to run, holding its key, in
    /// one step with no read before the write: a body key held longer than
    /// the body window is let go first, and a call whose key is held is
    /// stored (without its body) as a duplicate of the holder's run.
    fn claim(&self, call: &NewDelivery) -> impl Future<Output = Result<Claim, Self::Err>> + Send;

    /// Take queued runs that are due (`only`, or up to `limit` of any), and
    /// starting runs whose host's lease ran out, for this host until
    /// `RUN_LEASE` from now.
    fn lease(
        &self,
        only: Option<Uuid>,
        limit: i64,
    ) -> impl Future<Output = Result<Vec<LeasedDelivery>, Self::Err>> + Send;

    /// Put a run that could not start yet back in the queue, backing off.
    fn requeue(&self, delivery: Uuid) -> impl Future<Output = Result<(), Self::Err>> + Send;

    /// End a call's run for good: `Accepted` (it started) or `NotStarted`
    /// (it gave up, letting its key go). Its body and headers are dropped.
    fn finish_delivery(
        &self,
        delivery: Uuid,
        outcome: RecordOutcome,
    ) -> impl Future<Output = Result<(), Self::Err>> + Send;

    /// The worker's last `limit` calls, newest first.
    fn recent_deliveries(
        &self,
        worker: Uuid,
        limit: i64,
    ) -> impl Future<Output = Result<Vec<DeliveryRecord>, Self::Err>> + Send;

    /// Delete call records received before `before`; answers how many.
    fn purge_deliveries(
        &self,
        before: DateTime<Utc>,
    ) -> impl Future<Output = Result<u64, Self::Err>> + Send;
}

/// The webhook use cases. Managing takes a person's own signed-in session,
/// which the inbound adapter checks; the AI tools never manage a webhook
/// or see its token.
pub trait WorkerWebhookService: Send + Sync + 'static {
    /// Whether the worker takes webhook calls, for its owner or the team's
    /// owners and admins.
    fn status(
        &self,
        worker: Uuid,
        manager: MacroUserIdStr<'static>,
    ) -> impl Future<Output = Result<WebhookStatus, WorkerError>> + Send;

    /// Turn on the worker's webhook; its runs act as `manager`, on the
    /// version they approved to run on its own.
    fn enable(
        &self,
        worker: Uuid,
        manager: MacroUserIdStr<'static>,
    ) -> impl Future<Output = Result<CreatedWebhook, WorkerError>> + Send;

    /// Give the live webhook a new token; the old one stops at once.
    fn rotate(
        &self,
        worker: Uuid,
        manager: MacroUserIdStr<'static>,
    ) -> impl Future<Output = Result<CreatedWebhook, WorkerError>> + Send;

    /// Turn the webhook off; its URL stops working for good.
    fn disable(
        &self,
        worker: Uuid,
        manager: MacroUserIdStr<'static>,
    ) -> impl Future<Output = Result<(), WorkerError>> + Send;

    /// Whether `token` belongs to a live webhook, checked before the body is
    /// read so an unknown token costs no buffering. Unknown, rotated, turned
    /// off and malformed tokens all answer [`WebhookRefusal::NotFound`].
    fn knows(&self, token: &str) -> impl Future<Output = Result<(), WebhookRefusal>> + Send;

    /// Check a call that passed its size and content type checks against
    /// its token, the rate, the team switch, the owner's approval and
    /// whether the owner can still run the worker; record it (a refusal
    /// without its body); skip it as a repeat when its key is held; else
    /// queue its run durably and answer the run's id.
    fn accept(
        &self,
        token: &str,
        call: IncomingCall,
    ) -> impl Future<Output = Result<AcceptedCall, WebhookRefusal>> + Send;

    /// Take one call's queued run to start now, if it is still due.
    fn take(
        &self,
        delivery: Uuid,
    ) -> impl Future<Output = Result<Option<LeasedDelivery>, WorkerError>> + Send;

    /// Take the queued runs that are due, and those a stopped host left.
    fn due(&self) -> impl Future<Output = Result<Vec<LeasedDelivery>, WorkerError>> + Send;

    /// Run a taken call's run to its end, then record it: started, back in
    /// the queue (nothing could start yet), or given up.
    fn run(&self, leased: LeasedDelivery) -> impl Future<Output = Result<(), WorkerError>> + Send;

    /// Delete call records past [`super::models::DELIVERY_RETENTION`].
    fn sweep(&self) -> impl Future<Output = Result<u64, WorkerError>> + Send;
}
