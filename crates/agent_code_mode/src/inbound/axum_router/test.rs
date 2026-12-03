use super::*;

#[test]
fn an_unreachable_connected_app_is_a_bad_gateway_not_an_internal_error() {
    let response = CodeExecutionApiError(CodeModeError::ConnectedAppUnreachable).into_response();

    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
}

#[test]
fn an_agent_attributed_review_decision_is_forbidden() {
    let response = decode_user_decision(
        CredentialAttribution::Agent,
        &HeaderMap::new(),
        b"invalid JSON",
    )
    .err()
    .unwrap()
    .into_response();

    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[test]
fn a_code_execution_review_decision_is_forbidden_without_agent_attribution() {
    let headers = HeaderMap::from_iter([(
        axum::http::HeaderName::from_static(macro_authorization::CODE_EXECUTION_HEADER),
        axum::http::HeaderValue::from_static("execution"),
    )]);

    let response = decode_user_decision(CredentialAttribution::Person, &headers, b"invalid JSON")
        .err()
        .unwrap()
        .into_response();

    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[test]
fn a_person_can_decide_a_review() {
    let decision = decode_user_decision(
        CredentialAttribution::Person,
        &HeaderMap::new(),
        br#"{"action":"submit","revision":1,"items":[]}"#,
    );

    assert!(matches!(
        decision,
        Ok(ReviewDecision::Submit { revision: 1, .. })
    ));
}

#[test]
fn agent_runs_cannot_edit_submit_or_dismiss_a_review() {
    for body in [
        br#"{"action":"edit"}"#.as_slice(),
        br#"{"action":"submit","revision":1,"items":[]}"#.as_slice(),
        br#"{"action":"dismiss","revision":1,"items":[]}"#.as_slice(),
    ] {
        let response = decode_user_decision(CredentialAttribution::Agent, &HeaderMap::new(), body)
            .err()
            .unwrap()
            .into_response();

        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
}

/// A routine code step running as its owner signs `routine_id` and no
/// `agent_id`; the token alone must refuse its decision.
#[test]
fn a_routine_owner_token_cannot_decide_a_review_without_the_marker() {
    let routine_step = macro_authorization::MacroUserAuthentication {
        origin: macro_authorization::CredentialOrigin::MacroApiJwt,
        agent_id: None,
        agent_via: None,
        routine_id: Some(Uuid::from_u128(0x7001)),
        routine_run_id: None,
        macro_user_id: macro_user_id::user_id::MacroUserIdStr::try_from_email("owner@example.com")
            .unwrap(),
        user_context: Default::default(),
    };

    let response = decode_user_decision(
        routine_step.attribution(),
        &HeaderMap::new(),
        br#"{"action":"submit","revision":1,"items":[]}"#,
    )
    .err()
    .unwrap()
    .into_response();

    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

fn caller(
    origin: macro_authorization::CredentialOrigin,
    agent_id: Option<bot_id::BotId>,
) -> macro_authorization::MacroUserAuthentication {
    macro_authorization::MacroUserAuthentication {
        origin,
        agent_id,
        agent_via: None,
        routine_id: None,
        routine_run_id: None,
        macro_user_id: macro_user_id::user_id::MacroUserIdStr::try_from_email("owner@example.com")
            .unwrap(),
        user_context: Default::default(),
    }
}

/// Only a person's own session, with no agent behind it, is the credential
/// that approves a mapped import on its card.
#[test]
fn only_a_persons_own_session_is_a_person_session() {
    use macro_authorization::CredentialOrigin;

    assert_eq!(
        card_credential(&caller(CredentialOrigin::Session, None)),
        CardCredential::PersonSession
    );
    // A session token signed for an agent is the agent's, not the person's.
    assert_eq!(
        card_credential(&caller(
            CredentialOrigin::Session,
            Some(bot_id::BotId::new_from_uuid(Uuid::from_u128(0xB07)))
        )),
        CardCredential::Other
    );
    for origin in [
        CredentialOrigin::MacroApiJwt,
        CredentialOrigin::ScopedMacroApiJwt,
        CredentialOrigin::UserApiKey,
        CredentialOrigin::Bot,
        CredentialOrigin::Harness,
        CredentialOrigin::Internal,
    ] {
        assert_eq!(
            card_credential(&caller(origin.clone(), None)),
            CardCredential::Other,
            "{origin:?}"
        );
    }
}
