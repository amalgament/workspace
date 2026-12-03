//! Asking the person to approve a ready import plan. An agent never
//! approves an import: this hands back a link to a workspace page where the
//! person, signed in as themselves, sees the plan and approves it.
use super::{ImportToolContext, import_error};
use crate::domain::{
    models::{ImportSource, NotionImportReport, RunStatus},
    service::WorkspaceImporter,
};
use ai_toolset::{
    AsyncTool, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations, ToolResult,
};
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The approval page, under the app origin; the source's slug follows.
pub const APPROVAL_PAGE_PATH: &str = "/app/import-approve/";

/// A source whose imports are planned, then approved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReviewedSource {
    /// Notion.
    Notion,
    /// Linear.
    Linear,
    /// Jira.
    Jira,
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
    /// GoHighLevel.
    Gohighlevel,
}

impl ReviewedSource {
    fn source(self) -> ImportSource {
        match self {
            Self::Notion => ImportSource::Notion,
            Self::Linear => ImportSource::Linear,
            Self::Jira => ImportSource::Jira,
            Self::Hubspot => ImportSource::Hubspot,
            Self::Pipedrive => ImportSource::Pipedrive,
            Self::Attio => ImportSource::Attio,
            Self::Salesforce => ImportSource::Salesforce,
            Self::Close => ImportSource::Close,
            Self::Gohighlevel => ImportSource::Gohighlevel,
        }
    }
}

/// Ask the person to approve a ready import plan.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[schemars(
    title = "RequestImportApproval",
    description = "Ask the user to approve an import plan that is ready (planned with ImportFromCrm, ImportFromNotion, ImportFromLinear or ImportFromJira). You cannot approve an import yourself: this returns a link to a workspace page where the user, signed in, sees the plan and approves it. Give the user the link and the plan's counts in one or two plain sentences. Nothing is written until they approve there."
)]
pub struct RequestImportApproval {
    /// The source whose plan to approve.
    pub source: ReviewedSource,
}

/// Where approving stands.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalRequest {
    /// The page the user opens, signed in, to approve; absent when no plan
    /// is ready.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// The plan's report.
    pub report: NotionImportReport,
    /// What to tell the user.
    pub message: String,
}

impl ToolAnnotated for RequestImportApproval {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::read_only("Ask to approve an import");
}

#[async_trait]
impl<T: WorkspaceImporter> AsyncTool<ImportToolContext<T>> for RequestImportApproval {
    type Output = ApprovalRequest;

    #[tracing::instrument(skip_all, fields(source = self.source.source().as_ref()), err)]
    async fn call(
        &self,
        context: ServiceContext<ImportToolContext<T>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let service = context.require_service()?;
        let source = self.source.source();
        let name = source.label();
        let report = service
            .workspace_import_report(&request.user_id, source)
            .await
            .map_err(|error| import_error(&format!("{name} import"), error))?;
        if report.one_click || report.status != Some(RunStatus::Ready) {
            return Ok(ApprovalRequest {
                link: None,
                report,
                message: format!(
                    "No {name} plan is waiting for approval. Plan the import first; ask again once it is ready."
                ),
            });
        }
        let origin = context
            .app_origin
            .as_deref()
            .unwrap_or("")
            .trim_end_matches('/');
        Ok(ApprovalRequest {
            link: Some(format!("{origin}{APPROVAL_PAGE_PATH}{}", source.as_ref())),
            report,
            message: format!(
                "Give the user this link to approve the {name} import; nothing is written until they approve it there."
            ),
        })
    }
}
