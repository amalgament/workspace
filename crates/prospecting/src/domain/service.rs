//! The prospecting use cases: fill a list from a recipe, refresh it, add
//! work emails, and read lists. Every data call is held on the workspace's
//! prepaid credits before it goes out, within the run and daily limits, and
//! charged at what treg reported (`ai_billing::domain::research`).

use std::collections::HashSet;

use ai_billing::domain::research::{
    BatchOutcome, NewResearchRun, ResearchBatch, ResearchFunding, ResearchFundingError,
};
use chrono::Utc;
use macro_uuid::Uuid;

use super::limits::{
    DEFAULT_RUN_ROWS, LIMITS, MAX_RUN_ROWS, RUN_LIMIT_MICROS, TEAM_DAY_LIMIT_MICROS,
};
use super::models::{
    Caller, CrmSent, Estimate, Field, Limits, ListId, ListKind, PipelineChoice, Prospect,
    ProspectList, ProspectPage, ProspectingError, Recipe, RunAction, RunRecord, RunReport,
    RunStatus, Stopped,
};
use super::ports::{CallOutcome, DataGateway, ListStore, Outlets};
use super::recipes::{self, DataCall};

#[cfg(test)]
mod test;

/// Email lookups funded as one batch: one hold, one trim. A trimmed hold is
/// never under one credit, so lookups are not held one by one.
pub const EMAIL_BATCH: usize = 25;

/// The most people one enrichment looks up.
pub const MAX_ENRICH_ROWS: u16 = 500;

/// Rows one read returns at most.
pub const MAX_PAGE_ROWS: u16 = 200;

/// Runs one history read returns at most.
pub const MAX_HISTORY_RUNS: u16 = 100;

/// A repeated request for a run that was paid for but whose rows were not
/// saved: it is never run, or paid for, again.
const RUN_UNSAVED: &str = "This run was already paid for, but its rows couldn't be saved. Refresh the list to search again.";

/// The prospecting service.
pub struct Prospecting<Gateway, Store, Funding> {
    gateway: Gateway,
    store: Store,
    funding: Funding,
    outlets: Option<std::sync::Arc<dyn Outlets>>,
}

/// The most rows one CRM send or export reads: the CRM import's limit.
pub const MAX_SEND_ROWS: usize = 10_000;

/// How a spending step went: on, or stopped with a reason.
enum Step<T> {
    Go(T),
    Stop(Stopped),
}

