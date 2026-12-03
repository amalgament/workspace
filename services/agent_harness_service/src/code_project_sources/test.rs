use super::*;

fn owner() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from_email("owner@macro.com").expect("a valid user id")
}

/// With code projects off here (never installed), a session has no project
/// to open on and its git gets nothing, without guessing at a fallback.
#[tokio::test]
async fn uninstalled_sources_answer_as_if_no_project_existed() {
    let sources = CodeProjectSources::default();
    let project = Uuid::now_v7();
    assert_eq!(
        CodeProjectWorkspaces::project(&sources, &owner(), project)
            .await
            .unwrap(),
        None
    );
    assert_eq!(sources.default_project(&owner()).await.unwrap(), None);
    assert!(matches!(
        sources.read_access(&owner(), project).await,
        Err(EgressError::CodeProjectUnavailable)
    ));
}
