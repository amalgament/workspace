use chrono::{Duration, Utc};
use chrono_tz::Tz;
use serde_json::json;

use super::*;
use crate::domain::models::{Delivery, MediaRef, PostContent, PostId, Target};
use crate::domain::platforms::Platform;
use crate::test_support::{FakeActions, FakeApprovals, FakeMedia, MemoryRepo, owner};
use std::sync::Arc;

type Scheduler = PostScheduler<MemoryRepo, FakeApprovals, FakeActions, FakeMedia>;

struct World {
    repo: MemoryRepo,
    approvals: FakeApprovals,
    actions: FakeActions,
    media: FakeMedia,
    flag: Flag,
    scheduler: Scheduler,
}

/// The owner's flag, switchable by the test.
#[derive(Clone, Default)]
struct Flag(Arc<std::sync::atomic::AtomicBool>);

impl Flag {
    fn set(&self, on: bool) {
        self.0.store(on, std::sync::atomic::Ordering::SeqCst);
    }
}

#[async_trait::async_trait]
impl ContentGate for Flag {
    async fn enabled(&self, _user: &macro_user_id::user_id::MacroUserIdStr<'static>) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
}

fn world() -> World {
    let repo = MemoryRepo::default();
    let approvals = FakeApprovals::default();
    let actions = FakeActions::default();
    let media = FakeMedia::default();
    let flag = Flag::default();
    flag.set(true);
    let scheduler = PostScheduler::new(
        repo.clone(),
        approvals.clone(),
        actions.clone(),
        media.clone(),
    )
    .with_gate(Arc::new(flag.clone()));
    World {
        repo,
        approvals,
        actions,
        media,
        flag,
        scheduler,
    }
}

/// A scheduled X post `minutes` from now, not asked yet.
fn scheduled(minutes: i64) -> ScheduledPost {
    let now = Utc::now();
    ScheduledPost {
        id: PostId::generate(),
        user_id: owner(),
        content: PostContent {
            text: "Spring hours start Monday".to_owned(),
            ..PostContent::default()
        },
        deliveries: vec![Delivery::pending(Target {
            platform: Platform::Twitter,
            destination: String::new(),
        })],
        scheduled_at: Some(now + Duration::minutes(minutes)),
        time_zone: Tz::America__Denver,
        status: PostStatus::Scheduled,
        approval: ApprovalState::NotAsked,
        approval_id: None,
        error: None,
        revision: 0,
        created_at: now,
        updated_at: now,
    }
}

#[tokio::test]
async fn scheduling_asks_once_and_an_unapproved_post_never_sends() {
    let world = world();
    let post = scheduled(10);
    world.repo.put(post.clone());

    world.scheduler.round(Utc::now()).await;
    world
        .scheduler
        .round(Utc::now() + Duration::minutes(11))
        .await;
    let report = world
        .scheduler
        .round(Utc::now() + Duration::minutes(12))
        .await;

    let stored = world.repo.post(post.id);
    assert_eq!(world.approvals.cards(), 1);
    assert!(world.actions.calls().is_empty());
    assert_eq!(stored.status, PostStatus::Scheduled);
    assert_eq!(stored.approval, ApprovalState::Waiting);
    assert!(stored.approval_id.is_some());
    assert_eq!(report.waiting, 1);
}

#[tokio::test]
async fn an_unapproved_post_fails_once_its_card_runs_out() {
    let world = world();
    let post = scheduled(10);
    world.repo.put(post.clone());
    world.scheduler.round(Utc::now()).await;

    world
        .scheduler
        .round(Utc::now() + Duration::minutes(11) + APPROVAL_GRACE)
        .await;

    let stored = world.repo.post(post.id);
    assert!(world.actions.calls().is_empty());
    assert_eq!(stored.status, PostStatus::Failed);
    assert_eq!(stored.error.as_deref(), Some(NOT_APPROVED));
}

#[tokio::test]
async fn an_approved_post_sends_once_at_its_time() {
    let world = world();
    let post = scheduled(10);
    world.repo.put(post.clone());
    world.scheduler.round(Utc::now()).await;
    world.approvals.approve_all();

    world
        .scheduler
        .round(Utc::now() + Duration::minutes(5))
        .await;
    assert!(world.actions.calls().is_empty(), "nothing goes out early");
    world
        .scheduler
        .round(Utc::now() + Duration::minutes(11))
        .await;
    world
        .scheduler
        .round(Utc::now() + Duration::minutes(12))
        .await;

    let stored = world.repo.post(post.id);
    let calls = world.actions.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "TWITTER_CREATION_OF_A_POST");
    assert_eq!(calls[0].1, json!({ "text": "Spring hours start Monday" }));
    assert!(calls[0].2, "the publish call is metered");
    assert_eq!(stored.status, PostStatus::Posted);
    assert_eq!(stored.deliveries[0].external_id.as_deref(), Some("post-1"));
}

