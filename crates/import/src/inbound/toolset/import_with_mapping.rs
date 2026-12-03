//! The agent's tool for importing from any connected app through a mapping.

use ai_toolset::{
    AsyncTool, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations, ToolResult,
};
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{ImportToolContext, import_error, tool_error};
use crate::domain::models::mapped::{MappedImportReport, MappedRunStatus, MappedTarget};
use crate::domain::ports::ImportError;
use crate::domain::service::MappedImporter;

/// What the tool is asked to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MappingImportAction {
    /// Read a sample of the app's records and propose a mapping.
    Propose,
    /// Report where a proposed or running import is.
    Status,
    /// Dismiss a proposal or stop a copy; what was copied stays.
    Cancel,
}

/// Propose, check on, or cancel an import from a connected app through a
/// mapping.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "ImportWithMapping",
    description = "Import records from any app the user connected that has no dedicated importer (not Notion, Linear, Jira, the CRMs or task tools with their own import). `propose` reads a small sample of the app's records and proposes, once, how they map into native types: CRM companies, contacts and deals, tasks and projects, documents, calendar events, files, or a database table with typed columns. It writes nothing. Present the proposal right away with PresentReview: kind \"mapping\", a short title, and exactly one draft {\"planId\": <planId from propose>}. Say in one or two sentences what will be imported and the estimate (records and app calls), then ask the user to review it and click Import on the card. Only the user can approve a mapping, on the card; DecideReview refuses mapping reviews. Never copy the app's records with other tools. After approval a copier imports every record without AI, and a later run adds only new records. `status` and `cancel` take the planId. Records a stopped import left to check are retried only by the user, with Retry them on the import's card (it warns that any of them that were written will be duplicated); point them there if they ask, and never retry them yourself."
)]
pub struct ImportWithMapping {
    /// What to do.
    pub action: MappingImportAction,
    /// For `propose`: the connected app's slug, as its connection names it
    /// (for example `airtable_oauth` or `google_drive`).
    #[serde(default)]
    pub app: Option<String>,
    /// For `status` and `cancel`: the planId `propose` returned.
    #[serde(default)]
    pub plan_id: Option<Uuid>,
}

/// The tool's answer.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImportWithMappingResponse {
    /// The plan's id, for the review draft.
    pub plan_id: Uuid,
    /// Where the import stands, with its mapping and estimate.
    pub report: MappedImportReport,
    /// What happened and what to do next.
    pub message: String,
}

impl ToolAnnotated for ImportWithMapping {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::additive("Import with a mapping").with_open_world();
}

#[async_trait]
impl<T: MappedImporter> AsyncTool<ImportToolContext<T>> for ImportWithMapping {
    type Output = ImportWithMappingResponse;

    #[tracing::instrument(skip_all, fields(user_id = %request_context.user_id, action = ?self.action), err)]
    async fn call(
        &self,
        service_context: ServiceContext<ImportToolContext<T>>,
        request_context: RequestContext,
    ) -> ToolResult<Self::Output> {
        let service = service_context.require_service()?;
        let user = request_context.user_id.clone();
        let plan_id = || {
            self.plan_id.ok_or_else(|| {
                tool_error(
                    "`planId` is required; use the one `propose` returned.".to_owned(),
                    anyhow::anyhow!("missing planId"),
                )
            })
        };
        let report = match self.action {
            MappingImportAction::Propose => {
                let app = self.app.as_deref().map(str::trim).unwrap_or_default();
                if app.is_empty() {
                    return Err(tool_error(
                        "`app` is required for `propose`.".to_owned(),
                        anyhow::anyhow!("missing app"),
                    ));
                }
                service.propose_mapped_import(&user, app).await
            }
            MappingImportAction::Status => service.mapped_import_report(&user, plan_id()?).await,
            MappingImportAction::Cancel => service.cancel_mapped_import(&user, plan_id()?).await,
        }
        .map_err(|error| match error {
            ImportError::AppRead(crate::domain::ports::mapped::AppReadError::NotConnected(app)) => {
                tool_error(
                    format!(
                        "{app} is not connected. Ask the user to connect it, then propose again."
                    ),
                    anyhow::anyhow!("app not connected"),
                )
            }
            ImportError::MappingModel(model) => tool_error(
                format!("{model}. Nothing was imported and no AI was charged."),
                anyhow::anyhow!("mapping model refused or failed"),
            ),
            other => import_error("Import with a mapping failed", other),
        })?;
        let message = message(self.action, &report);
        Ok(ImportWithMappingResponse {
            plan_id: report.id,
            report,
            message,
        })
    }
}

/// What the person is told when a mapping writes the team's CRM: teammates'
/// records cannot be told apart by the app's own account.
pub const TEAM_CRM_NOTICE: &str =
    "Two teammates importing the same app account can duplicate deals; import it from one person.";

fn writes_team_crm(report: &MappedImportReport) -> bool {
    report.mapping.resources.iter().any(|resource| {
        matches!(
            resource.target,
            MappedTarget::Company | MappedTarget::Contact | MappedTarget::Deal
        )
    })
}

fn message(action: MappingImportAction, report: &MappedImportReport) -> String {
    let records = if report.at_least {
        format!("at least {} records", report.total_records)
    } else {
        format!("about {} records", report.total_records)
    };
    match (action, report.status) {
        (MappingImportAction::Propose, _) => format!(
            "Proposed a mapping of {} listings ({records}, about {} app calls). Present it now with PresentReview (kind \"mapping\", drafts [{{\"planId\": \"{}\"}}]) and ask the user to approve it on the card.{}",
            report.mapping.resources.len(),
            report.total_calls,
            report.id,
            if writes_team_crm(report) {
                format!(" Tell the user: {TEAM_CRM_NOTICE}")
            } else {
                String::new()
            }
        ),
        (_, MappedRunStatus::Proposed) => {
            "Waiting for the user to approve the mapping on its card.".to_owned()
        }
        (_, MappedRunStatus::Copying) => "Copying records now.".to_owned(),
        (_, MappedRunStatus::Completed) => "The import finished.".to_owned(),
        (_, MappedRunStatus::Failed) => format!(
            "The import stopped: {}",
            report.error.as_deref().unwrap_or("unknown reason")
        ),
        (_, MappedRunStatus::Dismissed) => "The import was dismissed.".to_owned(),
    }
}