impl<Gateway, Store, Funding> Prospecting<Gateway, Store, Funding>
where
    Gateway: DataGateway,
    Store: ListStore,
    Funding: ResearchFunding,
{
    /// Compose the service.
    pub fn new(gateway: Gateway, store: Store, funding: Funding) -> Self {
        Self {
            gateway,
            store,
            funding,
            outlets: None,
        }
    }

    /// Where lists go on: the CRM and the person's files.
    #[must_use]
    pub fn with_outlets(mut self, outlets: std::sync::Arc<dyn Outlets>) -> Self {
        self.outlets = Some(outlets);
        self
    }

    fn outlets(&self) -> Result<&dyn Outlets, ProspectingError> {
        self.outlets
            .as_deref()
            .ok_or(ProspectingError::NotConfigured)
    }

    /// Every row of a list, up to [`MAX_SEND_ROWS`].
    async fn all_rows(&self, list: &ProspectList) -> Result<Vec<Prospect>, ProspectingError> {
        let mut rows = Vec::new();
        let mut after = None;
        loop {
            let page = self
                .store
                .page(list, after, MAX_PAGE_ROWS)
                .await
                .map_err(internal)?;
            rows.extend(page.rows.into_iter().map(|row| row.prospect));
            match page.next {
                Some(next) if rows.len() < MAX_SEND_ROWS => after = Some(next),
                _ => break,
            }
        }
        rows.truncate(MAX_SEND_ROWS);
        Ok(rows)
    }

    /// Send a list to the CRM: companies deduplicated by domain, people by
    /// email; into `pipeline` (and `stage`) when given. People need a
    /// people pipeline, since the CRM adds contacts through one.
    #[tracing::instrument(name = "prospecting.send_to_crm", err, skip_all, fields(team_id = %caller.team_id, list_id = %list.0))]
    pub async fn send_to_crm(
        &self,
        caller: &Caller,
        list: ListId,
        pipeline: Option<PipelineChoice>,
        stage: Option<String>,
    ) -> Result<CrmSent, ProspectingError> {
        let outlets = self.outlets()?;
        let list = self.list(caller, list).await?;
        let rows = self.all_rows(&list).await?;
        let stage = stage
            .as_deref()
            .map(str::trim)
            .filter(|stage| !stage.is_empty());
        if stage.is_some() && pipeline.is_none() {
            return Err(ProspectingError::Invalid(
                "a stage belongs to a pipeline; choose the pipeline too".to_owned(),
            ));
        }
        // People the workspace keeps from being contacted never go into a
        // pipeline meant for outreach. Checked before anything is sent, and
        // a check that fails sends no one.
        let (rows, held) = match list.kind {
            ListKind::People => without_do_not_contact(outlets, caller, rows).await?,
            ListKind::Companies => (rows, 0),
        };
        let csv = super::csv::to_csv(list.kind, &rows, stage);
        let sent = match (list.kind, pipeline) {
            (ListKind::Companies, pipeline) => outlets.companies(caller, csv, pipeline).await,
            (ListKind::People, Some(PipelineChoice::Existing { id })) => {
                outlets.people(caller, csv, id).await
            }
            (ListKind::People, _) => {
                return Err(ProspectingError::Invalid(
                    "people go into the CRM through a people pipeline; choose an existing one"
                        .to_owned(),
                ));
            }
        }
        .map_err(ProspectingError::Invalid)?;
        Ok(CrmSent {
            do_not_contact: held,
            ..sent
        })
    }

    /// Save a list as a CSV file in the caller's files; its document id.
    #[tracing::instrument(name = "prospecting.export_csv", err, skip_all, fields(team_id = %caller.team_id, list_id = %list.0))]
    pub async fn export_csv(
        &self,
        caller: &Caller,
        list: ListId,
    ) -> Result<Uuid, ProspectingError> {
        let outlets = self.outlets()?;
        let list = self.list(caller, list).await?;
        let rows = self.all_rows(&list).await?;
        let csv = super::csv::to_csv(list.kind, &rows, None);
        outlets
            .save_csv(caller, &format!("{}.csv", list.name), csv)
            .await
            .map_err(ProspectingError::Invalid)
    }

    /// Whether research can run on this deployment.
    pub fn available(&self) -> bool {
        self.gateway.configured()
    }

    /// The caller for `user`: them in their workspace. Someone in no
    /// workspace has no lists.
    pub async fn caller(
        &self,
        user: macro_user_id::user_id::MacroUserIdStr<'static>,
    ) -> Result<Caller, ProspectingError> {
        let team_id = self
            .store
            .team_of(user.as_ref())
            .await
            .map_err(internal)?
            .ok_or(ProspectingError::NotFound)?;
        Ok(Caller { user, team_id })
    }

    /// Make a list named `name` and fill it from `recipe`. `run_id` names
    /// the run so a repeated request answers from the first instead of
    /// running (and paying) again; a new one is minted when absent.
    #[tracing::instrument(name = "prospecting.find", err, skip_all, fields(team_id = %caller.team_id))]
    pub async fn find(
        &self,
        caller: &Caller,
        name: &str,
        recipe: Recipe,
        run_id: Option<Uuid>,
    ) -> Result<RunReport, ProspectingError> {
        self.ready()?;
        let run_id = run_id.unwrap_or_else(Uuid::now_v7);
        if let Some(report) = self.replay(caller, run_id).await? {
            return Ok(report);
        }
        recipes::validate(&recipe).map_err(|error| ProspectingError::Invalid(error.to_string()))?;
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 120 {
            return Err(ProspectingError::Invalid(
                "give the list a name of at most 120 characters".to_owned(),
            ));
        }
        let recipe = bounded(recipe);
        let list = self
            .store
            .create(caller, name, &recipe)
            .await
            .map_err(internal)?;
        self.fill(caller, list, &recipe, RunAction::Find, run_id)
            .await
    }

    /// Rerun a list's search, adding only rows it does not have yet.
    /// `run_id` as for [`Self::find`].
    #[tracing::instrument(name = "prospecting.refresh", err, skip_all, fields(team_id = %caller.team_id, list_id = %list.0))]
    pub async fn refresh(
        &self,
        caller: &Caller,
        list: ListId,
        run_id: Option<Uuid>,
    ) -> Result<RunReport, ProspectingError> {
        self.ready()?;
        let run_id = run_id.unwrap_or_else(Uuid::now_v7);
        if let Some(report) = self.replay(caller, run_id).await? {
            return Ok(report);
        }
        let list = self.list(caller, list).await?;
        let recipe = list.recipe.clone();
        self.fill(caller, list, &recipe, RunAction::Refresh, run_id)
            .await
    }

    /// Every list in the caller's workspace.
    pub async fn lists(&self, caller: &Caller) -> Result<Vec<ProspectList>, ProspectingError> {
        self.store.lists(caller.team_id).await.map_err(internal)
    }

    /// One list of the caller's workspace.
    pub async fn list(
        &self,
        caller: &Caller,
        list: ListId,
    ) -> Result<ProspectList, ProspectingError> {
        self.store
            .get(caller.team_id, list)
            .await
            .map_err(internal)?
            .ok_or(ProspectingError::NotFound)
    }

    /// A page of a list's rows.
    pub async fn rows(
        &self,
        caller: &Caller,
        list: ListId,
        after: Option<Uuid>,
        limit: u16,
    ) -> Result<(ProspectList, ProspectPage), ProspectingError> {
        let list = self.list(caller, list).await?;
        let page = self
            .store
            .page(&list, after, limit.clamp(1, MAX_PAGE_ROWS))
            .await
            .map_err(internal)?;
        Ok((list, page))
    }

    /// The workspace's run history, newest first, of one list when given.
    pub async fn runs(
        &self,
        caller: &Caller,
        list: Option<ListId>,
    ) -> Result<Vec<RunRecord>, ProspectingError> {
        if let Some(list) = list {
            self.list(caller, list).await?;
        }
        let mut runs = self
            .store
            .runs(caller.team_id, list, MAX_HISTORY_RUNS)
            .await
            .map_err(internal)?;
        // Charges come from the billing ledger, which settlement and
        // recovery both write, so a run settled late shows its charge too.
        let ids: Vec<Uuid> = runs.iter().map(|run| run.run_id).collect();
        let charged = self.funding.charged(&ids).await.map_err(internal)?;
        for run in &mut runs {
            run.charged_minor = charged.get(&run.run_id).copied();
        }
        Ok(runs)
    }

    /// The limits research runs under, and what the workspace's runs
    /// charged since midnight UTC.
    pub async fn limits(&self, caller: &Caller) -> Result<Limits, ProspectingError> {
        let midnight = Utc::now()
            .date_naive()
            .and_hms_opt(0, 0, 0)
            .map(|start| start.and_utc())
            .ok_or_else(|| ProspectingError::Invalid("no midnight today".to_owned()))?;
        let charged_today_minor = self
            .funding
            .charged_since(caller.team_id, midnight)
            .await
            .map_err(internal)?;
        Ok(Limits {
            run_micros: RUN_LIMIT_MICROS,
            day_micros: TEAM_DAY_LIMIT_MICROS,
            charged_today_minor,
        })
    }

    /// The most `recipe` can spend before it runs: every page it may ask
    /// for at its worst case, capped by the run limit.
    pub fn estimate(&self, recipe: Recipe) -> Result<Estimate, ProspectingError> {
        recipes::validate(&recipe).map_err(|error| ProspectingError::Invalid(error.to_string()))?;
        Ok(estimate(&bounded(recipe)))
    }

    /// Find work emails for people in a list who have a LinkedIn profile and
    /// no email yet, at most `max_rows` of them.
    #[tracing::instrument(name = "prospecting.enrich_emails", err, skip_all, fields(team_id = %caller.team_id, list_id = %list.0))]
    pub async fn enrich_emails(
        &self,
        caller: &Caller,
        list: ListId,
        max_rows: u16,
        run_id: Option<Uuid>,
    ) -> Result<RunReport, ProspectingError> {
        self.ready()?;
        let run_id = run_id.unwrap_or_else(Uuid::now_v7);
        if let Some(report) = self.replay(caller, run_id).await? {
            return Ok(report);
        }
        let list = self.list(caller, list).await?;
        if list.kind != ListKind::People {
            return Err(ProspectingError::Invalid(
                "work emails are found for people lists; this list holds companies".to_owned(),
            ));
        }
        let wanted = usize::from(max_rows.clamp(1, MAX_ENRICH_ROWS));
        // People to look up, in list order.
        let mut todo = Vec::new();
        let mut after = None;
        loop {
            let page = self
                .store
                .page(&list, after, MAX_PAGE_ROWS)
                .await
                .map_err(internal)?;
            for row in &page.rows {
                if row.prospect.get(Field::Email).is_none()
                    && let Some(profile) = row.prospect.get(Field::Linkedin)
                {
                    todo.push((row.row_id, profile.to_owned()));
                }
            }
            match page.next {
                Some(next) if todo.len() < wanted => after = Some(next),
                _ => break,
            }
        }
        todo.truncate(wanted);

        let mut run = self.begin(caller, &list, RunAction::Emails, run_id).await?;
        let mut calls = 0_u32;
        let mut stopped = None;
        let mut found = Vec::new();
        for chunk in todo.chunks(EMAIL_BATCH) {
            let worst = chunk
                .iter()
                .map(|(_, profile)| recipes::email_call(profile).worst_micros)
                .sum();
            let batch = match self.hold(run_id, chunk.len(), worst).await {
                Ok(Step::Go(batch)) => batch,
                Ok(Step::Stop(reason)) => {
                    stopped = Some(reason);
                    break;
                }
                Err(error) => {
                    self.settle(run_id).await;
                    run.calls = calls;
                    self.close(&mut run, RunStatus::Settled).await;
                    return Err(error);
                }
            };
            let lookups: Vec<DataCall> = chunk
                .iter()
                .map(|(_, profile)| recipes::email_call(profile))
                .collect();
            let outcomes =
                futures::future::join_all(lookups.iter().map(|call| self.gateway.call(call))).await;
            calls += u32::try_from(chunk.len()).unwrap_or(u32::MAX);
            let outcome = batch_outcome(&outcomes);
            if let Err(error) = self.funding.finish(batch, outcome).await {
                tracing::warn!(error = ?error, %run_id, "research batch outcome not recorded; recovery charges its worst case");
            }
            for ((row_id, _), outcome) in chunk.iter().zip(&outcomes) {
                if let CallOutcome::Answered { body, .. } = outcome
                    && let Some(email) = recipes::found_email(body)
                {
                    found.push((*row_id, Field::Email, email));
                }
            }
            if outcomes
                .iter()
                .any(|outcome| matches!(outcome, CallOutcome::Unavailable { .. }))
            {
                stopped = Some(Stopped::ProviderFailed);
                break;
            }
        }
        // Settled and recorded before anything is saved, so a failure to
        // save leaves a paid run a repeated request finds, never a second.
        self.settle(run_id).await;
        run.added = u32::try_from(found.len()).unwrap_or(u32::MAX);
        run.calls = calls;
        run.stopped = stopped;
        self.close(&mut run, RunStatus::Settled).await;
        if !found.is_empty() {
            self.store
                .set_fields(caller, &list, &found)
                .await
                .map_err(internal)?;
        }
        let now = Utc::now();
        self.store
            .touch(&list, list.rows, now)
            .await
            .map_err(internal)?;
        self.close(&mut run, RunStatus::Done).await;
        Ok(report_of(
            &run,
            ProspectList {
                refreshed_at: now,
                ..list
            },
        ))
    }

    fn ready(&self) -> Result<(), ProspectingError> {
        if self.gateway.configured() {
            Ok(())
        } else {
            Err(ProspectingError::NotConfigured)
        }
    }

    /// The answer to a request repeating `run_id`: the run's report once
    /// its rows are saved, or why it is not run again. `None` when no such
    /// run spent anything yet, so the request runs it.
    async fn replay(
        &self,
        caller: &Caller,
        run_id: Uuid,
    ) -> Result<Option<RunReport>, ProspectingError> {
        let Some(run) = self
            .store
            .run(caller.team_id, caller.user.as_ref(), run_id)
            .await
            .map_err(internal)?
        else {
            return Ok(None);
        };
        match run.status {
            RunStatus::Failed => Ok(None),
            RunStatus::Running => Err(ProspectingError::RunInProgress),
            RunStatus::Settled => Err(ProspectingError::Invalid(RUN_UNSAVED.to_owned())),
            RunStatus::Done => {
                let list = self.list(caller, run.list_id).await?;
                Ok(Some(report_of(&run, list)))
            }
        }
    }

    /// Record the run as running, then open its funding. Nothing is held
    /// or called before the record exists.
    async fn begin(
        &self,
        caller: &Caller,
        list: &ProspectList,
        action: RunAction,
        run_id: Uuid,
    ) -> Result<RunRecord, ProspectingError> {
        let mut run = RunRecord {
            run_id,
            list_id: list.id,
            team_id: caller.team_id,
            action,
            status: RunStatus::Running,
            added: 0,
            duplicates: 0,
            calls: 0,
            stopped: None,
            charged_minor: None,
            started_at: Utc::now(),
            finished_at: None,
        };
        let started = self
            .store
            .start_run(caller.user.as_ref(), &run)
            .await
            .map_err(internal)?;
        if !started {
            // Another request with this run id got here first, or the id
            // is someone else's: either way it is not taken over.
            return Err(ProspectingError::RunInProgress);
        }
        let opened = self
            .funding
            .open_run(NewResearchRun {
                run_id,
                team_id: caller.team_id,
                user: &caller.user,
            })
            .await;
        if let Err(error) = opened {
            self.close(&mut run, RunStatus::Failed).await;
            return Err(funding_error(error));
        }
        Ok(run)
    }

    /// Write the run's status and outcome. Best effort: a run left running
    /// in the history only refuses a repeated request, never pays twice.
    async fn close(&self, run: &mut RunRecord, status: RunStatus) {
        run.status = status;
        run.finished_at = Some(Utc::now());
        if let Err(error) = self.store.update_run(run).await {
            tracing::warn!(error = ?error, run_id = %run.run_id, "prospecting run history not updated");
        }
    }

    /// Hold a batch, or say why the run stops.
    async fn hold(
        &self,
        run_id: Uuid,
        calls: usize,
        worst_micros: u64,
    ) -> Result<Step<ResearchBatch>, ProspectingError> {
        let calls = u32::try_from(calls)
            .map_err(|_| ProspectingError::Invalid("too many calls".to_owned()))?;
        match self.funding.hold(run_id, calls, worst_micros, LIMITS).await {
            Ok(batch) => Ok(Step::Go(batch)),
            Err(ResearchFundingError::RunLimit) => Ok(Step::Stop(Stopped::RunLimit)),
            Err(ResearchFundingError::DayLimit) => Ok(Step::Stop(Stopped::DayLimit)),
            Err(ResearchFundingError::OutOfCredit) => Ok(Step::Stop(Stopped::OutOfCredit)),
            Err(ResearchFundingError::SpendLimitReached) => Ok(Step::Stop(Stopped::SpendLimit)),
            Err(error) => Err(funding_error(error)),
        }
    }

    /// Settle a run. A failure leaves it for recovery, which settles what
    /// it spent; the history reads the charge from the ledger either way.
    async fn settle(&self, run_id: Uuid) {
        if let Err(error) = self.funding.settle(run_id).await {
            tracing::warn!(error = ?error, %run_id, "research run not settled; left for recovery");
        }
    }

    /// Page through `recipe` into `list` until it has found the rows it asks
    /// for, the source runs out, or a limit stops it.
    async fn fill(
        &self,
        caller: &Caller,
        list: ProspectList,
        recipe: &Recipe,
        action: RunAction,
        run_id: Uuid,
    ) -> Result<RunReport, ProspectingError> {
        let mut known: HashSet<String> = self.store.keys(&list).await.map_err(internal)?;
        let target = match recipe {
            Recipe::Companies { rows, .. } | Recipe::People { rows, .. } => *rows,
            Recipe::LocalBusinesses { .. } => recipes::PAGE_ROWS,
        };
        let mut run = self.begin(caller, &list, action, run_id).await?;
        let mut fresh: Vec<Prospect> = Vec::new();
        let mut duplicates = 0_u32;
        let mut calls = 0_u32;
        let mut stopped = None;
        let mut token: Option<String> = None;
        let mut asked_total = 0_u16;
        loop {
            let ask = target.saturating_sub(asked_total).min(recipes::PAGE_ROWS);
            if ask == 0 {
                break;
            }
            let call: DataCall = recipes::page_call(recipe, ask, token.as_deref());
            let batch = match self.hold(run_id, 1, call.worst_micros).await {
                Ok(Step::Go(batch)) => batch,
                Ok(Step::Stop(reason)) => {
                    stopped = Some(reason);
                    break;
                }
                Err(error) => {
                    self.settle(run_id).await;
                    run.calls = calls;
                    self.close(&mut run, RunStatus::Settled).await;
                    return Err(error);
                }
            };
            let outcome = self.gateway.call(&call).await;
            calls += 1;
            if let Err(error) = self
                .funding
                .finish(batch, batch_outcome(std::slice::from_ref(&outcome)))
                .await
            {
                tracing::warn!(error = ?error, %run_id, "research batch outcome not recorded; recovery charges its worst case");
            }
            asked_total = asked_total.saturating_add(ask);
            let CallOutcome::Answered { body, .. } = outcome else {
                stopped = Some(Stopped::ProviderFailed);
                break;
            };
            let page = recipes::parse_page(recipe, &body, ask, Utc::now());
            let short = page.prospects.len() < usize::from(ask);
            for prospect in page.prospects {
                // A row with no key cannot be matched, so it is always new.
                let new = prospect.key(list.kind).is_none_or(|key| known.insert(key));
                if new {
                    fresh.push(prospect);
                } else {
                    duplicates += 1;
                }
            }
            match page.next {
                Some(next) => token = Some(next),
                None => {
                    // The source ran dry: no next page and fewer rows than asked for.
                    let wanted_more = short || asked_total < target;
                    if wanted_more && !matches!(recipe, Recipe::LocalBusinesses { .. }) {
                        stopped = Some(Stopped::Exhausted);
                    }
                    break;
                }
            }
        }
        // Settled and recorded before the rows are saved, so a failure to
        // save leaves a paid run a repeated request finds, never a second.
        self.settle(run_id).await;
        run.added = u32::try_from(fresh.len()).unwrap_or(u32::MAX);
        run.duplicates = duplicates;
        run.calls = calls;
        run.stopped = stopped;
        self.close(&mut run, RunStatus::Settled).await;
        let rows = if fresh.is_empty() {
            list.rows
        } else {
            self.store
                .append(caller, &list, &fresh)
                .await
                .map_err(internal)?
        };
        let now = Utc::now();
        self.store.touch(&list, rows, now).await.map_err(internal)?;
        self.close(&mut run, RunStatus::Done).await;
        Ok(report_of(
            &run,
            ProspectList {
                rows,
                refreshed_at: now,
                ..list
            },
        ))
    }
}