#[tokio::test]
async fn a_post_canceled_after_approval_never_sends() {
    let world = world();
    let post = scheduled(10);
    world.repo.put(post.clone());
    world.scheduler.round(Utc::now()).await;
    world.approvals.approve_all();
    let mut canceled = world.repo.post(post.id);
    let read = canceled.revision;
    canceled.status = PostStatus::Canceled;
    canceled.revision += 1;
    assert!(world.repo.update(&canceled, read).await.unwrap());

    world
        .scheduler
        .round(Utc::now() + Duration::minutes(11))
        .await;

    assert!(world.actions.calls().is_empty());
    assert_eq!(world.repo.post(post.id).status, PostStatus::Canceled);
}

#[tokio::test]
async fn a_post_changed_after_approval_needs_a_new_approval() {
    let world = world();
    let post = scheduled(10);
    world.repo.put(post.clone());
    world.scheduler.round(Utc::now()).await;
    world.approvals.approve_all();
    let mut changed = world.repo.post(post.id);
    let read = changed.revision;
    changed.content.text = "Spring hours start Tuesday".to_owned();
    changed.approval = ApprovalState::NotAsked;
    changed.approval_id = None;
    changed.revision += 1;
    assert!(world.repo.update(&changed, read).await.unwrap());

    world
        .scheduler
        .round(Utc::now() + Duration::minutes(11))
        .await;

    assert!(world.actions.calls().is_empty());
    assert_eq!(world.approvals.cards(), 2);
    assert_eq!(world.repo.post(post.id).approval, ApprovalState::Waiting);
}

#[tokio::test]
async fn a_declined_post_fails_without_sending() {
    let world = world();
    let post = scheduled(10);
    world.repo.put(post.clone());
    world.scheduler.round(Utc::now()).await;
    world.approvals.decline_all();

    world
        .scheduler
        .round(Utc::now() + Duration::minutes(11))
        .await;

    let stored = world.repo.post(post.id);
    assert!(world.actions.calls().is_empty());
    assert_eq!(stored.status, PostStatus::Failed);
    assert_eq!(stored.approval, ApprovalState::Declined);
}

#[tokio::test]
async fn instagram_publishes_the_container_it_created_and_meters_once() {
    let world = world();
    let mut post = scheduled(1);
    post.content.media = vec![MediaRef {
        document_id: "photo.jpg".to_owned(),
        version_id: None,
    }];
    post.deliveries = vec![Delivery::pending(Target {
        platform: Platform::Instagram,
        destination: String::new(),
    })];
    world.repo.put(post.clone());
    world
        .actions
        .answer(ActionAnswer::Done(json!({ "id": "container-7" })));
    world
        .actions
        .answer(ActionAnswer::Done(json!({ "id": "media-9" })));
    world.scheduler.round(Utc::now()).await;
    world.approvals.approve_all();

    world
        .scheduler
        .round(Utc::now() + Duration::minutes(2))
        .await;

    let calls = world.actions.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].0, "INSTAGRAM_POST_IG_USER_MEDIA");
    assert_eq!(
        calls[0].1["image_url"],
        "https://files.example.com/photo.jpg?v=1"
    );
    assert!(!calls[0].2);
    assert_eq!(calls[1].0, "INSTAGRAM_POST_IG_USER_MEDIA_PUBLISH");
    assert_eq!(calls[1].1["creation_id"], "container-7");
    assert!(calls[1].2);
    assert_eq!(
        world.repo.post(post.id).deliveries[0]
            .external_id
            .as_deref(),
        Some("media-9")
    );
}

#[tokio::test]
async fn a_refused_delivery_fails_with_our_message_and_others_still_post() {
    let world = world();
    let mut post = scheduled(1);
    post.deliveries.push(Delivery::pending(Target {
        platform: Platform::Threads,
        destination: String::new(),
    }));
    world.repo.put(post.clone());
    world
        .actions
        .answer(ActionAnswer::Refused(DeliveryError::new(
            ErrorCategory::Refused,
            REFUSED,
        )));
    world.scheduler.round(Utc::now()).await;
    world.approvals.approve_all();

    world
        .scheduler
        .round(Utc::now() + Duration::minutes(2))
        .await;

    let stored = world.repo.post(post.id);
    assert_eq!(stored.status, PostStatus::Failed);
    assert_eq!(stored.deliveries[0].platform, Platform::Twitter);
    assert_eq!(stored.deliveries[0].status, DeliveryStatus::Failed);
    assert_eq!(
        stored.deliveries[0].error,
        Some(DeliveryError::new(ErrorCategory::Refused, REFUSED))
    );
    assert_eq!(stored.deliveries[1].status, DeliveryStatus::Posted);
}

