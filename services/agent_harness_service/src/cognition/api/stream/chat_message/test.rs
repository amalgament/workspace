use super::*;
use crate::cognition::api::context::test::{
    ADMISSION_TEST_USER, TestAdmission, admission_errors, test_api_context, test_model_access,
};
use macro_db_migrator::MACRO_DB_MIGRATIONS;

mod provider_gate;

fn admission_request(chat_id: Option<String>) -> HttpSendChatMessageRequest {
    HttpSendChatMessageRequest {
        speed: agent::ModelSpeed::Standard,
        content: "hello".into(),
        chat_id,
        model: chat::domain::models::FREE_MODEL.into(),
        additional_instructions: None,
        attachments: None,
        toolset: ToolSet::None,
    }
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn admission_rejects_before_chat_creation_or_streaming(pool: sqlx::PgPool) {
    let ctx = test_api_context(pool.clone()).await;
    for error in admission_errors() {
        // Exercise both new-chat paths: omitted ID and a missing chat.
        for chat_id in [None, Some(uuid::Uuid::now_v7().to_string())] {
            let admission = TestAdmission::rejecting(error);
            let mut state = (*ctx).clone();
            state.ai_admission = admission.clone();
            let model_access = test_model_access(&state).await;
            let result = send_chat_message_inner(
                state,
                model_access,
                MacroUserIdStr::parse_from_str(ADMISSION_TEST_USER).unwrap(),
                BearerToken(String::new()),
                admission_request(chat_id),
            )
            .await
            .unwrap_err();
            assert_eq!(result.status, Some(admission_status(error)));
            assert_eq!(result.code.as_deref(), Some(error.code()));
            assert_eq!(result.error, error.to_string());
            assert!(result.stream_id.is_some());
            assert_eq!(
                *admission.calls.lock().unwrap(),
                vec![(ADMISSION_TEST_USER.into(), ai_usage::AiFeature::Chat)]
            );
        }
    }
    assert_eq!(
        sqlx::query_scalar!("SELECT count(*) FROM \"Chat\"")
            .fetch_one(&pool)
            .await
            .unwrap(),
        Some(0)
    );
    assert_eq!(
        sqlx::query_scalar!("SELECT count(*) FROM \"ChatMessage\"")
            .fetch_one(&pool)
            .await
            .unwrap(),
        Some(0)
    );
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn permission_failures_precede_admission(pool: sqlx::PgPool) {
    let ctx = test_api_context(pool.clone()).await;
    let chat_id = uuid::Uuid::now_v7().to_string();
    sqlx::query!(
        r#"INSERT INTO "Chat" (id, "userId", name) VALUES ($1, 'macro|other@example.com', 'Private chat')"#,
        chat_id
    ).execute(&pool).await.unwrap();

    for error in admission_errors() {
        let admission = TestAdmission::rejecting(error);
        let mut state = (*ctx).clone();
        state.ai_admission = admission.clone();
        let result = send_chat_message_inner(
            state.clone(),
            test_model_access(&state).await,
            MacroUserIdStr::parse_from_str(ADMISSION_TEST_USER).unwrap(),
            BearerToken(String::new()),
            admission_request(Some(chat_id.clone())),
        )
        .await
        .unwrap_err();
        assert!(result.error.starts_with("Permission check failed:"));
        assert!(result.code.is_none());
        assert_eq!(result.into_response().status(), StatusCode::BAD_REQUEST);

        let mut request = admission_request(None);
        request.model = "anthropic/claude-opus-5".into();
        let result = send_chat_message_inner(
            state.clone(),
            test_model_access(&state).await,
            MacroUserIdStr::parse_from_str(ADMISSION_TEST_USER).unwrap(),
            BearerToken(String::new()),
            request,
        )
        .await
        .unwrap_err();
        assert_eq!(result.status, Some(StatusCode::FORBIDDEN));
        assert!(result.code.is_none());
        assert!(admission.calls.lock().unwrap().is_empty());
    }
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn disabled_admission_allows_authorized_request_to_reach_chat_creation(pool: sqlx::PgPool) {
    let ctx = test_api_context(pool.clone()).await;
    let model_access = test_model_access(&ctx).await;
    let mut state = (*ctx).clone();
    state.ai_admission = Arc::new(ai_billing::BillingAdmissionService::new(
        ctx.ai_billing.clone(),
        ai_usage::AiUsageEnforcement::default(),
    ));
    // Closed billing storage must not block disabled admission. Execution then
    // stops at chat creation without starting real AI work.
    pool.close().await;
    let error = send_chat_message_inner(
        state,
        model_access,
        MacroUserIdStr::parse_from_str(ADMISSION_TEST_USER).unwrap(),
        BearerToken(String::new()),
        admission_request(None),
    )
    .await
    .unwrap_err();
    assert_eq!(error.error, "Failed to create chat");
    assert!(error.code.is_none());
}

/// A scoped hidden session's chat runs no tools: asking for any is refused
/// before admission, and a tool-free chat goes on to admission as before.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_scoped_session_chats_without_tools(pool: sqlx::PgPool) {
    use agent_correlation::context::{Attribution, scope_attribution};
    use agent_correlation::scope::SessionScope;

    let ctx = test_api_context(pool).await;
    let send = |scope: SessionScope, toolset: ToolSet| {
        let admission = TestAdmission::rejecting(ai_billing::AiAdmissionError::Unavailable);
        let mut state = (*ctx).clone();
        state.ai_admission = admission.clone();
        let attribution = Attribution {
            correlation_id: Some(uuid::Uuid::now_v7()),
            session_id: Some(uuid::Uuid::now_v7()),
            scope: Some(scope),
            ..Attribution::default()
        };
        let request = HttpSendChatMessageRequest {
            toolset,
            ..admission_request(None)
        };
        async move {
            let model_access = test_model_access(&state).await;
            let error = scope_attribution(
                attribution,
                send_chat_message_inner(
                    state,
                    model_access,
                    MacroUserIdStr::parse_from_str(ADMISSION_TEST_USER).unwrap(),
                    BearerToken(String::new()),
                    request,
                ),
            )
            .await
            .unwrap_err();
            (error, admission.calls.lock().unwrap().len())
        }
    };
    for scope in [SessionScope::Generation, SessionScope::NoSend] {
        let (error, admitted) = send(scope, ToolSet::All).await;
        assert_eq!(error.status, Some(StatusCode::FORBIDDEN), "{scope:?}");
        assert_eq!(admitted, 0, "{scope:?}");
    }
    let (error, admitted) = send(SessionScope::NoSend, ToolSet::None).await;
    assert_eq!(
        error.status,
        Some(admission_status(ai_billing::AiAdmissionError::Unavailable))
    );
    assert_eq!(admitted, 1);
}

#[test]
fn send_chat_message_request_accepts_arbitrary_model_string() {
    let request: HttpSendChatMessageRequest = serde_json::from_value(serde_json::json!({
        "content": "hello",
        "model": "custom-provider/custom-model",
    }))
    .unwrap();

    assert_eq!(request.model, "custom-provider/custom-model");
}

fn text(s: &str) -> AssistantMessagePart {
    AssistantMessagePart::Text { text: s.into() }
}
fn call(id: &str) -> AssistantMessagePart {
    AssistantMessagePart::ToolCall {
        name: "t".into(),
        json: serde_json::json!({}),
        id: id.into(),
    }
}
fn resp(id: &str) -> AssistantMessagePart {
    AssistantMessagePart::ToolCallResponseJson {
        name: "t".into(),
        json: serde_json::json!({}),
        id: id.into(),
    }
}
fn cancelled_err(id: &str) -> AssistantMessagePart {
    AssistantMessagePart::ToolCallErr {
        name: "t".into(),
        id: id.into(),
        description: "cancelled".to_string(),
    }
}

#[test]
fn noop_when_no_tool_calls() {
    let parts = vec![text("a"), text("b")];
    assert_eq!(resolve_pending_tool_calls(parts.clone()), parts);
}

#[test]
fn noop_when_all_tool_calls_resolved() {
    let parts = vec![text("a"), call("1"), resp("1"), text("b")];
    assert_eq!(resolve_pending_tool_calls(parts.clone()), parts);
}

#[test]
fn inserts_cancelled_err_after_trailing_unmatched_call() {
    let parts = vec![text("a"), call("1")];
    let out = resolve_pending_tool_calls(parts);
    assert_eq!(out, vec![text("a"), call("1"), cancelled_err("1")]);
}

#[test]
fn inserts_cancelled_err_immediately_after_unmatched_call() {
    let parts = vec![text("a"), call("1"), text("b")];
    let out = resolve_pending_tool_calls(parts);
    assert_eq!(
        out,
        vec![text("a"), call("1"), cancelled_err("1"), text("b")]
    );
}

#[test]
fn leaves_resolved_calls_alone_resolves_pending_ones() {
    let parts = vec![
        text("a"),
        call("1"),
        resp("1"),
        text("b"),
        call("2"),
        text("c"),
    ];
    let out = resolve_pending_tool_calls(parts);
    assert_eq!(
        out,
        vec![
            text("a"),
            call("1"),
            resp("1"),
            text("b"),
            call("2"),
            cancelled_err("2"),
            text("c"),
        ]
    );
}

#[test]
fn resolves_multiple_unmatched_calls() {
    let parts = vec![call("1"), text("x"), call("2")];
    let out = resolve_pending_tool_calls(parts);
    assert_eq!(
        out,
        vec![
            call("1"),
            cancelled_err("1"),
            text("x"),
            call("2"),
            cancelled_err("2"),
        ]
    );
}

#[test]
fn empty_input_stays_empty() {
    assert!(resolve_pending_tool_calls(vec![]).is_empty());
}

#[test]
fn turn_context_goes_on_the_newest_user_message_only() {
    let mut messages = vec![
        ChatMessage {
            role: agent::types::Role::User,
            content: ChatMessageContent::Text("earlier".to_owned()),
            attachments: None,
        },
        ChatMessage {
            role: agent::types::Role::User,
            content: ChatMessageContent::Text("what's next?".to_owned()),
            attachments: None,
        },
    ];
    prepend_turn_context(&mut messages, "The current date is: today");

    let ChatMessageContent::Text(earlier) = &messages[0].content else {
        panic!("earlier message is text");
    };
    assert_eq!(earlier, "earlier");
    let ChatMessageContent::Text(newest) = &messages[1].content else {
        panic!("newest message is text");
    };
    assert_eq!(
        newest,
        "<context>\nThe current date is: today\n</context>\n\nwhat's next?"
    );
}

/// The tool-use prompt is the cached block every chat shares: nothing about
/// the sender, the chat or the time is in it, so two people's first messages
/// read it back instead of writing it again.
#[test]
fn chats_of_different_people_share_the_tool_use_block() {
    let tools_prompt = "# Tool Use\nUse tools.";
    let first = chat_system_prompt(&tools_prompt, Some("prefers Rust"));
    let second = chat_system_prompt(&tools_prompt, Some("works in sales"));
    let none = chat_system_prompt(&tools_prompt, None);

    let shared = Some("# Tool Use\nUse tools.\n");
    assert_eq!(first.shared(), shared);
    assert_eq!(second.shared(), shared);
    assert_eq!(none.shared(), shared);
    assert_eq!(
        first.rest(),
        "\n\n<user_memory>\nprefers Rust\n</user_memory>"
    );
    assert_eq!(none.rest(), "");
}

/// Providers without a split cache receive the two parts joined; that text
/// is what the chat sent before the prompt was split.
#[test]
fn the_joined_chat_prompt_is_the_text_sent_before_the_split() {
    let tools_prompt = "# Tool Use\nUse tools.";
    assert_eq!(
        chat_system_prompt(&tools_prompt, Some("prefers Rust")).to_string(),
        "# Tool Use\nUse tools.\n\n\n<user_memory>\nprefers Rust\n</user_memory>"
    );
    assert_eq!(
        chat_system_prompt(&tools_prompt, None).to_string(),
        "# Tool Use\nUse tools.\n"
    );
}

/// The real tool-use prompt holds no clock: built twice, it is the same
/// bytes, so the cached block does not change between chats.
#[test]
fn the_real_tool_use_block_is_the_same_on_every_build() {
    let first = ai_tools::tools_for(ai_tools::AiHost::Chat);
    let second = ai_tools::tools_for(ai_tools::AiHost::Chat);
    assert_eq!(
        chat_system_prompt(&*first.prompt, Some("a")).shared(),
        chat_system_prompt(&*second.prompt, Some("b")).shared(),
    );
}
