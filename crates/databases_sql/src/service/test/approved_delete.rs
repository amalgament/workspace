//! A delete a person approves is previewed first and then removes exactly
//! the rows they approved, or nothing.

use std::collections::HashMap;

use databases::domain::models::TableVersion;
use models_databases::{DatabaseOp, OpResult, RowsChange, RowsResult};

use super::*;
use crate::service::{DeletePreview, SqlError, SqlRequest};

fn delete_sam() -> SqlRequest {
    SqlRequest {
        sql: "DELETE FROM \"Offsite\".\"Guests\" WHERE \"Name\" = 'Sam'".into(),
        scope: Some(OFFSITE),
        base_versions: HashMap::new(),
    }
}

#[tokio::test]
async fn a_preview_names_the_rows_and_deletes_nothing() {
    let world = world();
    let preview = sql(&world)
        .preview_delete(agent_for(OWNER), delete_sam())
        .await
        .expect("the owner may delete");
    assert_eq!(
        preview,
        Some(DeletePreview {
            table_id: GUESTS,
            table_name: "Guests".into(),
            rows: vec![SAM],
        })
    );
    assert!(world.lock().unwrap().applied.is_empty());

    // Not a row delete: nothing to bind.
    let update = SqlRequest {
        sql: "UPDATE \"Offsite\".\"Guests\" SET \"Status\" = 'Going' WHERE \"Name\" = 'Sam'"
            .into(),
        ..delete_sam()
    };
    assert_eq!(
        sql(&world)
            .preview_delete(agent_for(OWNER), update)
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn a_preview_refuses_a_viewer_who_cannot_delete() {
    let world = world();
    let error = sql(&world)
        .preview_delete(agent_for(VIEWER), delete_sam())
        .await
        .expect_err("a view grant does not delete");
    assert!(matches!(error, SqlError::TableReadOnly { .. }), "{error:?}");
}

#[tokio::test]
async fn an_approved_delete_removes_exactly_the_approved_rows() {
    let world = world();
    world
        .lock()
        .unwrap()
        .op_answers
        .push_back(Ok(vec![OpResult::Rows {
            table: GUESTS,
            table_version: TableVersion(2),
            change: RowsResult::Deleted { affected: 1 },
        }]));
    let outcome = sql(&world)
        .execute_approved_delete(agent_for(OWNER), delete_sam(), &[SAM])
        .await
        .expect("the approved rows are deleted");
    assert_eq!(outcome.changes_applied, 1);
    let applied = world.lock().unwrap().applied.clone();
    assert_eq!(applied.len(), 1);
    assert_eq!(
        applied[0].ops,
        vec![DatabaseOp::Rows {
            table: GUESTS,
            change: RowsChange::Delete { rows: vec![SAM] },
        }]
    );
}

#[tokio::test]
async fn an_approved_delete_that_now_matches_other_rows_deletes_nothing() {
    let world = world();
    // Approved for Maria and Sam, but the statement now matches Sam alone.
    let error = sql(&world)
        .execute_approved_delete(agent_for(OWNER), delete_sam(), &[MARIA, SAM])
        .await
        .expect_err("other rows than the approved ones");
    assert!(matches!(error, SqlError::DeleteRowsChanged), "{error:?}");
    assert!(world.lock().unwrap().applied.is_empty());

    // An approval for a delete never runs another statement.
    let update = SqlRequest {
        sql: "UPDATE \"Offsite\".\"Guests\" SET \"Status\" = 'Going' WHERE \"Name\" = 'Sam'"
            .into(),
        ..delete_sam()
    };
    let error = sql(&world)
        .execute_approved_delete(agent_for(OWNER), update, &[SAM])
        .await
        .expect_err("not a delete");
    assert!(matches!(error, SqlError::DeleteRowsChanged), "{error:?}");
    assert!(world.lock().unwrap().applied.is_empty());
}
