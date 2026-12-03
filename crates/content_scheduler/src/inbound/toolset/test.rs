use chrono::Duration;
use serde_json::json;

use super::*;
use crate::domain::models::ApprovalState;
use crate::domain::service::ContentService;
use crate::test_support::{FakeAccounts, MemoryRepo, owner};

fn context(repo: MemoryRepo) -> ServiceContext<ContentToolContext> {
    let service = ContentService::new(repo, FakeAccounts(vec!["facebook".to_owned()]))
        .with_gate(Arc::new(crate::domain::gate::AlwaysOn));
    ServiceContext(ContentToolContext {
        service: Arc::new(service),
    })
}

/// The owner's flag reads off.
struct Off;

#[async_trait]
impl ContentGate for Off {
    async fn enabled(&self, _user: &macro_user_id::user_id::MacroUserIdStr<'static>) -> bool {
        false
    }
}

#[tokio::test]
async fn with_the_flag_off_the_tools_are_hidden_and_refuse_when_called() {
    use ai_toolset::hidden::HiddenTools;

    let hidden = HiddenWhenOff(Arc::new(Off)).hidden(&owner()).await;
    assert_eq!(hidden, gate::TOOLS.to_vec());
    let shown = HiddenWhenOff(Arc::new(crate::domain::gate::AlwaysOn))
        .hidden(&owner())
        .await;
    assert!(shown.is_empty());

    let repo = MemoryRepo::default();
    let service = ContentService::new(repo.clone(), FakeAccounts(vec!["facebook".to_owned()]))
        .with_gate(Arc::new(Off));
    let context = ServiceContext(ContentToolContext {
        service: Arc::new(service),
    });
    let call: CreateScheduledPost = serde_json::from_value(json!({
        "text": "Off",
        "targets": [{ "platform": "facebook", "destination": "1234" }],
        "timeZone": "America/Denver",
    }))
    .unwrap();
    let error = call
        .call(context, RequestContext::new(owner()))
        .await
        .unwrap_err();
    assert_eq!(
        error.description,
        "Scheduled posts are not available to this person."
    );
    assert!(repo.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_ai_schedules_a_post_that_waits_for_the_owners_approval() {
    let repo = MemoryRepo::default();
    let at = (Utc::now() + Duration::days(1)).to_rfc3339();
    let call: CreateScheduledPost = serde_json::from_value(json!({
        "text": "We are open late on Friday",
        "link": "https://example.com/hours",
        "targets": [{ "platform": "facebook", "destination": "1234" }],
        "scheduledAt": at,
        "timeZone": "America/Denver",
        "schedule": true,
    }))
    .unwrap();

    let view = call
        .call(context(repo.clone()), RequestContext::new(owner()))
        .await
        .unwrap();

    assert_eq!(view.status, PostStatus::Scheduled);
    assert!(view.waiting_for_approval);
    assert_eq!(repo.post(view.id).approval, ApprovalState::NotAsked);
    assert_eq!(
        repo.post(view.id).content.link.as_deref(),
        Some("https://example.com/hours")
    );
}

#[tokio::test]
async fn a_problem_comes_back_as_the_fix_to_make() {
    let call: CreateScheduledPost = serde_json::from_value(json!({
        "text": "No page given",
        "targets": [{ "platform": "facebook" }],
        "scheduledAt": (Utc::now() + Duration::days(1)).to_rfc3339(),
        "timeZone": "America/Denver",
        "schedule": true,
    }))
    .unwrap();

    let error = call
        .call(context(MemoryRepo::default()), RequestContext::new(owner()))
        .await
        .unwrap_err();

    assert_eq!(
        error.description,
        "Facebook Page needs the Facebook Page id (numeric)."
    );
}
