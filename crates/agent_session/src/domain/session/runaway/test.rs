use super::*;
use serde_json::json;

fn update(kind: &str, id: &str, input: Option<Value>) -> RawJsonRpcMessage {
    let mut update = json!({"sessionUpdate": kind, "toolCallId": id, "title": "Read"});
    if let Some(input) = input {
        update["rawInput"] = input;
    }
    RawJsonRpcMessage::notification(
        "session/update".to_owned(),
        json!({"sessionId": "s", "update": update}),
    )
    .unwrap()
}

/// A call's final update, `completed`, with no title and no arguments: what
/// a runtime sends once the call has run.
fn done(id: &str) -> RawJsonRpcMessage {
    RawJsonRpcMessage::notification(
        "session/update".to_owned(),
        json!({"sessionId": "s", "update": {"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed"}}),
    )
    .unwrap()
}

fn turn() -> RequestId {
    RequestId::Str("turn".to_owned())
}

#[test]
fn a_call_counts_once_however_many_updates_it_gets() {
    let mut calls = TurnCalls::default();
    let guard = RunawayGuard::new(1, 10);
    assert_eq!(
        calls.observe(guard, &turn(), &update("tool_call", "a", None)),
        None
    );
    assert_eq!(
        calls.observe(
            guard,
            &turn(),
            &update("tool_call_update", "a", Some(json!({"x": 1})))
        ),
        None
    );
    assert_eq!(
        calls.observe(guard, &turn(), &update("tool_call", "a", None)),
        None
    );
    assert_eq!(
        calls.observe(guard, &turn(), &update("tool_call", "b", None)),
        Some(Runaway::TooManyCalls(2))
    );
}

#[test]
fn identical_calls_trip_the_repeat_limit_and_a_new_turn_starts_over() {
    let mut calls = TurnCalls::default();
    let guard = RunawayGuard::new(100, 1);
    let same = Some(json!({"q": "docs"}));
    assert_eq!(
        calls.observe(guard, &turn(), &update("tool_call", "a", same.clone())),
        None
    );
    assert_eq!(calls.observe(guard, &turn(), &done("a")), None);
    assert_eq!(
        calls.observe(guard, &turn(), &update("tool_call", "b", same.clone())),
        None,
        "a call is compared once it ends"
    );
    assert_eq!(
        calls.observe(guard, &turn(), &done("b")),
        Some(Runaway::Repeated(2))
    );
    // Different arguments are a different call.
    calls.observe(
        guard,
        &turn(),
        &update("tool_call", "c", Some(json!({"q": "other"}))),
    );
    assert_eq!(calls.observe(guard, &turn(), &done("c")), None);
    let next = RequestId::Str("next".to_owned());
    calls.observe(guard, &next, &update("tool_call", "d", same));
    assert_eq!(calls.observe(guard, &next, &done("d")), None);
}

/// OpenCode announces each call with `rawInput: {}` and sends the arguments
/// in a later update. Four calls to one tool with different arguments are
/// four different calls (5.2.8: every fourth QueryDatabase stopped the turn).
#[test]
fn calls_announced_with_empty_arguments_are_compared_by_their_real_ones() {
    let mut calls = TurnCalls::default();
    let guard = RunawayGuard::new(100, 3);
    for (id, sql) in [
        ("a", "CREATE DATABASE x"),
        ("b", "CREATE TABLE t (a int)"),
        ("c", "ALTER TABLE t ADD b int"),
        ("d", "INSERT INTO t VALUES (1, 2)"),
        ("e", "SELECT * FROM t"),
    ] {
        assert_eq!(
            calls.observe(guard, &turn(), &update("tool_call", id, Some(json!({})))),
            None
        );
        assert_eq!(
            calls.observe(
                guard,
                &turn(),
                &update("tool_call_update", id, Some(json!({"sql": sql})))
            ),
            None
        );
        assert_eq!(calls.observe(guard, &turn(), &done(id)), None, "{sql}");
    }
    // The same real call a fourth time is still a runaway.
    for id in ["f", "g", "h"] {
        calls.observe(guard, &turn(), &update("tool_call", id, Some(json!({}))));
        calls.observe(
            guard,
            &turn(),
            &update(
                "tool_call_update",
                id,
                Some(json!({"sql": "SELECT * FROM t"})),
            ),
        );
        let outcome = calls.observe(guard, &turn(), &done(id));
        if id == "h" {
            assert_eq!(outcome, Some(Runaway::Repeated(4)));
        } else {
            assert_eq!(outcome, None);
        }
    }
}

