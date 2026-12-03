use std::sync::Arc;

use anyhow::Result;
use axum::Router;
use axum::http::StatusCode;
use macro_authorization::MacroAuthorizationState;
use macro_user_id::user_id::MacroUserIdStr;
use serde_json::{Value, json};

use super::{RoutineDraftRouterState, routine_draft_router};
use crate::domain::drafts::{Draft, DraftContext, DraftRequest, InvalidDraft};
use crate::domain::models::{ActionPolicyError, SUPPORT_SEAT_ROUTINE_REFUSAL};
use crate::domain::ports::{RoutineDraftService, RoutineOwnerRefusal};
use crate::inbound::axum_router::test::{FakeAuth, request};

/// Drafts nothing: says who asked, or refuses a blank description. Counts
/// what it was asked to draft.
#[derive(Default)]
struct Drafts(std::sync::atomic::AtomicUsize);

/// Whether the person asking is a support seat.
struct Owners(bool);

#[async_trait::async_trait]
impl RoutineOwnerRefusal for Owners {
    async fn refuse_owner(&self, _: &MacroUserIdStr<'static>) -> Result<()> {
        if self.0 {
            return Err(ActionPolicyError::SupportSeatOwner.into());
        }
        Ok(())
    }
}

impl RoutineDraftService for Drafts {
    async fn draft(
        &self,
        owner: MacroUserIdStr<'static>,
        request: DraftRequest,
        _: DraftContext,
    ) -> Result<Draft> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        match request {
            DraftRequest::Routine { description } if description.trim().is_empty() => {
                Err(InvalidDraft("describe it".into()).into())
            }
            _ => Ok(Draft::Failed {
                message: owner.as_ref().to_owned(),
                created: Vec::new(),
            }),
        }
    }
}

fn router() -> Router {
    router_for(Arc::new(Drafts::default()), false)
}

fn router_for(drafts: Arc<Drafts>, support_seat: bool) -> Router {
    routine_draft_router(RoutineDraftRouterState {
        service: drafts,
        owners: Arc::new(Owners(support_seat)),
        authorization_state: MacroAuthorizationState::new(Arc::new(FakeAuth)),
    })
}

fn body(description: &str) -> Value {
    json!({
        "draft": { "type": "routine", "description": description },
        "context": { "timezone": "UTC", "agentModel": "anthropic/claude-sonnet-5-5" },
    })
}

#[tokio::test]
async fn drafts_for_the_signed_in_user() {
    let app = router();
    let path = "/scheduled-actions/drafts";

    let (status, draft) = request(&app, "POST", path, "owner", body("label invoices")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(draft["outcome"], "failed");
    assert!(draft["message"].as_str().unwrap().starts_with("macro|"));

    assert_eq!(
        request(&app, "POST", path, "invalid", body("x")).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        request(&app, "POST", path, "owner", body(" ")).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        request(
            &app,
            "POST",
            path,
            "owner",
            json!({ "draft": { "type": "poem" } })
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn still_drafts_for_web_clients_that_send_workspace_lists() {
    let mut old = body("label invoices");
    old["context"]["workspace"] = json!({
        "labels": ["Finance"],
        "channels": [{ "name": "eng", "id": "c1" }],
    });

    let (status, _) = request(&router(), "POST", "/scheduled-actions/drafts", "owner", old).await;

    assert_eq!(status, StatusCode::OK);
}

/// A support seat can never save a routine, so drafting one is refused as
/// saving is, before the drafter is asked for anything.
#[tokio::test]
async fn a_support_seat_is_refused_before_anything_is_drafted() {
    let drafts = Arc::new(Drafts::default());
    let path = "/scheduled-actions/drafts";

    let seat = router_for(Arc::clone(&drafts), true);
    let (status, refusal) = request(&seat, "POST", path, "owner", body("label invoices")).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(refusal, json!(SUPPORT_SEAT_ROUTINE_REFUSAL));
    assert_eq!(drafts.0.load(std::sync::atomic::Ordering::SeqCst), 0);

    let member = router_for(Arc::clone(&drafts), false);
    let (status, _) = request(&member, "POST", path, "owner", body("label invoices")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(drafts.0.load(std::sync::atomic::Ordering::SeqCst), 1);
}
