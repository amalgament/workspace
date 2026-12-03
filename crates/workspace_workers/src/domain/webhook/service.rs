//! The webhook service: who manages a worker's webhook, and the checks a
//! call passes before its run starts.
//!
//! A call runs the worker as the person who turned the webhook on, on the
//! version they approved to run unattended, exactly as a routine runs as
//! its owner. Every check here is checked again by the run itself
//! (`RunAs::WebhookOwner`), whose refusals are stored as runs.

use std::sync::Arc;

use entity_access::domain::models::TeamRole;
use entity_access::domain::ports::EntityAccessService;
use macro_user_id::user_id::MacroUserIdStr;
use model_entity::EntityType;
use uuid::Uuid;

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::models::{
    AcceptedCall, Claim, CreatedWebhook, DEFERRAL_WINDOW, DELIVERY_RETENTION, DUE_BATCH,
    DeliveryOutcome, IncomingCall, KeySource, LeasedDelivery, MAX_IDEMPOTENCY_KEY_CHARS,
    MAX_WEBHOOK_BODY_BYTES, NewDelivery, NewWebhook, RECENT_DELIVERIES, RecordOutcome,
    WEBHOOK_CALLS_PER_MINUTE, WebhookRefusal, WebhookStatus,
};
use super::ports::{WorkerWebhookRepo, WorkerWebhookService};
use super::token;
use crate::domain::models::{Worker, WorkerError};
use crate::domain::ports::WorkerRepo;
use crate::domain::run::models::{RunAs, RunProgram, RunStatus, RunTrigger, StartRun};
use crate::domain::run::ports::WorkerRunService;
use crate::domain::service::{access_error, approved_unattended, internal};

/// The webhook service over worker and webhook storage, access checks and
/// the run service.
pub struct WorkerWebhookServiceImpl<Repo, Hooks, Access, Runs> {
    repo: Repo,
    hooks: Hooks,
    access: Arc<Access>,
    runs: Arc<Runs>,
    calls_per_minute: i32,
}

impl<Repo, Hooks, Access, Runs> WorkerWebhookServiceImpl<Repo, Hooks, Access, Runs> {
    /// The service, taking [`WEBHOOK_CALLS_PER_MINUTE`] calls per minute.
    pub fn new(repo: Repo, hooks: Hooks, access: Arc<Access>, runs: Arc<Runs>) -> Self {
        Self {
            repo,
            hooks,
            access,
            runs,
            calls_per_minute: WEBHOOK_CALLS_PER_MINUTE,
        }
    }

    /// Take `calls` per minute instead, for tests.
    #[must_use]
    pub fn with_calls_per_minute(mut self, calls: i32) -> Self {
        self.calls_per_minute = calls;
        self
    }
}

/// What names a call as a repeat: the sender's header when it gave one
/// (hashed when long), else its body's SHA-256.
fn idempotency(header_key: Option<&str>, body_sha256: &[u8; 32]) -> (String, KeySource) {
    match header_key.map(str::trim).filter(|key| !key.is_empty()) {
        Some(key) if key.chars().count() <= MAX_IDEMPOTENCY_KEY_CHARS => {
            (format!("header:{key}"), KeySource::Header)
        }
        Some(key) => (
            format!("header-sha256:{}", hex_of(&Sha256::digest(key.as_bytes()))),
            KeySource::Header,
        ),
        None => (format!("body:{}", hex_of(body_sha256)), KeySource::Body),
    }
}

fn hex_of(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn owner_of(created_by: &str) -> Result<MacroUserIdStr<'static>, WebhookRefusal> {
    MacroUserIdStr::try_from(created_by.to_owned())
        .map_err(|_| WebhookRefusal::Internal(rootcause::report!("malformed webhook owner")))
}

/// The body parsed as JSON or as a form, when it parses.
pub fn parsed_body(media: &str, raw: &str) -> Value {
    if media == "application/x-www-form-urlencoded" {
        let mut fields: Map<String, Value> = Map::new();
        for (key, value) in url::form_urlencoded::parse(raw.as_bytes()) {
            let value = Value::String(value.into_owned());
            match fields.get_mut(key.as_ref()) {
                Some(Value::Array(values)) => values.push(value),
                Some(first) => *first = Value::Array(vec![first.take(), value]),
                None => {
                    fields.insert(key.into_owned(), value);
                }
            }
        }
        return Value::Object(fields);
    }
    // Senders differ in the type they claim, so plain text that is JSON is
    // taken as JSON too.
    serde_json::from_str(raw).unwrap_or(Value::Null)
}

