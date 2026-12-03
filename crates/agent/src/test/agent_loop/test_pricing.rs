//! A billable turn whose model has no price never reaches the model.

use super::util;
use crate::AgentLoop;
use ai_toolset::AsyncToolCollection;
use rig_core::message::Message;
use rig_core::test_utils::{MockCompletionModel, MockStreamEvent};
use std::sync::Arc;

/// Prices nothing, as `UsageRecorder::has_price` does by default.
struct Unpriced;
impl ai_usage::UsageRecorder for Unpriced {
    fn record(&self, _event: ai_usage::UsageEvent) {}
}

#[tokio::test]
async fn an_unpriced_billable_turn_is_refused_before_the_model() {
    let model = MockCompletionModel::from_stream_turns([vec![
        MockStreamEvent::final_response_with_default_usage(),
    ]]);
    let mut session = AgentLoop::new(Arc::new(Unpriced))
        .test_session(
            util::tool_set(AsyncToolCollection::<()>::new()),
            Arc::new(()),
            "test preamble",
            util::usage_ctx(),
            model.clone(),
        )
        .await;
    let error = match session.send_message(vec![Message::user("hi")]).await {
        Ok(_) => panic!("an unpriced billable turn must be refused"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("has no price"), "{error}");
    assert_eq!(model.request_count(), 0, "the model was called");
}
