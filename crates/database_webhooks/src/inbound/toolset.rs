//! AI tools for database webhooks. A webhook URL is a secret that carries
//! its token, so no tool ever creates one or sees one: the tools hand the
//! person a link to the table's Webhooks window, where the URL is created
//! and shown only to them. What a tool returns reaches the model, and over
//! MCP an outside model, so it holds ids and token prefixes, never a token.

#[cfg(test)]
mod test;

use std::sync::Arc;

use ai_toolset::{
    AsyncTool, AsyncToolCollection, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations,
    ToolCallError, ToolResult,
};
use async_trait::async_trait;
use bot_id::BotId;
use chrono::{DateTime, Utc};
use databases::domain::models::Viewer;
use databases::domain::receipt::database_receipt;
use entity_access::domain::models::{AccessError, EditAccessLevel, EntityAccessReceipt};
use entity_access::domain::ports::EntityAccessService;
use macro_user_id::user_id::MacroUserIdStr;
use models_databases::{DatabaseId, TableId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::domain::models::{DatabaseWebhook, DatabaseWebhookError};
use crate::domain::ports::DatabaseWebhooksService;

/// The query key that opens a database's Webhooks window on one table.
pub const WEBHOOKS_QUERY_KEY: &str = "webhooks";

/// What the webhook tools need.
pub struct DatabaseWebhookToolContext<Service, EntityAccess> {
    /// The webhooks service.
    pub service: Arc<Service>,
    /// Mints the edit receipts every webhook tool needs.
    pub entity_access_service: Arc<EntityAccess>,
    /// The agent the tools act as, for the requesting user.
    pub actor: BotId,
    /// The web app's origin, such as `https://macro.com`, for the link a
    /// person opens; `None` where the host does not know it.
    pub app_url: Option<String>,
}

impl<Service, EntityAccess> Clone for DatabaseWebhookToolContext<Service, EntityAccess> {
    fn clone(&self) -> Self {
        Self {
            service: self.service.clone(),
            entity_access_service: self.entity_access_service.clone(),
            actor: self.actor,
            app_url: self.app_url.clone(),
        }
    }
}

impl<Service, EntityAccess> DatabaseWebhookToolContext<Service, EntityAccess>
where
    Service: DatabaseWebhooksService,
    EntityAccess: EntityAccessService,
{
    /// Prove the caller, through this context's agent, may edit the database.
    async fn edit_receipt(
        &self,
        user_id: &MacroUserIdStr<'static>,
        database_id: DatabaseId,
    ) -> Result<EntityAccessReceipt<EditAccessLevel>, ToolCallError> {
        database_receipt::<EditAccessLevel, _>(
            self.entity_access_service.as_ref(),
            &Viewer {
                user_id: user_id.clone(),
                acting_bot: Some(self.actor),
            },
            database_id,
        )
        .await
        .map_err(|error| {
            let description = match &error {
                AccessError::NotFound(_) => format!(
                    "No database with id {database_id} exists. Call ListDatabases for the user's databases."
                ),
                AccessError::Unauthorized | AccessError::UnauthorizedWithMessage(_) => format!(
                    "Webhooks need edit access, and the user cannot edit database {database_id}."
                ),
                _ => format!("Access to database {database_id} could not be checked. Retry the call."),
            };
            ToolCallError {
                description,
                internal_error: error.into(),
            }
        })
    }
}

/// A webhooks failure the model can act on. None of these carry a token.
fn webhook_error(error: DatabaseWebhookError) -> ToolCallError {
    let description = match &error {
        DatabaseWebhookError::NotFound => {
            "That database has no such table. Call DescribeDatabase for its tables.".to_string()
        }
        DatabaseWebhookError::Forbidden(reason) => reason.to_string(),
        DatabaseWebhookError::DailyLimit { .. } => error.to_string(),
        DatabaseWebhookError::InvalidPayload(_)
        | DatabaseWebhookError::Database(_)
        | DatabaseWebhookError::Repository(_) => "The webhooks service failed.".to_string(),
    };
    ToolCallError {
        description,
        internal_error: anyhow::Error::new(error),
    }
}

/// Register the webhook tools.
pub fn database_webhook_toolset<Service, EntityAccess>()
-> AsyncToolCollection<DatabaseWebhookToolContext<Service, EntityAccess>>
where
    Service: DatabaseWebhooksService,
    EntityAccess: EntityAccessService,
{
    AsyncToolCollection::new()
        .add_tool::<CreateDatabaseWebhook, DatabaseWebhookToolContext<Service, EntityAccess>>()
        .add_tool::<ListDatabaseWebhooks, DatabaseWebhookToolContext<Service, EntityAccess>>()
}

/// Set up a webhook that adds rows to a table.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "CreateDatabaseWebhook",
    description = "Set up a webhook that adds a row to a database table for each JSON object POSTed to it, for example from a Webhooks by Zapier POST step. The webhook URL is a secret that only the person may see, so this tool does not create it: it checks the table and returns a link that opens the table's Webhooks window, where the person creates the webhook and copies its URL. Give the person the link and the instructions. Never ask them to paste the URL into this conversation. Needs edit access to the database."
)]
pub struct CreateDatabaseWebhook {
    /// Database id from ListDatabases.
    #[schemars(description = "Database id from ListDatabases.")]
    pub database_id: Uuid,
    /// Table id from DescribeDatabase.
    #[schemars(description = "Id of the table the rows go into, from DescribeDatabase.")]
    pub table_id: Uuid,
}

