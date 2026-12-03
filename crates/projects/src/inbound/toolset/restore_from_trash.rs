//! RestoreFromTrash tool: bring a trashed item back.

use ai_toolset::{AsyncTool, RequestContext, ServiceContext, ToolResult};
use ai_toolset::{ToolAnnotated, ToolAnnotations};
use async_trait::async_trait;
use entity_access::domain::ports::EntityAccessService;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::trash::{TrashAction, TrashCapabilities, TrashToolContext, TrashableEntityType};

/// The restore from trash response.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RestoreFromTrashResponse {
    /// The kind of item restored.
    pub entity_type: TrashableEntityType,
    /// The restored item's id.
    pub entity_id: uuid::Uuid,
    /// A human-readable result message.
    pub message: String,
}

/// RestoreFromTrash tool input.
#[derive(Debug, Deserialize, JsonSchema, Clone)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "RestoreFromTrash",
    description = "Bring a trashed document (or task), project (folder), database, form, CRM pipeline or app back from the trash. Owner only. A project comes back with what was trashed with it. A document whose project is still in the trash comes back at the top level."
)]
pub struct RestoreFromTrash {
    /// The kind of item to restore.
    #[schemars(
        description = "The kind of item the id belongs to. A task is a document; a folder is a project; an app is one built in the workspace."
    )]
    pub entity_type: TrashableEntityType,

    /// The id of the item to restore.
    #[schemars(description = "The id of the trashed item.")]
    pub entity_id: uuid::Uuid,
}

impl ToolAnnotated for RestoreFromTrash {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::additive("Restore from trash").with_idempotent();
}

#[async_trait]
impl<ESvc, Documents, Projects, Databases, Forms, Pipelines, Apps>
    AsyncTool<TrashToolContext<ESvc, Documents, Projects, Databases, Forms, Pipelines, Apps>>
    for RestoreFromTrash
where
    ESvc: EntityAccessService,
    Documents: TrashCapabilities,
    Projects: TrashCapabilities,
    Databases: TrashCapabilities,
    Forms: TrashCapabilities,
    Pipelines: TrashCapabilities,
    Apps: TrashCapabilities,
{
    type Output = RestoreFromTrashResponse;

    #[tracing::instrument(skip_all, fields(user_id=?request_context.user_id, entity_type=?self.entity_type, entity_id=?self.entity_id), err)]
    async fn call(
        &self,
        service_context: ServiceContext<
            TrashToolContext<ESvc, Documents, Projects, Databases, Forms, Pipelines, Apps>,
        >,
        request_context: RequestContext,
    ) -> ToolResult<Self::Output> {
        service_context
            .apply(
                TrashAction::Restore,
                self.entity_type,
                self.entity_id,
                &request_context,
            )
            .await?;

        Ok(RestoreFromTrashResponse {
            entity_type: self.entity_type,
            entity_id: self.entity_id,
            message: format!("Restored the {} from the trash.", self.entity_type.label()),
        })
    }
}
