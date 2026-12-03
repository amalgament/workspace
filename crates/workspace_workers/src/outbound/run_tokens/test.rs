use std::time::Duration;

use macro_auth::middleware::decode_jwt::{self, JwtValidationArgs};
use uuid::Uuid;

use super::*;

fn claims() -> RunClaims {
    RunClaims {
        run_id: Uuid::now_v7(),
        worker_id: Uuid::now_v7(),
        version: 3,
        team_id: Some(Uuid::now_v7()),
        user: "macro|alice@test.com".to_owned(),
        unattended: true,
        program: RunProgram::default(),
    }
}

#[test]
fn a_token_keeps_the_program_that_asked_for_the_run() {
    let tokens = ProcessRunTokens::new();
    let claims = RunClaims {
        program: RunProgram {
            agent: Some(bot_id::BotId::TEST_A),
            routine_id: Some(Uuid::now_v7()),
        },
        ..claims()
    };
    let token = tokens.mint(&claims, Duration::from_secs(60)).unwrap();
    assert_eq!(tokens.verify(&token).unwrap(), claims);
}

#[test]
fn a_token_verifies_on_the_process_that_minted_it() {
    let tokens = ProcessRunTokens::new();
    let claims = claims();
    let token = tokens.mint(&claims, Duration::from_secs(60)).unwrap();
    assert_eq!(tokens.verify(&token).unwrap(), claims);
}

#[test]
fn another_process_refuses_it() {
    let token = ProcessRunTokens::new()
        .mint(&claims(), Duration::from_secs(60))
        .unwrap();
    assert!(matches!(
        ProcessRunTokens::new().verify(&token),
        Err(RunTokenError::Invalid)
    ));
}

#[test]
fn an_expired_token_is_refused() {
    let tokens = ProcessRunTokens::new();
    let token = tokens.mint(&claims(), Duration::ZERO).unwrap();
    std::thread::sleep(Duration::from_millis(1_100));
    assert!(matches!(tokens.verify(&token), Err(RunTokenError::Expired)));
}

/// Every Macro service authenticates through this handler; a run token must
/// never pass it, so a later change that accepts any key id fails here.
#[test]
fn the_shared_macro_validator_refuses_a_run_token() {
    let token = ProcessRunTokens::new()
        .mint(&claims(), Duration::from_secs(60))
        .unwrap();
    assert!(decode_jwt::handler(&JwtValidationArgs::new_testing(), &token).is_err());
}
