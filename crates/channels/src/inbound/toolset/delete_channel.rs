use super::{ChannelToolContext, channel_mutation_error, user_sender};
use crate::domain::ports::ChannelService;
use ai_toolset::{
    AsyncTool, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations, ToolResult,
};
use async_trait::async_trait;
use entity_access::domain::ports::EntityAccessService;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Response from [`DeleteChannel`].
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeleteChannelResponse {
    /// Channel that was deleted.
    pub channel_id: Uuid,
    /// Human-readable result summary.
    pub summary: String,
}

/// Delete a channel, as the Delete channel action in the app does.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "DeleteChannel",
    description = "Delete a channel for everyone in it, as the Delete channel action in the app does. Only the channel's owner can delete it. Use only when the user explicitly asks to delete a channel; to stop seeing a channel without removing it for others, leave it instead."
)]
pub struct DeleteChannel {
    /// Channel to delete.
    #[schemars(description = "Channel id to delete.")]
    pub channel_id: Uuid,
}

impl ToolAnnotated for DeleteChannel {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::destructive("Delete channel");
}

#[async_trait]
impl<Svc, AccessSvc> AsyncTool<ChannelToolContext<Svc, AccessSvc>> for DeleteChannel
where
    Svc: ChannelService,
    AccessSvc: EntityAccessService,
{
    type Output = DeleteChannelResponse;

    #[tracing::instrument(
        skip_all,
        fields(user_id=?request_context.user_id, channel_id=%self.channel_id),
        err
    )]
    async fn call(
        &self,
        service_context: ServiceContext<ChannelToolContext<Svc, AccessSvc>>,
        request_context: RequestContext,
    ) -> ToolResult<Self::Output> {
        let receipt = service_context
            .require_channel_owner(&request_context, self.channel_id)
            .await?;
        let actor = user_sender(&receipt)?;
        service_context
            .service
            .delete_channel(actor, self.channel_id)
            .await
            .map_err(|error| channel_mutation_error("delete the channel", error))?;
        Ok(DeleteChannelResponse {
            channel_id: self.channel_id,
            summary: "Deleted the channel.".to_string(),
        })
    }
}
