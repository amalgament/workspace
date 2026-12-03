use super::*;

#[test]
fn a_code_mode_program_or_an_agent_token_counts_as_an_agent_run() {
    let mut program = HeaderMap::new();
    program.insert(CODE_EXECUTION_HEADER, "1".parse().unwrap());
    let browser = HeaderMap::new();

    assert!(
        is_agent_run(CredentialAttribution::Person, &program),
        "a public MCP code-mode run"
    );
    assert!(
        is_agent_run(CredentialAttribution::Agent, &browser),
        "an agent-attributed token"
    );
    assert!(
        !is_agent_run(CredentialAttribution::Routine, &browser),
        "an owner routine step may still send and create"
    );
    assert!(
        !is_agent_run(CredentialAttribution::Person, &browser),
        "a person in the app"
    );
}

#[test]
fn every_program_counts_as_a_program_run() {
    let mut program = HeaderMap::new();
    program.insert(CODE_EXECUTION_HEADER, "1".parse().unwrap());
    let browser = HeaderMap::new();

    assert!(is_program_run(CredentialAttribution::Person, &program));
    assert!(is_program_run(CredentialAttribution::Agent, &browser));
    assert!(is_program_run(CredentialAttribution::Routine, &browser));
    assert!(!is_program_run(CredentialAttribution::Person, &browser));
}

/// Only a person in their own session, or the platform acting for them,
/// may reach people outside the workspace: an API key or API JWT with no
/// program attribution is not a person.
#[test]
fn only_a_human_session_may_reach_outside() {
    use crate::domain::models::CredentialOrigin;
    let user = |origin: CredentialOrigin, routine: bool| MacroUserAuthentication {
        origin,
        agent_id: None,
        agent_via: None,
        routine_id: routine.then(uuid::Uuid::now_v7),
        routine_run_id: None,
        macro_user_id: macro_user_id::user_id::MacroUserIdStr::try_from(
            "macro|person@example.com".to_owned(),
        )
        .expect("user id"),
        user_context: Default::default(),
    };
    let browser = HeaderMap::new();
    let mut program = HeaderMap::new();
    program.insert(CODE_EXECUTION_HEADER, "1".parse().unwrap());

    assert!(may_reach_outside(
        &user(CredentialOrigin::Session, false),
        false,
        &browser
    ));
    assert!(!may_reach_outside(
        &user(CredentialOrigin::Session, false),
        false,
        &program
    ));
    assert!(!may_reach_outside(
        &user(CredentialOrigin::UserApiKey, false),
        false,
        &browser
    ));
    assert!(!may_reach_outside(
        &user(CredentialOrigin::MacroApiJwt, false),
        false,
        &browser
    ));
    assert!(!may_reach_outside(
        &user(CredentialOrigin::MacroApiJwt, true),
        false,
        &browser
    ));
    // The platform acting for the person.
    assert!(may_reach_outside(
        &user(CredentialOrigin::MacroApiJwt, false),
        true,
        &browser
    ));
}