fn refusal_internal(error: impl std::error::Error + Send + Sync + 'static) -> WebhookRefusal {
    WebhookRefusal::Internal(rootcause::Report::new(error).into_dynamic())
}

impl<Repo, Hooks, Access, Runs> WorkerWebhookServiceImpl<Repo, Hooks, Access, Runs>
where
    Repo: WorkerRepo,
    Hooks: WorkerWebhookRepo,
    Access: EntityAccessService,
    Runs: WorkerRunService,
{
    /// The worker, when `manager` owns it or owns or administers its team.
    /// Someone who cannot open it at all reads it as not found.
    async fn managed(
        &self,
        worker_id: Uuid,
        manager: &MacroUserIdStr<'static>,
    ) -> Result<Worker, WorkerError> {
        let worker = self
            .repo
            .get(worker_id)
            .await
            .map_err(internal)?
            .ok_or(WorkerError::NotFound)?
            .worker;
        if worker.user_id.as_ref() == manager.as_ref() {
            return Ok(worker);
        }
        if let Some(team) = worker.team_id
            && self
                .access
                .get_user_team(manager)
                .await
                .map_err(access_error)?
                .is_some_and(|info| {
                    info.team_id == team && matches!(info.role, TeamRole::Owner | TeamRole::Admin)
                })
        {
            return Ok(worker);
        }
        match self
            .access
            .get_access_level(Some(manager), &worker_id.to_string(), EntityType::Worker)
            .await
            .map_err(access_error)?
        {
            Some(_) => Err(WorkerError::Forbidden),
            None => Err(WorkerError::NotFound),
        }
    }

    /// Whether `owner` approves the worker's current version to run on its
    /// own.
    async fn still_approved(
        &self,
        worker: Uuid,
        owner: &MacroUserIdStr<'static>,
    ) -> Result<bool, WorkerError> {
        let Some(stored) = self.repo.get(worker).await.map_err(internal)? else {
            return Ok(false);
        };
        let Some(version) = self
            .repo
            .get_version(worker, stored.worker.current_version)
            .await
            .map_err(internal)?
        else {
            return Ok(false);
        };
        let consent = self
            .repo
            .get_consent(worker, owner)
            .await
            .map_err(internal)?;
        Ok(approved_unattended(&version, consent.as_ref()))
    }

    async fn record(&self, webhook: Uuid, outcome: DeliveryOutcome) -> Result<(), WebhookRefusal> {
        self.hooks
            .record_outcome(webhook, outcome)
            .await
            .map_err(refusal_internal)
    }
}

impl<Repo, Hooks, Access, Runs> WorkerWebhookService
    for WorkerWebhookServiceImpl<Repo, Hooks, Access, Runs>
