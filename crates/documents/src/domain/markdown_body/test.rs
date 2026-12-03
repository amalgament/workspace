use super::*;
use crate::domain::permission_token::decode_permission_token;
use crate::domain::ports::editing::MockEditingWorkerService;
use entity_access::domain::models::{Entity, EntityPermission, EntityType};
use macro_user_id::user_id::MacroUserIdStr;
use model_owner::Owner;

/// Storage reads that fail the test if made, for paths that must use the worker.
struct NoStoredReads;

impl StoredMarkdownReader for NoStoredReads {
    async fn revision(
        &self,
        _document_id: &str,
        _token: &DocumentPermissionToken,
    ) -> anyhow::Result<Vec<u8>> {
        panic!("unexpected stored revision read")
    }

    async fn markdown(&self, _document_id: &str) -> anyhow::Result<String> {
        panic!("unexpected stored markdown read")
    }
}

/// The body and revision bytes a document holds in storage.
struct StoredBody {
    revision: Vec<u8>,
    markdown: &'static str,
}

impl StoredMarkdownReader for StoredBody {
    async fn revision(
        &self,
        document_id: &str,
        token: &DocumentPermissionToken,
    ) -> anyhow::Result<Vec<u8>> {
        assert_eq!(document_id, DOCUMENT);
        let claims = decode_permission_token(token, SECRET).unwrap();
        assert_eq!(claims.access_level, AccessLevel::View);
        Ok(self.revision.clone())
    }

    async fn markdown(&self, document_id: &str) -> anyhow::Result<String> {
        assert_eq!(document_id, DOCUMENT);
        Ok(self.markdown.to_string())
    }
}

const DOCUMENT: &str = "019fd3b9-3c6c-7c05-89c2-a27f0121813b";
const SECRET: &str = "document-markdown-secret";

fn document(file_type: &str) -> DocumentBasic {
    DocumentBasic {
        document_id: DOCUMENT.into(),
        document_name: "Notes".into(),
        owner: Owner::from_principal_str("macro|editor@example.com").unwrap(),
        file_type: Some(file_type.into()),
        sub_type: None,
        branched_from_id: None,
        branched_from_version_id: None,
        document_family_id: None,
        project_id: None,
        deleted_at: None,
    }
}

fn user() -> MacroUserIdStr<'static> {
    "macro|editor@example.com".to_owned().try_into().unwrap()
}

fn entity() -> Entity {
    Entity {
        entity_id: DOCUMENT.into(),
        entity_type: EntityType::Document,
    }
}

fn view_receipt() -> EntityAccessReceipt<ViewAccessLevel> {
    EntityAccessReceipt::try_new_authenticated_user(
        user(),
        entity(),
        EntityPermission::AccessLevel {
            access_level: AccessLevel::View,
        },
    )
    .unwrap()
}

fn edit_receipt() -> EntityAccessReceipt<EditAccessLevel> {
    EntityAccessReceipt::try_new_authenticated_user(
        user(),
        entity(),
        EntityPermission::AccessLevel {
            access_level: AccessLevel::Edit,
        },
    )
    .unwrap()
}

#[tokio::test]
async fn read_returns_the_body_with_a_view_token_for_the_caller() {
    let mut worker = MockEditingWorkerService::new();
    worker
        .expect_read_markdown()
        .times(1)
        .returning(|document_id, token| {
            assert_eq!(document_id, DOCUMENT);
            let claims = decode_permission_token(token, SECRET).unwrap();
            assert_eq!(
                claims.user_id.map(|user| user.as_ref().to_string()),
                Some("macro|editor@example.com".to_string())
            );
            assert_eq!(claims.access_level, AccessLevel::View);
            Box::pin(async {
                Ok(DocumentMarkdown {
                    markdown: "# Plan\n\nShip the beta.".to_string(),
                    revision: "AQID".to_string(),
                })
            })
        });

    let read = read_markdown(
        &worker,
        &NoStoredReads,
        AiEditingMode::Full,
        SECRET,
        view_receipt(),
        &document("md"),
    )
    .await
    .unwrap();

    assert_eq!(
        read,
        DocumentMarkdown {
            markdown: "# Plan\n\nShip the beta.".to_string(),
            revision: "AQID".to_string(),
        }
    );
}

#[tokio::test]
async fn write_sends_the_expected_revision_with_an_edit_token() {
    let mut worker = MockEditingWorkerService::new();
    worker.expect_write_markdown().times(1).returning(
        |document_id, token, expected_revision, markdown| {
            assert_eq!(document_id, DOCUMENT);
            let claims = decode_permission_token(token, SECRET).unwrap();
            assert_eq!(claims.access_level, AccessLevel::Edit);
            assert_eq!(expected_revision, "AQID");
            assert_eq!(markdown, "# Plan\n\nShip the beta on Friday.");
            Box::pin(async {
                Ok(MarkdownWrite::Written(DocumentMarkdownWritten {
                    revision: "AQIE".to_string(),
                    changed: true,
                }))
            })
        },
    );

    let written = write_markdown(
        &worker,
        AiEditingMode::Full,
        SECRET,
        edit_receipt(),
        &document("md"),
        "AQID",
        "# Plan\n\nShip the beta on Friday.",
    )
    .await
    .unwrap();

    assert_eq!(
        written,
        DocumentMarkdownWritten {
            revision: "AQIE".to_string(),
            changed: true,
        }
    );
}

