//! What MoveToTrash and RestoreFromTrash share: the kinds they take, the
//! per-kind capabilities they dispatch to, and the user's receipt for each.

use std::sync::Arc;

use ai_toolset::{AsyncToolCollection, RequestContext, ToolCallError, ToolResult};
use entity_access::domain::models::{AccessError, EntityAccessReceipt, RequiredPermission};
use entity_access::domain::ports::EntityAccessService;
use entity_mutation::{RestoreEntity, TrashEntity};
use model_entity::{Entity, EntityType};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::entity_receipts::mutation_failed;
use super::{MoveToTrash, RestoreFromTrash};

#[cfg(test)]
mod test;

// The enum's doc comment is what the model reads for every field of this
// type, and a doc comment on a variant would turn the schema into `oneOf`.
/// The kind of item the id belongs to. A task is a document; a folder is a project; an app is one built in the workspace.
#[derive(Debug, Deserialize, Serialize, JsonSchema, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[expect(
    missing_docs,
    reason = "variant docs would make the tool schema a oneOf"
)]
pub enum TrashableEntityType {
    Document,
    Project,
    Database,
    Form,
    Pipeline,
    App,
}

impl TrashableEntityType {
    /// The entity kind the access layer checks.
    pub(super) fn entity_type(self) -> EntityType {
        match self {
            Self::Document => EntityType::Document,
            Self::Project => EntityType::Project,
            Self::Database => EntityType::Database,
            Self::Form => EntityType::Form,
            Self::Pipeline => EntityType::CrmPipeline,
            Self::App => EntityType::App,
        }
    }

    /// The kind as a person reads it.
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Document => "document",
            Self::Project => "folder",
            Self::Database => "database",
            Self::Form => "form",
            Self::Pipeline => "pipeline",
            Self::App => "app",
        }
    }
}

/// A kind's reversible trash, as its domain service implements it.
pub trait TrashCapabilities: TrashEntity + RestoreEntity + Send + Sync + 'static {}

impl<T> TrashCapabilities for T where T: TrashEntity + RestoreEntity + Send + Sync + 'static {}

/// Service context for the trash tools: one capability per kind, the same
/// domain services the app's own trash and restore paths run on.
pub struct TrashToolContext<ESvc, Documents, Projects, Databases, Forms, Pipelines, Apps> {
    /// Mints the requesting user's receipt for the item.
    pub entity_access_service: Arc<ESvc>,
    /// Documents and tasks.
    pub documents: Arc<Documents>,
    /// Folders, with everything inside them.
    pub projects: Arc<Projects>,
    /// Databases.
    pub databases: Arc<Databases>,
    /// Forms.
    pub forms: Arc<Forms>,
    /// CRM pipelines.
    pub pipelines: Arc<Pipelines>,
    /// Apps built in the workspace.
    pub apps: Arc<Apps>,
}

impl<ESvc, Documents, Projects, Databases, Forms, Pipelines, Apps> Clone
    for TrashToolContext<ESvc, Documents, Projects, Databases, Forms, Pipelines, Apps>
{
    fn clone(&self) -> Self {
        Self {
            entity_access_service: self.entity_access_service.clone(),
            documents: self.documents.clone(),
            projects: self.projects.clone(),
            databases: self.databases.clone(),
            forms: self.forms.clone(),
            pipelines: self.pipelines.clone(),
            apps: self.apps.clone(),
        }
    }
}

/// Which way an item moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TrashAction {
    Trash,
    Restore,
}

impl TrashAction {
    fn verb(self) -> &'static str {
        match self {
            Self::Trash => "trash",
            Self::Restore => "restore",
        }
    }

    fn forbidden(self) -> &'static str {
        match self {
            Self::Trash => "only the owner of an item can move it to the trash",
            Self::Restore => "only the owner of an item can restore it from the trash",
        }
    }
}

impl<ESvc, Documents, Projects, Databases, Forms, Pipelines, Apps>
    TrashToolContext<ESvc, Documents, Projects, Databases, Forms, Pipelines, Apps>
