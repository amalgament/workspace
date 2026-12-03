//! Importing from any connected app through an approved mapping.
//!
//! 1. Propose (`propose_mapped_import`): list the app's tools, pick the
//!    listings ([`discover::listing_tools`]), read a sample of each (one
//!    bounded call per listing), and ask the model once, inside a funded
//!    run, for a mapping into native types. The answer is validated against
//!    the native schemas and the samples ([`schema::validate`]) and stored as
//!    a `proposed` run with each resource's paging and an estimate of its
//!    records and Composio calls.
//! 2. Approve: the agent presents the run on a review card (kind
//!    `mapping`); only the person approves it there, which starts the copy
//!    (`start_mapped_import`). The agent cannot approve its own plan.
//! 3. Copy ([`copy`]): page through each resource with its tool, transform
//!    each record with the mapping (no model), write it through the host's
//!    writers, and record it in the import ledger under `composio:<toolkit>`
//!    in the same transaction as the resource's next cursor, so a crash
//!    resumes at the page it stopped in and a re-run adds only new records.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use macro_user_id::user_id::MacroUserIdStr;
use serde_json::Value;
use uuid::Uuid;

use super::{ImportNotify, ImportServiceImpl, WorkspaceJobs};
use crate::domain::models::ImportSource;
use crate::domain::models::mapped::{
    DAILY_IMPORT_CALLS, MAX_RECORDS_PER_RESOURCE, MappedImportReport, MappedPlan, MappedRun,
    MappedRunStatus, PAGE_SIZE, ResourceEstimate, SAMPLE_SIZE, is_toolkit_slug,
};
use crate::domain::ports::mapped::{
    AppReadError, AppRecords, MappedImportRepo, MappingModel, StartCopy,
};
use crate::domain::ports::{CrmWriter, ImportError, Result, SlackWorkspaceSource, WorkspaceWriter};

mod copy;
pub(crate) mod discover;
mod propose;
pub(crate) mod schema;
pub(crate) mod transform;
mod write;

pub use propose::{AgentCompletion, Completion, FundedMappingModel};

#[cfg(test)]
mod test;

/// How long a copying run's lease lasts; each saved page renews it.
const LEASE: Duration = Duration::from_secs(5 * 60);

/// The most stalled runs one sweep adopts.
const ADOPT_LIMIT: i64 = 10;

/// Importing a connected app's records through an approved mapping.
#[async_trait::async_trait]
pub trait MappedImporter: Send + Sync + 'static {
    /// Read a sample of `toolkit`'s records and propose a mapping. Nothing
    /// is written until the person approves it.
    async fn propose_mapped_import(
        &self,
        user: &MacroUserIdStr<'static>,
        toolkit: &str,
    ) -> Result<MappedImportReport>;

    /// Where the person's mapped import `id` stands.
    async fn mapped_import_report(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
    ) -> Result<MappedImportReport>;

    /// Tie a proposed import to the review presenting it.
    async fn attach_mapped_review(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
        review_id: Uuid,
    ) -> Result<()>;

    /// Start copying an import the person approved on review `review_id`.
    async fn start_mapped_import(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
        review_id: Uuid,
    ) -> Result<MappedImportReport>;

    /// Dismiss a proposal or stop a copy; what was copied stays.
    async fn cancel_mapped_import(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
    ) -> Result<MappedImportReport>;

    /// Resume copies whose process stopped. Returns how many it took.
    async fn resume_stalled_mapped_imports(&self) -> Result<usize>;

    /// At the person's request, forget the records a stopped copy left
    /// unconfirmed (they may exist), so the next run writes them again. Only
    /// once no copy of the app runs; never automatic, since a record that
    /// was written is then written twice.
    async fn retry_unconfirmed(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
    ) -> Result<MappedImportReport>;
}

/// How much one mapped import may read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Limits {
    /// The most records copied from one resource.
    pub records_per_resource: u64,
    /// The most Composio calls imports make for one connection in a UTC day.
    pub daily_calls: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            records_per_resource: MAX_RECORDS_PER_RESOURCE,
            daily_calls: DAILY_IMPORT_CALLS,
        }
    }
}

/// The mapped import engine a host wires into the import service.
pub struct MappedEngine<W> {
    records: Arc<dyn AppRecords>,
    repo: Arc<dyn MappedImportRepo>,
    model: Arc<dyn MappingModel>,
    writer: write::RecordWriter<W>,
    jobs: WorkspaceJobs,
    notifier: Option<ImportNotify>,
    limits: Limits,
    /// Whether a person's organization bought credits, for the free import
    /// allowance; without it no allowance applies (a deployment without the
    /// platform).
    purchases: Option<Arc<dyn crate::domain::ports::ImportPurchases>>,
}

