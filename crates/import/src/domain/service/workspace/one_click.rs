//! One-click workspace imports: everything a connected Notion, Linear or
//! Jira workspace holds, planned with no decision model and written with no
//! review.
//!
//! The run goes through the same durable engine as a reviewed import
//! (leases, adoption, cancel, per-object failures), flagged `one_click` so
//! an adopting process resumes it the same way. Its plan stages every object
//! as `copy` (initiator `one_click`, no review), and once the plan is ready
//! the job writes it at once. Objects already imported by this person, or
//! shared by a teammate, are never staged again, so a second run adds only
//! what is new. Each attempt is kept in `import_one_click_run` with its final
//! report.

use import_notion::domain::model::ImportScope;
use import_notion::domain::ports::NotionConnections;
use macro_user_id::user_id::MacroUserIdStr;
use mcp_select::ConnectorSelect;
use tracing::Instrument;

use super::super::ImportServiceImpl;
use super::super::notion_workspace::NOTHING_LEFT;
use crate::domain::models::calls::{RUN_STARTS_PER_DAY, RunStart, STARTS_USED};
use crate::domain::models::{
    NotionImportReport, NotionJob, NotionSharing, NotionWriteChoices, RunStatus, WriteApproval,
};
use crate::domain::ports::{
    CanonicalImportRepo, EntityCreator, ImportError, ImportRepo, NotionPlanRepo, NotionRunRepo,
    Result, SlackWorkspaceSource, WorkspaceWriter, WrittenObjects,
};

#[cfg(test)]
mod test;

/// Run states a one-click import may start from: none running or writing.
const SETTLED: [RunStatus; 4] = [
    RunStatus::Ready,
    RunStatus::Completed,
    RunStatus::Failed,
    RunStatus::Dismissed,
];

impl<R, S, C, W, N> ImportServiceImpl<R, S, C, W, N>
where
    R: ImportRepo + CanonicalImportRepo + NotionPlanRepo + NotionRunRepo + WrittenObjects + Clone,
    S: ConnectorSelect,
    C: EntityCreator + WorkspaceWriter,
    W: SlackWorkspaceSource,
    N: NotionConnections,
{
    /// Start a one-click import of this source and return where it stands;
    /// planning and writing go on in the background.
    #[tracing::instrument(
        skip(self),
        fields(source = self.workspace_source.as_ref(), sharing = tracing::field::Empty),
        err
    )]
    pub(in crate::domain::service) async fn start_one_click(
        &self,
        user: &MacroUserIdStr<'static>,
        sharing: Option<NotionSharing>,
    ) -> Result<NotionImportReport> {
        let on_team = self.repo.user_team_id(user).await?.is_some();
        let sharing = match (sharing, on_team) {
            (Some(NotionSharing::Ai), _) => {
                return Err(ImportError::NotReady(
                    "Importing everything shares it with your team or keeps it personal; choose one.",
                ));
            }
            (_, false) => NotionSharing::Personal,
            (Some(sharing), true) => sharing,
            (None, true) => NotionSharing::Team,
        };
        tracing::Span::current().record("sharing", sharing.as_ref());
        self.reap_stale_runs(user).await;
        self.adopt_stalled(Some(user)).await;
        match self
            .repo
            .start_capped_run(user, self.workspace_source, &SETTLED, RUN_STARTS_PER_DAY)
            .await?
        {
            RunStart::Started => {}
            RunStart::Busy => {
                return Err(ImportError::NotReady(
                    "An import from this workspace is already running. Check its status, or cancel it first.",
                ));
            }
            RunStart::StartsUsed => return Err(ImportError::NotReady(STARTS_USED)),
        }
        let job = match self.workspace_source {
            crate::domain::models::ImportSource::Notion => NotionJob::Plan {
                scope: ImportScope::Everything,
                sharing,
                one_click: true,
            },
            // One click copies the least a CRM offers: no custom fields,
            // no notes or tasks. Choosing more is a reviewed import's.
            _ => NotionJob::TrackerPlan {
                sharing,
                one_click: true,
                crm: import_crm::model::ReadOptions::default(),
            },
        };
        self.hold_new_run(user, RunStatus::Running, &job).await?;
        self.repo.start_one_click_run(user).await?;
        self.notify(user).await;
        let service = self.clone();
        let owner = user.clone();
        self.jobs.tracker.spawn(
            async move {
                service
                    .plan_workspace(&owner, ImportScope::Everything, sharing, true)
                    .await
            }
            .in_current_span(),
        );
        self.current_report(user).await
    }

    /// Write the one-click plan that just became ready. A plan with nothing
    /// new completes at once; any other failure to start fails the run.
    pub(in crate::domain::service) async fn start_one_click_write(
        &self,
        user: &MacroUserIdStr<'static>,
    ) {
        let started = self
            .start_write(user, WriteApproval::OneClick, NotionWriteChoices::default())
            .await;
        let ended = match started {
            Ok(_) => return,
            Err(ImportError::NotReady(NOTHING_LEFT)) => {
                tracing::info!("one-click import found nothing new");
                self.repo
                    .transition_run(
                        user,
                        self.workspace_source,
                        &[RunStatus::Ready],
                        RunStatus::Completed,
                        None,
                    )
                    .await
            }
            Err(error) => {
                tracing::warn!(error = ?error, "one-click import write did not start");
                self.repo
                    .transition_run(
                        user,
                        self.workspace_source,
                        &[RunStatus::Ready, RunStatus::Importing],
                        RunStatus::Failed,
                        Some(&error.to_string()),
                    )
                    .await
            }
        };
        if let Err(error) = ended {
            tracing::warn!(error = ?error, "could not end the one-click import");
        }
        self.end_one_click(user).await;
    }

    /// Record how the user's one-click import of this source ended, with
    /// its report. Does nothing for a reviewed run. Best-effort: the run
    /// itself already holds the outcome.
    pub(in crate::domain::service) async fn end_one_click(&self, user: &MacroUserIdStr<'static>) {
        let recorded = async {
            let report = self.current_report(user).await?;
            if !report.one_click {
                return Ok(false);
            }
            let Some(status) = report.status else {
                return Ok(false);
            };
            self.repo
                .end_one_click_run(user, status, report.error.as_deref(), &report)
                .await
        };
        if let Err(error) = recorded.await {
            tracing::warn!(error = ?error, "could not record the one-click import's outcome");
        }
    }
}