/// A run's report from its history entry.
fn report_of(run: &RunRecord, list: ProspectList) -> RunReport {
    RunReport {
        run_id: run.run_id,
        list,
        added: run.added,
        duplicates: run.duplicates,
        calls: run.calls,
        stopped: run.stopped,
    }
}

/// The most `recipe` (already bounded) can spend: the pages a run asks for,
/// each at its worst case, never past the run limit.
fn estimate(recipe: &Recipe) -> Estimate {
    let rows = match recipe {
        Recipe::Companies { rows, .. } | Recipe::People { rows, .. } => *rows,
        Recipe::LocalBusinesses { .. } => recipes::PAGE_ROWS,
    };
    let mut calls = 0_u32;
    let mut worst = 0_u64;
    let mut asked = 0_u16;
    while asked < rows {
        let ask = (rows - asked).min(recipes::PAGE_ROWS);
        // A later page carries a token; its price is the same.
        let token = (asked > 0).then_some("next");
        worst = worst.saturating_add(recipes::page_call(recipe, ask, token).worst_micros);
        calls += 1;
        asked += ask;
    }
    Estimate {
        rows,
        calls,
        max_micros: worst.min(RUN_LIMIT_MICROS),
        capped: worst > RUN_LIMIT_MICROS,
    }
}

