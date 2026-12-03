//! Tool results every MCP client accepts.
//!
//! The MCP spec makes a result's `structuredContent` a JSON object. A tool
//! whose output is a list (ListCodeProjects, ListFiles, ReadFiles,
//! ProjectHistory and others) used to send it as an array. Lenient clients
//! read it; opencode, the sandboxed coder's client, validates the result and
//! refused every such call with "expected record, received array"
//! (production stress test, 2026-11-19). Such a result now carries only its
//! text block, which already holds the same JSON, so a client that reads the
//! text sees exactly what it did before.

use rmcp::model::CallToolResult;
use serde_json::Value;

#[cfg(test)]
mod test;

/// A successful result for `value`: its JSON as text, and as structured
/// content when it is an object.
pub(crate) fn structured(value: Value) -> CallToolResult {
    let mut result = CallToolResult::structured(value);
    make_spec_valid(&mut result);
    result
}

/// Drop structured content that is not an object; the text blocks stay.
pub(crate) fn make_spec_valid(result: &mut CallToolResult) {
    if result
        .structured_content
        .as_ref()
        .is_some_and(|value| !value.is_object())
    {
        result.structured_content = None;
    }
}
