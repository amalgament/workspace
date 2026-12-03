use super::*;
use model::document::DocumentBasic;
use model_owner::Owner;

const DOCUMENT: &str = "019fd3b9-3c6c-7c05-89c2-a27f01218141";

fn document(file_type: &str) -> DocumentBasic {
    DocumentBasic {
        document_id: DOCUMENT.to_string(),
        document_name: "Poster".to_string(),
        owner: Owner::from_principal_str("macro|owner@user.com").unwrap(),
        file_type: Some(file_type.to_string()),
        sub_type: None,
        branched_from_id: None,
        branched_from_version_id: None,
        document_family_id: None,
        project_id: None,
        deleted_at: None,
    }
}

#[test]
fn legacy_not_uploaded_is_pending() {
    assert_eq!(
        DocumentContent::from_legacy_uploaded(false, Some(FileType::Pdf)),
        DocumentContent {
            state: DocumentContentState::Pending,
            location: None,
        }
    );
}

#[test]
fn legacy_uploaded_markdown_location_is_unknown() {
    assert_eq!(
        DocumentContent::from_legacy_uploaded(true, Some(FileType::Md)),
        DocumentContent::ready(DocumentContentLocation::Unknown)
    );
}

#[test]
fn legacy_uploaded_non_markdown_uses_object_storage() {
    assert_eq!(
        DocumentContent::from_legacy_uploaded(true, Some(FileType::Pdf)),
        DocumentContent::ready(DocumentContentLocation::ObjectStorage)
    );
}

#[test]
fn photoshop_documents_point_to_the_photoshop_tool() {
    for file_type in ["psd", "psb"] {
        let context = photoshop_attachment_context(&document(file_type)).unwrap();
        assert!(context.contains("Use ReadPhotoshopDocument"), "{context}");
        assert!(context.contains(DOCUMENT), "{context}");
    }
    assert_eq!(photoshop_attachment_context(&document("png")), None);
    assert_eq!(photoshop_attachment_context(&document("ai")), None);
}

#[test]
fn illustrator_documents_point_to_the_illustrator_tool() {
    let context = illustrator_attachment_context(&document("ai")).unwrap();
    assert!(context.contains("Use ReadIllustratorDocument"), "{context}");
    assert!(context.contains(DOCUMENT), "{context}");
    assert_eq!(illustrator_attachment_context(&document("eps")), None);
    assert_eq!(illustrator_attachment_context(&document("psd")), None);
}

#[test]
fn only_stored_files_keep_a_current_sha() {
    let stored = DocumentContent::ready(DocumentContentLocation::ObjectStorage);
    assert!(stored.stored_sha_is_current(Some(FileType::Pdf)));
    // Collaborative documents change without a new stored version.
    assert!(!stored.stored_sha_is_current(Some(FileType::Md)));
    assert!(
        !DocumentContent::ready(DocumentContentLocation::SyncService)
            .stored_sha_is_current(Some(FileType::Spreadsheet))
    );
    assert!(
        !DocumentContent::ready(DocumentContentLocation::Unknown)
            .stored_sha_is_current(Some(FileType::Canvas))
    );
    assert!(
        !DocumentContent::ready(DocumentContentLocation::SyncService)
            .stored_sha_is_current(Some(FileType::Docx))
    );
}

mod ai_editing_states {
    //! Attachment context is put in front of the model for a mentioned or
    //! uploaded document. It may name only tools the deployment offers
    //! (`domain::editing_mode`).
    use super::*;
    use crate::domain::editing_mode::{AiEditingMode, with_ai_editing_mode};

    const WORKER_TOOLS: [&str; 12] = [
        "ApplyCanvasEdits",
        "CalculateSpreadsheet",
        "CommentOnText",
        "EditCanvas",
        "EditDocument",
        "EditForm",
        "EditSpreadsheet",
        "EditWordDocument",
        "ReadCanvas",
        "ReadSpreadsheet",
        "ReadWordDocument",
        "RenderCanvas",
    ];

    /// Every attachment context there is, for the kinds that have one.
    fn contexts() -> Vec<(&'static str, String)> {
        vec![
            (
                "spreadsheet",
                spreadsheet_attachment_context(&document("spreadsheet")).unwrap(),
            ),
            (
                "docx",
                word_document_attachment_context(&document("docx")).unwrap(),
            ),
            (
                "pptx",
                presentation_attachment_context(&document("pptx")).unwrap(),
            ),
            ("fig", design_attachment_context(&document("fig")).unwrap()),
            (
                "psd",
                photoshop_attachment_context(&document("psd")).unwrap(),
            ),
            (
                "ai",
                illustrator_attachment_context(&document("ai")).unwrap(),
            ),
        ]
    }

    #[test]
    fn off_names_no_tool_that_needs_the_editing_worker() {
        with_ai_editing_mode(AiEditingMode::Off, || {
            for (kind, context) in contexts() {
                for tool in WORKER_TOOLS {
                    assert!(!context.contains(tool), "{kind} names {tool}: {context}");
                }
            }
            let spreadsheet = spreadsheet_attachment_context(&document("spreadsheet")).unwrap();
            assert!(spreadsheet.contains("cannot be read or edited with tools"));
            assert!(spreadsheet.contains("say so plainly"));
            let word = word_document_attachment_context(&document("docx")).unwrap();
            assert!(word.contains("The text above is extracted from the uploaded file"));
            assert!(word.contains("Tools cannot edit this file here"));
        });
    }

    #[test]
    fn mechanical_keeps_the_worker_tools_and_names_no_model_edit_tool() {
        with_ai_editing_mode(AiEditingMode::Mechanical, || {
            for (kind, context) in contexts() {
                for tool in ["EditDocument", "EditCanvas"] {
                    assert!(!context.contains(tool), "{kind} names {tool}: {context}");
                }
            }
            let spreadsheet = spreadsheet_attachment_context(&document("spreadsheet")).unwrap();
            assert!(spreadsheet.contains("Use ReadSpreadsheet"));
            assert!(spreadsheet.contains("Do not use ReplaceDocumentContent or a file download"));
            let word = word_document_attachment_context(&document("docx")).unwrap();
            assert!(word.contains("Use ReadWordDocument"));
        });
    }

    #[test]
    fn full_is_the_upstream_text() {
        with_ai_editing_mode(AiEditingMode::Full, || {
            let spreadsheet = spreadsheet_attachment_context(&document("spreadsheet")).unwrap();
            assert!(spreadsheet.contains("Use ReadSpreadsheet"));
            assert!(spreadsheet.contains("Do not use EditDocument or a file download"));
            let word = word_document_attachment_context(&document("docx")).unwrap();
            assert!(word.contains("EditWordDocument"));
            assert!(word.contains("Do not use EditDocument for this file."));
            for (kind, context) in contexts() {
                assert!(context.contains("EditDocument"), "{kind}");
            }
        });
    }
}