impl<W: WorkspaceWriter> MappedEngine<W> {
    /// The import limits for one call to `toolkit` by `user`.
    async fn call_limits(
        &self,
        user: &MacroUserIdStr<'static>,
        toolkit: &str,
    ) -> crate::domain::models::calls::CallLimits {
        use crate::domain::models::calls::{CallLimits, Purchase};
        let purchase = match &self.purchases {
            Some(purchases) => purchases.purchase(user).await,
            None => Purchase::NotLinked,
        };
        CallLimits::for_toolkit(toolkit, purchase)
    }

    async fn notify(&self, user: &MacroUserIdStr<'static>) {
        if let Some(notifier) = &self.notifier {
            notifier(user.clone()).await;
        }
    }

    async fn report(&self, user: &MacroUserIdStr<'static>, id: Uuid) -> Result<MappedImportReport> {
        self.repo
            .get(user, id)
            .await?
            .map(MappedImportReport::from)
            .ok_or(ImportError::MappedImportNotFound)
    }

    /// Run the copy of `run` on the host's job tracker.
    fn spawn_copy(self: &Arc<Self>, run: MappedRun) {
        let engine = Arc::clone(self);
        self.jobs.tracker.spawn(async move {
            copy::run(&engine, run).await;
        });
    }

    async fn propose(
        &self,
        user: &MacroUserIdStr<'static>,
        toolkit: &str,
    ) -> Result<MappedImportReport> {
        if !is_toolkit_slug(toolkit) {
            return Err(ImportError::NotReady("That is not a connected app's name."));
        }
        if ImportSource::all()
            .iter()
            .any(|source| source.pipedream_app_slugs().contains(&toolkit))
        {
            return Err(ImportError::NotReady(
                "This app has its own importer; use it instead of a mapping.",
            ));
        }
        let tools = self.records.tools(user, toolkit).await?;
        let listings = discover::listing_tools(&tools);
        if listings.is_empty() {
            return Err(ImportError::NotReady(
                "This app offers no listing the import can read without more input.",
            ));
        }

        let mut samples: BTreeMap<String, (String, Vec<Value>)> = BTreeMap::new();
        let mut paging = BTreeMap::new();
        let mut estimates = BTreeMap::new();
        for tool in listings {
            use crate::domain::models::calls::{FREE_IMPORTS_USED, ImportCall, ORG_CALLS_USED};
            let limits = self.call_limits(user, toolkit).await;
            match self
                .repo
                .reserve_call(user, toolkit, self.limits.daily_calls, None, limits)
                .await?
            {
                ImportCall::Allowed => {}
                ImportCall::FreeAllowanceUsed => {
                    return Err(ImportError::NotReady(FREE_IMPORTS_USED));
                }
                ImportCall::OrgCapReached => return Err(ImportError::NotReady(ORG_CALLS_USED)),
                ImportCall::DailyCapReached | ImportCall::CeilingReached => {
                    return Err(ImportError::NotReady(
                        "This app's daily import limit of Composio calls is reached. Try again tomorrow.",
                    ));
                }
            }
            let arguments = discover::first_arguments(&tool.input_schema, SAMPLE_SIZE);
            let answer = match self
                .records
                .read(user, toolkit, &tool.slug, arguments)
                .await
            {
                Ok(answer) => answer,
                Err(AppReadError::NotConnected(app)) => {
                    return Err(AppReadError::NotConnected(app).into());
                }
                Err(error) => {
                    tracing::info!(error = %error, tool = %tool.slug, "skipping a listing its sample could not be read from");
                    continue;
                }
            };
            let Some(tool_paging) = discover::detect_paging(&tool.input_schema, &answer) else {
                continue;
            };
            let records: Vec<Value> = discover::records_at(&answer, &tool_paging.records_path)
                .iter()
                .take(SAMPLE_SIZE as usize)
                .cloned()
                .collect();
            if records.is_empty() {
                continue;
            }
            let more = discover::has_next(&tool_paging, &answer, records.len(), SAMPLE_SIZE);
            estimates.insert(
                tool.slug.clone(),
                estimate(
                    &tool.slug,
                    records.len(),
                    discover::find_total(&answer),
                    more,
                ),
            );
            paging.insert(tool.slug.clone(), tool_paging);
            samples.insert(tool.slug.clone(), (tool.description.clone(), records));
        }
        if samples.is_empty() {
            return Err(ImportError::NotReady(
                "None of this app's listings returned any records to map.",
            ));
        }

        let id = Uuid::now_v7();
        let tools: Vec<String> = samples.keys().cloned().collect();
        let answer = self
            .model
            .propose(
                user,
                id,
                &propose::system_prompt(),
                &propose::prompt(toolkit, &samples),
                propose::answer_schema(&tools),
            )
            .await?;
        let by_tool: BTreeMap<String, Vec<Value>> = samples
            .into_iter()
            .map(|(tool, (_, records))| (tool, records))
            .collect();
        let mapping =
            schema::parse_and_validate(answer, &by_tool).map_err(ImportError::MappingRejected)?;

        let run = MappedRun {
            id,
            user_id: user.as_ref().to_owned(),
            toolkit: toolkit.to_owned(),
            status: MappedRunStatus::Proposed,
            estimate: mapping
                .resources
                .iter()
                .filter_map(|resource| estimates.get(&resource.tool).cloned())
                .collect(),
            plan: MappedPlan {
                paging: mapping
                    .resources
                    .iter()
                    .filter_map(|resource| {
                        paging
                            .get(&resource.tool)
                            .map(|paging| (resource.tool.clone(), paging.clone()))
                    })
                    .collect(),
                mapping,
            },
            progress: Vec::new(),
            review_id: None,
            root_folder_id: None,
            error: None,
            updated_at: chrono::Utc::now(),
        };
        self.repo.insert_proposed(&run).await?;
        Ok(run.into())
    }
}

