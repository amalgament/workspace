//! A tool loop keeps each of its requests under its prompt budget.

use super::util;
use crate::prompt_budget::{TRIMMED_RESULT, estimate_tokens};
use ai_toolset::{AsyncTool, RequestContext, ServiceContext, ToolResult};
use ai_toolset::{ToolAnnotated, ToolAnnotations};
use async_trait::async_trait;
use rig_core::message::Message;
use rig_core::test_utils::{MockCompletionModel, MockStreamEvent};
use schemars::JsonSchema;
use serde::Deserialize;
use std::sync::Arc;

/// Bytes of each [`BigResult`] answer.
const RESULT_BYTES: usize = 40_000;

/// A tool whose every answer is [`RESULT_BYTES`] long, like a search over
/// logs.
#[derive(Deserialize, JsonSchema)]
#[schemars(title = "big_result", description = "Returns a large result.")]
struct BigResult {}

impl ToolAnnotated for BigResult {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::read_only("Big");
}

#[async_trait]
impl AsyncTool<()> for BigResult {
    type Output = serde_json::Value;

    async fn call(
        &self,
        _service_context: ServiceContext<()>,
        _request_context: RequestContext,
    ) -> ToolResult<Self::Output> {
        Ok(serde_json::json!({ "rows": "x".repeat(RESULT_BYTES) }))
    }
}

/// A turn of `calls` model steps that each call [`BigResult`], then a
/// final answer.
fn big_tool_loop(calls: usize) -> MockCompletionModel {
    let mut turns: Vec<Vec<MockStreamEvent>> = (0..calls)
        .map(|call| {
            vec![
                MockStreamEvent::tool_call(
                    format!("call_{call}"),
                    "big_result",
                    serde_json::json!({}),
                ),
                MockStreamEvent::final_response_with_default_usage(),
            ]
        })
        .collect();
    turns.push(vec![
        MockStreamEvent::text("done"),
        MockStreamEvent::final_response_with_default_usage(),
    ]);
    MockCompletionModel::from_stream_turns(turns)
}

/// Each request the model received, as the estimated tokens of its
/// messages.
fn request_tokens(model: &MockCompletionModel) -> Vec<u64> {
    model
        .requests()
        .iter()
        .map(|request| {
            let messages: Vec<Message> = request.chat_history.iter().cloned().collect();
            estimate_tokens(&messages)
        })
        .collect()
}

/// Six 40,000-byte tool results (about 13,000 tokens each) would carry the
/// turn's last request past a 60,000-token budget, whatever the model. With
/// the budget, the loop trims the oldest results inside the turn so every
/// request stays under 90% of it, and the turn finishes.
#[tokio::test]
async fn a_prompt_budget_trims_tool_results_inside_the_turn() {
    let budget = 60_000;
    let calls = 6;

    let unbounded = big_tool_loop(calls);
    let mut session = util::session(
        util::single_tool_set::<BigResult, ()>(),
        Arc::new(()),
        unbounded.clone(),
    )
    .await;
    let collected = util::drive(&mut session, "read the logs").await;
    assert!(collected.error.is_none());
    let largest = request_tokens(&unbounded).into_iter().max().unwrap();
    assert!(
        largest > budget,
        "the fixture must carry a request past the budget: {largest}"
    );

    let bounded = big_tool_loop(calls);
    let mut session = util::test_loop()
        .with_prompt_budget(budget)
        .test_session(
            util::single_tool_set::<BigResult, ()>(),
            Arc::new(()),
            "test preamble",
            util::usage_ctx(),
            bounded.clone(),
        )
        .await;
    let collected = util::drive(&mut session, "read the logs").await;
    assert!(collected.error.is_none());
    assert_eq!(collected.content(), "done");
    let sizes = request_tokens(&bounded);
    assert_eq!(sizes.len(), calls + 1);
    // The trim counts the history and prompt it is handed; the request
    // carries a few dozen bytes more framing, well inside the 10% margin
    // under the real budget.
    let slack = 100;
    for size in &sizes {
        assert!(*size <= budget / 100 * 90 + slack, "{size} over the budget");
    }
    let last = serde_json::to_string(&bounded.requests().last().unwrap().chat_history).unwrap();
    assert!(
        last.contains(TRIMMED_RESULT),
        "the oldest results were trimmed"
    );
}