/// `rows` without the people the caller's workspace keeps from being
/// contacted by email, and how many were left out.
async fn without_do_not_contact(
    outlets: &dyn Outlets,
    caller: &Caller,
    rows: Vec<Prospect>,
) -> Result<(Vec<Prospect>, u32), ProspectingError> {
    let emails: Vec<String> = rows
        .iter()
        .filter_map(|row| row.get(Field::Email).map(str::to_owned))
        .collect();
    if emails.is_empty() {
        return Ok((rows, 0));
    }
    let held = outlets
        .do_not_contact(caller, &emails)
        .await
        .map_err(|reason| {
            ProspectingError::Invalid(format!(
                "do-not-contact could not be checked, so nothing was sent: {reason}"
            ))
        })?;
    let before = rows.len();
    let kept: Vec<Prospect> = rows
        .into_iter()
        .filter(|row| {
            row.get(Field::Email)
                .is_none_or(|email| !held.contains(email))
        })
        .collect();
    let left_out = u32::try_from(before - kept.len()).unwrap_or(u32::MAX);
    Ok((kept, left_out))
}

/// A recipe asking for a sane number of rows.
fn bounded(recipe: Recipe) -> Recipe {
    let clamp = |rows: u16| {
        if rows == 0 {
            DEFAULT_RUN_ROWS
        } else {
            rows.min(MAX_RUN_ROWS)
        }
    };
    match recipe {
        Recipe::Companies { query, rows } => Recipe::Companies {
            query,
            rows: clamp(rows),
        },
        Recipe::People { query, rows } => Recipe::People {
            query,
            rows: clamp(rows),
        },
        local @ Recipe::LocalBusinesses { .. } => local,
    }
}

