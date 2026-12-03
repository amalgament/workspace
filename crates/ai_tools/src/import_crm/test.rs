use crm::domain::pipelines::PipelineError;
use databases::domain::models::{DatabaseError, OpRefusal};
use models_databases::{TableId, TakenId};

use super::*;

fn refusal(taken: Option<TakenId>) -> WorkflowError {
    WorkflowError::Pipeline(PipelineError::Database(DatabaseError::InvalidOp(
        OpRefusal {
            op: 0,
            row: Some(0),
            column: None,
            taken,
            reason: "Stage has no option Won".into(),
        },
    )))
}

/// Only errors that prove nothing was written are refusals, so an import
/// may write again: refusals before the write, and an op the database
/// refused and rolled back. Everything else may follow a write.
#[test]
fn only_errors_that_wrote_nothing_are_refusals() {
    assert!(matches!(
        workflow_error(WorkflowError::Invalid("No such pipeline".into())),
        CrmWriteError::Refused(_)
    ));
    assert!(matches!(
        workflow_error(WorkflowError::NoTeam),
        CrmWriteError::Refused(_)
    ));
    assert!(matches!(
        workflow_error(WorkflowError::Pipeline(PipelineError::Invalid("bad op"))),
        CrmWriteError::Refused(_)
    ));
    assert!(matches!(
        workflow_error(refusal(None)),
        CrmWriteError::Refused(reason) if reason == "Stage has no option Won"
    ));
    assert!(matches!(
        workflow_error(refusal(Some(TakenId::Table(TableId::from_uuid(
            Uuid::nil()
        ))))),
        CrmWriteError::Failed(_)
    ));
    assert!(matches!(
        workflow_error(WorkflowError::Pipeline(PipelineError::Storage(
            rootcause::report!("connection reset").into()
        ))),
        CrmWriteError::Failed(_)
    ));
}
