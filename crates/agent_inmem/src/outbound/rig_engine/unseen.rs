//! What a turn of a session nobody watches ([`ReplyDelivery::Unseen`], a
//! routine draft) is given: a short prompt for working out of sight, the
//! agent session's direct tools without the ones that ask the person (no
//! code mode, owner decision 2026-11-25), and from the session's MCP servers
//! only the internal server's `SubmitRoutineDraft`, which hands the draft
//! back. Nothing it calls may leave the workspace, delete anything, or make
//! or run the routine itself: nobody is there to approve such a call, and a
//! draft only describes work its routine does later.
//!
//! [`ReplyDelivery::Unseen`]: crate::domain::engine::ReplyDelivery::Unseen

use agent_egress::domain::approval::{MACRO_SERVER_SLUG, WEB_TOOLS, always_asks, sends_outward};
use ai_toolset::{
    RequestContext, RequestSchema, SearchableTool, ToolCallError, ToolCallFuture, ToolInfo,
    ToolSet, ToolSetError,
};
use mcp_toolset::RemoteMcpToolSet;
use std::sync::Arc;

/// The shared system block: who the agent is, out of sight, and how it uses
/// its tools, with no conversation to write for. Filled with the
/// deployment's brand once, so the agent never names a product other than
/// its own.
pub(super) fn prompt() -> &'static str {
    static PROMPT: std::sync::LazyLock<String> =
        std::sync::LazyLock::new(|| brand::brand().fill_text(include_str!("unseen.md")));
    &PROMPT
}

/// The internal server's tools an unseen turn may call, sent eagerly.
pub(super) const UNSEEN_MCP_TOOLS: &[&str] = &["mcp__macro_internal__SubmitRoutineDraft"];

/// Macro's routine tools that make, change or run a routine: a draft hands
/// its routine back instead.
const ROUTINE_WRITES: &[&str] = &[
    "CreateRoutine",
    "UpdateRoutine",
    "RunRoutine",
    "DeleteRoutine",
];

/// What the model hears for a call a draft may not make.
const NOT_IN_A_DRAFT: &str = "This tool did not run: a routine draft never sends, posts, emails, \
    invites, deletes, browses the web, or makes or runs the routine itself. Leave that work to \
    the routine, and hand the routine back with SubmitRoutineDraft.";

/// The session's MCP servers, cut to [`UNSEEN_MCP_TOOLS`]: nothing else is
/// listed, searchable or callable.
pub(super) struct DraftMcpTools {
    tools: RemoteMcpToolSet,
}

impl DraftMcpTools {
    pub(super) fn new(tools: RemoteMcpToolSet) -> Self {
        Self { tools }
    }
}

fn is_draft_mcp_tool(name: &str) -> bool {
    UNSEEN_MCP_TOOLS.contains(&name)
}

impl<Context: Send + Sync + 'static> ToolSet<Context> for DraftMcpTools {
    fn dispatch_tool_call<'a>(
        &'a self,
        context: Context,
        request_context: RequestContext,
        tool_name: &'a str,
        json: &'a serde_json::Value,
    ) -> ToolCallFuture<'a> {
        if !is_draft_mcp_tool(tool_name) {
            return Box::pin(std::future::ready(Err(ToolSetError::NotFound(
                tool_name.to_owned(),
            ))));
        }
        self.tools
            .dispatch_tool_call(context, request_context, tool_name, json)
    }

    fn request_schemas(&self) -> Option<Vec<RequestSchema>> {
        None
    }

    /// The draft tools, advertised by the caller as eager tools.
    fn searchable_catalog(&self) -> Vec<SearchableTool> {
        ToolSet::<Context>::searchable_catalog(&self.tools)
            .into_iter()
            .filter(|tool| is_draft_mcp_tool(&tool.name))
            .collect()
    }

    fn routing_description<'a>(&'a self, tool_name: &'a str) -> Option<ToolInfo> {
        if !is_draft_mcp_tool(tool_name) {
            return None;
        }
        ToolSet::<Context>::routing_description(&self.tools, tool_name)
    }
}

/// An unseen turn's tools, refusing before anything runs a call a draft may
/// not make: a tool that waits on the person's review (`user_tools`), one
/// that deletes or reaches outside the workspace, the open web, and the
/// routine tools that save or run a routine.
pub(super) struct NothingLeaves<Context> {
    tools: Arc<dyn ToolSet<Context> + Send + Sync>,
    user_tools: Vec<String>,
}

impl<Context> NothingLeaves<Context> {
    pub(super) fn new(
        tools: Arc<dyn ToolSet<Context> + Send + Sync>,
        user_tools: Vec<String>,
    ) -> Self {
        Self { tools, user_tools }
    }

    fn refuses(&self, tool_name: &str, arguments: &serde_json::Value) -> bool {
        self.user_tools.iter().any(|name| name == tool_name)
            || ROUTINE_WRITES.contains(&tool_name)
            || WEB_TOOLS.contains(&tool_name)
            || always_asks(MACRO_SERVER_SLUG, tool_name, arguments)
            || sends_outward(MACRO_SERVER_SLUG, tool_name, arguments)
    }
}

impl<Context: Send + Sync + 'static> ToolSet<Context> for NothingLeaves<Context> {
    fn dispatch_tool_call<'a>(
        &'a self,
        context: Context,
        request_context: RequestContext,
        tool_name: &'a str,
        json: &'a serde_json::Value,
    ) -> ToolCallFuture<'a> {
        if self.refuses(tool_name, json) {
            return Box::pin(std::future::ready(Ok(Err(ToolCallError {
                internal_error: anyhow::anyhow!("{tool_name} is refused in a routine draft"),
                description: NOT_IN_A_DRAFT.to_owned(),
            }))));
        }
        self.tools
            .dispatch_tool_call(context, request_context, tool_name, json)
    }

    fn request_schemas(&self) -> Option<Vec<RequestSchema>> {
        self.tools.request_schemas()
    }

    fn searchable_catalog(&self) -> Vec<SearchableTool> {
        self.tools.searchable_catalog()
    }

    fn searchable_toolset_names(&self) -> Vec<String> {
        self.tools.searchable_toolset_names()
    }

    fn routing_description<'a>(&'a self, tool_name: &'a str) -> Option<ToolInfo> {
        self.tools.routing_description(tool_name)
    }
}
