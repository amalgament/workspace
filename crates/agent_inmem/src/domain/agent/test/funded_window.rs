//! A funded conversation is kept within one budget on every model: its
//! window, at most 200,000 tokens, and under a long price tier its
//! threshold over 1.3.

use super::*;
use crate::domain::engine::{FundedRoute, FundedRouteFuture};
use crate::testing::RecordedTurn;

/// GPT-6.2 Sol's route: a 272,000-token window whose long price tier starts
/// at 272,000.
fn gpt6_route() -> FundedRoute {
    FundedRoute {
        limits: Some(agent::ModelLimits {
            context_window: 272_000,
            max_output: 128_000,
            long_tier_threshold: Some(272_000),
            held_window: None,
        }),
    }
}

/// The budget on every model is the same rule. A model whose window is past
/// 200,000 keeps 200,000 (GPT-6.2 Sol's tier margin, 209,230, is above it);
/// one with a lower long tier stays under it by the estimate's margin;
/// unfunded, the window alone bounds it.
#[test]
fn every_model_gets_the_same_funded_budget() {
    let window = |model: &str, route: Option<FundedRoute>| compaction::window_for(model, route);
    let unlimited = Some(FundedRoute { limits: None });
    assert_eq!(
        window("vercel/openai/gpt-6.2-sol", Some(gpt6_route())),
        200_000
    );
    assert_eq!(window("anthropic/claude-sonnet-5-5", unlimited), 200_000);
    assert_eq!(window("anthropic/claude-haiku-4-5", unlimited), 200_000);
    let haiku_55 = FundedRoute {
        limits: Some(agent::ModelLimits {
            context_window: 200_000,
            max_output: 64_000,
            long_tier_threshold: Some(100_000),
            held_window: None,
        }),
    };
    assert_eq!(window("anthropic/claude-haiku-5-5", Some(haiku_55)), 76_923);
    assert_eq!(window("anthropic/claude-sonnet-5-5", None), 1_000_000);
    assert_eq!(window("openai/gpt-5.5", None), 1_050_000);
}

/// A [`CondensingEngine`] that funds its turns on `route`.
struct FundedEngine {
    inner: CondensingEngine,
    route: FundedRoute,
}

impl TurnEngine for FundedEngine {
    fn supported_models(&self) -> &[&str] {
        self.inner.supported_models()
    }

    fn run_turn(
        &self,
        request: TurnRequest,
    ) -> tokio::sync::mpsc::Receiver<Result<StreamPart, agent::AgentError>> {
        self.inner.run_turn(request)
    }

    fn funded_route<'a>(&'a self, _model: &'a str) -> FundedRouteFuture<'a> {
        Box::pin(std::future::ready(Some(self.route)))
    }
}

/// Prompt tokens outside the conversation: a system prompt and tool
/// definitions, as a response measured them.
const PREFIX_TOKENS: u64 = 120_000;

/// The estimated prompt a recorded request sends: the prefix and its
/// messages.
fn sent_tokens(turn: &RecordedTurn) -> u64 {
    let messages: usize = turn.messages.iter().map(String::len).sum();
    PREFIX_TOKENS + u64::try_from(messages).unwrap() / compaction::BYTES_PER_TOKEN
}

/// Ten messages of 10,000 tokens on GPT-6.2 Sol after a 120,000-token
/// prefix come to 220,000 tokens, past its 200,000-token budget. The
/// conversation is summarized before any request reaches it, so every
/// request the model is sent fits, and every message runs.
#[tokio::test]
async fn a_funded_chat_is_compacted_before_a_request_passes_its_budget() {
    let budget = compaction::window_for("vercel/openai/gpt-6.2-sol", Some(gpt6_route()));
    let messages = 10;
    assert!(PREFIX_TOKENS + messages * 10_000 > budget);

    let engine = Arc::new(FundedEngine {
        inner: CondensingEngine::new(),
        route: gpt6_route(),
    });
    with_summaries(Arc::clone(&engine), async |connection, session, state| {
        use_model(&state, "vercel/openai/gpt-6.2-sol");
        state
            .store
            .get_mut(&state.session_id)
            .expect("the session exists")
            .summarizing
            .prefix_tokens = Some(PREFIX_TOKENS);
        for _ in 0..messages {
            prompt(&connection, &session, &big(30_000)).await;
        }
        summary_settled(&state).await;
    })
    .await;

    let turns = engine.inner.turns.requests();
    assert_eq!(turns.len(), 10, "every message ran");
    assert!(!engine.inner.summaries.requests().is_empty());
    for turn in &turns {
        assert!(
            sent_tokens(turn) <= budget,
            "{} over {budget}",
            sent_tokens(turn)
        );
    }
    assert!(
        turns
            .last()
            .unwrap()
            .messages
            .contains(&crate::domain::session::SUMMARY_PREAMBLE.to_owned()),
        "the last message reads a summary"
    );
}
