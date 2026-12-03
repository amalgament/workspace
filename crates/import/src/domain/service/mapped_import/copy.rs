//! The deterministic copier: page through each mapped resource, transform
//! each record with the approved mapping, write it, and record it in the
//! ledger together with the resource's next cursor.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use macro_user_id::user_id::MacroUserIdStr;
use serde_json::Value;

use super::write::{PageContext, PendingMarker, team_target};
use super::{LEASE, MappedEngine, discover, schema, transform};
use crate::domain::models::mapped::{
    MappedRun, MappedRunStatus, MappedTarget, PAGE_SIZE, ResourceMapping, ResourceProgress,
    ledger_source,
};
use crate::domain::ports::WorkspaceWriter;
use crate::domain::ports::mapped::{AppReadError, LedgerState, MappedLedgerRecord, PendingRecord};

/// How many times one page is asked for again after the app slowed us down
/// or failed, before the copy stops.
const MAX_RETRIES: u32 = 6;

/// The longest wait between retries.
const MAX_BACKOFF: Duration = Duration::from_secs(60);

/// The first wait after a failure the app gave no delay for.
const FIRST_BACKOFF: Duration = Duration::from_secs(2);

/// How many times a page's progress is saved before the run fails.
const SAVE_ATTEMPTS: u32 = 3;

/// The wait before saving again after a failed save; it doubles.
const SAVE_BACKOFF: Duration = Duration::from_secs(1);

/// How many failure reasons a resource keeps.
const MAX_ERRORS: usize = 5;

/// The most pages read from one resource: enough for `cap` records at full
/// pages, with room for short ones.
fn max_pages(cap: u64) -> u64 {
    cap / u64::from(PAGE_SIZE) + 100
}

/// How a copy ended without finishing.
enum Stop {
    /// Cancelled, taken over, or the process is shutting down: leave the run
    /// as it is.
    Quietly,
    /// It cannot go on; fail the run with this reason.
    Failed(String),
}

/// Copy `run`, held by this process, until it ends or stops.
pub(super) async fn run<W: WorkspaceWriter>(engine: &MappedEngine<W>, run: MappedRun) {
    let id = run.id;
    let owner = engine.jobs.instance;
    let outcome = copy(engine, run).await;
    let ended = match outcome {
        Ok(()) => {
            engine
                .repo
                .finish(id, owner, MappedRunStatus::Completed, None)
                .await
        }
        Err(Stop::Failed(reason)) => {
            tracing::warn!(run = %id, reason, "a mapped import stopped");
            engine
                .repo
                .finish(id, owner, MappedRunStatus::Failed, Some(&reason))
                .await
        }
        Err(Stop::Quietly) => Ok(()),
    };
    if let Err(error) = ended {
        tracing::warn!(error = ?error, run = %id, "could not record how a mapped import ended");
    }
}

async fn copy<W: WorkspaceWriter>(
    engine: &MappedEngine<W>,
    mut run: MappedRun,
) -> Result<(), Stop> {
    let user = MacroUserIdStr::try_from(run.user_id.clone())
        .map_err(|_| Stop::Failed("the import's owner is not a valid user".to_owned()))?;
    let source = ledger_source(&run.toolkit);
    let account = engine
        .records
        .account(&user, &run.toolkit)
        .await
        .map_err(|error| Stop::Failed(error.to_string()))?;
    for resource in &run.plan.mapping.resources {
        if !run.progress.iter().any(|entry| entry.tool == resource.tool) {
            run.progress.push(ResourceProgress {
                tool: resource.tool.clone(),
                ..ResourceProgress::default()
            });
        }
    }
    let mapping = run.plan.mapping.clone();
    for resource in schema::in_write_order(&mapping) {
        let index = run
            .progress
            .iter()
            .position(|entry| entry.tool == resource.tool)
            .ok_or(Stop::Quietly)?;
        if run.progress[index].done {
            continue;
        }
        prepare(engine, &user, &mut run, resource, index).await?;
        copy_resource(engine, &user, &source, &account, &mut run, resource, index).await?;
    }
    Ok(())
}

