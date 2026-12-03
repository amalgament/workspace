//! Importing a connected CRM, reviewed: preview what it holds, choose what to
//! copy, plan, and only then (after a person approves) write.
use super::{ImportToolContext, import_error, tool_error};
use crate::domain::{
    models::{ImportSource, NotionImportReport, NotionSharing},
    ports::ImportError,
    service::WorkspaceImporter,
};
use ai_toolset::{
    AsyncTool, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations, ToolResult,
};
use async_trait::async_trait;
use import_crm::model::{CrmPreview, ReadOptions};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// A CRM this tool imports from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CrmSource {
    /// HubSpot.
    Hubspot,
    /// Pipedrive.
    Pipedrive,
    /// Attio.
    Attio,
    /// Salesforce.
    Salesforce,
    /// Close.
    Close,
    /// GoHighLevel (HighLevel).
    Gohighlevel,
}

impl CrmSource {
    fn source(self) -> ImportSource {
        match self {
            Self::Hubspot => ImportSource::Hubspot,
            Self::Pipedrive => ImportSource::Pipedrive,
            Self::Attio => ImportSource::Attio,
            Self::Salesforce => ImportSource::Salesforce,
            Self::Close => ImportSource::Close,
            Self::Gohighlevel => ImportSource::Gohighlevel,
        }
    }
}

/// What to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CrmImportAction {
    /// Count what the CRM holds and list its custom fields; copies nothing.
    Preview,
    /// Read the CRM and stage a plan copying what was chosen; writes nothing.
    Plan,
    /// Where the current import stands.
    Status,
    /// Stop the current import; what was already copied stays.
    Cancel,
}

/// Import a connected CRM into the team's CRM.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "ImportFromCrm",
    description = "Import a connected CRM (HubSpot, Pipedrive, Attio, Salesforce, Close or GoHighLevel) into the team's CRM: contacts, companies, pipelines and deals. Reads only; nothing is written to the source. Steps: 1) preview: counts and the custom fields the CRM has (names only); nothing is copied. Tell the user the counts and list the custom fields, and ask which (if any) to copy and whether to copy notes and tasks; copy none unless they choose. 2) plan with their choices (customFields as the keys the preview listed, includeNotesAndTasks) and sharing: reads the CRM and stages the plan; still nothing is written. 3) Nothing is written until the user approves the plan; ask \"Should I kick it off?\". If the app is not connected, use StartConnection first (purpose one_time_import). A contact whose do-not-contact state the CRM did not give is imported as Do not contact: Unknown, which counts as do not contact. Status reports progress; cancel stops the import and keeps what was copied."
)]
pub struct ImportFromCrm {
    /// The CRM.
    pub source: CrmSource,
    /// Preview, plan, status or cancel.
    pub action: CrmImportAction,
    /// For a plan: team or personal. Ask if the user is on a team.
    #[serde(default)]
    pub sharing: Option<NotionSharing>,
    /// For a plan: the custom field keys (as the preview listed them) whose
    /// values to copy. Leave empty to copy none.
    #[serde(default)]
    pub custom_fields: Vec<String>,
    /// For a plan: whether to copy contacts' notes and tasks. Off unless
    /// the user asks.
    #[serde(default)]
    pub include_notes_and_tasks: bool,
}

/// Where a CRM import stands and what to do next.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CrmImportResponse {
    /// For a preview: what the CRM holds, counted, with its custom fields.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<CrmPreview>,
    /// For a plan, status or cancel: the ledger report and plan counts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub report: Option<NotionImportReport>,
    /// What to do next.
    pub message: String,
}

impl ToolAnnotated for ImportFromCrm {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::additive("Import from a CRM").with_open_world();
}

/// How long a plan call waits for the plan before answering with progress.
const PLAN_WAIT: Duration = Duration::from_secs(5);

#[async_trait]
impl<T: WorkspaceImporter> AsyncTool<ImportToolContext<T>> for ImportFromCrm {
    type Output = CrmImportResponse;

    #[tracing::instrument(skip_all, fields(source = self.source.source().as_ref(), action = ?self.action), err)]
    async fn call(
        &self,
        context: ServiceContext<ImportToolContext<T>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let service = context.require_service()?;
        let user = &request.user_id;
        let source = self.source.source();
        let name = source.label();
        let failed = |error: ImportError| {
            match error {
            ImportError::NotionSharingRequired => tool_error(
                "The user is on a team. Ask whether to share the import with their team or keep it personal, then plan with their answer.".into(),
                error,
            ),
            other => import_error(&format!("{name} import failed"), other),
        }
        };
        match self.action {
            CrmImportAction::Preview => {
                let preview = service.preview_crm(user, source).await.map_err(failed)?;
                let message = match &preview {
                    Some(_) => format!(
                        "Nothing was copied. Tell the user what {name} holds, list its custom fields by name, and ask which to copy (none unless they choose) and whether to copy notes and tasks. Then plan with their choices."
                    ),
                    None => format!(
                        "{name} has nothing to choose before importing. Plan when the user is ready."
                    ),
                };
                Ok(CrmImportResponse {
                    preview,
                    report: None,
                    message,
                })
            }
            CrmImportAction::Plan => {
                let options = ReadOptions {
                    custom_fields: self
                        .custom_fields
                        .iter()
                        .map(|field| field.trim().to_owned())
                        .filter(|field| !field.is_empty())
                        .collect(),
                    notes_and_tasks: self.include_notes_and_tasks,
                };
                let report = service
                    .prepare_crm_import(user, source, self.sharing, options, PLAN_WAIT)
                    .await
                    .map_err(failed)?;
                Ok(CrmImportResponse {
                    preview: None,
                    report: Some(report),
                    message: format!(
                        "The {name} plan is being read; nothing is written until the user approves it. Show the counts and ask \"Should I kick it off?\"."
                    ),
                })
            }
            CrmImportAction::Status => Ok(CrmImportResponse {
                preview: None,
                report: Some(
                    service
                        .workspace_import_report(user, source)
                        .await
                        .map_err(failed)?,
                ),
                message: format!("Where the {name} import stands."),
            }),
            CrmImportAction::Cancel => {
                service
                    .cancel_workspace_import(user, source)
                    .await
                    .map_err(failed)?;
                Ok(CrmImportResponse {
                    preview: None,
                    report: Some(
                        service
                            .workspace_import_report(user, source)
                            .await
                            .map_err(failed)?,
                    ),
                    message: format!(
                        "The {name} import is stopped; what was already copied stays."
                    ),
                })
            }
        }
    }
}