/// What copying a resource is expected to take, from its sample.
pub(crate) fn estimate(
    tool: &str,
    sampled: usize,
    total: Option<u64>,
    more: bool,
) -> ResourceEstimate {
    let sampled = sampled as u64;
    let expected = match total {
        Some(total) => total.max(sampled),
        None => sampled,
    };
    let records = expected.min(MAX_RECORDS_PER_RESOURCE);
    ResourceEstimate {
        tool: tool.to_owned(),
        sampled: u32::try_from(sampled).unwrap_or(u32::MAX),
        records,
        at_least: more && total.is_none(),
        calls: records.div_ceil(u64::from(PAGE_SIZE)).max(1),
        capped: expected > MAX_RECORDS_PER_RESOURCE,
    }
}

#[async_trait::async_trait]
impl<W: WorkspaceWriter> MappedImporter for Arc<MappedEngine<W>> {
    async fn propose_mapped_import(
        &self,
        user: &MacroUserIdStr<'static>,
        toolkit: &str,
    ) -> Result<MappedImportReport> {
        self.propose(user, toolkit).await
    }

    async fn mapped_import_report(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
    ) -> Result<MappedImportReport> {
        // A copy whose process stopped is picked up when its owner looks.
        for run in self
            .repo
            .adopt_stalled(self.jobs.instance, LEASE, Some(user), 1)
            .await?
        {
            self.spawn_copy(run);
        }
        self.report(user, id).await
    }

    async fn attach_mapped_review(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
        review_id: Uuid,
    ) -> Result<()> {
        if self.repo.attach_review(user, id, review_id).await? {
            Ok(())
        } else {
            Err(ImportError::NotReady(
                "This mapping is not waiting for approval, or another review presents it.",
            ))
        }
    }

    async fn start_mapped_import(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
        review_id: Uuid,
    ) -> Result<MappedImportReport> {
        match self
            .repo
            .start_copy(user, id, review_id, self.jobs.instance, LEASE)
            .await?
        {
            StartCopy::Started => {}
            StartCopy::NotProposed => {
                return Err(ImportError::NotReady(
                    "This mapping is not waiting for approval on this review.",
                ));
            }
            StartCopy::Busy => {
                return Err(ImportError::NotReady(
                    "Another import from this app is still running.",
                ));
            }
            StartCopy::TeammateCopying => {
                return Err(ImportError::NotReady(
                    "A teammate is importing this app into your team's CRM right now. To avoid duplicate records, wait until their import finishes, then import again.",
                ));
            }
        }
        let run = self
            .repo
            .get(user, id)
            .await?
            .ok_or(ImportError::MappedImportNotFound)?;
        self.spawn_copy(run.clone());
        self.notify(user).await;
        Ok(run.into())
    }

    async fn cancel_mapped_import(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
    ) -> Result<MappedImportReport> {
        self.repo.cancel(user, id).await?;
        self.notify(user).await;
        self.report(user, id).await
    }

