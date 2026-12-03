use super::*;
use ai_billing::{AiAdmissionError, DenyReason};
use axum::{body::Body, http::Request};
use macro_authorization::{InternalIdentityClaims, MacroAuthorizationError};
use macro_user_id::cowlike::CowLike;
use macro_user_id::user_id::MacroUserIdStr;
use model_user::UserContext;
use rootcause::Report;
use std::sync::Mutex;
use tower::ServiceExt;

use crate::domain::models::{ImportEntity, ImportStatus, Initiator, NotionSharing};
use crate::domain::ports::Result;
use crate::domain::service::{DiscardOutcome, ImportNotionPageOutcome, StageOutcome};

const TEST_USER: &str = "macro|test@example.com";

#[derive(Clone)]
struct FakeAuthorization;

impl MacroAuthorizationService for FakeAuthorization {
    async fn authorize(
        &self,
        jwt: &str,
    ) -> std::result::Result<UserContext, Report<MacroAuthorizationError>> {
        if jwt != "valid" {
            return Err(Report::new(MacroAuthorizationError::InvalidCredentials));
        }
        Ok(UserContext {
            user_id: TEST_USER.to_string(),
            fusion_user_id: "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb".to_string(),
            permissions: None,
            organization_id: None,
        })
    }

    async fn authorize_identity(
        &self,
        jwt: &str,
    ) -> std::result::Result<
        macro_authorization::ValidatedCredential,
        Report<MacroAuthorizationError>,
    > {
        self.authorize(jwt)
            .await
            .map(macro_authorization::ValidatedCredential::session)
    }

    async fn authorize_internal(
        &self,
        provided_key: &str,
        claims: InternalIdentityClaims,
    ) -> std::result::Result<Option<UserContext>, Report<MacroAuthorizationError>> {
        if provided_key != "internal" {
            return Err(Report::new(MacroAuthorizationError::InvalidCredentials));
        }
        Ok(claims.user_id.map(|user_id| UserContext {
            user_id,
            fusion_user_id: "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb".to_string(),
            permissions: None,
            organization_id: None,
        }))
    }
}

