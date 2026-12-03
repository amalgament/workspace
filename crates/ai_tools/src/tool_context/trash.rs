//! The trash tools' composition: each kind's own trash and restore, over
//! the services the other tool contexts already run on.
//!
//! Documents and pipelines have no restore capability of their own yet, so
//! two small adapters stand in. Each makes the call its HTTP route makes,
//! on a receipt at the level that route requires.
use super::*;
use ::crm::domain::pipelines::{PipelineError, PipelineService};
use ::entity_access::domain::models::{AccessError, EntityAccessReceipt, OwnerAccessLevel};
use ::entity_mutation::{
    EntityMutationEffect, EntityMutationErrorCode, RestoreEntity, TrashEntity,
};
use ::model_entity::Entity;

#[cfg(test)]
mod test;

/// Documents for the trash tools. Trash is the document service's own;
/// restore is the call `PUT /documents/{id}/revert_delete` makes.
pub struct ToolDocumentTrash {
    documents: Arc<ToolDocumentService>,
    pool: sqlx::PgPool,
}

impl TrashEntity for ToolDocumentTrash {
    type Receipt = <ToolDocumentService as TrashEntity>::Receipt;

    async fn trash_entity(
        &self,
        entity: Entity<'static>,
        receipt: EntityAccessReceipt<Self::Receipt>,
    ) -> Result<Vec<EntityMutationEffect>, EntityMutationErrorCode> {
        self.documents.trash_entity(entity, receipt).await
    }
}

impl RestoreEntity for ToolDocumentTrash {
    /// Owner, as the route's `DocumentAccessExtractor<OwnerAccessLevel>`.
    type Receipt = OwnerAccessLevel;

    async fn restore_entity(
        &self,
        entity: Entity<'static>,
        _receipt: EntityAccessReceipt<Self::Receipt>,
    ) -> Result<Vec<EntityMutationEffect>, EntityMutationErrorCode> {
        let document = macro_db_client::document::get_basic_document(&self.pool, &entity.entity_id)
            .await
            .map_err(|error| match error {
                sqlx::Error::RowNotFound => {
                    EntityMutationErrorCode::not_found(rootcause::report!(error))
                }
                error => EntityMutationErrorCode::internal(rootcause::report!(error)),
            })?;
        macro_db_client::document::revert_delete::revert_delete_document(
            &self.pool,
            &entity.entity_id,
            document.project_id.as_deref(),
        )
        .await
        .map_err(|error| {
            tracing::error!(error = ?error, "unable to restore document");
            EntityMutationErrorCode::internal(rootcause::report!(std::io::Error::other(
                error.to_string(),
            )))
        })?;
        Ok(vec![EntityMutationEffect::updated(entity)])
    }
}

/// Pipelines for the trash tools: `PUT /crm/pipelines/{id}/trash`, with
/// `trashed` true or false, on the owner receipt that route requires.
pub struct ToolPipelineTrash(Arc<ToolPipelineService>);

impl ToolPipelineTrash {
    async fn set_trashed(
        &self,
        receipt: EntityAccessReceipt<OwnerAccessLevel>,
        trashed: bool,
    ) -> Result<(), EntityMutationErrorCode> {
        self.0
            .set_trashed(receipt, trashed)
            .await
            .map_err(pipeline_failure)
    }
}

impl TrashEntity for ToolPipelineTrash {
    type Receipt = OwnerAccessLevel;

    async fn trash_entity(
        &self,
        entity: Entity<'static>,
        receipt: EntityAccessReceipt<Self::Receipt>,
    ) -> Result<Vec<EntityMutationEffect>, EntityMutationErrorCode> {
        self.set_trashed(receipt, true).await?;
        Ok(vec![EntityMutationEffect::deleted(entity)])
    }
}

impl RestoreEntity for ToolPipelineTrash {
    type Receipt = OwnerAccessLevel;

    async fn restore_entity(
        &self,
        entity: Entity<'static>,
        receipt: EntityAccessReceipt<Self::Receipt>,
    ) -> Result<Vec<EntityMutationEffect>, EntityMutationErrorCode> {
        self.set_trashed(receipt, false).await?;
        Ok(vec![EntityMutationEffect::updated(entity)])
    }
}

