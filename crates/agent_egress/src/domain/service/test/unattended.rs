//! A session nobody attends (a routine's run, a routine draft): a call that
//! needs a card never waits for one.

use super::*;

/// A grant in the owner's own turn of a session nobody attends.
fn unattended() -> StubSessions {
    let StubSessions(Ok(mut grant)) = prompted_by(Some(owner())) else {
        unreachable!("granting grants");
    };
    grant.unattended = true;
    StubSessions(Ok(grant))
}

const CREATE_MONITOR: &str = r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"create_monitor","arguments":{"q":"x"}}}"#;

/// An outward call on a connected app answers at once that it waits, with
/// no held stream and nothing forwarded; once its person approved that
/// exact call, the same call goes through.
#[tokio::test]
async fn an_unattended_outward_call_answers_at_once_and_runs_once_approved() {
    let service = gated(unattended(), SpyCredentials::knowing());
    let response = service
        .proxy(
            &SessionToken::new("token"),
            datadog(),
            json_request(CREATE_MONITOR),
        )
        .await
        .expect("answered");
    let body = body_json(response).await;
    assert_eq!(body["id"], 7);
    let text = body["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        text.starts_with("Waiting for owner@macro.com to approve create_monitor"),
        "{text}"
    );
    assert!(service.approvals.held.lock().unwrap().is_empty());
    assert_eq!(service.approvals.program_keys.lock().unwrap().len(), 1);
    assert!(!service.forward.was_called());

    *service.approvals.program_answer.lock().unwrap() =
        Some(crate::domain::approval::ProgramAsk::Approved);
    service
        .proxy(
            &SessionToken::new("token"),
            datadog(),
            json_request(CREATE_MONITOR),
        )
        .await
        .expect("forwarded");
    assert!(service.forward.was_called());
    assert!(service.approvals.held.lock().unwrap().is_empty());
}

/// The attended path is unchanged: the same call waits on a held stream.
#[tokio::test]
async fn an_attended_outward_call_still_waits_for_its_card() {
    let service = gated(prompted_by(Some(owner())), SpyCredentials::knowing());
    let response = service
        .proxy(
            &SessionToken::new("token"),
            datadog(),
            json_request(CREATE_MONITOR),
        )
        .await
        .expect("held");
    assert_eq!(response.status(), StatusCode::IM_USED);
    assert_eq!(service.approvals.held.lock().unwrap().len(), 1);
    assert!(service.approvals.program_keys.lock().unwrap().is_empty());
}

/// Every in-process hold (the actor path's deletes and outward calls, and
/// a connected app's or custom server's call for another account) asks
/// without waiting in an unattended session, and waits as before otherwise.
#[tokio::test]
async fn an_in_process_hold_never_waits_in_an_unattended_session() {
    let service = gated(unattended(), SpyCredentials::knowing());
    let grant = service.session_grant(AgentSessionId::new()).await.unwrap();
    let call = || crate::domain::approval::InProcessCall {
        session: grant.session,
        owner: owner(),
        prompter: grant.prompter.clone().expect("a turn"),
        server_slug: "datadog".to_owned(),
        server_name: "Datadog".to_owned(),
        tool_name: "create_monitor".to_owned(),
        arguments: serde_json::json!({"q": "x"}),
        wait: None,
    };
    let answer = service.held_answer(&grant, call()).await.unwrap();
    assert!(
        answer
            .as_deref()
            .is_some_and(|text| text.contains("nobody can approve it while this turn runs")
                && text.contains("It will not run later on its own")
                && text.contains("the routine has to run again")),
        "{answer:?}"
    );
    assert_eq!(service.approvals.program_keys.lock().unwrap().len(), 1);

    let attended = SessionGrant {
        unattended: false,
        ..grant.clone()
    };
    *service.approvals.answer.lock().unwrap() =
        Some(agent_runtime_protocol::domain::tool_approval::ToolApprovalStatus::Approved);
    assert_eq!(service.held_answer(&attended, call()).await.unwrap(), None);
    assert_eq!(service.approvals.program_keys.lock().unwrap().len(), 1);
    assert_eq!(service.approvals.held_in_process.lock().unwrap().len(), 2);
}
