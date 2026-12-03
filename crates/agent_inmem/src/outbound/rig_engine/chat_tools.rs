//! A conversation's MCP tools: everything the session's servers list but
//! code mode. The chat AI calls the workspace tools directly; code mode
//! (`ExecuteCode`, `DescribeCodeTools`, `ReadCodeDocs`) is only for turns
//! nobody watches (`unseen`).

use ai_toolset::{
    RequestContext, RequestSchema, SearchableTool, ToolCallFuture, ToolInfo, ToolSet, ToolSetError,
};
use mcp_toolset::RemoteMcpToolSet;

use crate::domain::mcp::CODE_MODE_MCP_TOOLS;

/// A session's MCP servers without code mode's tools: neither listed,
/// searchable nor callable.
pub(super) struct WithoutCodeMode {
    tools: RemoteMcpToolSet,
}

impl WithoutCodeMode {
    pub(super) fn new(tools: RemoteMcpToolSet) -> Self {
        Self { tools }
    }
}

fn is_code_mode(name: &str) -> bool {
    CODE_MODE_MCP_TOOLS.contains(&name)
}

impl<Context: Send + Sync + 'static> ToolSet<Context> for WithoutCodeMode {
    fn dispatch_tool_call<'a>(
        &'a self,
        context: Context,
        request_context: RequestContext,
        tool_name: &'a str,
        json: &'a serde_json::Value,
    ) -> ToolCallFuture<'a> {
        if is_code_mode(tool_name) {
            return Box::pin(std::future::ready(Err(ToolSetError::NotFound(
                tool_name.to_owned(),
            ))));
        }
        self.tools
            .dispatch_tool_call(context, request_context, tool_name, json)
    }

    fn request_schemas(&self) -> Option<Vec<RequestSchema>> {
        ToolSet::<Context>::request_schemas(&self.tools).map(|schemas| {
            schemas
                .into_iter()
                .filter(|schema| !is_code_mode(&schema.name))
                .collect()
        })
    }

    fn searchable_catalog(&self) -> Vec<SearchableTool> {
        ToolSet::<Context>::searchable_catalog(&self.tools)
            .into_iter()
            .filter(|tool| !is_code_mode(&tool.name))
            .collect()
    }

    fn searchable_toolset_names(&self) -> Vec<String> {
        ToolSet::<Context>::searchable_toolset_names(&self.tools)
    }

    fn routing_description<'a>(&'a self, tool_name: &'a str) -> Option<ToolInfo> {
        if is_code_mode(tool_name) {
            return None;
        }
        ToolSet::<Context>::routing_description(&self.tools, tool_name)
    }
}
