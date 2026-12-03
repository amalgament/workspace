use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use databases::domain::models::TableId;
use databases_sql::{DeletePreview, SqlRequest};
use held_approvals::domain::model::HeldAction;
use held_approvals::outbound::memory::MemoryHeldActions;
use macro_user_id::user_id::MacroUserIdStr;
use models_databases::RowId;
use serde_json::json;
use uuid::Uuid;

use super::*;

const TABLE: TableId = TableId::from_uuid(Uuid::from_u128(0x7a01));
const PAT_ROW: Uuid = Uuid::from_u128(0xe001);
const SAM_ROW: Uuid = Uuid::from_u128(0xe002);

/// Previews answer from a list the test changes between calls.
struct Rows(Mutex<Option<Vec<Uuid>>>);

#[async_trait]
impl DeletePreviews for Rows {
    async fn preview(
        &self,
        _user: &MacroUserIdStr<'static>,
        _request: SqlRequest,
    ) -> Result<Option<DeletePreview>, String> {
        Ok(self.0.lock().unwrap().clone().map(|rows| DeletePreview {
            table_id: TABLE,
            table_name: "Leads".into(),
            rows: rows.into_iter().map(RowId::from_uuid).collect(),
        }))
    }
}

#[derive(Default)]
struct Notices(Mutex<Vec<(Uuid, String)>>);

#[async_trait]
impl HeldNotices for Notices {
    async fn notify(&self, held: &HeldAction, link: &str) {
        self.0.lock().unwrap().push((held.id.0, link.to_owned()));
    }
}

fn user(email: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from(format!("macro|{email}")).unwrap()
}

fn delete_sql() -> serde_json::Value {
    json!({ "sql": "DELETE FROM Leads WHERE Name LIKE 'TEST%'", "databaseId": "0190b6d2-0000-7000-8000-000000000001" })
}

fn approvals(
    rows: Option<Vec<Uuid>>,
) -> (
    McpDeleteApprovals<Arc<MemoryHeldActions>>,
    Arc<MemoryHeldActions>,
    Arc<Rows>,
    Arc<Notices>,
) {
    let store = Arc::new(MemoryHeldActions::default());
    let previews = Arc::new(Rows(Mutex::new(rows)));
    let notices = Arc::new(Notices::default());
    (
        McpDeleteApprovals::new(
            Arc::clone(&store),
            previews.clone(),
            notices.clone(),
            "https://app.example.com/",
        ),
        store,
        previews,
        notices,
    )
}

fn held_id(admission: &DeleteAdmission) -> HeldActionId {
    let DeleteAdmission::Answer { details, .. } = admission else {
        panic!("not held: {admission:?}");
    };
    HeldActionId(serde_json::from_value(details["approvalId"].clone()).unwrap())
}

#[tokio::test]
async fn a_delete_waits_for_the_person_then_runs_once_for_exactly_its_rows() {
    let (approvals, _store, _previews, notices) = approvals(Some(vec![SAM_ROW, PAT_ROW]));
    let pat = user("pat@example.com");

    let first = approvals
        .admit(&pat, "QueryDatabase", &delete_sql(), Some("Claude".into()))
        .await;
    let DeleteAdmission::Answer { text, details } = &first else {
        panic!("held: {first:?}");
    };
    assert_eq!(details["status"], "waiting_for_approval");
    let id = held_id(&first);
    let link = format!("https://app.example.com/app/approvals/{id}");
    assert!(text.contains(&link), "{text}");
    assert!(text.contains("Nothing ran yet"), "{text}");
    assert!(text.contains("2 rows from Leads"), "{text}");
    assert_eq!(*notices.0.lock().unwrap(), vec![(id.0, link.clone())]);

    // Asking again before the person decided waits on the same hold,
    // without a second notice.
    let again = approvals
        .admit(&pat, "QueryDatabase", &delete_sql(), None)
        .await;
    assert_eq!(held_id(&again), id);
    assert_eq!(notices.0.lock().unwrap().len(), 1);

    let held = approvals.get(id, &pat).await.unwrap();
    assert_eq!(held.binding["rows"], json!([PAT_ROW, SAM_ROW]));
    approvals.decide(id, &pat, true).await.unwrap();

    let mut rows = vec![PAT_ROW, SAM_ROW];
    rows.sort_unstable();
    assert_eq!(
        approvals
            .admit(&pat, "QueryDatabase", &delete_sql(), None)
            .await,
        DeleteAdmission::RunRows(rows)
    );
    // Single use: the next identical call is held anew.
    let next = approvals
        .admit(&pat, "QueryDatabase", &delete_sql(), None)
        .await;
    assert_ne!(held_id(&next), id);
}

#[tokio::test]
async fn an_approval_is_for_its_person_and_its_rows_only() {
    let (approvals, _store, previews, _notices) = approvals(Some(vec![PAT_ROW]));
    let pat = user("pat@example.com");
    let sam = user("sam@example.com");
    let first = approvals
        .admit(&pat, "QueryDatabase", &delete_sql(), None)
        .await;
    let id = held_id(&first);
    assert!(matches!(
        approvals.decide(id, &sam, true).await,
        Err(HeldError::NotFound)
    ));
    approvals.decide(id, &pat, true).await.unwrap();

    // The same statement now matches another row: the approval does not
    // cover it, so it is held anew.
    *previews.0.lock().unwrap() = Some(vec![PAT_ROW, SAM_ROW]);
    let widened = approvals
        .admit(&pat, "QueryDatabase", &delete_sql(), None)
        .await;
    assert_ne!(held_id(&widened), id);
}

#[tokio::test]
async fn a_delete_that_matches_nothing_runs_bound_to_no_rows() {
    let (approvals, store, _previews, notices) = approvals(Some(vec![]));
    let pat = user("pat@example.com");
    assert_eq!(
        approvals
            .admit(&pat, "QueryDatabase", &delete_sql(), None)
            .await,
        DeleteAdmission::RunRows(Vec::new())
    );
    assert!(store.all().is_empty());
    assert!(notices.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_schema_delete_or_a_delete_tool_runs_as_called_once_approved() {
    let (approvals, _store, _previews, _notices) = approvals(None);
    let pat = user("pat@example.com");
    let drop = json!({ "sql": "DROP TABLE Leads" });
    let id = held_id(&approvals.admit(&pat, "QueryDatabase", &drop, None).await);
    approvals.decide(id, &pat, true).await.unwrap();
    assert_eq!(
        approvals.admit(&pat, "QueryDatabase", &drop, None).await,
        DeleteAdmission::RunTool
    );

    let trash = json!({ "entityId": "doc-1" });
    let id = held_id(&approvals.admit(&pat, "MoveToTrash", &trash, None).await);
    approvals.decide(id, &pat, false).await.unwrap();
    let declined = approvals.admit(&pat, "MoveToTrash", &trash, None).await;
    let DeleteAdmission::Answer { details, .. } = declined else {
        panic!("declined: not run");
    };
    assert_eq!(details["status"], "declined");
}