fn pipeline_failure(error: PipelineError) -> EntityMutationErrorCode {
    match error {
        error @ PipelineError::NotFound => {
            EntityMutationErrorCode::not_found(rootcause::report!(error))
        }
        error @ PipelineError::Invalid(_) => {
            EntityMutationErrorCode::invalid(rootcause::report!(error))
        }
        PipelineError::Access(error) => match error {
            error @ (AccessError::Unauthorized | AccessError::UnauthorizedWithMessage(_)) => {
                EntityMutationErrorCode::forbidden(rootcause::report!(error))
            }
            error @ AccessError::NotFound(_) => {
                EntityMutationErrorCode::not_found(rootcause::report!(error))
            }
            error @ AccessError::BadRequest(_) => {
                EntityMutationErrorCode::invalid(rootcause::report!(error))
            }
            error @ (AccessError::Unavailable(_) | AccessError::Internal(_)) => {
                EntityMutationErrorCode::internal(rootcause::report!(error))
            }
        },
        error
        @ (PipelineError::Crm(_) | PipelineError::Database(_) | PipelineError::Storage(_)) => {
            tracing::error!(error = ?error, "pipeline trash change failed");
            EntityMutationErrorCode::internal(rootcause::report!(error))
        }
    }
}

/// Apps for the trash tools: `PUT /apps/{id}/trash`, with `trashed` true
/// or false, on the owner receipt that route requires.
pub struct ToolAppTrash(Arc<ToolAppsService>);

impl ToolAppTrash {
    async fn set_trashed(
        &self,
        receipt: EntityAccessReceipt<OwnerAccessLevel>,
        trashed: bool,
    ) -> Result<(), EntityMutationErrorCode> {
        use ::workspace_apps::domain::models::AppError;
        use ::workspace_apps::domain::ports::AppService as _;
        self.0
            .set_trashed(receipt, trashed)
            .await
            .map_err(|error| match error {
                error @ AppError::NotFound => {
                    EntityMutationErrorCode::not_found(rootcause::report!(error))
                }
                error @ (AppError::Forbidden | AppError::OtherTeam) => {
                    EntityMutationErrorCode::forbidden(rootcause::report!(error))
                }
                error => {
                    tracing::error!(error = ?error, "app trash change failed");
                    EntityMutationErrorCode::internal(rootcause::report!(error))
                }
            })
    }
}

impl TrashEntity for ToolAppTrash {
    type Receipt = OwnerAccessLevel;

    async fn trash_entity(
        &self,
        entity: Entity<'static>,
        receipt: EntityAccessReceipt<Self::Receipt>,
    ) -> Result<Vec<EntityMutationEffect>, EntityMutationErrorCode> {
        self.set_trashed(receipt, true).await?;
        Ok(vec![EntityMutationEffect::deleted(entity)])
    }
}

impl RestoreEntity for ToolAppTrash {
    type Receipt = OwnerAccessLevel;

    async fn restore_entity(
        &self,
        entity: Entity<'static>,
        receipt: EntityAccessReceipt<Self::Receipt>,
    ) -> Result<Vec<EntityMutationEffect>, EntityMutationErrorCode> {
        self.set_trashed(receipt, false).await?;
        Ok(vec![EntityMutationEffect::updated(entity)])
    }
}

/// Type alias for the trash tools' context.
pub type ToolTrashToolContext = ::projects::inbound::toolset::TrashToolContext<
    ToolEntityAccessService,
    ToolDocumentTrash,
    ToolProjectService,
    ToolDatabasesService,
    ToolFormsCore,
    ToolPipelineTrash,
    ToolAppTrash,
>;

/// Build the trash tools over the services the project, database, form,
/// CRM and apps tools run on, so a trash or restore fires the same events
/// theirs do.
pub fn build_trash_tool_context(
    pool: sqlx::PgPool,
    projects: &ToolProjectToolContext,
    databases: &ToolDatabasesToolContext,
    forms: &ToolFormsToolContext,
    crm: &ToolCrmToolContext,
    apps: &ToolAppsToolContext,
) -> ToolTrashToolContext {
    ::projects::inbound::toolset::TrashToolContext {
        entity_access_service: projects.entity_access_service.clone(),
        documents: Arc::new(ToolDocumentTrash {
            documents: projects.document_move_service.clone(),
            pool: pool.clone(),
        }),
        projects: projects.service.clone(),
        databases: databases.service.clone(),
        forms: forms.service.core.clone(),
        pipelines: Arc::new(ToolPipelineTrash(Arc::new(pipeline_service(
            pool, databases, crm,
        )))),
        apps: Arc::new(ToolAppTrash(apps.service.clone())),
    }
}
