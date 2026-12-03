use super::*;
use crate::domain::service::test::{FakeArtifacts, FakeGit, FakeRepo, FakeScanner};

struct Team(Option<Uuid>);
#[async_trait]
impl ToolTeamLookup for Team {
    async fn caller_team(
        &self,
        _: &macro_user_id::user_id::MacroUserIdStr<'_>,
    ) -> Result<Option<Uuid>, CodeProjectError> {
        Ok(self.0)
    }
}

#[tokio::test]
async fn non_member_cannot_list_projects() {
    let service = Arc::new(CodeProjectService::new(
        Arc::new(FakeRepo::default()),
        Arc::new(FakeArtifacts::default()),
        Arc::new(FakeGit::default()),
        Arc::new(FakeScanner),
        "test".into(),
    ));
    let context = ProjectToolContext::<_, AgentProjects>::unwired(Arc::new(Team(None)));
    let context = ProjectToolContext {
        service: Some(service),
        ..context
    };
    let request = RequestContext::new(
        macro_user_id::user_id::MacroUserIdStr::parse_from_str("macro|test@example.com").unwrap(),
    );
    let error = ListCodeProjects { kind: None }
        .call(ServiceContext(context), request)
        .await
        .unwrap_err();
    assert_eq!(error.description, "project not found");
}

#[tokio::test]
async fn stale_write_returns_head_and_size_cap_is_enforced() {
    let team = Uuid::new_v4();
    let service = Arc::new(CodeProjectService::new(
        Arc::new(FakeRepo::default()),
        Arc::new(FakeArtifacts::default()),
        Arc::new(FakeGit::default()),
        Arc::new(FakeScanner),
        "test".into(),
    ));
    let context = ProjectToolContext::<_, AgentProjects>::unwired(Arc::new(Team(Some(team))));
    let context = ProjectToolContext {
        service: Some(service),
        ..context
    };
    let request = RequestContext::new(
        macro_user_id::user_id::MacroUserIdStr::parse_from_str("macro|test@example.com").unwrap(),
    );
    let created = CreateCodeProject {
        kind: "worker".into(),
        name: "Test".into(),
        template: None,
    }
    .call(ServiceContext(context.clone()), request.clone())
    .await
    .unwrap();
    let id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();
    let head = created["head_sha"].as_str().unwrap();
    let stale = WriteFiles {
        project: id,
        base_sha: "old".into(),
        branch: None,
        changes: vec![Change {
            path: "README.md".into(),
            content: Some("edit".into()),
            delete: None,
            encoding: None,
        }],
        message: "edit".into(),
    }
    .call(ServiceContext(context.clone()), request.clone())
    .await
    .unwrap_err();
    assert!(stale.description.contains(head));
    let capped = WriteFiles {
        project: id,
        base_sha: head.into(),
        branch: None,
        changes: vec![Change {
            path: "README.md".into(),
            content: Some("x".repeat(crate::domain::models::MAX_FILE_BYTES + 1)),
            delete: None,
            encoding: None,
        }],
        message: "large edit".into(),
    }
    .call(ServiceContext(context), request)
    .await
    .unwrap_err();
    assert!(capped.description.contains("file size"));
}

#[tokio::test]
async fn tools_say_so_when_projects_are_off() {
    let context =
        ProjectToolContext::<_, McpProjects>::unwired(Arc::new(Team(Some(Uuid::now_v7()))));
    let request = RequestContext::new(
        macro_user_id::user_id::MacroUserIdStr::parse_from_str("macro|test@example.com").unwrap(),
    );
    let error = ListCodeProjects { kind: None }
        .call(ServiceContext(context), request)
        .await
        .unwrap_err();
    assert_eq!(error.description, "Code projects are not turned on here");
}

#[test]
fn reads_are_read_only_and_changes_to_existing_code_are_destructive() {
    use ai_toolset::ToolKind;
    assert_eq!(
        <ListCodeProjects as ToolAnnotated>::ANNOTATIONS.kind,
        ToolKind::ReadOnly
    );
    assert_eq!(
        <ReadFiles as ToolAnnotated>::ANNOTATIONS.kind,
        ToolKind::ReadOnly
    );
    assert_eq!(
        <CreateCodeProject as ToolAnnotated>::ANNOTATIONS.kind,
        ToolKind::Additive
    );
    for kind in [
        <WriteFiles as ToolAnnotated>::ANNOTATIONS.kind,
        <RestoreProject as ToolAnnotated>::ANNOTATIONS.kind,
        <MergeDraft as ToolAnnotated>::ANNOTATIONS.kind,
        <DropDraft as ToolAnnotated>::ANNOTATIONS.kind,
    ] {
        assert_eq!(kind, ToolKind::Destructive);
    }
}

#[tokio::test]
async fn a_write_that_cannot_run_tells_the_agent_why_and_a_fix_clears_it() {
    use crate::domain::service::test::materialize::Runtime;
    use crate::domain::service::test::real_git_service;
    let team = Uuid::new_v4();
    let (_directory, _repo, service, _remote) = real_git_service(None).await;
    let service = Arc::new(service.with_worker_runtime(Arc::new(Runtime::default())));
    let context = ProjectToolContext::<_, AgentProjects>::unwired(Arc::new(Team(Some(team))))
        .with_service(Some(service));
    let request = RequestContext::new(
        macro_user_id::user_id::MacroUserIdStr::parse_from_str("macro|test@example.com").unwrap(),
    );
    let created = CreateCodeProject {
        kind: "worker".into(),
        name: "Sorter".into(),
        template: None,
    }
    .call(ServiceContext(context.clone()), request.clone())
    .await
    .unwrap();
    // The new project already runs: its worker comes back with it.
    let worker = created["workerId"].as_str().unwrap().to_owned();
    assert!(created.get("cantRunReason").is_none());
    let id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();
    let write = |base: String, main: &str| WriteFiles {
        project: id,
        base_sha: base,
        branch: None,
        changes: vec![Change {
            path: "src/main.js".into(),
            content: Some(main.into()),
            delete: None,
            encoding: None,
        }],
        message: "edit".into(),
    };
    let broken = write(
        created["head_sha"].as_str().unwrap().into(),
        "import pad from 'left-pad';\nexport async function main() { return pad; }\n",
    )
    .call(ServiceContext(context.clone()), request.clone())
    .await
    .unwrap();
    // Saved, with the reason, and the worker it still runs as.
    let sha = broken["sha"].as_str().unwrap().to_owned();
    assert_eq!(broken["runs"], json!(false));
    assert_eq!(broken["workerId"], json!(worker));
    let reason = broken["cantRunReason"].as_str().unwrap();
    assert!(
        reason.starts_with("This version can't run yet: In src/main.js: it imports \"left-pad\""),
        "{reason}"
    );
    let fixed = write(sha, "export async function main() { return 1; }\n")
        .call(ServiceContext(context.clone()), request.clone())
        .await
        .unwrap();
    assert_eq!(fixed["runs"], json!(true));
    assert!(fixed.get("cantRunReason").is_none());
}

#[test]
fn the_tools_teach_what_a_worker_project_may_import() {
    let schema = serde_json::to_string(&schemars::schema_for!(WriteFiles)).unwrap();
    for needle in [
        "amalgament.json",
        "cantRunReason",
        "import()",
        "64 KiB",
        "new approval",
    ] {
        assert!(schema.contains(needle), "{needle}");
    }
}
