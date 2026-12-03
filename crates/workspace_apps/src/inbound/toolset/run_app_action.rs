use ai_toolset::{
    AsyncTool, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations, ToolCallError,
    ToolResult,
};
use async_trait::async_trait;
use entity_access::domain::models::ViewAccessLevel;
use entity_access::domain::ports::EntityAccessService;
use schemars::JsonSchema;
use serde::Deserialize;
use uuid::Uuid;

use super::{AppsToolContext, tool_error};
use crate::domain::models::{AppActionRun, AppError, RunAppAction as RunRequest};
use crate::domain::ports::AppService;

/// Run one of an app's actions or queries, as the person.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "RunAppAction",
    description = "Use an app the way its buttons do: run one of its actions or named queries, \
        as the person, through the same server path the app's own button takes (its manifest, \
        the person's consent and permissions, and its rate limit all apply). Call ListAppActions \
        first for the names and inputs. A declared action takes {inputName: value}; an updateRow \
        action also takes rowId. The built-in addRow takes {tableId, databaseId?, cells} and \
        updateRow also rowId, with cells keyed by column id or exact column name. Values are \
        plain: text, a number, true or false, a day such as 2026-11-06, an option's label, a row \
        id. A query takes no input and returns its result. Before adding or changing \
        records, have the values the action's required inputs need from what the person said: \
        when they gave them, run it right away; when key values are missing (such as \"add one \
        more loan\" with no borrower or amount), ask once, in one short question for all of them \
        (with the question tool when it fits), then run it. Never invent placeholder or sample \
        values in a business's real records. It only changes rows the app's \
        manifest declares; it never sends anything outside the workspace. An app open on the \
        person's screen shows the change when it next loads its data. Tell the person what \
        changed, and check it with a read when the numbers matter."
)]
pub struct RunAppAction {
    /// The app's id.
    pub app_id: Uuid,
    /// The action's or query's name, from ListAppActions.
    pub action: String,
    /// The values the action takes, keyed by input name.
    #[serde(default)]
    pub input: serde_json::Map<String, serde_json::Value>,
}

impl ToolAnnotated for RunAppAction {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::additive("Run app action");
}

#[async_trait]
impl<Service, EntityAccess> AsyncTool<AppsToolContext<Service, EntityAccess>> for RunAppAction
where
    Service: AppService,
    EntityAccess: EntityAccessService,
{
    type Output = AppActionRun;

    #[tracing::instrument(skip_all, fields(app_id = %self.app_id, action = %self.action), err)]
    async fn call(
        &self,
        context: ServiceContext<AppsToolContext<Service, EntityAccess>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let receipt = context
            .receipt::<ViewAccessLevel>(&request.user_id, self.app_id, "use")
            .await?;
        let run = context
            .service
            .run_action(
                receipt,
                &self.action,
                RunRequest {
                    input: self.input.clone(),
                },
                // The agent this host authenticated as acting for the user.
                Some(context.actor),
            )
            .await;
        match run {
            Ok(run) => Ok(run),
            Err(AppError::Undeclared(reason)) => {
                Err(self.undeclared(&context, &request, reason).await)
            }
            Err(error) => Err(tool_error(error)),
        }
    }
}

impl RunAppAction {
    /// A refusal outside the manifest, or for want of the person's consent.
    /// The model cannot fix a missing consent, so it is told plainly who has
    /// to allow the app and how, instead of a bare 403 it might retry or
    /// work around.
    async fn undeclared<Service, EntityAccess>(
        &self,
        context: &ServiceContext<AppsToolContext<Service, EntityAccess>>,
        request: &RequestContext,
        reason: String,
    ) -> ToolCallError
    where
        Service: AppService,
        EntityAccess: EntityAccessService,
    {
        let detail = match context
            .receipt::<ViewAccessLevel>(&request.user_id, self.app_id, "use")
            .await
        {
            Ok(receipt) => context.service.get(receipt).await.ok(),
            Err(_) => None,
        };
        let Some(detail) = detail.filter(|detail| !detail.consented) else {
            return tool_error(AppError::Undeclared(reason));
        };
        let description = not_allowed_words(&detail.name, self.app_id);
        ToolCallError {
            internal_error: anyhow::anyhow!("app {} not allowed by the viewer", self.app_id),
            description,
        }
    }
}

/// What the model is told when the person it acts for has not allowed the
/// app's current version.
fn not_allowed_words(name: &str, app_id: Uuid) -> String {
    format!(
        "Nothing ran: the person you act for has not allowed the app \"{name}\" (id {app_id}) to \
         read and change the data it declares. Each person allows an app once, themselves: they \
         open it in the workspace and press Allow on the card it shows. No one else, not its \
         owner and not you, can allow it for them. Tell them that in one sentence, link the app \
         so they can open it, and run this again after they allow it. In a routine, its owner \
         has to open and allow the app once before the routine can use it."
    )
}