/// Make the resource's table, pipeline or folder once, and save it.
async fn prepare<W: WorkspaceWriter>(
    engine: &MappedEngine<W>,
    user: &MacroUserIdStr<'static>,
    run: &mut MappedRun,
    resource: &ResourceMapping,
    index: usize,
) -> Result<(), Stop> {
    let before = (run.progress[index].clone(), run.root_folder_id);
    engine
        .writer
        .prepare(user, &run.toolkit, resource, &mut run.progress[index])
        .await
        .map_err(|error| {
            tracing::warn!(error = ?error, "preparing a mapped resource failed");
            Stop::Failed(format!("{} could not be set up: {error}", resource.label))
        })?;
    if resource.target == MappedTarget::Document && run.root_folder_id.is_none() {
        let folder = engine
            .writer
            .workspace
            .create_folder(user, &format!("{} import", run.toolkit), None)
            .await
            .map_err(|error| {
                tracing::warn!(error = ?error, "creating the mapped import folder failed");
                Stop::Failed("the import's folder could not be made".to_owned())
            })?;
        run.root_folder_id = Some(folder);
    }
    if before != (run.progress[index].clone(), run.root_folder_id) {
        save(engine, run, &[]).await?;
    }
    Ok(())
}

/// Save the run's progress and `records`, retrying a failed save a few
/// times. A save that keeps failing (a record the ledger refuses, a lasting
/// database fault) fails the run: leaving it for adoption would copy the
/// same page again on every adoption.
async fn save<W: WorkspaceWriter>(
    engine: &MappedEngine<W>,
    run: &MappedRun,
    records: &[MappedLedgerRecord],
) -> Result<(), Stop> {
    let mut backoff = SAVE_BACKOFF;
    for attempt in 1..=SAVE_ATTEMPTS {
        match engine
            .repo
            .save_progress(
                run.id,
                engine.jobs.instance,
                LEASE,
                &run.progress,
                run.root_folder_id,
                records,
            )
            .await
        {
            Ok(true) => return Ok(()),
            Ok(false) => return Err(Stop::Quietly),
            Err(error) => {
                tracing::warn!(error = ?error, attempt, "saving mapped import progress failed");
                if attempt < SAVE_ATTEMPTS {
                    wait(engine, backoff).await?;
                    backoff *= 2;
                }
            }
        }
    }
    Err(Stop::Failed(
        "The import's progress could not be saved. Run it again to continue.".to_owned(),
    ))
}

/// Renew this process's lease on the run, or stop if it no longer holds
/// it: another process adopted the run (its lease lapsed while a page was
/// slow) or it was cancelled, and writing on would copy what the other
/// process copies.
async fn hold<W>(engine: &MappedEngine<W>, run: &MappedRun) -> Result<(), Stop> {
    match engine
        .repo
        .renew_lease(run.id, engine.jobs.instance, LEASE)
        .await
    {
        Ok(true) => Ok(()),
        Ok(false) => {
            tracing::info!(run = %run.id, "a mapped import's lease was taken over; stopping");
            Err(Stop::Quietly)
        }
        Err(error) => {
            tracing::warn!(error = ?error, run = %run.id, "renewing a mapped import's lease failed");
            Err(Stop::Quietly)
        }
    }
}

/// Marks writes pending on the copying run, while this process holds it.
struct Pending<'a, W> {
    engine: &'a MappedEngine<W>,
    run: uuid::Uuid,
}

#[async_trait::async_trait]
impl<W: WorkspaceWriter> PendingMarker for Pending<'_, W> {
    async fn mark(&self, records: Vec<PendingRecord>) -> bool {
        match self
            .engine
            .repo
            .mark_pending(self.run, self.engine.jobs.instance, &records)
            .await
        {
            Ok(held) => held,
            Err(error) => {
                tracing::warn!(error = ?error, "recording mapped writes as pending failed");
                false
            }
        }
    }

    async fn release(&self, foreign_ids: Vec<String>) {
        if let Err(error) = self
            .engine
            .repo
            .release_pending(self.run, self.engine.jobs.instance, &foreign_ids)
            .await
        {
            // Left pending, the records are reported as unconfirmed rather
            // than written twice.
            tracing::warn!(error = ?error, "releasing failed mapped writes failed");
        }
    }
}

/// The message a copy stops with at the daily call cap.
const DAILY_CAP_REACHED: &str = "This app's daily import limit of Composio calls is reached. Run the import again tomorrow to continue where it stopped.";