/// How a batch of calls ended, for its charge: nothing if none went out,
/// its worst case if any may have reached treg unreported, otherwise the sum
/// of what treg reported.
fn batch_outcome(outcomes: &[CallOutcome]) -> BatchOutcome {
    let mut reported = 0_u64;
    let mut any_sent = false;
    for outcome in outcomes {
        match outcome {
            CallOutcome::Answered { cost_micros, .. } | CallOutcome::Refused { cost_micros } => {
                any_sent = true;
                reported = reported.saturating_add(*cost_micros);
            }
            CallOutcome::Unavailable { sent: true } => return BatchOutcome::Unknown,
            CallOutcome::Unavailable { sent: false } => {}
        }
    }
    if any_sent {
        BatchOutcome::Reported(reported)
    } else {
        BatchOutcome::Unsent
    }
}

fn internal(error: impl std::error::Error + Send + Sync + 'static) -> ProspectingError {
    ProspectingError::Internal(rootcause::Report::new(error).into_dynamic())
}

fn funding_error(error: ResearchFundingError) -> ProspectingError {
    match error {
        ResearchFundingError::NotBillable => ProspectingError::NotBillable,
        other => internal(other),
    }
}

/// The prospecting use cases behind one object-safe interface, for hosts
/// that hold the service without naming its adapters. `async_trait` because
/// it is held as `Arc<dyn ProspectingApi>`.
#[async_trait::async_trait]
pub trait ProspectingApi: Send + Sync {
    /// Whether research can run on this deployment.
    fn available(&self) -> bool;
    /// The caller for `user`.
    async fn caller(
        &self,
        user: macro_user_id::user_id::MacroUserIdStr<'static>,
    ) -> Result<Caller, ProspectingError>;
    /// Make a list and fill it.
    async fn find(
        &self,
        caller: &Caller,
        name: &str,
        recipe: Recipe,
        run_id: Option<Uuid>,
    ) -> Result<RunReport, ProspectingError>;
    /// Rerun a list's search.
    async fn refresh(
        &self,
        caller: &Caller,
        list: ListId,
        run_id: Option<Uuid>,
    ) -> Result<RunReport, ProspectingError>;
    /// Find work emails for a people list.
    async fn enrich_emails(
        &self,
        caller: &Caller,
        list: ListId,
        max_rows: u16,
        run_id: Option<Uuid>,
    ) -> Result<RunReport, ProspectingError>;
    /// Every list of the caller's workspace.
    async fn lists(&self, caller: &Caller) -> Result<Vec<ProspectList>, ProspectingError>;
    /// A page of a list's rows.
    async fn rows(
        &self,
        caller: &Caller,
        list: ListId,
        after: Option<Uuid>,
        limit: u16,
    ) -> Result<(ProspectList, ProspectPage), ProspectingError>;
    /// Send a list to the CRM.
    async fn send_to_crm(
        &self,
        caller: &Caller,
        list: ListId,
        pipeline: Option<PipelineChoice>,
        stage: Option<String>,
    ) -> Result<CrmSent, ProspectingError>;
    /// Save a list as a CSV file.
    async fn export_csv(&self, caller: &Caller, list: ListId) -> Result<Uuid, ProspectingError>;
    /// The run history, of one list when given.
    async fn runs(
        &self,
        caller: &Caller,
        list: Option<ListId>,
    ) -> Result<Vec<RunRecord>, ProspectingError>;
    /// The research limits and today's charges.
    async fn limits(&self, caller: &Caller) -> Result<Limits, ProspectingError>;
    /// What a search may spend before it runs.
    fn estimate(&self, recipe: Recipe) -> Result<Estimate, ProspectingError>;
}