where
    ESvc: EntityAccessService,
    Documents: TrashCapabilities,
    Projects: TrashCapabilities,
    Databases: TrashCapabilities,
    Forms: TrashCapabilities,
    Pipelines: TrashCapabilities,
    Apps: TrashCapabilities,
{
    /// Trash or restore one item through its kind's own capability, on the
    /// requesting user's receipt at the level that capability requires.
    pub(super) async fn apply(
        &self,
        action: TrashAction,
        kind: TrashableEntityType,
        entity_id: uuid::Uuid,
        request_context: &RequestContext,
    ) -> ToolResult<()> {
        let entity = kind.entity_type().with_entity_string(entity_id.to_string());
        match kind {
            TrashableEntityType::Document => {
                self.apply_with(&*self.documents, action, kind, entity, request_context)
                    .await
            }
            TrashableEntityType::Project => {
                self.apply_with(&*self.projects, action, kind, entity, request_context)
                    .await
            }
            TrashableEntityType::Database => {
                self.apply_with(&*self.databases, action, kind, entity, request_context)
                    .await
            }
            TrashableEntityType::Form => {
                self.apply_with(&*self.forms, action, kind, entity, request_context)
                    .await
            }
            TrashableEntityType::Pipeline => {
                self.apply_with(&*self.pipelines, action, kind, entity, request_context)
                    .await
            }
            TrashableEntityType::App => {
                self.apply_with(&*self.apps, action, kind, entity, request_context)
                    .await
            }
        }
    }

    async fn apply_with<S: TrashCapabilities>(
        &self,
        service: &S,
        action: TrashAction,
        kind: TrashableEntityType,
        entity: Entity<'static>,
        request_context: &RequestContext,
    ) -> ToolResult<()> {
        let outcome = match action {
            TrashAction::Trash => {
                let receipt = self
                    .receipt::<<S as TrashEntity>::Receipt>(kind, &entity, request_context)
                    .await?;
                service.trash_entity(entity, receipt).await
            }
            TrashAction::Restore => {
                let receipt = self
                    .receipt::<<S as RestoreEntity>::Receipt>(kind, &entity, request_context)
                    .await?;
                service.restore_entity(entity, receipt).await
            }
        };
        outcome
            .map(|_| ())
            .map_err(mutation_failed(action.verb(), action.forbidden()))
    }

    /// The requesting user's receipt for the item: the same access check the
    /// app's trash and restore paths make before they reach the capability.
    async fn receipt<T: RequiredPermission>(
        &self,
        kind: TrashableEntityType,
        entity: &Entity<'static>,
        request_context: &RequestContext,
    ) -> Result<EntityAccessReceipt<T>, ToolCallError> {
        self.entity_access_service
            .generate_entity_access_receipt::<T>(
                &request_context.user_id,
                None,
                &entity.entity_id,
                entity.entity_type,
            )
            .await
            .map_err(|error| access_failed(kind, error))
    }
}

/// An access refusal in words the model can act on. An id checked as the
/// wrong kind is refused like any item the user cannot reach, so the refusal
/// says to check the kind.
fn access_failed(kind: TrashableEntityType, error: AccessError) -> ToolCallError {
    let label = kind.label();
    let description = match error {
        AccessError::NotFound(_)
        | AccessError::Unauthorized
        | AccessError::UnauthorizedWithMessage(_) => format!(
            "no {label} with that id that you own was found. Only the owner can trash or \
             restore an item. If the id is another kind of item (document, project, database, \
             form, pipeline or app), pass that kind as entityType."
        ),
        AccessError::BadRequest(_) => format!("invalid {label} id"),
        AccessError::Unavailable(_) | AccessError::Internal(_) => {
            format!("failed to verify access to the {label}")
        }
    };
    ToolCallError {
        description,
        internal_error: error.into(),
    }
}

/// The trash tools.
pub fn trash_toolset<ESvc, Documents, Projects, Databases, Forms, Pipelines, Apps>()
-> AsyncToolCollection<
    TrashToolContext<ESvc, Documents, Projects, Databases, Forms, Pipelines, Apps>,
>
where
    ESvc: EntityAccessService,
    Documents: TrashCapabilities,
    Projects: TrashCapabilities,
    Databases: TrashCapabilities,
    Forms: TrashCapabilities,
    Pipelines: TrashCapabilities,
    Apps: TrashCapabilities,
{
    AsyncToolCollection::new()
        .add_tool::<MoveToTrash, TrashToolContext<ESvc, Documents, Projects, Databases, Forms, Pipelines, Apps>>()
        .add_tool::<RestoreFromTrash, TrashToolContext<ESvc, Documents, Projects, Databases, Forms, Pipelines, Apps>>()
}