/// Count one Composio call against the connection's daily cap and every
/// import limit (the run's ceiling, the organization's day, the free
/// allowance), or stop.
async fn reserve<W: WorkspaceWriter>(
    engine: &MappedEngine<W>,
    user: &MacroUserIdStr<'static>,
    toolkit: &str,
    run: uuid::Uuid,
) -> Result<(), Stop> {
    use crate::domain::models::calls::{
        CALL_CEILING_REACHED, FREE_IMPORTS_USED, ImportCall, ORG_CALLS_USED,
    };
    let limits = engine.call_limits(user, toolkit).await;
    match engine
        .repo
        .reserve_call(user, toolkit, engine.limits.daily_calls, Some(run), limits)
        .await
    {
        Ok(ImportCall::Allowed) => Ok(()),
        Ok(ImportCall::DailyCapReached) => Err(Stop::Failed(DAILY_CAP_REACHED.to_owned())),
        Ok(ImportCall::CeilingReached) => Err(Stop::Failed(CALL_CEILING_REACHED.to_owned())),
        Ok(ImportCall::OrgCapReached) => Err(Stop::Failed(ORG_CALLS_USED.to_owned())),
        Ok(ImportCall::FreeAllowanceUsed) => Err(Stop::Failed(FREE_IMPORTS_USED.to_owned())),
        Err(error) => {
            tracing::warn!(error = ?error, "counting a mapped import call failed");
            Err(Stop::Quietly)
        }
    }
}

/// Wait `delay`, or stop when the process shuts down.
async fn wait<W>(engine: &MappedEngine<W>, delay: Duration) -> Result<(), Stop> {
    tokio::select! {
        () = tokio::time::sleep(delay) => Ok(()),
        () = engine.jobs.shutdown.cancelled() => Err(Stop::Quietly),
    }
}

