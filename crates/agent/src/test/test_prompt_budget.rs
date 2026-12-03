use rig_core::message::AssistantContent;

use super::*;

/// A turn of `calls` tool calls, each answered by a result of `bytes`
/// bytes, after one user message: the history a long tool loop builds.
fn tool_loop(calls: usize, bytes: usize) -> Vec<Message> {
    let mut history = vec![Message::user("do the four steps")];
    for call in 0..calls {
        history.push(Message::Assistant {
            id: None,
            content: OneOrMany::one(AssistantContent::tool_call(
                format!("call_{call}"),
                "QueryDatabase",
                serde_json::json!({"query": format!("step {call}")}),
            )),
        });
        history.push(Message::tool_result(
            format!("call_{call}"),
            format!("{call}:{}", "x".repeat(bytes)),
        ));
    }
    history
}

/// Each tool result's id and text, in order.
fn results(history: &[Message]) -> Vec<(String, String)> {
    history
        .iter()
        .filter_map(|message| match message {
            Message::User { content } => Some(content.iter().cloned().collect::<Vec<_>>()),
            _ => None,
        })
        .flatten()
        .filter_map(|content| match content {
            UserContent::ToolResult(result) => match result.content.first_ref() {
                ToolResultContent::Text(text) => Some((result.id, text.text.clone())),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// Each tool call's id, in order.
fn calls(history: &[Message]) -> Vec<String> {
    history
        .iter()
        .filter_map(|message| match message {
            Message::Assistant { content, .. } => Some(content.iter().cloned().collect::<Vec<_>>()),
            _ => None,
        })
        .flatten()
        .filter_map(|content| match content {
            AssistantContent::ToolCall(call) => Some(call.id),
            _ => None,
        })
        .collect()
}

/// The production case: a base prompt near the funded ceiling and a tool
/// loop that grows past it. The trimmed request fits, every call still has
/// its result under the same id, and only the oldest results were cut.
#[test]
fn trimming_keeps_the_request_under_the_budget_and_tool_ids_paired() {
    let budget = 95_000;
    let target = budget / 100 * TRIM_AT;
    let fixed = 80_000;
    let history = tool_loop(15, 3_000);
    let prompt = Message::tool_result("call_15", "the latest result");
    let before = fixed + estimate_tokens(&history) + estimate_tokens(std::slice::from_ref(&prompt));
    assert!(before > target, "the fixture must start over the target");

    let trimmed = trim_history(&history, &prompt, fixed, target).expect("trimmed");

    let after = fixed + estimate_tokens(&trimmed) + estimate_tokens(std::slice::from_ref(&prompt));
    assert!(after <= target, "{after} over {target}");
    assert_eq!(trimmed.len(), history.len());
    assert_eq!(calls(&trimmed), calls(&history));
    let ids =
        |results: Vec<(String, String)>| results.into_iter().map(|(id, _)| id).collect::<Vec<_>>();
    assert_eq!(ids(results(&trimmed)), ids(results(&history)));
    assert_eq!(ids(results(&trimmed)), calls(&trimmed));
    let texts: Vec<String> = results(&trimmed)
        .into_iter()
        .map(|(_, text)| text)
        .collect();
    assert_eq!(texts[0], TRIMMED_RESULT);
    // Oldest first: once a result is kept, none after it is trimmed.
    let first_kept = texts
        .iter()
        .position(|text| text != TRIMMED_RESULT)
        .unwrap();
    assert!(
        texts[first_kept..]
            .iter()
            .all(|text| text != TRIMMED_RESULT)
    );
}

/// The latest results stay whole even when trimming them would be needed
/// to fit: the model keeps what it just read, and the request's own prompt
/// is never touched.
#[test]
fn the_most_recent_results_are_kept() {
    let history = tool_loop(5, 3_000);
    let prompt = Message::tool_result("call_5", "the latest result");
    // A target nothing can reach: everything trimmable is trimmed.
    let trimmed = trim_history(&history, &prompt, 0, 1).expect("trimmed");
    let texts: Vec<String> = results(&trimmed)
        .into_iter()
        .map(|(_, text)| text)
        .collect();
    let (old, recent) = texts.split_at(texts.len() - KEEP_RECENT);
    assert!(old.iter().all(|text| text == TRIMMED_RESULT));
    let original: Vec<String> = results(&history)
        .into_iter()
        .map(|(_, text)| text)
        .collect();
    assert_eq!(recent, &original[original.len() - KEEP_RECENT..]);
    assert!(recent.iter().all(|text| text != TRIMMED_RESULT));
}

/// A request that fits is sent as it is.
#[test]
fn a_request_that_fits_is_not_trimmed() {
    let history = tool_loop(3, 100);
    let prompt = Message::tool_result("call_3", "ok");
    assert!(trim_history(&history, &prompt, 1_000, 95_000).is_none());
}

/// Nothing left to trim (only the latest results) is reported as no
/// trim, so the request goes out and the funded ceiling decides.
#[test]
fn nothing_to_trim_is_no_patch() {
    let history = tool_loop(KEEP_RECENT, 30_000);
    let prompt = Message::tool_result("call_x", "ok");
    assert!(trim_history(&history, &prompt, 0, 1).is_none());
}

/// Anthropic reports cache reads and writes apart from the rest of the
/// prompt; the others count them in it.
#[test]
fn the_reported_prompt_counts_the_cache_once() {
    let mut usage = Usage::new();
    usage.input_tokens = 17_000;
    usage.cache_creation_input_tokens = 61_000;
    usage.cached_input_tokens = 0;
    assert_eq!(reported_prompt(WireProtocol::Anthropic, &usage), 78_000);
    assert_eq!(reported_prompt(WireProtocol::Responses, &usage), 17_000);
}
