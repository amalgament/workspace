//! Normalize once, then durably admit each eligible user-owned action.

use std::sync::Arc;

use super::*;

#[cfg(test)]
mod test;

/// Keyset paging bounds memory without truncating an event's fan-out. A failed
/// page or access lookup leaves intake unacknowledged; redelivery deduplicates
/// any earlier inserts.
pub struct EventAdmissionService<R, A, P = NoPipelines> {
    repository: Arc<R>,
    access: Arc<A>,
    pipelines: Arc<P>,
    page_size: PageSize,
}

impl<R, A> EventAdmissionService<R, A> {
    pub fn new(repository: Arc<R>, access: Arc<A>, page_size: PageSize) -> Self {
        Self {
            repository,
            access,
            pipelines: Arc::new(NoPipelines),
            page_size,
        }
    }
}

impl<R, A, P> EventAdmissionService<R, A, P> {
    /// Read which database writes were to a pipeline's entries, so they
    /// also start `pipeline.entry_added` and `pipeline.stage_changed` routines.
    pub fn with_pipelines<Q>(self, pipelines: Arc<Q>) -> EventAdmissionService<R, A, Q> {
        EventAdmissionService {
            repository: self.repository,
            access: self.access,
            pipelines,
            page_size: self.page_size,
        }
    }
}

impl<R: EventRunRepository, A: CurrentOwnerAccess, P> EventAdmissionService<R, A, P> {
    /// Admit `event` to one candidate if it is eligible now. False when it is
    /// not: disabled, changed, filtered out, or not the owner's to see.
    async fn admit_candidate(
        &self,
        configuration: EventActionConfiguration,
        event: &EventReference,
        incoming: Option<&IncomingEvent>,
    ) -> Result<bool, Report> {
        let pending = PendingEventRun {
            action_id: configuration.action_id,
            revision: configuration.revision,
            event: event.clone(),
            admitted_at: Utc::now(),
        };
        if configuration.check_pending(&pending).is_err() {
            return Ok(false);
        }
        let Owner::User(owner) = &configuration.owner else {
            return Ok(false);
        };
        if incoming.is_some_and(|incoming| !incoming.is_for_owner(owner)) {
            return Ok(false);
        }
        let Some(access) = self.access.authorize(owner, event).await? else {
            return Ok(false);
        };
        let Ok(run) = AuthorizedEventRun::prepare(pending, &configuration, access) else {
            return Ok(false);
        };
        let backlogged = self
            .repository
            .waiting_runs(configuration.action_id)
            .await?
            >= MAX_WAITING_EVENT_RUNS;
        let admitted = self
            .repository
            .admit(
                configuration.action_id,
                configuration.revision,
                &configuration.filters.run_event(event),
            )
            .await?
            == AdmissionResult::Admitted;
        if !admitted || !backlogged {
            return Ok(admitted);
        }
        // Rows fold into a waiting run, which reads them all; anything else
        // is finished at once. Both keep the event's key, so redelivery
        // stays deduplicated, and say why in the routine's history.
        if matches!(event.source(), EventSource::DatabaseRows { .. })
            && self
                .repository
                .coalesce_rows(
                    run.pending.key(),
                    run.pending.revision,
                    ActionExecutionRecord::coalesced(configuration.action_id, Utc::now()),
                )
                .await?
        {
            return Ok(false);
        }
        self.repository
            .skip_pending(
                run.pending.key(),
                run.pending.revision,
                CancellationReason::Backlogged,
                ActionExecutionRecord::backlogged(configuration.action_id, Utc::now()),
            )
            .await?;
        Ok(false)
    }
}

impl<R: EventRunRepository, A: CurrentOwnerAccess, P: PipelineChanges> EventIngestion
    for EventAdmissionService<R, A, P>
{
    async fn ingest(&self, incoming: &IncomingEvent) -> Result<EventIngestionResult, Report> {
        self.wake_watchers(incoming).await;
        let mut events = match incoming.references() {
            Ok(events) => events,
            Err(reason) => return Ok(EventIngestionResult::Rejected(reason)),
        };
        // A person's write to a pipeline's table is also about its entries.
        if let (Some(write), Ok(event_id)) = (
            incoming.person_tables_changed(),
            EventId::try_from(incoming.event_id),
        ) {
            let changes = self.pipelines.pipeline_changes(write).await?;
            events.extend(pipeline_references(
                event_id,
                write.database_id.into_uuid(),
                &changes,
            ));
        }
        let mut inserted = 0;
        for event in &events {
            inserted += self.admit_all(event, incoming).await?;
        }
        Ok(EventIngestionResult::Admitted { inserted })
    }
}

impl<R: EventRunRepository, A: CurrentOwnerAccess, P> EventAdmissionService<R, A, P> {
    /// Wake the `date_column` routines watching a table a write touched,
    /// whoever wrote: the check finds due rows by date, and a routine's own
    /// write finds nothing again, since its boundary has moved past them.
    /// Best effort: a routine still looks again within its recheck.
    async fn wake_watchers(&self, incoming: &IncomingEvent) {
        let Some(tables) = incoming.touched_tables() else {
            return;
        };
        if let Err(error) = self.repository.wake_due_rows(&tables).await {
            tracing::warn!(error = ?error, "couldn't wake routines watching a table");
        }
    }

    /// Admit one of the event's references to every routine it matches,
    /// page by page, answering how many runs it admitted.
    async fn admit_all(
        &self,
        event: &EventReference,
        incoming: &IncomingEvent,
    ) -> Result<u64, Report> {
        let mut after = None;
        let mut inserted = 0;
        loop {
            let candidates = self
                .repository
                .candidate_actions(event, after, self.page_size)
                .await?;
            let Some(next_after) = candidates.next_after else {
                if !candidates.configurations.is_empty() {
                    return Err(rootcause::report!("event candidate page has no cursor"));
                }
                return Ok(inserted);
            };
            if after.is_some_and(|id| next_after <= id) {
                return Err(rootcause::report!("event candidate cursor did not advance"));
            }
            for configuration in candidates.configurations {
                // Enforce forward progress even for a broken repository adapter.
                if after.is_some_and(|id| configuration.action_id <= id)
                    || configuration.action_id > next_after
                {
                    return Err(rootcause::report!("event candidate page is not ordered"));
                }
                after = Some(configuration.action_id);
                if self
                    .admit_candidate(configuration, event, Some(incoming))
                    .await?
                {
                    inserted += 1;
                }
            }
            after = Some(next_after);
        }
    }
}
