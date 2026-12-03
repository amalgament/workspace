//! ConvertPipelineToContacts: make a company pipeline track contacts.

use ai_toolset::{
    AsyncTool, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations, ToolResult,
};
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{PipelineToolContext, workflow_error};
use crate::domain::pipeline_workflows::{
    ContactConversion, ContactConversionRequest, PipelineWorkflowService,
};

fn dry_run_default() -> bool {
    true
}

/// Convert a company pipeline to a contact pipeline.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "ConvertPipelineToContacts",
    description = "Make a pipeline that tracks companies track contacts instead: each entry is matched to the team's contact by the first email address in one of its text fields, and then names that contact. Stages and every other field stay as they are. Only an owner or admin of the team may run it. Always run it first with dryRun true (the default), report the counts to the user, and apply (dryRun false) only after the user confirms. Applying is refused while any entry matches no contact, unless leaveUnmatched is true; those entries keep their company."
)]
pub struct ConvertPipelineToContacts {
    /// The pipeline.
    #[schemars(description = "The pipeline's id from ListPipelines.")]
    pub pipeline_id: Uuid,
    /// The text field holding each entry's contact addresses.
    #[schemars(
        description = "The name of the text field holding each entry's contact email addresses, e.g. \"Contacts\". When it lists several, the first is used."
    )]
    pub email_field: String,
    /// Only count.
    #[schemars(
        description = "True (the default) only counts what the conversion would do and changes nothing. False converts the pipeline."
    )]
    #[serde(default = "dry_run_default")]
    pub dry_run: bool,
    /// Convert even when some entries match no contact.
    #[schemars(
        description = "When applying, convert even though some entries match no contact; they keep their company and are listed. Only when the user agreed to that."
    )]
    #[serde(default)]
    pub leave_unmatched: bool,
}

/// What the conversion found or did, by entry id.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConvertPipelineToContactsResponse {
    /// Whether nothing was changed.
    pub dry_run: bool,
    /// Whether the pipeline now tracks contacts.
    pub converted: bool,
    /// Entries read.
    pub entries: usize,
    /// Entries matched to a contact.
    pub matched: usize,
    /// Matched entries listing several addresses; the first was used.
    pub several_addresses: Vec<Uuid>,
    /// Entries without an address.
    pub no_email: Vec<Uuid>,
    /// Entries whose address is no contact's.
    pub no_contact: Vec<Uuid>,
    /// Entries whose address several contacts hold.
    pub ambiguous: Vec<Uuid>,
    /// The pipeline's version after the change.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<i64>,
    /// What happened.
    pub summary: String,
}

impl From<ContactConversion> for ConvertPipelineToContactsResponse {
    fn from(found: ContactConversion) -> Self {
        let ids = |rows: &[databases::domain::models::RowId]| -> Vec<Uuid> {
            rows.iter().map(|row| row.into_uuid()).collect()
        };
        let summary = format!(
            "{} {} of {} entries to a contact; {} without an address, {} with no contact, {} whose address several contacts hold.",
            if found.converted {
                "Converted the pipeline to contacts, matching"
            } else {
                "A conversion would match"
            },
            found.matched.len(),
            found.entries,
            found.no_email.len(),
            found.no_contact.len(),
            found.ambiguous.len(),
        );
        Self {
            dry_run: found.dry_run,
            converted: found.converted,
            entries: found.entries,
            matched: found.matched.len(),
            several_addresses: ids(&found.several_addresses),
            no_email: ids(&found.no_email),
            no_contact: ids(&found.no_contact),
            ambiguous: ids(&found.ambiguous),
            version: found.version.map(|version| version.0),
            summary,
        }
    }
}

impl ToolAnnotated for ConvertPipelineToContacts {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::destructive("Convert pipeline to contacts");
}

#[async_trait]
impl<Workflows: PipelineWorkflowService> AsyncTool<PipelineToolContext<Workflows>>
    for ConvertPipelineToContacts
{
    type Output = ConvertPipelineToContactsResponse;

    #[tracing::instrument(skip_all, fields(pipeline_id = %self.pipeline_id, dry_run = self.dry_run), err)]
    async fn call(
        &self,
        context: ServiceContext<PipelineToolContext<Workflows>>,
        request_context: RequestContext,
    ) -> ToolResult<Self::Output> {
        let viewer = context.viewer(request_context.user_id);
        let found = context
            .service
            .convert_to_contacts(
                &viewer,
                self.pipeline_id,
                ContactConversionRequest {
                    email_field: self.email_field.clone(),
                    dry_run: self.dry_run,
                    leave_unmatched: self.leave_unmatched,
                },
            )
            .await
            .map_err(workflow_error)?;
        Ok(found.into())
    }
}
