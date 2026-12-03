//! CopyPipelineFieldsToContacts: move a contact pipeline's text fields onto
//! its contacts as properties.

use std::sync::Arc;

use ai_toolset::{
    AsyncTool, AsyncToolCollection, RequestContext, ServiceContext, ToolAnnotated,
    ToolAnnotations, ToolCallError, ToolResult,
};
use async_trait::async_trait;
use bot_id::BotId;
use databases::domain::models::Viewer;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::pipelines::workflow_error;
use crate::domain::contact_fields::{
    ContactPropertyStore, CopiedFields, CopyFieldsError, CopyFieldsRequest,
    copy_pipeline_fields_to_contacts,
};
use crate::domain::pipeline_workflows::PipelineWorkflowService;

/// The pipeline workflows and contact properties the copy runs through.
pub struct ContactFieldsToolContext<Workflows, Store> {
    /// Reads the pipeline.
    pub workflows: Arc<Workflows>,
    /// Reads and writes the contacts' properties.
    pub store: Arc<Store>,
    /// The agent acting for the requesting user; attribution only.
    pub actor: BotId,
}

impl<Workflows, Store> Clone for ContactFieldsToolContext<Workflows, Store> {
    fn clone(&self) -> Self {
        Self {
            workflows: self.workflows.clone(),
            store: self.store.clone(),
            actor: self.actor,
        }
    }
}

/// Every contact field tool.
pub fn contact_fields_toolset<Workflows, Store>()
-> AsyncToolCollection<ContactFieldsToolContext<Workflows, Store>>
where
    Workflows: PipelineWorkflowService,
    Store: ContactPropertyStore,
{
    AsyncToolCollection::new()
        .add_tool::<CopyPipelineFieldsToContacts, ContactFieldsToolContext<Workflows, Store>>()
}

fn dry_run_default() -> bool {
    true
}

/// Copy a contact pipeline's text fields onto its contacts.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "CopyPipelineFieldsToContacts",
    description = "Copy text fields of a pipeline that tracks contacts onto those contacts, as team contact properties of the same names: a missing property is created, and only an empty value is filled, so no value already on a contact is overwritten. The pipeline is left as it is. Only an owner or admin of the team may run it. Always run it first with dryRun true (the default), report the per-field counts to the user, and apply (dryRun false) only after the user confirms."
)]
pub struct CopyPipelineFieldsToContacts {
    /// The contact pipeline.
    #[schemars(description = "The pipeline's id from ListPipelines.")]
    pub pipeline_id: Uuid,
    /// The text fields to copy.
    #[schemars(
        description = "Names of the pipeline's text fields to copy, exactly as ListPipelines shows them."
    )]
    pub fields: Vec<String>,
    /// Only count.
    #[schemars(
        description = "True (the default) only counts what the copy would do and changes nothing. False copies."
    )]
    #[serde(default = "dry_run_default")]
    pub dry_run: bool,
}

/// One field's counts.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolFieldCopy {
    /// The field, and the contact property of the same name.
    pub field: String,
    /// Whether the team lacked the property.
    pub new_property: bool,
    /// Contacts whose empty property is (or would be) filled.
    pub filled: usize,
    /// Contacts that already held a value, left as it is.
    pub kept: usize,
    /// Entries with no value in the field.
    pub empty: usize,
}

/// What the copy did or would do.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CopyPipelineFieldsToContactsResponse {
    /// Whether nothing was written.
    pub dry_run: bool,
    /// Entries read.
    pub entries: usize,
    /// Per field.
    pub fields: Vec<ToolFieldCopy>,
    /// What happened.
    pub summary: String,
}

impl From<CopiedFields> for CopyPipelineFieldsToContactsResponse {
    fn from(copied: CopiedFields) -> Self {
        let filled: usize = copied.fields.iter().map(|field| field.filled).sum();
        let summary = if copied.dry_run {
            format!(
                "A copy would fill {filled} empty contact values from {} entries; nothing changed.",
                copied.entries
            )
        } else {
            format!(
                "Filled {filled} empty contact values from {} entries.",
                copied.entries
            )
        };
        Self {
            dry_run: copied.dry_run,
            entries: copied.entries,
            fields: copied
                .fields
                .into_iter()
                .map(|field| ToolFieldCopy {
                    field: field.field,
                    new_property: field.new_property,
                    filled: field.filled,
                    kept: field.kept,
                    empty: field.empty,
                })
                .collect(),
            summary,
        }
    }
}

impl ToolAnnotated for CopyPipelineFieldsToContacts {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::additive("Copy pipeline fields to contacts");
}

fn copy_error(error: CopyFieldsError) -> ToolCallError {
    match error {
        CopyFieldsError::Workflow(error) => workflow_error(error),
        CopyFieldsError::Properties(error) => ToolCallError {
            description: error.to_string(),
            internal_error: error.into(),
        },
    }
}

#[async_trait]
impl<Workflows, Store> AsyncTool<ContactFieldsToolContext<Workflows, Store>>
    for CopyPipelineFieldsToContacts
where
    Workflows: PipelineWorkflowService,
    Store: ContactPropertyStore,
{
    type Output = CopyPipelineFieldsToContactsResponse;

    #[tracing::instrument(skip_all, fields(pipeline_id = %self.pipeline_id, dry_run = self.dry_run), err)]
    async fn call(
        &self,
        context: ServiceContext<ContactFieldsToolContext<Workflows, Store>>,
        request_context: RequestContext,
    ) -> ToolResult<Self::Output> {
        let viewer = Viewer {
            user_id: request_context.user_id,
            acting_bot: Some(context.actor),
        };
        let copied = copy_pipeline_fields_to_contacts(
            context.workflows.as_ref(),
            context.store.as_ref(),
            &viewer,
            CopyFieldsRequest {
                pipeline: self.pipeline_id,
                fields: self.fields.clone(),
                dry_run: self.dry_run,
            },
        )
        .await
        .map_err(copy_error)?;
        Ok(copied.into())
    }
}