/// Where the person creates the webhook.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateDatabaseWebhookResponse {
    /// Opens the table's Webhooks window.
    pub setup_link: String,
    /// What the person does next, to pass on.
    pub instructions: String,
}

const SETUP_INSTRUCTIONS: &str = "Open the link. It opens this table's Webhooks window, which creates a webhook when the table has none; otherwise click Create webhook. Copy the webhook URL right away, because it is shown only once and anyone with it can add rows as you. In Zapier, add a Webhooks by Zapier step with the POST action, paste the URL, set the payload type to JSON, and name each data field after a column of the table. Test the step, then check that a row appeared. Keep the URL private: do not paste it into this chat.";

impl ToolAnnotated for CreateDatabaseWebhook {
    // It changes nothing: the person creates the webhook in the app.
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::read_only("Set up database webhook");
}

#[async_trait]
impl<Service, EntityAccess> AsyncTool<DatabaseWebhookToolContext<Service, EntityAccess>>
    for CreateDatabaseWebhook
where
    Service: DatabaseWebhooksService,
    EntityAccess: EntityAccessService,
{
    type Output = CreateDatabaseWebhookResponse;

    async fn call(
        &self,
        context: ServiceContext<DatabaseWebhookToolContext<Service, EntityAccess>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let database_id = DatabaseId::from_uuid(self.database_id);
        let receipt = context.edit_receipt(&request.user_id, database_id).await?;
        context
            .service
            .check_table(receipt, TableId::from_uuid(self.table_id))
            .await
            .map_err(webhook_error)?;
        let app_url = context.app_url.as_deref().ok_or_else(|| ToolCallError {
            description: "Webhook links are unavailable here. Ask the person to open the database, choose the table, and pick Webhooks from the database menu.".to_string(),
            internal_error: anyhow::anyhow!("no app url configured for webhook links"),
        })?;
        Ok(CreateDatabaseWebhookResponse {
            setup_link: format!(
                "{}/app/database/{}?{WEBHOOKS_QUERY_KEY}={}",
                app_url.trim_end_matches('/'),
                self.database_id,
                self.table_id
            ),
            instructions: SETUP_INSTRUCTIONS.to_string(),
        })
    }
}

/// List a database's webhooks.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "ListDatabaseWebhooks",
    description = "List a database's webhooks: which table each adds rows to, when it was made, and the first characters of its secret, to tell them apart. Webhook URLs are never shown. Use the webhook or table id to set up a routine that runs when rows arrive. Needs edit access to the database."
)]
pub struct ListDatabaseWebhooks {
    /// Database id from ListDatabases.
    #[schemars(description = "Database id from ListDatabases.")]
    pub database_id: Uuid,
}

/// One webhook, without its secret.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListedDatabaseWebhook {
    /// Webhook id.
    pub id: Uuid,
    /// The table it adds rows to.
    pub table_id: Uuid,
    /// The secret's first characters, to tell webhooks apart.
    pub token_prefix: String,
    /// When it was created.
    pub created_at: DateTime<Utc>,
}

impl From<DatabaseWebhook> for ListedDatabaseWebhook {
    fn from(webhook: DatabaseWebhook) -> Self {
        Self {
            id: webhook.id,
            table_id: webhook.table_id.into_uuid(),
            token_prefix: webhook.token_prefix,
            created_at: webhook.created_at,
        }
    }
}

/// A database's webhooks.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListDatabaseWebhooksResponse {
    /// Oldest first.
    pub webhooks: Vec<ListedDatabaseWebhook>,
}

impl ToolAnnotated for ListDatabaseWebhooks {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::read_only("List database webhooks");
}

#[async_trait]
impl<Service, EntityAccess> AsyncTool<DatabaseWebhookToolContext<Service, EntityAccess>>
    for ListDatabaseWebhooks
where
    Service: DatabaseWebhooksService,
    EntityAccess: EntityAccessService,
{
    type Output = ListDatabaseWebhooksResponse;

    async fn call(
        &self,
        context: ServiceContext<DatabaseWebhookToolContext<Service, EntityAccess>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let receipt = context
            .edit_receipt(&request.user_id, DatabaseId::from_uuid(self.database_id))
            .await?;
        let webhooks = context
            .service
            .list_webhooks(receipt)
            .await
            .map_err(webhook_error)?;
        Ok(ListDatabaseWebhooksResponse {
            webhooks: webhooks.into_iter().map(Into::into).collect(),
        })
    }
}
