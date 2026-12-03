//! Outside actions in chat (owner decision 2026-11-10): a chat agent's call
//! to an app connected through our Composio or Pipedream account is admitted
//! before it runs and charged only when it succeeds. Tools from servers a
//! person connected themselves are not metered. Only chat's composition wraps
//! its connectors here; the import's own agent session does not, so imports
//! stay free.

#[cfg(test)]
mod test;

use std::sync::Arc;

use agent_egress::domain::ports::{OutsideActions, OutsideAdmit, OutsideOrigin};
use ai_toolset::{
    RequestContext, RequestSchema, SearchableTool, ToolCallError, ToolCallFuture, ToolInfo, ToolSet,
};
use mcp_select::UserMcpTools;

/// Told to the model when the meter cannot answer.
const PAUSED: &str =
    "Nothing was sent. Actions in outside apps are paused for a moment. Try again shortly.";

/// Connectors that can say which of their tools run on a connected app
/// (Composio or Pipedream), as opposed to a server the person connected
/// themselves.
pub(crate) trait Connectors {
    fn is_connected_app(&self, tool_name: &str) -> bool;
    /// The connected app's (toolkit's) slug for `tool_name`, when known.
    fn app_slug(&self, tool_name: &str) -> Option<&str>;
}

impl Connectors for UserMcpTools {
    fn is_connected_app(&self, tool_name: &str) -> bool {
        match self {
            UserMcpTools::Pipedream(_) => true,
            UserMcpTools::Native(_) => false,
            UserMcpTools::Mixed { native, .. } => !native.contains_tool(tool_name),
        }
    }

    fn app_slug(&self, tool_name: &str) -> Option<&str> {
        match self {
            UserMcpTools::Pipedream(pipedream) | UserMcpTools::Mixed { pipedream, .. } => {
                pipedream.app_slug_of(tool_name)
            }
            UserMcpTools::Native(_) => None,
        }
    }
}

/// The tool as the meter sees it: `<app slug>:<tool>`, the same shape the
/// egress proxy sends, so the meter can price the app. An app it cannot
/// name is `?`, which the meter prices at the highest tier.
fn metered_tool<Inner: Connectors>(inner: &Inner, tool_name: &str) -> String {
    format!("{}:{tool_name}", inner.app_slug(tool_name).unwrap_or("?"))
}

/// A user's connectors, with calls to connected apps metered.
pub(crate) struct MeteredConnectors<Inner> {
    inner: Inner,
    meter: Arc<dyn OutsideActions>,
}

impl<Inner> MeteredConnectors<Inner> {
    pub(crate) fn new(inner: Inner, meter: Arc<dyn OutsideActions>) -> Self {
        Self { inner, meter }
    }
}

fn refused(text: &str) -> ToolCallError {
    ToolCallError {
        internal_error: anyhow::anyhow!("outside action refused"),
        description: text.to_owned(),
    }
}

impl<Context, Inner> ToolSet<Context> for MeteredConnectors<Inner>
where
    Context: Send + Sync + 'static,
    Inner: ToolSet<Context> + Connectors,
{
    fn dispatch_tool_call<'a>(
        &'a self,
        context: Context,
        request_context: RequestContext,
        tool_name: &'a str,
        json: &'a serde_json::Value,
    ) -> ToolCallFuture<'a> {
        if !self.inner.is_connected_app(tool_name) {
            return self
                .inner
                .dispatch_tool_call(context, request_context, tool_name, json);
        }
        Box::pin(async move {
            let user = request_context.user_id.clone();
            // Chat runs outside sessions: a person's turn says so; anything
            // else (a classifier, a judge, a bot) is background work.
            let origin = if request_context.attended {
                OutsideOrigin::Person
            } else {
                OutsideOrigin::Unattended
            };
            let tool = metered_tool(&self.inner, tool_name);
            let reach = ai_toolset::outside::reach(&tool, json);
            let action = match self.meter.admit(&user, &tool, origin, reach).await {
                Ok(OutsideAdmit::Run { action }) => action,
                Ok(OutsideAdmit::Refuse(text)) => return Ok(Err(refused(&text))),
                Err(error) => {
                    tracing::warn!(error = ?error, "outside action admission unavailable");
                    return Ok(Err(refused(PAUSED)));
                }
            };
            let result = self
                .inner
                .dispatch_tool_call(context, request_context, tool_name, json)
                .await;
            if let Some(action) = action {
                let succeeded = matches!(result, Ok(Ok(_)));
                self.meter.finish(&user, action, succeeded).await;
            }
            result
        })
    }

    fn request_schemas(&self) -> Option<Vec<RequestSchema>> {
        ToolSet::<Context>::request_schemas(&self.inner)
    }

    fn searchable_catalog(&self) -> Vec<SearchableTool> {
        ToolSet::<Context>::searchable_catalog(&self.inner)
    }

    fn searchable_toolset_names(&self) -> Vec<String> {
        ToolSet::<Context>::searchable_toolset_names(&self.inner)
    }

    fn routing_description<'a>(&'a self, tool_name: &'a str) -> Option<ToolInfo> {
        ToolSet::<Context>::routing_description(&self.inner, tool_name)
    }
}

/// A user's connectors, with every call checked for do-not-contact before
/// it runs (`crate::contact_gate`), metered or not: connected apps and
/// servers a person added alike. A send-like tool whose recipients cannot be
/// read is refused on teams holding imported contacts.
pub(crate) struct ContactChecked<Inner> {
    inner: Inner,
}

impl<Inner> ContactChecked<Inner> {
    pub(crate) fn new(inner: Inner) -> Self {
        Self { inner }
    }
}

impl<Inner: Connectors> Connectors for ContactChecked<Inner> {
    fn is_connected_app(&self, tool_name: &str) -> bool {
        self.inner.is_connected_app(tool_name)
    }

    fn app_slug(&self, tool_name: &str) -> Option<&str> {
        self.inner.app_slug(tool_name)
    }
}

impl<Context, Inner> ToolSet<Context> for ContactChecked<Inner>
where
    Context: Send + Sync + 'static,
    Inner: ToolSet<Context> + Connectors,
{
    fn dispatch_tool_call<'a>(
        &'a self,
        context: Context,
        request_context: RequestContext,
        tool_name: &'a str,
        json: &'a serde_json::Value,
    ) -> ToolCallFuture<'a> {
        Box::pin(async move {
            let tool = if self.inner.is_connected_app(tool_name) {
                metered_tool(&self.inner, tool_name)
            } else {
                format!("custom:{tool_name}")
            };
            if let Err(text) =
                crate::contact_gate::check(&request_context.user_id, &tool, json).await
            {
                return Ok(Err(refused(&text)));
            }
            self.inner
                .dispatch_tool_call(context, request_context, tool_name, json)
                .await
        })
    }

    fn request_schemas(&self) -> Option<Vec<RequestSchema>> {
        ToolSet::<Context>::request_schemas(&self.inner)
    }

    fn searchable_catalog(&self) -> Vec<SearchableTool> {
        ToolSet::<Context>::searchable_catalog(&self.inner)
    }

    fn searchable_toolset_names(&self) -> Vec<String> {
        ToolSet::<Context>::searchable_toolset_names(&self.inner)
    }

    fn routing_description<'a>(&'a self, tool_name: &'a str) -> Option<ToolInfo> {
        ToolSet::<Context>::routing_description(&self.inner, tool_name)
    }
}