struct FakeImportService {
    calls: Mutex<Vec<(MacroUserIdStr<'static>, ImportSource)>>,
    outcome: Mutex<Option<Result<bool>>>,
    cancels: Mutex<Vec<MacroUserIdStr<'static>>>,
    everything: Mutex<Vec<(MacroUserIdStr<'static>, ImportSource, Option<NotionSharing>)>>,
    approved: Mutex<Vec<(MacroUserIdStr<'static>, ImportSource, Uuid)>>,
}

impl NotionWorkspaceImporter for FakeImportService {
    async fn prepare_notion_import(
        &self,
        _user: &MacroUserIdStr<'static>,
        _scope: import_notion::domain::model::ImportScope,
        _sharing: Option<crate::domain::models::NotionSharing>,
        _wait: std::time::Duration,
    ) -> Result<NotionImportReport> {
        unimplemented!("routes never plan")
    }

    async fn notion_import_report(
        &self,
        _user: &MacroUserIdStr<'static>,
    ) -> Result<NotionImportReport> {
        let cancelled = !self.cancels.lock().unwrap().is_empty();
        Ok(NotionImportReport {
            status: Some(if cancelled {
                crate::domain::models::RunStatus::Dismissed
            } else {
                crate::domain::models::RunStatus::Importing
            }),
            imported: 3,
            ..NotionImportReport::default()
        })
    }

    async fn attach_notion_review(
        &self,
        _user: &MacroUserIdStr<'static>,
        _review_id: Uuid,
        _session_id: agent_session::domain::model::AgentSessionId,
    ) -> Result<u64> {
        unimplemented!("routes never attach reviews")
    }

    async fn start_notion_write(
        &self,
        _user: &MacroUserIdStr<'static>,
        _review_id: Uuid,
        _choices: crate::domain::models::NotionWriteChoices,
    ) -> Result<NotionImportReport> {
        unimplemented!("routes never write")
    }

    async fn cancel_notion_import(&self, user: &MacroUserIdStr<'static>) -> Result<bool> {
        self.cancels.lock().unwrap().push(user.clone());
        Ok(true)
    }
}

impl ImportService for FakeImportService {
    async fn start_discovery(
        &self,
        user: MacroUserIdStr<'static>,
        source: ImportSource,
    ) -> Result<bool> {
        self.calls.lock().unwrap().push((user, source));
        self.outcome.lock().unwrap().take().unwrap()
    }

    async fn state(&self, _user: MacroUserIdStr<'static>) -> Result<ImportState> {
        unimplemented!("discovery must not read state")
    }

    async fn run_import(
        &self,
        _user: MacroUserIdStr<'static>,
        _import_ids: Vec<Uuid>,
        _discard_ids: Vec<Uuid>,
    ) -> Result<RunImportOutcome> {
        unimplemented!("discovery must not import candidates")
    }
}

fn discovery_router(outcome: Result<bool>) -> (Router, Arc<FakeImportService>) {
    let service = Arc::new(FakeImportService {
        calls: Mutex::new(Vec::new()),
        outcome: Mutex::new(Some(outcome)),
        cancels: Mutex::new(Vec::new()),
        everything: Mutex::new(Vec::new()),
        approved: Mutex::new(Vec::new()),
    });
    let router = import_router(ImportRouterState {
        service: service.clone(),
        authorization_state: MacroAuthorizationState::new(Arc::new(FakeAuthorization)),
    });
    (router, service)
}

fn discovery_request(source: &str, authenticated: bool) -> Request<Body> {
    let mut request = Request::builder()
        .method("POST")
        .uri(format!("/import/runs/{source}/discover"));
    if authenticated {
        request = request.header("authorization", "Bearer valid");
    }
    request.body(Body::empty()).unwrap()
}

#[tokio::test]
async fn discovery_rejects_unknown_source_without_calling_service() {
    let (router, service) = discovery_router(Ok(true));
    let response = router
        .oneshot(discovery_request("unknown", true))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(service.calls.lock().unwrap().is_empty());
    let body = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    assert_eq!(body, "unknown import source: unknown");
}

#[tokio::test]
async fn discovery_returns_unsupported_source_message() {
    let (router, service) =
        discovery_router(Err(ImportError::UnsupportedDiscovery(ImportSource::Linear)));
    let response = router
        .oneshot(discovery_request("linear", true))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    assert!(
        std::str::from_utf8(&body)
            .unwrap()
            .contains("not supported")
    );
    assert_eq!(service.calls.lock().unwrap()[0].1, ImportSource::Linear);
}

#[tokio::test]
async fn discovery_accepts_slack_idempotently_and_forwards_identity() {
    for started in [true, false] {
        let (router, service) = discovery_router(Ok(started));
        let response = router
            .oneshot(discovery_request("slack", true))
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        assert!(body.is_empty());
        assert_eq!(
            *service.calls.lock().unwrap(),
            vec![(
                MacroUserIdStr::parse_from_str(TEST_USER).unwrap(),
                ImportSource::Slack
            )]
        );
    }
}

#[tokio::test]
async fn discovery_requires_authentication() {
    let (router, service) = discovery_router(Ok(true));
    let response = router
        .oneshot(discovery_request("slack", false))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(service.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn discovery_hides_internal_error_details() {
    let (router, _) = discovery_router(Err(ImportError::Other(anyhow::anyhow!(
        "private diagnostic"
    ))));
    let response = router
        .oneshot(discovery_request("slack", true))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    assert!(body.is_empty());
}

#[tokio::test]
async fn admission_failures_use_shared_http_contract() {
    for (error, status) in [
        (
            AiAdmissionError::Denied(DenyReason::AllowanceExhausted),
            StatusCode::PAYMENT_REQUIRED,
        ),
        (
            AiAdmissionError::Unavailable,
            StatusCode::SERVICE_UNAVAILABLE,
        ),
    ] {
        let response = error_response(ImportError::Admission(error));
        assert_eq!(response.status(), status);
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["code"], error.code());
        assert_eq!(body["error"], error.to_string());
    }
}

#[test]
fn other_errors_remain_internal() {
    let response = error_response(ImportError::Other(anyhow::anyhow!("private diagnostic")));
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn cancelling_a_notion_import_cancels_it_for_the_caller_and_reports_where_it_stopped() {
    let (router, service) = discovery_router(Ok(true));
    let response = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/import/notion/cancel")
                .header("authorization", "Bearer valid")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        service.cancels.lock().unwrap().as_slice(),
        [MacroUserIdStr::parse_from_str(TEST_USER)
            .unwrap()
            .into_owned()]
    );
    let body = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    let report: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(report["status"], "dismissed");
    assert_eq!(report["imported"], 3);
}

/// Mapped imports: a report for one known id, 404 for any other.
#[async_trait::async_trait]
impl MappedImporter for FakeImportService {
    async fn propose_mapped_import(
        &self,
        _: &MacroUserIdStr<'static>,
        _: &str,
    ) -> Result<MappedImportReport> {
        unreachable!("routes do not propose")
    }

    async fn mapped_import_report(
        &self,
        _: &MacroUserIdStr<'static>,
        id: Uuid,
    ) -> Result<MappedImportReport> {
        Err(if id.is_nil() {
            ImportError::NotReady("known")
        } else {
            ImportError::MappedImportNotFound
        })
    }

    async fn attach_mapped_review(
        &self,
        _: &MacroUserIdStr<'static>,
        _: Uuid,
        _: Uuid,
    ) -> Result<()> {
        unreachable!("routes do not attach reviews")
    }

    async fn start_mapped_import(
        &self,
        _: &MacroUserIdStr<'static>,
        _: Uuid,
        _: Uuid,
    ) -> Result<MappedImportReport> {
        unreachable!("routes do not approve")
    }

    async fn cancel_mapped_import(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
    ) -> Result<MappedImportReport> {
        self.mapped_import_report(user, id).await
    }

    async fn resume_stalled_mapped_imports(&self) -> Result<usize> {
        Ok(0)
    }

    async fn retry_unconfirmed(
        &self,
        _: &MacroUserIdStr<'static>,
        _: Uuid,
    ) -> Result<MappedImportReport> {
        Err(ImportError::NotReady(
            "An import from this app is still running.",
        ))
    }
}

/// Someone else's (or an unknown) mapped import is not found.
#[tokio::test]
async fn an_unknown_mapped_import_is_not_found() {
    let (router, _) = discovery_router(Ok(true));
    let response = router
        .oneshot(
            Request::builder()
                .uri(format!("/import/mapped/{}", Uuid::now_v7()))
                .header("authorization", "Bearer valid")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

impl WorkspaceImporter for FakeImportService {
    async fn approve_plan(
        &self,
        user: &MacroUserIdStr<'static>,
        source: ImportSource,
        plan: Uuid,
    ) -> Result<NotionImportReport> {
        self.approved
            .lock()
            .unwrap()
            .push((user.clone(), source, plan));
        self.notion_import_report(user).await
    }
    async fn preview_crm(
        &self,
        _: &MacroUserIdStr<'static>,
        _: ImportSource,
    ) -> Result<Option<import_crm::model::CrmPreview>> {
        unreachable!("routes do not preview")
    }
    async fn prepare_crm_import(
        &self,
        _: &MacroUserIdStr<'static>,
        _: ImportSource,
        _: Option<crate::domain::models::NotionSharing>,
        _: import_crm::model::ReadOptions,
        _: std::time::Duration,
    ) -> Result<NotionImportReport> {
        unreachable!("routes do not plan")
    }
    async fn prepare_workspace_import(
        &self,
        _: &MacroUserIdStr<'static>,
        _: ImportSource,
        _: Option<crate::domain::models::NotionSharing>,
        _: std::time::Duration,
    ) -> Result<NotionImportReport> {
        unreachable!("routes do not plan")
    }
    async fn workspace_import_report(
        &self,
        user: &MacroUserIdStr<'static>,
        source: ImportSource,
    ) -> Result<NotionImportReport> {
        self.calls.lock().unwrap().push((user.clone(), source));
        self.notion_import_report(user).await
    }
    async fn attach_workspace_review(
        &self,
        _: &MacroUserIdStr<'static>,
        _: ImportSource,
        _: Uuid,
        _: agent_session::domain::model::AgentSessionId,
    ) -> Result<u64> {
        unreachable!()
    }
    async fn start_workspace_write(
        &self,
        _: &MacroUserIdStr<'static>,
        _: ImportSource,
        _: Uuid,
        _: crate::domain::models::NotionWriteChoices,
    ) -> Result<NotionImportReport> {
        unreachable!()
    }
    async fn cancel_workspace_import(
        &self,
        user: &MacroUserIdStr<'static>,
        source: ImportSource,
    ) -> Result<bool> {
        self.calls.lock().unwrap().push((user.clone(), source));
        self.cancel_notion_import(user).await
    }
    async fn import_everything(
        &self,
        user: &MacroUserIdStr<'static>,
        source: ImportSource,
        sharing: Option<NotionSharing>,
    ) -> Result<NotionImportReport> {
        self.everything
            .lock()
            .unwrap()
            .push((user.clone(), source, sharing));
        Ok(NotionImportReport {
            status: Some(crate::domain::models::RunStatus::Running),
            one_click: true,
            ..NotionImportReport::default()
        })
    }
    async fn one_click_runs(
        &self,
        _: &MacroUserIdStr<'static>,
    ) -> Result<Vec<crate::domain::models::OneClickRun>> {
        Ok(Vec::new())
    }
}

fn everything_request(source: &str, body: &str) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(format!("/import/everything/{source}"))
        .header("authorization", "Bearer valid")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

#[tokio::test]
async fn import_everything_forwards_the_source_and_sharing() {
    let (router, service) = discovery_router(Ok(true));
    let response = router
        .oneshot(everything_request("jira", r#"{"sharing":"personal"}"#))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    let report: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(report["oneClick"], true);
    assert_eq!(
        service.everything.lock().unwrap().as_slice(),
        [(
            MacroUserIdStr::parse_from_str(TEST_USER)
                .unwrap()
                .into_owned(),
            ImportSource::Jira,
            Some(NotionSharing::Personal)
        )]
    );
}

#[tokio::test]
async fn import_everything_refuses_slack_and_ai_sharing_without_calling_the_service() {
    for (source, body) in [
        ("slack", "{}"),
        ("notion", r#"{"sharing":"ai"}"#),
        ("airtable", "{}"),
    ] {
        let (router, service) = discovery_router(Ok(true));
        let response = router
            .oneshot(everything_request(source, body))
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::BAD_REQUEST,
            "{source} {body}"
        );
        assert!(service.everything.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn import_everything_requires_a_signed_in_person() {
    let (router, service) = discovery_router(Ok(true));
    let response = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/import/everything/notion")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(service.everything.lock().unwrap().is_empty());
}

#[tokio::test]
async fn workspace_routes_authorize_and_forward_the_exact_source() {
    for source in ["notion", "linear", "jira"] {
        for (method, suffix, expected_calls) in [("GET", "", 1), ("POST", "/cancel", 2)] {
            let (router, service) = discovery_router(Ok(true));
            let response = router
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(format!("/import/workspaces/{source}{suffix}"))
                        .header("authorization", "Bearer valid")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let calls = service.calls.lock().unwrap();
            assert_eq!(calls.len(), expected_calls);
            assert!(calls.iter().all(
                |(user, forwarded)| user.as_ref() == TEST_USER && forwarded.as_ref() == source
            ));
            let (router, service) = discovery_router(Ok(true));
            let response = router
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(format!("/import/workspaces/{source}{suffix}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
            assert!(service.calls.lock().unwrap().is_empty());
        }
    }
}

/// Retrying records to check while the app's import runs is a conflict.
#[tokio::test]
async fn retrying_unconfirmed_records_mid_copy_is_a_conflict() {
    let (router, _) = discovery_router(Ok(true));
    let response = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/import/mapped/{}/retry-unconfirmed",
                    Uuid::now_v7()
                ))
                .header("authorization", "Bearer valid")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
}

/// Only the person, signed in themselves, may retry records left to check:
/// a service acting for them is refused, as for review approval.
#[tokio::test]
async fn only_the_person_retries_unconfirmed_records() {
    let (router, _) = discovery_router(Ok(true));
    let response = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/import/mapped/{}/retry-unconfirmed",
                    Uuid::now_v7()
                ))
                .header("x-internal-auth-key", "internal")
                .header("x-internal-macro-user-id", TEST_USER)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

fn approve_request(content_type: &str, body: String, code_run: bool) -> Request<Body> {
    let mut request = Request::builder()
        .method("POST")
        .uri("/import/workspaces/hubspot/approve")
        .header("authorization", "Bearer valid")
        .header("content-type", content_type);
    if code_run {
        request = request.header(CODE_EXECUTION_HEADER, "1");
    }
    request.body(Body::from(body)).unwrap()
}

/// The page's approval names the plan it showed, and only a JSON request
/// does: a cross-site HTML form (which cannot send JSON) is refused before
/// anything is approved, and a code run is refused as not the person.
#[tokio::test]
async fn an_approval_names_its_plan_and_only_json_from_the_person_approves() {
    let plan = Uuid::now_v7();
    let json = serde_json::json!({ "planId": plan }).to_string();

    let (router, service) = discovery_router(Ok(true));
    let form = router
        .oneshot(approve_request(
            "application/x-www-form-urlencoded",
            format!("planId={plan}"),
            false,
        ))
        .await
        .unwrap();
    assert_eq!(form.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert!(
        service.approved.lock().unwrap().is_empty(),
        "a form approves nothing"
    );

    let (router, service) = discovery_router(Ok(true));
    let code_run = router
        .oneshot(approve_request("application/json", json.clone(), true))
        .await
        .unwrap();
    assert_eq!(code_run.status(), StatusCode::FORBIDDEN);
    assert!(
        service.approved.lock().unwrap().is_empty(),
        "a code run approves nothing"
    );

    let (router, service) = discovery_router(Ok(true));
    let approved = router
        .oneshot(approve_request("application/json", json, false))
        .await
        .unwrap();
    assert_eq!(approved.status(), StatusCode::OK);
    let calls = service.approved.lock().unwrap().clone();
    assert_eq!(calls.len(), 1);
    assert_eq!((calls[0].1, calls[0].2), (ImportSource::Hubspot, plan));
}

#[test]
fn only_a_person_in_their_own_session_approves_an_import() {
    use axum::http::{HeaderMap, HeaderValue};
    use macro_authorization::CredentialOrigin;
    let none = HeaderMap::new();
    assert!(is_person(CredentialOrigin::Session, false, &none));
    // An agent acting for the person, or a code run, is not the person.
    assert!(!is_person(CredentialOrigin::Session, true, &none));
    let mut code = HeaderMap::new();
    code.insert(CODE_EXECUTION_HEADER, HeaderValue::from_static("1"));
    assert!(!is_person(CredentialOrigin::Session, false, &code));
    // The credential decides, not the headers: an MCP or SDK token, an API
    // key, a bot, a harness or a service is never a person.
    for origin in [
        CredentialOrigin::MacroApiJwt,
        CredentialOrigin::UserApiKey,
        CredentialOrigin::Bot,
        CredentialOrigin::Harness,
        CredentialOrigin::Internal,
    ] {
        assert!(!is_person(origin.clone(), false, &none), "{origin:?}");
    }
}

fn ledger_row(source: ImportSource, foreign_id: &str, status: ImportStatus) -> ImportEntity {
    ImportEntity {
        id: Uuid::nil(),
        user_id: TEST_USER.to_string(),
        team_id: None,
        source,
        kind: source.default_kind(),
        foreign_id: foreign_id.to_string(),
        parent_id: None,
        review_id: None,
        status,
        initiator: Initiator::Chat,
        metadata: serde_json::json!({ "title": "Roadmap" }),
        entity_id: None,
        entity_type: None,
        last_error: None,
        waiting_on: None,
        created_at: chrono::DateTime::UNIX_EPOCH,
        updated_at: chrono::DateTime::UNIX_EPOCH,
    }
}

impl ImportStager for FakeImportService {
    async fn stage(
        &self,
        user: &MacroUserIdStr<'static>,
        _initiator: Initiator,
        source: ImportSource,
        foreign_id: &str,
        _metadata: serde_json::Value,
    ) -> Result<StageOutcome> {
        self.calls.lock().unwrap().push((user.clone(), source));
        if foreign_id == "ENG-1" {
            let mut row = ledger_row(source, foreign_id, ImportStatus::Imported);
            row.user_id = "macro|teammate@example.com".to_string();
            return Ok(StageOutcome::AlreadyImported {
                entity: row,
                by_teammate: true,
            });
        }
        Ok(StageOutcome::Staged(ledger_row(
            source,
            foreign_id,
            ImportStatus::Staged,
        )))
    }

    async fn record_imported(
        &self,
        user: &MacroUserIdStr<'static>,
        _initiator: Initiator,
        source: ImportSource,
        foreign_id: &str,
        _metadata: serde_json::Value,
        entity_id: &str,
    ) -> Result<ImportEntity> {
        self.calls.lock().unwrap().push((user.clone(), source));
        let mut row = ledger_row(source, foreign_id, ImportStatus::Imported);
        // "document-2" stands for an item an earlier request already mapped to "document-1".
        row.entity_id = Some(if entity_id == "document-2" {
            "document-1".to_string()
        } else {
            entity_id.to_string()
        });
        Ok(row)
    }

    async fn discard_entity(
        &self,
        _user: &MacroUserIdStr<'static>,
        id: Uuid,
    ) -> Result<DiscardOutcome> {
        Ok(if id.is_nil() {
            DiscardOutcome::NotFound
        } else {
            DiscardOutcome::NotDiscardable(ImportStatus::Imported)
        })
    }

    async fn list_entities(
        &self,
        user: &MacroUserIdStr<'static>,
        source: Option<ImportSource>,
        status: Option<ImportStatus>,
    ) -> Result<Vec<ImportEntity>> {
        let source = source.unwrap_or(ImportSource::Notion);
        self.calls.lock().unwrap().push((user.clone(), source));
        Ok(vec![ledger_row(
            source,
            "page",
            status.unwrap_or(ImportStatus::Staged),
        )])
    }
}

impl NotionPageImporter for FakeImportService {
    async fn import_notion_page(
        &self,
        user: &MacroUserIdStr<'static>,
        page_url_or_id: &str,
    ) -> Result<ImportNotionPageOutcome> {
        self.calls
            .lock()
            .unwrap()
            .push((user.clone(), ImportSource::Notion));
        if page_url_or_id == "not-a-page" {
            return Err(ImportError::Other(anyhow::anyhow!(
                "not a Notion page URL or id"
            )));
        }
        let mut row = ledger_row(ImportSource::Notion, page_url_or_id, ImportStatus::Imported);
        row.entity_id = Some("document-1".to_string());
        Ok(ImportNotionPageOutcome::Imported {
            entity: row,
            already_existed: false,
            by_teammate: false,
        })
    }
}

async fn ledger_call(
    method: &str,
    uri: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value, Arc<FakeImportService>) {
    let (router, service) = discovery_router(Ok(true));
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", "Bearer valid")
        .header("content-type", "application/json");
    let body = body.map_or_else(Body::empty, |body| Body::from(body.to_string()));
    let response = router.oneshot(request.body(body).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 16)
        .await
        .unwrap();
    let json = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| serde_json::Value::String(String::from_utf8_lossy(&bytes).into()));
    (status, json, service)
}

#[tokio::test]
async fn ledger_lists_the_callers_rows_with_their_filters() {
    let (status, body, service) = ledger_call(
        "GET",
        "/import/entities?source=linear&status=imported",
        None,
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["entities"][0]["source"], "linear");
    assert_eq!(body["entities"][0]["status"], "imported");
    let calls = service.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0.as_ref(), TEST_USER);
}

#[tokio::test]
async fn ledger_tracking_reports_a_teammates_import() {
    let (status, body, _) = ledger_call(
        "POST",
        "/import/entities",
        Some(serde_json::json!({
            "source": "linear",
            "foreignId": "ENG-1",
            "status": "staged",
            "metadata": { "identifier": "ENG-1", "title": "Roadmap" },
        })),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["outcome"], "already_imported_by_teammate");
    assert_eq!(body["entity"]["user_id"], "macro|teammate@example.com");
}

#[tokio::test]
async fn ledger_recording_an_import_requires_the_entity() {
    let (status, body, service) = ledger_call(
        "POST",
        "/import/entities",
        Some(serde_json::json!({
            "source": "notion",
            "foreignId": "page",
            "status": "imported",
            "metadata": { "title": "Roadmap" },
        })),
    )
    .await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body, "entityId is required when status is imported");
    assert!(service.calls.lock().unwrap().is_empty());

    let (status, body, _) = ledger_call(
        "POST",
        "/import/entities",
        Some(serde_json::json!({
            "source": "notion",
            "foreignId": "page",
            "status": "imported",
            "metadata": { "title": "Roadmap" },
            "entityId": "document-1",
        })),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["outcome"], "recorded_imported");
    assert_eq!(body["entity"]["entity_id"], "document-1");
}

#[tokio::test]
async fn ledger_declining_answers_missing_and_unstaged_rows() {
    let (status, _, _) =
        ledger_call("DELETE", &format!("/import/entities/{}", Uuid::nil()), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _, _) =
        ledger_call("DELETE", &format!("/import/entities/{}", Uuid::max()), None).await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn ledger_imports_a_notion_page_and_keeps_the_refusal_message() {
    let (status, body, _) = ledger_call(
        "POST",
        "/import/notion/pages",
        Some(serde_json::json!({ "page": "https://www.notion.so/Roadmap-0123456789abcdef0123456789abcdef" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["outcome"], "imported");
    assert_eq!(body["entity"]["entity_id"], "document-1");

    let (status, body, _) = ledger_call(
        "POST",
        "/import/notion/pages",
        Some(serde_json::json!({ "page": "not-a-page" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body, "not a Notion page URL or id");
}

#[tokio::test]
async fn ledger_recording_reports_an_earlier_mapping() {
    let (status, body, _) = ledger_call(
        "POST",
        "/import/entities",
        Some(serde_json::json!({
            "source": "notion",
            "foreignId": "page",
            "status": "imported",
            "metadata": { "title": "Roadmap" },
            "entityId": "document-2",
        })),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["outcome"], "already_imported");
    assert_eq!(body["entity"]["entity_id"], "document-1");
}