#[tokio::test]
async fn write_reports_a_document_changed_since_the_read_as_a_conflict() {
    let mut worker = MockEditingWorkerService::new();
    worker
        .expect_write_markdown()
        .times(1)
        .returning(|_, _, _, _| Box::pin(async { Ok(MarkdownWrite::Conflict) }));

    let conflict = write_markdown(
        &worker,
        AiEditingMode::Full,
        SECRET,
        edit_receipt(),
        &document("md"),
        "AQID",
        "Ship the release.",
    )
    .await;

    assert!(matches!(conflict, Err(DocumentMarkdownError::Conflict)));
}

#[tokio::test]
async fn documents_that_are_not_markdown_and_empty_revisions_never_reach_the_worker() {
    let mut worker = MockEditingWorkerService::new();
    worker.expect_read_markdown().never();
    worker.expect_write_markdown().never();

    let not_markdown_read = read_markdown(
        &worker,
        &NoStoredReads,
        AiEditingMode::Full,
        SECRET,
        view_receipt(),
        &document("docx"),
    )
    .await;
    let not_markdown_write = write_markdown(
        &worker,
        AiEditingMode::Full,
        SECRET,
        edit_receipt(),
        &document("docx"),
        "AQID",
        "Ship it.",
    )
    .await;
    let empty_revision = write_markdown(
        &worker,
        AiEditingMode::Full,
        SECRET,
        edit_receipt(),
        &document("md"),
        "",
        "Ship it.",
    )
    .await;

    assert!(matches!(
        not_markdown_read,
        Err(DocumentMarkdownError::Document(DocumentError::BadRequest(
            _
        )))
    ));
    assert!(matches!(
        not_markdown_write,
        Err(DocumentMarkdownError::Document(DocumentError::BadRequest(
            _
        )))
    ));
    assert!(matches!(
        empty_revision,
        Err(DocumentMarkdownError::Document(DocumentError::BadRequest(
            _
        )))
    ));
}

#[tokio::test]
async fn with_the_worker_off_a_read_returns_the_stored_body_and_revision_without_it() {
    let mut worker = MockEditingWorkerService::new();
    worker.expect_read_markdown().never();
    let stored = StoredBody {
        revision: vec![1, 2, 3],
        markdown: "# Plan\n\nShip the beta.",
    };

    let read = read_markdown(
        &worker,
        &stored,
        AiEditingMode::Off,
        SECRET,
        view_receipt(),
        &document("md"),
    )
    .await
    .unwrap();

    assert_eq!(
        read,
        DocumentMarkdown {
            markdown: "# Plan\n\nShip the beta.".to_string(),
            // Standard base64, as sync-service and the worker encode it.
            revision: "AQID".to_string(),
        }
    );
}

#[tokio::test]
async fn with_the_worker_mechanical_a_read_still_goes_through_the_worker() {
    let mut worker = MockEditingWorkerService::new();
    worker.expect_read_markdown().times(1).returning(|_, _| {
        Box::pin(async {
            Ok(DocumentMarkdown {
                markdown: "Ship it.".to_string(),
                revision: "AQID".to_string(),
            })
        })
    });

    let read = read_markdown(
        &worker,
        &NoStoredReads,
        AiEditingMode::Mechanical,
        SECRET,
        view_receipt(),
        &document("md"),
    )
    .await
    .unwrap();

    assert_eq!(read.revision, "AQID");
}

#[tokio::test]
async fn with_the_worker_off_a_stored_read_failure_is_a_read_failure() {
    struct Failing;
    impl StoredMarkdownReader for Failing {
        async fn revision(
            &self,
            _document_id: &str,
            _token: &DocumentPermissionToken,
        ) -> anyhow::Result<Vec<u8>> {
            anyhow::bail!("sync-service unreachable")
        }
        async fn markdown(&self, _document_id: &str) -> anyhow::Result<String> {
            panic!("the body is read only after the revision")
        }
    }
    let worker = MockEditingWorkerService::new();

    let read = read_markdown(
        &worker,
        &Failing,
        AiEditingMode::Off,
        SECRET,
        view_receipt(),
        &document("md"),
    )
    .await;

    assert!(matches!(read, Err(DocumentMarkdownError::ReadFailed(_))));
}

#[tokio::test]
async fn with_the_worker_off_a_write_is_refused_as_off_without_reaching_it() {
    let mut worker = MockEditingWorkerService::new();
    worker.expect_write_markdown().never();

    let write = write_markdown(
        &worker,
        AiEditingMode::Off,
        SECRET,
        edit_receipt(),
        &document("md"),
        "AQID",
        "Ship it.",
    )
    .await;

    assert!(matches!(write, Err(DocumentMarkdownError::WriterOff)));
}