#[tokio::test]
async fn a_send_that_stopped_partway_is_unknown_where_it_was_sending_and_never_sent_again() {
    let world = world();
    let mut post = scheduled(-30);
    post.status = PostStatus::Posting;
    post.approval = ApprovalState::Approved;
    post.updated_at = Utc::now() - Duration::minutes(30);
    post.deliveries[0].status = DeliveryStatus::Sending;
    post.deliveries.push(Delivery::pending(Target {
        platform: Platform::Threads,
        destination: String::new(),
    }));
    world.repo.put(post.clone());

    world.scheduler.round(Utc::now()).await;
    world
        .scheduler
        .round(Utc::now() + Duration::minutes(5))
        .await;

    let stored = world.repo.post(post.id);
    assert!(world.actions.calls().is_empty());
    assert_eq!(stored.status, PostStatus::Failed);
    assert_eq!(stored.error.as_deref(), Some(CHECK_PLATFORM));
    assert_eq!(stored.deliveries[0].status, DeliveryStatus::Unknown);
    assert_eq!(
        stored.deliveries[0]
            .error
            .as_ref()
            .map(|error| error.category),
        Some(ErrorCategory::OutcomeUnknown)
    );
    assert_eq!(stored.deliveries[1].status, DeliveryStatus::Failed);
    assert_eq!(
        stored.deliveries[1]
            .error
            .as_ref()
            .map(|error| error.category),
        Some(ErrorCategory::NotSent)
    );
}

/// Schedule, approve and reach the post's time, with `post` in the store.
async fn approve_and_send(world: &World, post: &ScheduledPost) {
    world.repo.put(post.clone());
    world.scheduler.round(Utc::now()).await;
    world.approvals.approve_all();
    world
        .scheduler
        .round(Utc::now() + Duration::minutes(2))
        .await;
}

#[tokio::test]
async fn a_timeout_after_the_call_is_unknown_and_kept_as_sending_before_it() {
    let world = world();
    world.actions.answer(ActionAnswer::Unknown);
    let post = scheduled(1);

    approve_and_send(&world, &post).await;
    world
        .scheduler
        .round(Utc::now() + Duration::minutes(40))
        .await;

    let stored = world.repo.post(post.id);
    assert_eq!(
        world.actions.calls().len(),
        1,
        "never sent again on its own"
    );
    assert_eq!(stored.status, PostStatus::Failed);
    assert_eq!(stored.deliveries[0].status, DeliveryStatus::Unknown);
    assert_eq!(stored.deliveries[0].attempts, 1);
    assert_eq!(stored.error.as_deref(), Some(CHECK_PLATFORM));
    // Asked, claimed, marked sending before the call, the delivery settled,
    // the post settled.
    assert_eq!(stored.revision, 5);
}

#[tokio::test]
async fn the_approval_binds_the_connected_account_and_a_new_account_is_refused() {
    let world = world();
    let post = scheduled(1);
    world.repo.put(post.clone());
    world.scheduler.round(Utc::now()).await;
    let card = world.approvals.0.lock().unwrap()[0].terms.clone();
    assert_eq!(card["targets"][0]["connectionId"], "ca-twitter");
    assert_eq!(
        world.repo.post(post.id).deliveries[0]
            .connection_id
            .as_deref(),
        Some("ca-twitter")
    );
    world.approvals.approve_all();
    world.actions.reconnect("twitter", Some("ca-someone-else"));

    world
        .scheduler
        .round(Utc::now() + Duration::minutes(2))
        .await;

    let stored = world.repo.post(post.id);
    assert!(world.actions.calls().is_empty());
    assert_eq!(stored.status, PostStatus::Failed);
    assert_eq!(stored.deliveries[0].status, DeliveryStatus::NeedsApproval);
    assert_eq!(
        stored.deliveries[0]
            .error
            .as_ref()
            .map(|error| error.category),
        Some(ErrorCategory::AccountChanged)
    );
    assert_eq!(stored.error.as_deref(), Some(APPROVE_AGAIN));
}

