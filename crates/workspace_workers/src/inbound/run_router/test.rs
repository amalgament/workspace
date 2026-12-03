//! Who a run started from the people-facing route acts as.

use bot_id::BotId;
use macro_user_id::user_id::MacroUserIdStr;
use model_user::UserContext;

use super::*;

fn person(origin: CredentialOrigin, agent_id: Option<BotId>) -> MacroUserAuthentication {
    MacroUserAuthentication {
        origin,
        agent_id,
        agent_via: None,
        routine_id: None,
        routine_run_id: None,
        macro_user_id: MacroUserIdStr::try_from("macro|alice@test.com".to_owned()).unwrap(),
        user_context: UserContext::default(),
    }
}

#[test]
fn only_a_signed_in_person_runs_as_the_caller() {
    let alice = person(CredentialOrigin::Session, None);
    assert_eq!(run_as(&alice), RunAs::Caller(alice.macro_user_id.clone()));
}

#[test]
fn every_other_credential_needs_the_exact_version_approved() {
    let away = [
        person(CredentialOrigin::Session, Some(BotId::TEST_A)),
        person(CredentialOrigin::MacroApiJwt, None),
        person(CredentialOrigin::MacroApiJwt, Some(BotId::TEST_A)),
        person(CredentialOrigin::UserApiKey, None),
        person(CredentialOrigin::Internal, None),
        person(CredentialOrigin::Bot, None),
        person(CredentialOrigin::Harness, None),
    ];
    for caller in away {
        assert_eq!(
            run_as(&caller),
            RunAs::UnattendedCaller(caller.macro_user_id.clone()),
            "{:?} with agent {:?}",
            caller.origin,
            caller.agent_id,
        );
    }
}

/// What `worker.rows.add` and `worker.rows.upsert` send is the program's
/// own `cells`: the object keyed by column id the reference shows, or the
/// list older programs send.
#[test]
fn a_run_writes_rows_with_cells_keyed_by_column_or_listed() {
    let column = Uuid::from_u128(0xc01);
    let keyed = serde_json::json!({
        "databaseId": Uuid::from_u128(1), "tableId": Uuid::from_u128(2), "keyColumnId": column,
        "cells": { (column.to_string()): {"type": "text", "value": "Ada"} },
    });
    let listed = serde_json::json!({
        "databaseId": Uuid::from_u128(1), "tableId": Uuid::from_u128(2), "keyColumnId": column,
        "cells": [{"column": column, "value": {"type": "text", "value": "Ada"}}],
    });
    for body in [keyed, listed] {
        let add: AddAppRow = serde_json::from_value(body.clone()).unwrap();
        let upsert: UpsertAppRow = serde_json::from_value(body).unwrap();
        assert_eq!(add.cells, upsert.cells);
        assert_eq!(add.cells.len(), 1);
        assert_eq!(*add.cells[0].column.as_uuid(), column);
    }
}