/// Read one page, honoring the app's rate limits.
async fn read_page<W: WorkspaceWriter>(
    engine: &MappedEngine<W>,
    user: &MacroUserIdStr<'static>,
    run: &mut MappedRun,
    index: usize,
    arguments: &Value,
) -> Result<Value, Stop> {
    let mut backoff = FIRST_BACKOFF;
    for _ in 0..=MAX_RETRIES {
        if engine.jobs.shutdown.is_cancelled() {
            return Err(Stop::Quietly);
        }
        // Each attempt, waits included, keeps the lease alive, and each is
        // billed, so each counts against the daily cap.
        hold(engine, run).await?;
        reserve(engine, user, &run.toolkit, run.id).await?;
        run.progress[index].calls += 1;
        let tool = run.progress[index].tool.clone();
        match engine
            .records
            .read(user, &run.toolkit, &tool, arguments.clone())
            .await
        {
            Ok(answer) => return Ok(answer),
            Err(AppReadError::RateLimited { retry_after }) => {
                let delay = retry_after.unwrap_or(backoff).min(MAX_BACKOFF);
                wait(engine, delay).await?;
            }
            Err(AppReadError::Failed(error)) => {
                tracing::info!(error = ?error, "a mapped import page failed; retrying");
                wait(engine, backoff).await?;
            }
            Err(error @ (AppReadError::NotConnected(_) | AppReadError::Refused(_))) => {
                return Err(Stop::Failed(error.to_string()));
            }
        }
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
    Err(Stop::Failed(format!(
        "{} kept failing to answer; run the import again later to continue",
        run.progress[index].tool
    )))
}

#[expect(
    clippy::too_many_arguments,
    reason = "one resource's copy needs the run, its owner, source and account"
)]
async fn copy_resource<W: WorkspaceWriter>(
    engine: &MappedEngine<W>,
    user: &MacroUserIdStr<'static>,
    source: &str,
    account: &str,
    run: &mut MappedRun,
    resource: &ResourceMapping,
    index: usize,
) -> Result<(), Stop> {
    let paging = run
        .plan
        .paging
        .get(&resource.tool)
        .cloned()
        .ok_or_else(|| Stop::Failed(format!("{} has no paging", resource.tool)))?;
    let mut arguments = run.progress[index]
        .next
        .clone()
        .unwrap_or_else(|| paging.first_page.clone());
    let mut domains = None;
    let mut previous_page: HashSet<String> = HashSet::new();
    loop {
        let cap = engine.limits.records_per_resource;
        let progress = &run.progress[index];
        if progress.read >= cap || u64::from(progress.pages) >= max_pages(cap) {
            tracing::warn!(tool = %resource.tool, read = progress.read, "a mapped resource reached the import cap");
            let progress = &mut run.progress[index];
            progress.capped = true;
            progress.done = true;
            save(engine, run, &[]).await?;
            return Ok(());
        }
        let answer = read_page(engine, user, run, index, &arguments).await?;
        let page = discover::records_at(&answer, &paging.records_path);
        // A page larger than the room left (a single-page tool answering
        // everything) is cut to the cap, and the resource ends there.
        let room =
            usize::try_from(cap.saturating_sub(run.progress[index].read)).unwrap_or(usize::MAX);
        let truncated = page.len() > room;
        let records = &page[..page.len().min(room)];

        // Read every record; one without a key fails on its own.
        let mut keyed: Vec<(String, transform::Transformed)> = Vec::new();
        let mut failures: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        for record in records {
            match transform::transform(resource, record) {
                Ok(transformed) => {
                    let foreign_id = format!("{}:{}", resource.tool, transformed.key);
                    if seen.insert(foreign_id.clone()) {
                        keyed.push((foreign_id, transformed));
                    }
                }
                Err(reason) => failures.push(reason),
            }
        }
        // An app that answers the same page again would loop forever.
        let repeated = !seen.is_empty() && seen == previous_page;
        previous_page = seen;

        let foreign_ids: Vec<String> = keyed.iter().map(|(id, _)| id.clone()).collect();
        // Team CRM records carry the account they came from: the person's
        // own copies are skipped whatever their account (a reconnect issues
        // a new one), teammates' only when they came from this account.
        let team_account = team_target(resource.target).then_some(account);
        let known = engine
            .repo
            .imported(user, source, &foreign_ids, team_account)
            .await
            .map_err(|_| Stop::Quietly)?;
        // Pending records were being written when an earlier copy stopped:
        // they may exist, so they are reported, never written again.
        let unconfirmed = known
            .values()
            .filter(|state| **state == LedgerState::Pending)
            .count();
        let fresh: Vec<(String, transform::Transformed)> = keyed
            .into_iter()
            .filter(|(id, _)| !known.contains_key(id))
            .collect();
        let skipped = foreign_ids.len() - fresh.len() - unconfirmed;

        let parents = match &resource.parent {
            Some(link) => {
                let parent_account = run
                    .plan
                    .mapping
                    .resources
                    .iter()
                    .find(|other| other.tool == link.tool)
                    .is_some_and(|other| team_target(other.target))
                    .then_some(account);
                let ids: Vec<String> = fresh
                    .iter()
                    .filter_map(|(_, record)| record.parent_key.as_ref())
                    .map(|key| format!("{}:{key}", link.tool))
                    .collect();
                engine
                    .repo
                    .imported(user, source, &ids, parent_account)
                    .await
                    .map_err(|_| Stop::Quietly)?
                    .into_iter()
                    .filter_map(|(id, state)| match state {
                        LedgerState::Imported(entity) => Some((id, entity)),
                        LedgerState::Pending | LedgerState::HeldByTeammate => None,
                    })
                    .collect()
            }
            None => HashMap::new(),
        };
        let pending = Pending {
            engine,
            run: run.id,
        };
        let context = PageContext {
            user,
            source,
            resource,
            parents: &parents,
            folder: run.root_folder_id,
            pending: &pending,
            team_account,
        };
        // A slow read may have outlasted the lease: write only while held.
        hold(engine, run).await?;
        let results = engine
            .writer
            .write_page(&context, &run.progress[index], fresh, &mut domains)
            .await;
        let mut written = Vec::new();
        for result in results {
            match result {
                Ok(record) => written.push(record),
                Err(reason) => failures.push(reason),
            }
        }

        let next = if repeated || truncated {
            None
        } else {
            discover::next_arguments(&paging, &arguments, &answer, records.len(), PAGE_SIZE)
        };
        let progress = &mut run.progress[index];
        progress.pages += 1;
        progress.read += records.len() as u64;
        progress.skipped += skipped as u64;
        progress.unconfirmed += unconfirmed as u64;
        progress.copied += written.len() as u64;
        progress.failed += failures.len() as u64;
        for reason in failures {
            if progress.errors.len() < MAX_ERRORS && !progress.errors.contains(&reason) {
                progress.errors.push(reason);
            }
        }
        progress.next = next.clone();
        progress.done = next.is_none();
        if truncated {
            tracing::warn!(tool = %resource.tool, read = progress.read, "a mapped resource reached the import cap");
            progress.capped = true;
        }
        save(engine, run, &written).await?;
        engine.notify(user).await;
        match next {
            Some(next) => arguments = next,
            None => return Ok(()),
        }
    }
}
