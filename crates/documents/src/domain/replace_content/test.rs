use super::*;
use entity_access::domain::models::{Entity, EntityPermission, EntityType};
use macro_user_id::user_id::MacroUserIdStr;
use models_permissions::share_permission::access_level::AccessLevel;
use std::sync::Mutex;

const DOCUMENT: &str = "019fd3b9-3c6c-7c05-89c2-a27f0121813c";

fn receipt() -> EntityAccessReceipt<EditAccessLevel> {
    EntityAccessReceipt::try_new_authenticated_user(
        MacroUserIdStr::try_from("macro|writer@macro.com".to_owned()).unwrap(),
        Entity {
            entity_id: DOCUMENT.to_owned(),
            entity_type: EntityType::Document,
        },
        EntityPermission::AccessLevel {
            access_level: AccessLevel::Edit,
        },
    )
    .unwrap()
}

fn token() -> DocumentPermissionToken {
    "edit-grant".to_owned().into()
}

/// A live document whose revision moves on by itself `concurrent_edits`
/// times, as if others were typing, before a commit can land.
struct FakeStore {
    revision: Mutex<u8>,
    concurrent_edits: Mutex<u8>,
    commits: Mutex<Vec<(Vec<u8>, Vec<u8>)>>,
}

impl FakeStore {
    fn new(concurrent_edits: u8) -> Self {
        Self {
            revision: Mutex::new(1),
            concurrent_edits: Mutex::new(concurrent_edits),
            commits: Mutex::new(Vec::new()),
        }
    }
}

impl LiveDocumentStore for FakeStore {
    async fn read(
        &self,
        document_id: &str,
        _token: &DocumentPermissionToken,
    ) -> anyhow::Result<LiveDocumentState> {
        assert_eq!(document_id, DOCUMENT);
        let revision = *self.revision.lock().unwrap();
        Ok(LiveDocumentState {
            snapshot: vec![b's', revision],
            revision: vec![revision],
        })
    }

    async fn commit(
        &self,
        _document_id: &str,
        _token: &DocumentPermissionToken,
        expected_revision: &[u8],
        update: &[u8],
    ) -> anyhow::Result<LiveCommit> {
        let mut revision = self.revision.lock().unwrap();
        let mut concurrent = self.concurrent_edits.lock().unwrap();
        if *concurrent > 0 {
            *concurrent -= 1;
            *revision += 1;
        }
        if expected_revision != [*revision] {
            return Ok(LiveCommit::Conflict);
        }
        self.commits
            .lock()
            .unwrap()
            .push((expected_revision.to_vec(), update.to_vec()));
        *revision += 1;
        Ok(LiveCommit::Applied)
    }
}

/// The update names the base it was computed from, so a test can see that
/// a commit carried an update built from the state it was checked against.
struct EchoReplacement;

impl MarkdownReplacement for EchoReplacement {
    async fn replacement_update(&self, base: &[u8], markdown: &str) -> anyhow::Result<Vec<u8>> {
        let mut update = base.to_vec();
        update.extend_from_slice(markdown.as_bytes());
        Ok(update)
    }
}

#[tokio::test]
async fn a_quiet_document_is_replaced_in_one_commit() {
    let store = FakeStore::new(0);

    replace_markdown(&store, &EchoReplacement, &receipt(), &token(), "# New")
        .await
        .unwrap();

    let commits = store.commits.lock().unwrap();
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].0, vec![1]);
    assert_eq!(commits[0].1, b"s\x01# New".to_vec());
}

#[tokio::test]
async fn a_concurrent_edit_is_reread_and_never_overwritten_blindly() {
    let store = FakeStore::new(1);

    replace_markdown(&store, &EchoReplacement, &receipt(), &token(), "# New")
        .await
        .unwrap();

    // The landed update was computed from the state after the other edit.
    let commits = store.commits.lock().unwrap();
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].0, vec![2]);
    assert_eq!(commits[0].1, b"s\x02# New".to_vec());
}

#[tokio::test]
async fn a_document_that_never_settles_is_left_untouched() {
    let store = FakeStore::new(u8::MAX);

    let error = replace_markdown(&store, &EchoReplacement, &receipt(), &token(), "# New")
        .await
        .unwrap_err();

    assert!(matches!(error, ReplaceContentError::KeptChanging));
    assert!(store.commits.lock().unwrap().is_empty());
}
