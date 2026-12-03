//! Shared reviewed workspace lifecycle. Sources implement only planning and
//! writing; leases, adoption, reviews, reporting and notifications are shared.

use agent_session::domain::model::AgentSessionId;
use import_notion::domain::{model::ImportScope, ports::NotionConnections};
use macro_user_id::user_id::MacroUserIdStr;
use mcp_select::ConnectorSelect;
use std::time::Duration;
use uuid::Uuid;

use super::{ImportServiceImpl, NotionWorkspaceImporter};
use crate::domain::models::{
    ImportSource, NotionImportReport, NotionSharing, NotionWriteChoices, OneClickRun, RunStatus,
    WriteApproval,
};
use crate::domain::ports::{
    CanonicalImportRepo, EntityCreator, ImportError, ImportRepo, NotionPlanRepo, NotionRunRepo,
    Result, SlackWorkspaceSource, WorkspaceWriter, WrittenObjects,
};

mod events;
mod one_click;
pub(super) mod run;
pub(super) mod scan;

/// Source-independent entry points for reviewed Notion, Linear, Jira and
/// CRM imports.
pub trait WorkspaceImporter: NotionWorkspaceImporter {
    /// What a connected CRM holds, counted without copying anything (and
    /// the custom fields a person may choose to copy); `None` for a CRM with
    /// nothing to choose.
    fn preview_crm(
        &self,
        user: &MacroUserIdStr<'static>,
        source: ImportSource,
    ) -> impl Future<Output = Result<Option<import_crm::model::CrmPreview>>> + Send;
    /// Read a connected CRM and stage a plan copying what `options` chose.
    /// Nothing is written until a person approves it.
    fn prepare_crm_import(
        &self,
        user: &MacroUserIdStr<'static>,
        source: ImportSource,
        sharing: Option<NotionSharing>,
        options: import_crm::model::ReadOptions,
        wait: Duration,
    ) -> impl Future<Output = Result<NotionImportReport>> + Send;
    /// Read a connected workspace and stage a plan. No Macro entities are
    /// created until the owner approves the resulting review.
    fn prepare_workspace_import(
        &self,
        user: &MacroUserIdStr<'static>,
        source: ImportSource,
        sharing: Option<NotionSharing>,
        wait: Duration,
    ) -> impl Future<Output = Result<NotionImportReport>> + Send;
    /// Read the current plan and resume an abandoned lease when needed.
    fn workspace_import_report(
        &self,
        user: &MacroUserIdStr<'static>,
        source: ImportSource,
    ) -> impl Future<Output = Result<NotionImportReport>> + Send;
    /// Tie the selected source's plan and future progress to its review.
    fn attach_workspace_review(
        &self,
        user: &MacroUserIdStr<'static>,
        source: ImportSource,
        review: Uuid,
        session: AgentSessionId,
    ) -> impl Future<Output = Result<u64>> + Send;
    /// A person's own approval of the source's ready plan, outside an agent
    /// session (a card in chat, or the approval page): writes the plan as it
    /// was staged. Refused unless a reviewed (not one-click) plan is ready
    /// and is still `plan` (the plan the person was shown, by its id).
    /// Only a person may call it; hosts check that before calling.
    fn approve_plan(
        &self,
        user: &MacroUserIdStr<'static>,
        source: ImportSource,
        plan: Uuid,
    ) -> impl Future<Output = Result<NotionImportReport>> + Send;
    /// Start writing precisely the review the owner approved.
    fn start_workspace_write(
        &self,
        user: &MacroUserIdStr<'static>,
        source: ImportSource,
        review: Uuid,
        choices: NotionWriteChoices,
    ) -> impl Future<Output = Result<NotionImportReport>> + Send;
    /// Cancel this source only; imported entities remain.
    fn cancel_workspace_import(
        &self,
        user: &MacroUserIdStr<'static>,
        source: ImportSource,
    ) -> impl Future<Output = Result<bool>> + Send;
    /// Import everything the source holds in one click: plan it without the
    /// decision model, then write it without a review, in the background.
    /// Objects this person (or, shared, their team) already imported are
    /// not imported again, so running it again adds only what is new.
    /// `sharing` defaults to the team for a person on one; `ai` is refused,
    /// since it needs the model.
    fn import_everything(
        &self,
        user: &MacroUserIdStr<'static>,
        source: ImportSource,
        sharing: Option<NotionSharing>,
    ) -> impl Future<Output = Result<NotionImportReport>> + Send;
    /// The person's one-click imports of every source, newest first.
    fn one_click_runs(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> impl Future<Output = Result<Vec<OneClickRun>>> + Send;
}

/// The two source-specific phases hosted by the durable engine. The scope is
/// provider-specific; tracker plans cover every object visible to the grant.
pub(super) trait Importer {
    type Scope;
    fn plan(
        &self,
        user: &MacroUserIdStr<'static>,
        scope: Self::Scope,
        sharing: NotionSharing,
        one_click: bool,
        control: &run::JobControl,
    ) -> impl Future<Output = Result<()>> + Send;
    fn write(
        &self,
        user: &MacroUserIdStr<'static>,
        approval: WriteApproval,
        control: &run::JobControl,
    ) -> impl Future<Output = Result<usize>> + Send;
}

impl<R, S, C, W, N> ImportServiceImpl<R, S, C, W, N>
where
    R: NotionRunRepo + Clone,
    W: SlackWorkspaceSource,
{
    /// A source-scoped service shares the host's jobs, connections and
    /// notifier, but every lease, team claim and root folder is isolated.
    pub(super) fn scoped(&self, source: ImportSource) -> Self {
        Self {
            repo: self.repo.for_source(source),
            workspace_source: source,
            ..self.clone()
        }
    }
}

/// What a person hears when there is no plan to approve.
const NO_PLAN_TO_APPROVE: &str = "There is no plan waiting for approval. Plan the import first, then approve it once it is ready.";

/// What a person hears when the plan changed after they were shown it.
pub const PLAN_CHANGED: &str =
    "The plan changed since you opened it. Review it again, then approve.";

/// One-click imports listed at most.
const ONE_CLICK_RUNS_LISTED: u16 = 50;

/// Sources a reviewed workspace plan may name: every workspace source and
/// every CRM.
fn workspace_source(source: ImportSource) -> Result<()> {
    if source.is_crm() || source.is_workspace() {
        Ok(())
    } else {
        Err(ImportError::NotReady(
            "Slack uses channel discovery, not workspace plans.",
        ))
    }
}

/// Sources a one-click import or its report and cancel may name: every
/// workspace source and every CRM.
fn one_click_source(source: ImportSource) -> Result<()> {
    if source.is_crm() {
        Ok(())
    } else {
        workspace_source(source)
    }
}

impl<R, S, C, W, N> WorkspaceImporter for ImportServiceImpl<R, S, C, W, N>
where
    R: ImportRepo + CanonicalImportRepo + NotionPlanRepo + NotionRunRepo + WrittenObjects + Clone,
    S: ConnectorSelect,
    C: EntityCreator + WorkspaceWriter,
    W: SlackWorkspaceSource,
    N: NotionConnections,
{
    async fn prepare_workspace_import(
        &self,
        user: &MacroUserIdStr<'static>,
        source: ImportSource,
        sharing: Option<NotionSharing>,
        wait: Duration,
    ) -> Result<NotionImportReport> {
        workspace_source(source)?;
        self.scoped(source)
            .prepare_notion_import(user, ImportScope::Everything, sharing, wait)
            .await
    }
    async fn workspace_import_report(
        &self,
        user: &MacroUserIdStr<'static>,
        source: ImportSource,
    ) -> Result<NotionImportReport> {
        one_click_source(source)?;
        self.scoped(source).notion_import_report(user).await
    }
    async fn attach_workspace_review(
        &self,
        user: &MacroUserIdStr<'static>,
        source: ImportSource,
        review: Uuid,
        session: AgentSessionId,
    ) -> Result<u64> {
        workspace_source(source)?;
        self.scoped(source)
            .attach_notion_review(user, review, session)
            .await
    }
    async fn start_workspace_write(
        &self,
        user: &MacroUserIdStr<'static>,
        source: ImportSource,
        review: Uuid,
        choices: NotionWriteChoices,
    ) -> Result<NotionImportReport> {
        workspace_source(source)?;
        // A plan prepared before the hold, or adopted, is still held.
        self.scoped(source)
            .start_notion_write(user, review, choices)
            .await
    }
    async fn approve_plan(
        &self,
        user: &MacroUserIdStr<'static>,
        source: ImportSource,
        plan: Uuid,
    ) -> Result<NotionImportReport> {
        workspace_source(source)?;
        let scoped = self.scoped(source);
        let report = scoped.notion_import_report(user).await?;
        if report.one_click || report.status != Some(RunStatus::Ready) {
            return Err(ImportError::NotReady(NO_PLAN_TO_APPROVE));
        }
        if report.plan_id != Some(plan) {
            return Err(ImportError::NotReady(PLAN_CHANGED));
        }
        match report.review_id {
            // A plan an agent's review presented is written under that
            // review, starting only in the statement that checks the plan
            // id, like a person's own approval.
            Some(review) => {
                scoped
                    .start_write_of(
                        user,
                        WriteApproval::Review(review),
                        Some(plan),
                        NotionWriteChoices::default(),
                    )
                    .await
            }
            // Otherwise the write starts only in the statement that checks
            // the plan id (`begin_importing`), so a plan re-staged
            // meanwhile is refused rather than written.
            None => {
                scoped
                    .start_write(
                        user,
                        WriteApproval::Person(plan),
                        NotionWriteChoices::default(),
                    )
                    .await
            }
        }
    }
    async fn cancel_workspace_import(
        &self,
        user: &MacroUserIdStr<'static>,
        source: ImportSource,
    ) -> Result<bool> {
        one_click_source(source)?;
        self.scoped(source).cancel_notion_import(user).await
    }
    async fn preview_crm(
        &self,
        user: &MacroUserIdStr<'static>,
        source: ImportSource,
    ) -> Result<Option<import_crm::model::CrmPreview>> {
        if !source.is_crm() {
            return Err(ImportError::NotReady("Only a CRM has a preview."));
        }
        let scoped = self.scoped(source);
        scoped.check_crm_import(user).await?;
        scoped.read_crm_preview(user).await
    }
    async fn prepare_crm_import(
        &self,
        user: &MacroUserIdStr<'static>,
        source: ImportSource,
        sharing: Option<NotionSharing>,
        options: import_crm::model::ReadOptions,
        wait: Duration,
    ) -> Result<NotionImportReport> {
        if !source.is_crm() {
            return Err(ImportError::NotReady("Only a CRM takes CRM read options."));
        }
        let scoped = self.scoped(source);
        scoped.check_crm_import(user).await?;
        scoped
            .prepare_reviewed_plan(user, ImportScope::Everything, sharing, options, wait)
            .await
    }
    async fn import_everything(
        &self,
        user: &MacroUserIdStr<'static>,
        source: ImportSource,
        sharing: Option<NotionSharing>,
    ) -> Result<NotionImportReport> {
        one_click_source(source)?;
        let scoped = self.scoped(source);
        if source.is_crm() {
            scoped.check_crm_import(user).await?;
        }
        scoped.start_one_click(user, sharing).await
    }
    async fn one_click_runs(&self, user: &MacroUserIdStr<'static>) -> Result<Vec<OneClickRun>> {
        self.repo
            .list_one_click_runs(user, ONE_CLICK_RUNS_LISTED)
            .await
    }
}

impl<R, S, C, W, N> Importer for ImportServiceImpl<R, S, C, W, N>
where
    R: ImportRepo + CanonicalImportRepo + NotionPlanRepo + NotionRunRepo + WrittenObjects + Clone,
    S: ConnectorSelect,
    C: EntityCreator + WorkspaceWriter,
    W: SlackWorkspaceSource,
    N: NotionConnections,
{
    type Scope = ImportScope;
    async fn plan(
        &self,
        user: &MacroUserIdStr<'static>,
        scope: ImportScope,
        sharing: NotionSharing,
        one_click: bool,
        control: &run::JobControl,
    ) -> Result<()> {
        match self.workspace_source {
            ImportSource::Notion => {
                self.try_plan_workspace(user, scope, sharing, one_click, control)
                    .await
            }
            ImportSource::Slack => workspace_source(self.workspace_source),
            ImportSource::Hubspot
            | ImportSource::Pipedrive
            | ImportSource::Attio
            | ImportSource::Salesforce
            | ImportSource::Close
            | ImportSource::Gohighlevel => self.plan_crm(user, sharing, control).await,
            _ => self.plan_tracker(user, sharing, one_click, control).await,
        }
    }
    async fn write(
        &self,
        user: &MacroUserIdStr<'static>,
        approval: WriteApproval,
        control: &run::JobControl,
    ) -> Result<usize> {
        match self.workspace_source {
            ImportSource::Notion => {
                self.try_write_plan(user, &self.resumable_write(user, approval).await?, control)
                    .await
            }
            ImportSource::Slack => Err(ImportError::NotReady("Slack uses channel discovery.")),
            ImportSource::Hubspot
            | ImportSource::Pipedrive
            | ImportSource::Attio
            | ImportSource::Salesforce
            | ImportSource::Close
            | ImportSource::Gohighlevel => self.write_crm(user, approval, control).await,
            _ => self.write_tracker(user, approval, control).await,
        }
    }
}
