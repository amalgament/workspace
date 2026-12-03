//! The CRM calls a running program makes: `worker.crm.upsertContact` and
//! `worker.pipeline.upsertEntry`. Each passes the same token check, call
//! gate and call count as a row call, then the manifest, then the run's and
//! the worker's CRM write limits, and is written as the person the run acts
//! for, on the worker's team only.

use ::crm::domain::feed::{
    ContactUpserted, EntryUpserted, FeedError, FeedOrigin, UpsertContact, UpsertEntry,
};
use entity_access::domain::ports::EntityAccessService;
use uuid::Uuid;

use super::{WorkerRunServiceImpl, internal};
use crate::domain::models::WorkerError;
use crate::domain::ports::{WorkerData, WorkerRepo};
use crate::domain::run::models::{AdmittedCall, CrmSlot};
use crate::domain::run::ports::{KeyLock, WorkerRunRepo};

fn feed_error(error: FeedError) -> WorkerError {
    match error {
        FeedError::Invalid(reason) => WorkerError::Invalid(reason),
        FeedError::Refused(reason) => WorkerError::Refused(reason),
        FeedError::Internal(report) => WorkerError::Internal(report),
    }
}

fn same_field(left: &str, right: &str) -> bool {
    left.trim().to_lowercase() == right.trim().to_lowercase()
}

/// The key as its lock names it: a number in one spelling, so 12, 12.0 and
/// "12" take the same lock; other text trimmed.
pub(super) fn key_text(value: &serde_json::Value) -> String {
    let text = match value {
        serde_json::Value::String(text) => text.trim().to_owned(),
        other => other.to_string(),
    };
    match text.parse::<f64>() {
        Ok(number) if number.is_finite() => number.to_string(),
        _ => text,
    }
}

impl<Repo, Runs, Access, Data> WorkerRunServiceImpl<Repo, Runs, Access, Data>
where
    Repo: WorkerRepo,
    Runs: WorkerRunRepo,
    Access: EntityAccessService,
    Data: WorkerData,
{
    /// Who the CRM is asked as, and where the call came from: the run's
    /// person, the worker's team, and the app's name for anyone reading a
    /// review item it leaves.
    async fn origin(&self, call: &AdmittedCall, run_id: Uuid) -> Result<FeedOrigin, WorkerError> {
        let source = self
            .repo
            .get(call.worker_id)
            .await
            .map_err(internal)?
            .map(|stored| stored.worker.name);
        Ok(FeedOrigin {
            user: call.user.clone(),
            team: call.team,
            worker_id: Some(call.worker_id),
            run_id: Some(run_id),
            source,
        })
    }

    /// Count one CRM write against the run and the worker's day. `held`
    /// says a do-not-contact was already stored for this call, which the
    /// refusal then says too.
    async fn take_crm_write(
        &self,
        run_id: Uuid,
        call: &AdmittedCall,
        held: bool,
    ) -> Result<(), WorkerError> {
        let slot = self
            .runs
            .take_crm_write(run_id, call.worker_id, call.profile.max_crm_writes())
            .await
            .map_err(internal)?;
        let limit = match slot {
            CrmSlot::Taken => return Ok(()),
            CrmSlot::NotRunning => return Err(WorkerError::Forbidden),
            CrmSlot::RunLimit => {
                "This run reached its limit of contact and pipeline changes; the next run can carry on."
            }
            CrmSlot::DayLimit => {
                "This app reached today's limit of contact and pipeline changes. The limit resets at midnight UTC."
            }
        };
        let done = if held {
            "The do not contact was stored. Nothing else was changed."
        } else {
            "Nothing was changed."
        };
        Err(WorkerError::Refused(format!("{done} {limit}")))
    }

    pub(super) async fn crm_upsert_contact(
        &self,
        token: &str,
        run_id: Uuid,
        request: UpsertContact,
    ) -> Result<ContactUpserted, WorkerError> {
        let (claims, _slot) = self.enter_call(token, run_id).await?;
        let call = self.admit_call(claims).await?;
        if !call.manifest.crm_contacts {
            return Err(WorkerError::Undeclared(
                "this worker did not declare that it adds or matches contacts".to_owned(),
            ));
        }
        // An opt-out is stored before the write limits are looked at, so a
        // used-up run or day never turns one away. The workspace call limit
        // above still bounds these.
        let origin = self.origin(&call, run_id).await?;
        let held = request.do_not_contact.is_some();
        if held {
            self.crm
                .hold_contact(&origin, &request)
                .await
                .map_err(feed_error)?;
        }
        self.take_crm_write(run_id, &call, held).await?;
        self.crm
            .upsert_contact(&origin, request)
            .await
            .map_err(feed_error)
    }

    pub(super) async fn crm_upsert_entry(
        &self,
        token: &str,
        run_id: Uuid,
        mut request: UpsertEntry,
    ) -> Result<EntryUpserted, WorkerError> {
        let (claims, _slot) = self.enter_call(token, run_id).await?;
        let call = self.admit_call(claims).await?;
        let Some(declared) = call.manifest.pipeline(request.pipeline_id) else {
            return Err(WorkerError::Undeclared(
                "this worker did not declare that it changes this pipeline".to_owned(),
            ));
        };
        // The key field and every field sent must be declared, whether or
        // not its value is written: an undeclared name refuses the call.
        if let Some(field) = std::iter::once(&request.key_field)
            .chain(request.fields.keys())
            .find(|field| !declared.sets(field))
        {
            return Err(WorkerError::Undeclared(format!(
                "this worker did not declare that it sets \"{}\" in this pipeline",
                field.trim()
            )));
        }
        let origin = self.origin(&call, run_id).await?;
        if request.create.is_some() && !declared.create {
            return Err(WorkerError::Undeclared(
                "this worker did not declare that it adds entries to this pipeline".to_owned(),
            ));
        }
        // Two spellings of one field would let the lock below name one key
        // and the CRM write another.
        if request.fields.keys().enumerate().any(|(at, name)| {
            request
                .fields
                .keys()
                .skip(at + 1)
                .any(|other| same_field(name, other))
        }) {
            return Err(WorkerError::Invalid(
                "fields names one field twice, in two spellings".to_owned(),
            ));
        }
        self.take_crm_write(run_id, &call, false).await?;
        // The CRM holds the call to the columns that were approved, so a
        // different column given an approved name is refused there.
        request.allowed_fields = Some(declared.field_ids.clone());
        // Two upserts of one key never both add an entry.
        let key = request
            .fields
            .iter()
            .find(|(name, _)| declared.sets(name) && same_field(name, &request.key_field))
            .map(|(_, value)| key_text(value))
            .unwrap_or_default();
        let lock = self
            .runs
            .lock_key(request.pipeline_id, &key)
            .await
            .map_err(internal)?;
        let upserted = self.crm.upsert_entry(&origin, request).await;
        lock.release().await;
        upserted.map_err(feed_error)
    }
}