where
    Repo: WorkerRepo,
    Hooks: WorkerWebhookRepo,
    Access: EntityAccessService,
    Runs: WorkerRunService,
{
    #[tracing::instrument(name = "workers.webhook_status", skip_all, fields(worker_id = %worker), err)]
    async fn status(
        &self,
        worker: Uuid,
        manager: MacroUserIdStr<'static>,
    ) -> Result<WebhookStatus, WorkerError> {
        self.managed(worker, &manager).await?;
        let webhook = self.hooks.live(worker).await.map_err(internal)?;
        let recent = self
            .hooks
            .recent_deliveries(worker, RECENT_DELIVERIES)
            .await
            .map_err(internal)?;
        Ok(WebhookStatus {
            enabled: webhook.is_some(),
            webhook,
            recent,
        })
    }

    #[tracing::instrument(name = "workers.webhook_enable", skip_all, fields(worker_id = %worker), err)]
    async fn enable(
        &self,
        worker: Uuid,
        manager: MacroUserIdStr<'static>,
    ) -> Result<CreatedWebhook, WorkerError> {
        let stored = self.managed(worker, &manager).await?;
        let team = stored.team_id.ok_or(WorkerError::NoTeam)?;
        // Its runs act as the manager, so they must be able to run it as a
        // routine's owner would: on its team, able to open it, and never a
        // support seat.
        self.runs.check_routine(worker, &manager).await?;
        let secret = token::generate();
        let created = self
            .hooks
            .create(&NewWebhook {
                id: Uuid::now_v7(),
                worker_id: worker,
                team_id: team,
                token_hash: token::hash(&secret),
                display_id: token::display_id(),
                created_by: manager.as_ref().to_owned(),
            })
            .await
            .map_err(internal)?;
        if !created {
            return Err(WorkerError::Invalid(
                "this worker already has a webhook; rotate it for a new address".to_owned(),
            ));
        }
        let webhook = self
            .hooks
            .live(worker)
            .await
            .map_err(internal)?
            .ok_or(WorkerError::NotFound)?;
        Ok(CreatedWebhook {
            webhook,
            token: secret,
        })
    }

    #[tracing::instrument(name = "workers.webhook_rotate", skip_all, fields(worker_id = %worker), err)]
    async fn rotate(
        &self,
        worker: Uuid,
        manager: MacroUserIdStr<'static>,
    ) -> Result<CreatedWebhook, WorkerError> {
        self.managed(worker, &manager).await?;
        let secret = token::generate();
        let webhook = self
            .hooks
            .rotate(worker, token::hash(&secret), &token::display_id())
            .await
            .map_err(internal)?
            .ok_or(WorkerError::NotFound)?;
        Ok(CreatedWebhook {
            webhook,
            token: secret,
        })
    }

    #[tracing::instrument(name = "workers.webhook_disable", skip_all, fields(worker_id = %worker), err)]
    async fn disable(
        &self,
        worker: Uuid,
        manager: MacroUserIdStr<'static>,
    ) -> Result<(), WorkerError> {
        self.managed(worker, &manager).await?;
        if self.hooks.revoke(worker).await.map_err(internal)? {
            Ok(())
        } else {
            Err(WorkerError::NotFound)
        }
    }

    // An unknown token is the common, expected answer: no `err` here, so a
    // probe never logs at error level. The router logs a lookup failure.
    #[tracing::instrument(name = "workers.webhook_token_lookup", skip_all)]
    async fn knows(&self, secret: &str) -> Result<(), WebhookRefusal> {
        if !token::well_formed(secret) {
            return Err(WebhookRefusal::NotFound);
        }
        self.hooks
            .by_token_hash(token::hash(secret))
            .await
            .map_err(refusal_internal)?
            .map(|_| ())
            .ok_or(WebhookRefusal::NotFound)
    }

    #[tracing::instrument(
        name = "workers.webhook_accept",
        skip_all,
        fields(worker_id, webhook_id, outcome),
        err
    )]
    async fn accept(
        &self,
        secret: &str,
        call: IncomingCall,
    ) -> Result<AcceptedCall, WebhookRefusal> {
        let span = tracing::Span::current();
        // Unknown, rotated, turned off and malformed tokens answer alike;
        // the format is public, so checking it first reveals nothing.
        if !token::well_formed(secret) {
            return Err(WebhookRefusal::NotFound);
        }
        // Without the key that seals bodies, no call is taken: nothing is
        // stored, counted or claimed, and the sender retries later.
        if !self.hooks.stores_bodies() {
            span.record("outcome", "unavailable");
            return Err(WebhookRefusal::Unavailable);
        }
        let hook = self
            .hooks
            .by_token_hash(token::hash(secret))
            .await
            .map_err(refusal_internal)?
            .ok_or(WebhookRefusal::NotFound)?;
        span.record("worker_id", tracing::field::display(hook.worker_id));
        span.record("webhook_id", tracing::field::display(hook.id));
        // The rate comes first and writes nothing past it: a flood stores
        // no record, and every record below was counted here.
        if !self
            .hooks
            .take_call(hook.id, self.calls_per_minute)
            .await
            .map_err(refusal_internal)?
        {
            span.record("outcome", DeliveryOutcome::RateLimited.as_ref());
            return Err(WebhookRefusal::RateLimited);
        }
        let worker = self
            .repo
            .get(hook.worker_id)
            .await
            .map_err(refusal_internal)?
            .ok_or(WebhookRefusal::NotFound)?
            .worker;
        let body_sha256: [u8; 32] = Sha256::digest(call.raw_body.as_bytes()).into();
        let (idempotency_key, key_source) = idempotency(call.header_key.as_deref(), &body_sha256);
        let size_bytes =
            i32::try_from(call.raw_body.len().min(MAX_WEBHOOK_BODY_BYTES)).unwrap_or(i32::MAX);
        let mut record = NewDelivery {
            id: Uuid::now_v7(),
            webhook_id: hook.id,
            worker_id: worker.id,
            team_id: hook.team_id,
            content_type: call.content_type,
            size_bytes,
            body_sha256,
            idempotency_key,
            key_source,
            raw_body: None,
            headers: None,
            run_id: Uuid::now_v7(),
        };
        // A refused call is recorded without its body.
        let refuse = async |outcome: DeliveryOutcome,
                            kept: RecordOutcome,
                            refusal: WebhookRefusal,
                            record: &NewDelivery| {
            span.record("outcome", outcome.as_ref());
            self.record(hook.id, outcome).await?;
            self.hooks
                .record_refused(record, kept)
                .await
                .map_err(refusal_internal)?;
            Err(refusal)
        };
        if worker.team_id != Some(hook.team_id) {
            return refuse(
                DeliveryOutcome::Refused,
                RecordOutcome::Refused,
                WebhookRefusal::Refused,
                &record,
            )
            .await;
        }
        if self
            .repo
            .paused(hook.team_id)
            .await
            .map_err(refusal_internal)?
        {
            return refuse(
                DeliveryOutcome::Paused,
                RecordOutcome::Paused,
                WebhookRefusal::Paused,
                &record,
            )
            .await;
        }
        let owner = owner_of(&hook.created_by)?;
        let version = self
            .repo
            .get_version(worker.id, worker.current_version)
            .await
            .map_err(refusal_internal)?
            .ok_or(WebhookRefusal::NotFound)?;
        let consent = self
            .repo
            .get_consent(worker.id, &owner)
            .await
            .map_err(refusal_internal)?;
        if !approved_unattended(&version, consent.as_ref()) {
            return refuse(
                DeliveryOutcome::NotApproved,
                RecordOutcome::NotApproved,
                WebhookRefusal::NotApproved,
                &record,
            )
            .await;
        }
        match self.runs.check_routine(worker.id, &owner).await {
            Ok(()) => {}
            Err(error @ (WorkerError::Access(_) | WorkerError::Internal(_))) => {
                return Err(refusal_internal(error));
            }
            Err(_) => {
                return refuse(
                    DeliveryOutcome::Refused,
                    RecordOutcome::Refused,
                    WebhookRefusal::Refused,
                    &record,
                )
                .await;
            }
        }
        // Taken: stored with its body, queued, before the sender hears back,
        // so a host that stops before the run starts loses nothing. A call
        // whose key is held answers that call's run and starts nothing.
        record.raw_body = Some(call.raw_body);
        record.headers = Some(call.headers);
        let run_id = record.run_id;
        let claim = self.hooks.claim(&record).await.map_err(refusal_internal)?;
        if let Claim::Duplicate { run_id } = claim {
            span.record("outcome", RecordOutcome::Duplicate.as_ref());
            return Ok(AcceptedCall {
                delivery_id: record.id,
                run_id,
                duplicate: true,
                worker_id: worker.id,
                webhook_id: hook.id,
                owner,
            });
        }
        span.record("outcome", DeliveryOutcome::Accepted.as_ref());
        self.record(hook.id, DeliveryOutcome::Accepted).await?;
        Ok(AcceptedCall {
            delivery_id: record.id,
            run_id,
            duplicate: false,
            worker_id: worker.id,
            webhook_id: hook.id,
            owner,
        })
    }

    #[tracing::instrument(name = "workers.webhook_take", skip_all, fields(delivery_id = %delivery), err)]
    async fn take(&self, delivery: Uuid) -> Result<Option<LeasedDelivery>, WorkerError> {
        Ok(self
            .hooks
            .lease(Some(delivery), 1)
            .await
            .map_err(internal)?
            .into_iter()
            .next())
    }

    #[tracing::instrument(name = "workers.webhook_due", skip_all, fields(taken), err)]
    async fn due(&self) -> Result<Vec<LeasedDelivery>, WorkerError> {
        let taken = self.hooks.lease(None, DUE_BATCH).await.map_err(internal)?;
        tracing::Span::current().record("taken", taken.len());
        Ok(taken)
    }

    #[tracing::instrument(
        name = "workers.webhook_run",
        skip_all,
        fields(delivery_id = %leased.id, worker_id = %leased.worker_id, run_id = %leased.run_id, outcome),
        err
    )]
    async fn run(&self, leased: LeasedDelivery) -> Result<(), WorkerError> {
        let span = tracing::Span::current();
        let finish = async |outcome: RecordOutcome| {
            span.record("outcome", outcome.as_ref());
            self.hooks
                .finish_delivery(leased.id, outcome)
                .await
                .map_err(internal)
        };
        // A run a stopped host already started is never started twice; its
        // run record says how it ended.
        if leased.already_started {
            return finish(RecordOutcome::Accepted).await;
        }
        let within_window = chrono::Utc::now() - leased.received_at < DEFERRAL_WINDOW;
        // A body that is there but did not open now (the key service failed)
        // is tried again with the usual backoff: the sender was told it was
        // taken. Only a body that is truly gone ends the call.
        if leased.payload_unreadable {
            if within_window {
                span.record("outcome", RecordOutcome::Queued.as_ref());
                return self.hooks.requeue(leased.id).await.map_err(internal);
            }
            return finish(RecordOutcome::NotStarted).await;
        }
        let Some(raw_body) = leased.raw_body.clone() else {
            return finish(RecordOutcome::NotStarted).await;
        };
        let Ok(owner) = MacroUserIdStr::try_from(leased.created_by.clone()) else {
            return finish(RecordOutcome::NotStarted).await;
        };
        // What held when the call was taken must still hold: its webhook is
        // live under the same token, the team is not paused, and the owner
        // still approves the current version. Otherwise it never runs, and
        // keeps its key so a repeat does not run either.
        if !leased.webhook_live
            || self.repo.paused(leased.team_id).await.map_err(internal)?
            || !self.still_approved(leased.worker_id, &owner).await?
        {
            return finish(RecordOutcome::Withdrawn).await;
        }
        let input = json!({
            "method": "POST",
            "headers": leased.headers.clone().unwrap_or(Value::Null),
            "body": parsed_body(&leased.content_type, &raw_body),
            "rawBody": raw_body,
            "receivedAt": leased.received_at.to_rfc3339(),
        });
        // The run record keeps the body's outline, never the body.
        let kept = json!({
            "method": "POST",
            "contentType": leased.content_type,
            "size": leased.size_bytes,
            "bodySha256": hex_of(&leased.body_sha256),
            "receivedAt": leased.received_at.to_rfc3339(),
        });
        let outcome = self
            .runs
            .run_with_id(
                leased.run_id,
                leased.worker_id,
                RunAs::WebhookOwner {
                    owner,
                    webhook_id: leased.webhook_id,
                },
                StartRun {
                    program: RunProgram::default(),
                    input,
                    trigger: RunTrigger::Webhook,
                    depth: 0,
                    version: None,
                },
                Some(kept),
            )
            .await;
        match outcome {
            // Nothing could start yet (the team is running as many workers
            // as it can, or the platform could not answer): try again,
            // backing off, for up to the deferral window; then let the key
            // go, so the sender's retry runs.
            Ok(run) if run.status == RunStatus::Busy => {
                if within_window {
                    span.record("outcome", RecordOutcome::Queued.as_ref());
                    self.hooks.requeue(leased.id).await.map_err(internal)
                } else {
                    finish(RecordOutcome::NotStarted).await
                }
            }
            Ok(_) => finish(RecordOutcome::Accepted).await,
            Err(error @ (WorkerError::Access(_) | WorkerError::Internal(_))) => {
                tracing::warn!(error = ?error, "worker webhook run failed to start");
                if within_window {
                    span.record("outcome", RecordOutcome::Queued.as_ref());
                    self.hooks.requeue(leased.id).await.map_err(internal)
                } else {
                    finish(RecordOutcome::NotStarted).await
                }
            }
            // Refused before anything was stored (the owner can no longer
            // reach the worker): give up and let the key go.
            Err(_) => finish(RecordOutcome::NotStarted).await,
        }
    }

    #[tracing::instrument(name = "workers.webhook_sweep", skip_all, fields(purged), err)]
    async fn sweep(&self) -> Result<u64, WorkerError> {
        let purged = self
            .hooks
            .purge_deliveries(chrono::Utc::now() - DELIVERY_RETENTION)
            .await
            .map_err(internal)?;
        tracing::Span::current().record("purged", purged);
        Ok(purged)
    }
}
