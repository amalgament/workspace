//! MoveToTrash tool: the reversible delete of every kind that has a trash.

use ai_toolset::{AsyncTool, RequestContext, ServiceContext, ToolResult};
use ai_toolset::{ToolAnnotated, ToolAnnotations};
use async_trait::async_trait;
use entity_access::domain::ports::EntityAccessService;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::trash::{TrashAction, TrashCapabilities, TrashToolContext, TrashableEntityType};

/// The move to trash response.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MoveToTrashResponse {
    /// The kind of item trashed.
    pub entity_type: TrashableEntityType,
    /// The trashed item's id.
    pub entity_id: uuid::Uuid,
    /// A human-readable result message.
    pub message: String,
}

/// MoveToTrash tool input.
#[derive(Debug, Deserialize, JsonSchema, Clone)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "MoveToTrash",
    description = "Move a document (or task), a project (folder) with everything in it, a database, a form, a CRM pipeline or an app built in the workspace to the trash, as Delete in the app does. Owner only. RestoreFromTrash undoes it. Use only when the user asks to delete the item. For a channel use DeleteChannel; for a dashboard use DeleteDashboard."
)]
pub struct MoveToTrash {
    /// The kind of item to trash.
    #[schemars(
        description = "The kind of item the id belongs to. A task is a document; a folder is a project; an app is one built in the workspace."
    )]
    pub entity_type: TrashableEntityType,

    /// The id of the item to trash.
    #[schemars(description = "The id of the item to move to the trash.")]
    pub entity_id: uuid::Uuid,
}

impl ToolAnnotated for MoveToTrash {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::destructive("Move to trash").with_idempotent();
}

#[async_trait]
impl<ESvc, Documents, Projects, Databases, Forms, Pipelines, Apps>
    AsyncTool<TrashToolContext<ESvc, Documents, Projects, Databases, Forms, Pipelines, Apps>>
    for MoveToTrash
where
    ESvc: EntityAccessService,
    Documents: TrashCapabilities,
    Projects: TrashCapabilities,
    Databases: TrashCapabilities,
    Forms: TrashCapabilities,
    Pipelines: TrashCapabilities,
    Apps: TrashCapabilities,
{
    type Output = MoveToTrashResponse;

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
                TrashAction::Trash,
                self.entity_type,
                self.entity_id,
                &request_context,
            )
            .await?;

        Ok(MoveToTrashResponse {
            entity_type: self.entity_type,
            entity_id: self.entity_id,
            message: format!(
                "Moved the {} to the trash. RestoreFromTrash brings it back.",
                self.entity_type.label()
            ),
        })
    }
}
