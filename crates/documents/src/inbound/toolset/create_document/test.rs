use super::*;
use crate::domain::models::InitialLinkShare;
use crate::inbound::toolset::edit_document::test::{
    FakeDocumentService, FakeEditingWorker, request_context, tool_context,
};
use models_permissions::share_permission::LinkShareState;
use std::sync::{Arc, Mutex};

#[tokio::test]
async fn ai_created_markdown_has_no_link_share_during_creation() {
    let created = Arc::new(Mutex::new(Vec::new()));
    let context = tool_context(
        FakeDocumentService::new("md").with_created_link_share(created.clone()),
        FakeEditingWorker::default(),
    );
    let tool = CreateDocument {
        document_name: "Operations dashboard".into(),
        file_extension: "md".into(),
        file_content: "# Dashboard".into(),
        is_task: false,
        project_id: None,
    };

    assert_eq!(
        tool.call(context, request_context())
            .await
            .unwrap_err()
            .description,
        "creation stopped by test"
    );
    assert_eq!(
        *created.lock().unwrap(),
        vec![InitialLinkShare::Exact(LinkShareState::Off)]
    );
}

#[tokio::test]
async fn native_canvas_tool_rejects_legacy_payloads_before_creating_metadata() {
    for (file_content, is_task) in [(r#"{"version":2,"document":{}}"#, false), ("", true)] {
        let context = tool_context(
            FakeDocumentService::new("canvas"),
            FakeEditingWorker::default(),
        );
        let tool = CreateDocument {
            document_name: "Fresh Canvas".into(),
            file_extension: "canvas".into(),
            file_content: file_content.into(),
            is_task,
            project_id: None,
        };
        // The shared fake panics if creation or team lookup is reached.
        assert!(tool.call(context, request_context()).await.is_err());
    }
}
