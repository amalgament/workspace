//! ReplaceDocumentContent tool: set a markdown document's whole body to given
//! markdown, with no model and no editing worker.

use ai_toolset::{AsyncTool, RequestContext, ServiceContext, ToolCallError, ToolResult};
use ai_toolset::{ToolAnnotated, ToolAnnotations};
use async_trait::async_trait;
use entity_access::domain::{
    models::{EditAccessLevel, EntityType},
    ports::EntityAccessService,
};
use models_permissions::share_permission::access_level::AccessLevel;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::DocumentToolContext;
use super::edit_document::ensure_markdown;
use crate::domain::permission_token::encode_permission_token;
use crate::domain::ports::{
    DocumentService, create::DocumentCreationService, editing::EditingWorkerService,
};
use crate::domain::replace_content::{ReplaceContentError, replace_markdown};

/// Replace a markdown document's body.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "ReplaceDocumentContent",
    description = "Replace the whole body of a markdown document with the markdown you give, exactly as written, the way CreateDocument writes a new one. No AI runs: use this to change a document's text yourself, after ReadContent, by sending its complete new body (unchanged parts included; anything left out is removed). Everything in the document is replaced, including edits other people made after you read it: call ReadContent immediately before, and build the new body from that read. If the document changes while the replacement is being written, the replacement is applied to the newer version, and refused if it keeps changing. Markdown documents only (ReadMetadata fileType `md`); use EditSpreadsheet, ApplyCanvasEdits or EditWordDocument for those kinds. Requires edit access."
)]
pub struct ReplaceDocumentContent {
    /// The markdown document to change.
    #[schemars(description = "The id of the markdown document to change.")]
    pub document_id: String,
    /// The complete new body.
    #[schemars(
        description = "The document's complete new body in markdown. Replaces everything currently in it."
    )]
    pub markdown: String,
}

/// The outcome of [`ReplaceDocumentContent`].
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReplaceDocumentContentResponse {
    /// The changed document's id.
    pub document_id: String,
    /// A human-readable result.
    pub summary: String,
}

impl ToolAnnotated for ReplaceDocumentContent {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::destructive("Replace document content");
}

#[async_trait]
impl<DSvc, ESvc, EDSvc> AsyncTool<DocumentToolContext<DSvc, ESvc, EDSvc>> for ReplaceDocumentContent
where
    DSvc: DocumentService + DocumentCreationService,
    ESvc: EntityAccessService,
    EDSvc: EditingWorkerService,
{
    type Output = ReplaceDocumentContentResponse;

    #[tracing::instrument(skip_all, fields(document_id = %self.document_id), err)]
    async fn call(
        &self,
        ctx: ServiceContext<DocumentToolContext<DSvc, ESvc, EDSvc>>,
        request_context: RequestContext,
    ) -> ToolResult<Self::Output> {
        // The same edit access CreateDocument's sibling write paths require.
        let receipt = ctx
            .entity_access_service
            .generate_entity_access_receipt::<EditAccessLevel>(
                &request_context.user_id,
                None,
                &self.document_id,
                EntityType::Document,
            )
            .await
            .map_err(|e| ToolCallError {
                description: "you do not have edit access to this document".to_string(),
                internal_error: e.into(),
            })?;

        let document = ctx
            .service
            .internal_get_basic_document(&self.document_id)
            .await
            .map_err(|e| ToolCallError {
                description: "unable to look up this document".to_string(),
                internal_error: e.into(),
            })?;
        ensure_markdown(&document)?;

        // Edits through these tools are the acting bot's on the user's
        // behalf, as EditDocument's are.
        let token = encode_permission_token(
            Some(request_context.user_id.to_string()),
            self.document_id.clone(),
            AccessLevel::Edit,
            &ctx.document_permission_jwt_secret,
            Some(ctx.actor.into_storage_id().to_string()),
        )
        .map_err(|e| ToolCallError {
            description: "failed to mint document token".to_string(),
            internal_error: e.into(),
        })?;

        replace_markdown(
            &*ctx.sync_service_client,
            &*ctx.lexical_client,
            &receipt,
            &token,
            &self.markdown,
        )
        .await
        .map_err(|error| ToolCallError {
            description: match &error {
                ReplaceContentError::KeptChanging => error.to_string(),
                ReplaceContentError::Failed(_) => {
                    "the document content could not be replaced; nothing may have changed, so ReadContent before retrying".to_string()
                }
            },
            internal_error: error.into(),
        })?;

        Ok(ReplaceDocumentContentResponse {
            document_id: self.document_id.clone(),
            summary: "Replaced the document's content.".to_string(),
        })
    }
}