    async fn retry_unconfirmed(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
    ) -> Result<MappedImportReport> {
        let run = self
            .repo
            .get(user, id)
            .await?
            .ok_or(ImportError::MappedImportNotFound)?;
        if self
            .repo
            .release_unconfirmed(user, &run.toolkit)
            .await?
            .is_none()
        {
            return Err(ImportError::NotReady(
                "An import from this app is still running. Retry once it has stopped.",
            ));
        }
        self.notify(user).await;
        Ok(run.into())
    }

    async fn resume_stalled_mapped_imports(&self) -> Result<usize> {
        let runs = self
            .repo
            .adopt_stalled(self.jobs.instance, LEASE, None, ADOPT_LIMIT)
            .await?;
        let adopted = runs.len();
        for run in runs {
            self.spawn_copy(run);
        }
        Ok(adopted)
    }
}

impl<R, S, C, W: SlackWorkspaceSource, N: Send + Sync + 'static> ImportServiceImpl<R, S, C, W, N> {
    /// Import from any connected app through an approved mapping: read
    /// records through `records`, store runs in `repo`, and ask the model
    /// only inside funded runs opened on `funding` (without it, proposals
    /// are refused). Call after `with_admission`, `with_crm_connections`,
    /// `with_notifier` and `with_job_shutdown`: the engine keeps what they
    /// set.
    pub fn with_mapped_import(
        mut self,
        records: Arc<dyn AppRecords>,
        repo: Arc<dyn MappedImportRepo>,
        funding: Option<Arc<dyn agent::FundedRuns>>,
        purchases: Option<Arc<dyn crate::domain::ports::ImportPurchases>>,
    ) -> Self
    where
        C: WorkspaceWriter,
    {
        let model = Arc::new(FundedMappingModel {
            admission: self.admission.clone(),
            funding,
            completion: Arc::new(AgentCompletion {
                recorder: self.recorder.clone(),
            }),
        });
        self.mapped = Some(self.mapped_engine(records, repo, model, purchases));
        self
    }

    /// The engine over this service's writers, jobs and notifier.
    pub(crate) fn mapped_engine(
        &self,
        records: Arc<dyn AppRecords>,
        repo: Arc<dyn MappedImportRepo>,
        model: Arc<dyn MappingModel>,
        purchases: Option<Arc<dyn crate::domain::ports::ImportPurchases>>,
    ) -> Arc<dyn MappedImporter>
    where
        C: WorkspaceWriter,
    {
        let crm: Option<Arc<dyn CrmWriter>> = self.crm.writer.clone();
        Arc::new(Arc::new(MappedEngine {
            records,
            repo,
            model,
            writer: write::RecordWriter {
                workspace: self.creator.clone(),
                crm,
            },
            jobs: self.jobs.clone(),
            notifier: self.notifier.clone(),
            limits: Limits::default(),
            purchases,
        }))
    }

    fn mapped(&self) -> Result<&Arc<dyn MappedImporter>> {
        self.mapped.as_ref().ok_or(ImportError::NotReady(
            "Importing with a mapping is not available here.",
        ))
    }
}

#[async_trait::async_trait]
impl<R, S, C, W, N> MappedImporter for ImportServiceImpl<R, S, C, W, N>
where
    R: Send + Sync + 'static,
    S: Send + Sync + 'static,
    C: Send + Sync + 'static,
    W: SlackWorkspaceSource,
    N: Send + Sync + 'static,
{
    async fn propose_mapped_import(
        &self,
        user: &MacroUserIdStr<'static>,
        toolkit: &str,
    ) -> Result<MappedImportReport> {
        self.mapped()?.propose_mapped_import(user, toolkit).await
    }

    async fn mapped_import_report(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
    ) -> Result<MappedImportReport> {
        self.mapped()?.mapped_import_report(user, id).await
    }

    async fn attach_mapped_review(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
        review_id: Uuid,
    ) -> Result<()> {
        self.mapped()?
            .attach_mapped_review(user, id, review_id)
            .await
    }

    async fn start_mapped_import(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
        review_id: Uuid,
    ) -> Result<MappedImportReport> {
        self.mapped()?
            .start_mapped_import(user, id, review_id)
            .await
    }

    async fn cancel_mapped_import(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
    ) -> Result<MappedImportReport> {
        self.mapped()?.cancel_mapped_import(user, id).await
    }

    async fn retry_unconfirmed(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
    ) -> Result<MappedImportReport> {
        self.mapped()?.retry_unconfirmed(user, id).await
    }

    async fn resume_stalled_mapped_imports(&self) -> Result<usize> {
        match &self.mapped {
            Some(mapped) => mapped.resume_stalled_mapped_imports().await,
            None => Ok(0),
        }
    }
}