#[async_trait::async_trait]
impl<Gateway, Store, Funding> ProspectingApi for Prospecting<Gateway, Store, Funding>
where
    Gateway: DataGateway,
    Store: ListStore,
    Funding: ResearchFunding,
{
    fn available(&self) -> bool {
        Prospecting::available(self)
    }
    async fn caller(
        &self,
        user: macro_user_id::user_id::MacroUserIdStr<'static>,
    ) -> Result<Caller, ProspectingError> {
        Prospecting::caller(self, user).await
    }
    async fn find(
        &self,
        caller: &Caller,
        name: &str,
        recipe: Recipe,
        run_id: Option<Uuid>,
    ) -> Result<RunReport, ProspectingError> {
        Prospecting::find(self, caller, name, recipe, run_id).await
    }
    async fn refresh(
        &self,
        caller: &Caller,
        list: ListId,
        run_id: Option<Uuid>,
    ) -> Result<RunReport, ProspectingError> {
        Prospecting::refresh(self, caller, list, run_id).await
    }
    async fn enrich_emails(
        &self,
        caller: &Caller,
        list: ListId,
        max_rows: u16,
        run_id: Option<Uuid>,
    ) -> Result<RunReport, ProspectingError> {
        Prospecting::enrich_emails(self, caller, list, max_rows, run_id).await
    }
    async fn lists(&self, caller: &Caller) -> Result<Vec<ProspectList>, ProspectingError> {
        Prospecting::lists(self, caller).await
    }
    async fn rows(
        &self,
        caller: &Caller,
        list: ListId,
        after: Option<Uuid>,
        limit: u16,
    ) -> Result<(ProspectList, ProspectPage), ProspectingError> {
        Prospecting::rows(self, caller, list, after, limit).await
    }
    async fn send_to_crm(
        &self,
        caller: &Caller,
        list: ListId,
        pipeline: Option<PipelineChoice>,
        stage: Option<String>,
    ) -> Result<CrmSent, ProspectingError> {
        Prospecting::send_to_crm(self, caller, list, pipeline, stage).await
    }
    async fn export_csv(&self, caller: &Caller, list: ListId) -> Result<Uuid, ProspectingError> {
        Prospecting::export_csv(self, caller, list).await
    }
    async fn runs(
        &self,
        caller: &Caller,
        list: Option<ListId>,
    ) -> Result<Vec<RunRecord>, ProspectingError> {
        Prospecting::runs(self, caller, list).await
    }
    async fn limits(&self, caller: &Caller) -> Result<Limits, ProspectingError> {
        Prospecting::limits(self, caller).await
    }
    fn estimate(&self, recipe: Recipe) -> Result<Estimate, ProspectingError> {
        Prospecting::estimate(self, recipe)
    }
}