#[tokio::test]
async fn a_disconnected_account_is_not_sent_for_approval() {
    let world = world();
    world.actions.reconnect("twitter", None);
    let post = scheduled(1);
    world.repo.put(post.clone());

    world.scheduler.round(Utc::now()).await;

    let stored = world.repo.post(post.id);
    assert_eq!(world.approvals.cards(), 0);
    assert_eq!(stored.status, PostStatus::Failed);
    assert!(stored.error.unwrap().contains("X is not connected"));
}

#[tokio::test]
async fn the_approval_binds_the_media_version_and_a_changed_file_is_not_sent() {
    let world = world();
    let mut post = scheduled(1);
    post.content.media = vec![MediaRef {
        document_id: "photo.jpg".to_owned(),
        version_id: None,
    }];
    world.repo.put(post.clone());
    world.scheduler.round(Utc::now()).await;
    let card = world.approvals.0.lock().unwrap()[0].terms.clone();
    assert_eq!(card["content"]["media"][0]["versionId"], 1);
    world.approvals.approve_all();
    world.media.change("photo.jpg", 2);

    world
        .scheduler
        .round(Utc::now() + Duration::minutes(2))
        .await;

    let stored = world.repo.post(post.id);
    assert!(world.actions.calls().is_empty());
    assert_eq!(stored.deliveries[0].status, DeliveryStatus::NeedsApproval);
    assert_eq!(
        stored.deliveries[0]
            .error
            .as_ref()
            .map(|error| error.category),
        Some(ErrorCategory::MediaChanged)
    );
}

#[tokio::test]
async fn the_approved_media_version_is_the_one_sent() {
    let world = world();
    let mut post = scheduled(1);
    post.content.media = vec![MediaRef {
        document_id: "photo.jpg".to_owned(),
        version_id: None,
    }];
    world.media.change("photo.jpg", 4);

    approve_and_send(&world, &post).await;

    let calls = world.actions.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        world.repo.post(post.id).content.media[0].version_id,
        Some(4)
    );
    assert_eq!(world.repo.post(post.id).status, PostStatus::Posted);
}

#[tokio::test]
async fn with_the_flag_off_nothing_is_asked_or_sent() {
    let world = world();
    world.flag.set(false);
    let post = scheduled(1);
    world.repo.put(post.clone());

    world.scheduler.round(Utc::now()).await;
    assert_eq!(world.approvals.cards(), 0, "no card while off");

    world.flag.set(true);
    world.scheduler.round(Utc::now()).await;
    world.approvals.approve_all();
    world.flag.set(false);
    world
        .scheduler
        .round(Utc::now() + Duration::minutes(2))
        .await;
    assert!(world.actions.calls().is_empty(), "nothing sent while off");
    let stored = world.repo.post(post.id);
    assert_eq!(stored.status, PostStatus::Scheduled);

    // Off past its window: it fails instead of going out late.
    world
        .scheduler
        .round(Utc::now() + Duration::minutes(2) + APPROVAL_GRACE)
        .await;
    let stored = world.repo.post(post.id);
    assert!(world.actions.calls().is_empty());
    assert_eq!(stored.status, PostStatus::Failed);
    assert_eq!(stored.error.as_deref(), Some(SWITCHED_OFF));
}

#[tokio::test]
async fn the_flag_is_read_again_right_before_sending() {
    /// On for the first `left` reads, then off.
    struct OffAfter(std::sync::atomic::AtomicU32);
    #[async_trait::async_trait]
    impl ContentGate for OffAfter {
        async fn enabled(&self, _user: &macro_user_id::user_id::MacroUserIdStr<'static>) -> bool {
            self.0
                .fetch_update(
                    std::sync::atomic::Ordering::SeqCst,
                    std::sync::atomic::Ordering::SeqCst,
                    |left| left.checked_sub(1),
                )
                .is_ok()
        }
    }
    let repo = MemoryRepo::default();
    let approvals = FakeApprovals::default();
    let actions = FakeActions::default();
    let mut post = scheduled(-1);
    post.approval = ApprovalState::Approved;
    post.deliveries[0].connection_id = Some("ca-twitter".to_owned());
    repo.put(post.clone());
    // One read for claiming the due post, then off right before sending.
    let scheduler = PostScheduler::new(
        repo.clone(),
        approvals,
        actions.clone(),
        FakeMedia::default(),
    )
    .with_gate(Arc::new(OffAfter(std::sync::atomic::AtomicU32::new(1))));

    scheduler.round(Utc::now()).await;

    let stored = repo.post(post.id);
    assert!(actions.calls().is_empty());
    assert_eq!(stored.status, PostStatus::Scheduled);
    assert_eq!(stored.approval, ApprovalState::Approved);
}
