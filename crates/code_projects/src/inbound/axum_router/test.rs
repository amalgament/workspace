use super::*;
use crate::domain::service::test::{FakeArtifacts, FakeGit, FakeRepo, FakeScanner};
use axum::{body::Body, http::Request};
use macro_authorization::{
    INTERNAL_API_KEY_HEADER, InternalAuthConfig, MacroAuthorizationServiceImpl, NoBotAuthorizer,
    NoUserApiKeyAuthorizer, NoopMacroAuthJwtValidator,
};
use tower::ServiceExt;

struct Team(Option<Uuid>);
#[async_trait]
impl ProjectTeamLookup for Team {
    async fn caller_team(&self, _: &MacroUserIdStr<'_>) -> Result<Option<Uuid>, CodeProjectError> {
        Ok(self.0)
    }
}

#[tokio::test]
async fn authentication_and_team_membership_gate_all_project_routes() {
    let auth = MacroAuthorizationServiceImpl::new(
        NoopMacroAuthJwtValidator,
        InternalAuthConfig {
            api_key: "internal-test-key".into(),
            default_user_id: Some("macro|test@example.com".into()),
        },
        NoBotAuthorizer,
        NoUserApiKeyAuthorizer,
    );
    let service = Arc::new(CodeProjectService::new(
        Arc::new(FakeRepo::default()),
        Arc::new(FakeArtifacts::default()),
        Arc::new(FakeGit::default()),
        Arc::new(FakeScanner),
        "test".into(),
    ));
    let app: Router = Router::new().nest(
        "/code/projects",
        projects_router(ProjectRouterState::new(
            service,
            Arc::new(Team(None)),
            MacroAuthorizationState::new(Arc::new(auth)),
        )),
    );
    let id = "00000000-0000-0000-0000-000000000001";
    let sha = "a".repeat(40);
    let routes = [
        ("GET", "/code/projects".to_owned(), None),
        (
            "POST",
            "/code/projects".to_owned(),
            Some(json!({"kind": "worker", "name": "x"})),
        ),
        ("GET", format!("/code/projects/{id}"), None),
        ("DELETE", format!("/code/projects/{id}"), None),
        ("GET", format!("/code/projects/{id}/files"), None),
        (
            "POST",
            format!("/code/projects/{id}/files"),
            Some(json!({"paths": ["a"]})),
        ),
        (
            "PUT",
            format!("/code/projects/{id}/files"),
            Some(
                json!({"base_sha": sha, "changes": [{"path": "a", "content": "b"}], "message": "m"}),
            ),
        ),
        ("GET", format!("/code/projects/{id}/history"), None),
        (
            "GET",
            format!("/code/projects/{id}/diff?from={sha}&to={sha}"),
            None,
        ),
        (
            "GET",
            format!("/code/projects/{id}/export?format=zip"),
            None,
        ),
        (
            "POST",
            format!("/code/projects/{id}/restore"),
            Some(json!({"sha": sha, "base_sha": sha, "message": "m"})),
        ),
        ("POST", format!("/code/projects/{id}/drafts"), None),
        ("GET", format!("/code/projects/{id}/drafts"), None),
        (
            "POST",
            format!("/code/projects/{id}/drafts/merge"),
            Some(json!({"draft": "draft/x", "head": "a".repeat(40)})),
        ),
        (
            "POST",
            format!("/code/projects/{id}/drafts/drop"),
            Some(json!({"draft": "draft/x"})),
        ),
    ];
    for (method, path, body) in routes {
        let request = |internal: bool| {
            let mut builder = Request::builder().method(method).uri(path.as_str());
            if internal {
                builder = builder.header(INTERNAL_API_KEY_HEADER, "internal-test-key");
            }
            match &body {
                Some(body) => builder
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
                None => builder.body(Body::empty()).unwrap(),
            }
        };
        let anonymous = app.clone().oneshot(request(false)).await.unwrap();
        assert_eq!(
            anonymous.status(),
            StatusCode::UNAUTHORIZED,
            "{method} {path}"
        );
        // Signed in but on no team: the project does not exist for them.
        let non_member = app.clone().oneshot(request(true)).await.unwrap();
        assert_eq!(
            non_member.status(),
            StatusCode::NOT_FOUND,
            "{method} {path}"
        );
    }
}

#[tokio::test]
async fn write_route_returns_stale_head_and_enforces_file_cap() {
    let team = Uuid::new_v4();
    let auth = MacroAuthorizationServiceImpl::new(
        NoopMacroAuthJwtValidator,
        InternalAuthConfig {
            api_key: "internal-test-key".into(),
            default_user_id: Some("macro|test@example.com".into()),
        },
        NoBotAuthorizer,
        NoUserApiKeyAuthorizer,
    );
    let service = Arc::new(CodeProjectService::new(
        Arc::new(FakeRepo::default()),
        Arc::new(FakeArtifacts::default()),
        Arc::new(FakeGit::default()),
        Arc::new(FakeScanner),
        "test".into(),
    ));
    let project = service
        .create(team, "macro|test@example.com", ProjectKind::Worker, "test")
        .await
        .unwrap();
    let app: Router = Router::new().nest(
        "/code/projects",
        projects_router(ProjectRouterState::new(
            service,
            Arc::new(Team(Some(team))),
            MacroAuthorizationState::new(Arc::new(auth)),
        )),
    );
    let path = format!("/code/projects/{}/files", project.id);
    let stale = serde_json::json!({
        "base_sha": "old", "changes": [{"path": "README.md", "content": "edit"}],
        "message": "edit",
    });
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(path.as_str())
                .header(INTERNAL_API_KEY_HEADER, "internal-test-key")
                .header("content-type", "application/json")
                .body(Body::from(stale.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = axum::body::to_bytes(response.into_body(), 1024)
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body).unwrap()["current_head"],
        project.head_sha.unwrap()
    );
    let oversized = serde_json::json!({
        "base_sha": "sha1",
        "changes": [{"path": "README.md", "content": "x".repeat(crate::domain::models::MAX_FILE_BYTES + 1)}],
        "message": "large edit",
    });
    let response = app
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(path.as_str())
                .header(INTERNAL_API_KEY_HEADER, "internal-test-key")
                .header("content-type", "application/json")
                .body(Body::from(oversized.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn stale_write_exposes_current_head_as_conflict() {
    let response = ProjectApiError(CodeProjectError::Conflict {
        current_head: Some("new-head".into()),
    })
    .into_response();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = axum::body::to_bytes(response.into_body(), 1024)
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
        json!({"error": "stale", "current_head": "new-head"})
    );
}

#[tokio::test]
async fn a_merge_after_main_moved_keeps_the_stale_body() {
    let response = ProjectApiError(CodeProjectError::MainMoved {
        current_head: Some("new-head".into()),
    })
    .into_response();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = axum::body::to_bytes(response.into_body(), 1024)
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
        json!({"error": "stale", "current_head": "new-head"})
    );
}

#[tokio::test]
async fn an_already_merged_draft_is_a_conflict_that_says_so() {
    let response = ProjectApiError(CodeProjectError::DraftMerged).into_response();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = axum::body::to_bytes(response.into_body(), 1024)
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
        json!({"error": "this draft was already merged"})
    );
}

#[test]
fn size_caps_map_to_payload_too_large() {
    assert_eq!(
        ProjectApiError(CodeProjectError::Limit("file size"))
            .into_response()
            .status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
}