/// The service on a deployment without research: every request answers
/// "not available yet", and nothing is held or called.
pub struct Unavailable;

#[async_trait::async_trait]
impl ProspectingApi for Unavailable {
    fn available(&self) -> bool {
        false
    }
    async fn caller(
        &self,
        _: macro_user_id::user_id::MacroUserIdStr<'static>,
    ) -> Result<Caller, ProspectingError> {
        Err(ProspectingError::NotConfigured)
    }
    async fn find(
        &self,
        _: &Caller,
        _: &str,
        _: Recipe,
        _: Option<Uuid>,
    ) -> Result<RunReport, ProspectingError> {
        Err(ProspectingError::NotConfigured)
    }
    async fn refresh(
        &self,
        _: &Caller,
        _: ListId,
        _: Option<Uuid>,
    ) -> Result<RunReport, ProspectingError> {
        Err(ProspectingError::NotConfigured)
    }
    async fn enrich_emails(
        &self,
        _: &Caller,
        _: ListId,
        _: u16,
        _: Option<Uuid>,
    ) -> Result<RunReport, ProspectingError> {
        Err(ProspectingError::NotConfigured)
    }
    async fn lists(&self, _: &Caller) -> Result<Vec<ProspectList>, ProspectingError> {
        Err(ProspectingError::NotConfigured)
    }
    async fn rows(
        &self,
        _: &Caller,
        _: ListId,
        _: Option<Uuid>,
        _: u16,
    ) -> Result<(ProspectList, ProspectPage), ProspectingError> {
        Err(ProspectingError::NotConfigured)
    }
    async fn send_to_crm(
        &self,
        _: &Caller,
        _: ListId,
        _: Option<PipelineChoice>,
        _: Option<String>,
    ) -> Result<CrmSent, ProspectingError> {
        Err(ProspectingError::NotConfigured)
    }
    async fn export_csv(&self, _: &Caller, _: ListId) -> Result<Uuid, ProspectingError> {
        Err(ProspectingError::NotConfigured)
    }
    async fn runs(
        &self,
        _: &Caller,
        _: Option<ListId>,
    ) -> Result<Vec<RunRecord>, ProspectingError> {
        Err(ProspectingError::NotConfigured)
    }
    async fn limits(&self, _: &Caller) -> Result<Limits, ProspectingError> {
        Err(ProspectingError::NotConfigured)
    }
    fn estimate(&self, _: Recipe) -> Result<Estimate, ProspectingError> {
        Err(ProspectingError::NotConfigured)
    }
}