/// A call's final update carrying its result, as OpenCode sends it.
fn done_with(id: &str, output: Value) -> RawJsonRpcMessage {
    RawJsonRpcMessage::notification(
        "session/update".to_owned(),
        json!({"sessionId": "s", "update": {"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed", "rawOutput": output}}),
    )
    .unwrap()
}

/// 5.2.9 staging: create a routine, run it, pause it. Code mode makes every
/// call `CallTool`, so reading the routine back, polling the run, checking
/// it and verifying the pause were one call four times; each answer differed.
#[test]
fn a_repeated_read_whose_result_changes_is_progress() {
    let mut calls = TurnCalls::default();
    let guard = RunawayGuard::new(100, 3);
    let read = json!({"name": "ReadRoutine", "arguments": {"routineId": "r"}});
    for (id, state) in [
        ("a", "created"),
        ("b", "running"),
        ("c", "succeeded"),
        ("d", "paused"),
        ("e", "paused again"),
    ] {
        calls.observe(guard, &turn(), &update("tool_call", id, Some(read.clone())));
        assert_eq!(
            calls.observe(guard, &turn(), &done_with(id, json!({"output": state}))),
            None,
            "{state}"
        );
    }
}

#[test]
fn a_repeated_call_with_the_same_result_still_trips_and_a_change_starts_over() {
    let mut calls = TurnCalls::default();
    let guard = RunawayGuard::new(100, 3);
    let read = json!({"name": "ReadRoutine", "arguments": {"routineId": "r"}});
    let mut observe = |id: &str, output: &str| {
        calls.observe(guard, &turn(), &update("tool_call", id, Some(read.clone())));
        calls.observe(guard, &turn(), &done_with(id, json!({"output": output})))
    };
    assert_eq!(observe("a", "running"), None);
    assert_eq!(observe("b", "running"), None);
    assert_eq!(observe("c", "running"), None);
    assert_eq!(observe("d", "running"), Some(Runaway::Repeated(4)));
    // A new answer is progress: the count starts over at one.
    assert_eq!(observe("e", "done"), None);
    assert_eq!(observe("f", "done"), None);
    assert_eq!(observe("g", "done"), None);
    assert_eq!(observe("h", "done"), Some(Runaway::Repeated(4)));
}

/// A result sent before the final update (in `content`) is the call's
/// result; a runtime that sends none still trips on four identical calls.
#[test]
fn a_result_carried_in_content_counts_and_no_result_counts_as_the_same() {
    let mut calls = TurnCalls::default();
    let guard = RunawayGuard::new(100, 3);
    let input = Some(json!({"q": "docs"}));
    for (id, text) in [("a", "one"), ("b", "two"), ("c", "three"), ("d", "four")] {
        let mut frame = json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": "Read",
            "rawInput": input.clone(), "content": [{"type": "content", "content": {"type": "text", "text": text}}]});
        frame["status"] = json!("in_progress");
        calls.observe(
            guard,
            &turn(),
            &RawJsonRpcMessage::notification(
                "session/update".to_owned(),
                json!({"sessionId": "s", "update": frame}),
            )
            .unwrap(),
        );
        assert_eq!(calls.observe(guard, &turn(), &done(id)), None, "{text}");
    }
    let mut none = TurnCalls::default();
    for (index, id) in ["a", "b", "c", "d"].into_iter().enumerate() {
        none.observe(guard, &turn(), &update("tool_call", id, input.clone()));
        let outcome = none.observe(guard, &turn(), &done(id));
        assert_eq!(outcome, (index == 3).then_some(Runaway::Repeated(4)));
    }
}
