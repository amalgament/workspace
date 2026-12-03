use chrono::{Duration, Utc};

use super::*;
use crate::domain::models::{DeliveryError, ErrorCategory, MediaRef, PostContent, Target};
use crate::test_support::{FakeAccounts, MemoryRepo, owner};

fn service(connected: &[&str]) -> (MemoryRepo, ContentService<MemoryRepo, FakeAccounts>) {
    let repo = MemoryRepo::default();
    let accounts = FakeAccounts(connected.iter().map(|slug| (*slug).to_owned()).collect());
    (
        repo.clone(),
        ContentService::new(repo, accounts).with_gate(Arc::new(crate::domain::gate::AlwaysOn)),
    )
}

fn new_post(schedule: bool) -> NewPost {
    NewPost {
        content: PostContent {
            text: "Spring hours start Monday".to_owned(),
            ..PostContent::default()
        },
        targets: vec![Target {
            platform: Platform::Twitter,
            destination: String::new(),
        }],
        scheduled_at: Some(Utc::now() + Duration::hours(2)),
        time_zone: "America/Denver".to_owned(),
        schedule,
    }
}

#[tokio::test]
async fn a_scheduled_post_waits_for_approval_and_a_draft_skips_checks() {
    let (_, service) = service(&["twitter"]);

    let scheduled = service.create(&owner(), new_post(true)).await.unwrap();
    let mut empty = new_post(false);
    empty.targets.clear();
    let draft = service.create(&owner(), empty).await.unwrap();

    assert_eq!(scheduled.status, PostStatus::Scheduled);
    assert_eq!(scheduled.approval, ApprovalState::NotAsked);
    assert_eq!(draft.status, PostStatus::Draft);
}

#[tokio::test]
async fn scheduling_refuses_an_unconnected_account_a_past_time_and_a_bad_zone() {
    let (_, service) = service(&[]);
    let mut past = new_post(true);
    past.scheduled_at = Some(Utc::now() - Duration::hours(1));
    let mut zone = new_post(false);
    zone.time_zone = "Mountain".to_owned();

    let unconnected = service.create(&owner(), new_post(true)).await.unwrap_err();
    let past = service.create(&owner(), past).await.unwrap_err();
    let zone = service.create(&owner(), zone).await.unwrap_err();

    assert_eq!(unconnected.to_string(), "Connect X first.");
    assert!(past.to_string().contains("That time has passed"));
    assert!(matches!(zone, ContentError::Invalid(_)));
}

#[tokio::test]
async fn editing_an_approved_post_asks_again() {
    let (repo, service) = service(&["twitter"]);
    let post = service.create(&owner(), new_post(true)).await.unwrap();
    let mut approved = repo.post(post.id);
    approved.approval = ApprovalState::Approved;
    repo.0.lock().unwrap()[0] = approved;

    let edited = service
        .edit(
            &owner(),
            post.id,
            PostChange {
                scheduled_at: Some(Utc::now() + Duration::hours(3)),
                ..PostChange::default()
            },
        )
        .await
        .unwrap();

    assert_eq!(edited.status, PostStatus::Scheduled);
    assert_eq!(edited.approval, ApprovalState::NotAsked);
    assert_eq!(edited.revision, 1);
}

#[tokio::test]
async fn a_post_that_went_out_cannot_be_edited_or_canceled() {
    let (repo, service) = service(&["twitter"]);
    let post = service.create(&owner(), new_post(true)).await.unwrap();
    repo.0.lock().unwrap()[0].status = PostStatus::Posted;

    let edit = service
        .edit(&owner(), post.id, PostChange::default())
        .await
        .unwrap_err();
    let cancel = service.cancel(&owner(), post.id).await.unwrap_err();

    assert!(matches!(edit, ContentError::Closed(PostStatus::Posted)));
    assert!(matches!(cancel, ContentError::Closed(PostStatus::Posted)));
}

#[tokio::test]
async fn another_persons_post_is_not_found() {
    let (_, service) = service(&["twitter"]);
    let post = service.create(&owner(), new_post(false)).await.unwrap();
    let other = MacroUserIdStr::try_from("macro|other@example.com".to_owned()).unwrap();

    let read = service.get(&other, post.id).await.unwrap_err();
    let cancel = service.cancel(&other, post.id).await.unwrap_err();

    assert!(matches!(read, ContentError::NotFound));
    assert!(matches!(cancel, ContentError::NotFound));
}

#[tokio::test]
async fn retry_sends_only_the_failed_deliveries_again_after_a_new_approval() {
    let (repo, service) = service(&["twitter", "threads"]);
    let mut post = new_post(true);
    post.targets.push(Target {
        platform: Platform::Threads,
        destination: String::new(),
    });
    let post = service.create(&owner(), post).await.unwrap();
    {
        let mut posts = repo.0.lock().unwrap();
        posts[0].status = PostStatus::Failed;
        posts[0].approval = ApprovalState::Approved;
        posts[0].deliveries[0].status = DeliveryStatus::Posted;
        posts[0].deliveries[1].status = DeliveryStatus::Failed;
        posts[0].deliveries[1].error = Some(DeliveryError::new(ErrorCategory::Refused, "Refused"));
    }

    let retried = service.retry(&owner(), post.id, false).await.unwrap();

    assert_eq!(retried.status, PostStatus::Scheduled);
    assert_eq!(retried.approval, ApprovalState::NotAsked);
    assert_eq!(retried.deliveries[0].status, DeliveryStatus::Posted);
    assert_eq!(retried.deliveries[1].status, DeliveryStatus::Pending);
    assert_eq!(retried.deliveries[1].error, None);
}

#[tokio::test]
async fn with_the_flag_off_every_use_case_is_refused() {
    struct Off;
    #[async_trait]
    impl ContentGate for Off {
        async fn enabled(&self, _user: &MacroUserIdStr<'static>) -> bool {
            false
        }
    }
    let (repo, on) = service(&["twitter"]);
    let post = on.create(&owner(), new_post(false)).await.unwrap();
    let off = ContentService::new(repo.clone(), FakeAccounts(vec!["twitter".to_owned()]))
        .with_gate(Arc::new(Off));

    let results = [
        off.accounts(&owner()).await.map(|_| ()),
        off.list(&owner(), &PostFilter::default()).await.map(|_| ()),
        off.get(&owner(), post.id).await.map(|_| ()),
        off.create(&owner(), new_post(true)).await.map(|_| ()),
        off.edit(&owner(), post.id, PostChange::default())
            .await
            .map(|_| ()),
        off.cancel(&owner(), post.id).await.map(|_| ()),
        off.retry(&owner(), post.id, true).await.map(|_| ()),
    ];

    for result in results {
        assert!(matches!(result, Err(ContentError::Disabled)));
    }
    assert_eq!(repo.0.lock().unwrap().len(), 1);
    // A process with no gate installed has it off for everyone.
    let default = ContentService::new(repo, FakeAccounts::default());
    assert!(matches!(
        default.accounts(&owner()).await,
        Err(ContentError::Disabled)
    ));
}

/// A failed post with one account that may have it already.
fn with_unknown(repo: &MemoryRepo, id: PostId) {
    let mut posts = repo.0.lock().unwrap();
    let post = posts.iter_mut().find(|post| post.id == id).unwrap();
    post.status = PostStatus::Failed;
    post.deliveries[0].status = DeliveryStatus::Unknown;
    post.deliveries[0].connection_id = Some("ca_1".to_owned());
}

#[tokio::test]
async fn an_unknown_delivery_is_retried_only_once_the_person_confirms_they_checked() {
    let (repo, service) = service(&["twitter"]);
    let post = service.create(&owner(), new_post(true)).await.unwrap();
    with_unknown(&repo, post.id);

    let blind = service.retry(&owner(), post.id, false).await.unwrap_err();
    let edit = service
        .edit(&owner(), post.id, PostChange::default())
        .await
        .unwrap_err();
    assert!(
        matches!(&blind, ContentError::Invalid(text) if text.contains("X may already have this post"))
    );
    assert!(matches!(edit, ContentError::Invalid(_)));
    assert_eq!(
        repo.post(post.id).deliveries[0].status,
        DeliveryStatus::Unknown
    );

    let checked = service.retry(&owner(), post.id, true).await.unwrap();
    assert_eq!(checked.status, PostStatus::Scheduled);
    assert_eq!(checked.approval, ApprovalState::NotAsked);
    assert_eq!(checked.deliveries[0].status, DeliveryStatus::Pending);
    assert_eq!(checked.deliveries[0].connection_id, None);
}

#[tokio::test]
async fn retry_asks_again_for_an_account_or_file_that_changed() {
    let (repo, service) = service(&["twitter"]);
    let post = service.create(&owner(), new_post(true)).await.unwrap();
    {
        let mut posts = repo.0.lock().unwrap();
        posts[0].status = PostStatus::Failed;
        posts[0].deliveries[0].status = DeliveryStatus::NeedsApproval;
        posts[0].deliveries[0].connection_id = Some("ca_old".to_owned());
    }

    let retried = service.retry(&owner(), post.id, false).await.unwrap();

    assert_eq!(retried.deliveries[0].status, DeliveryStatus::Pending);
    assert_eq!(retried.deliveries[0].connection_id, None);
    assert_eq!(retried.approval, ApprovalState::NotAsked);
}

#[tokio::test]
async fn a_caller_cannot_pick_the_media_version_that_is_approved() {
    let (_, service) = service(&["twitter"]);
    let mut post = new_post(false);
    post.content.media.push(MediaRef {
        document_id: "doc-1".to_owned(),
        version_id: Some(7),
    });

    let created = service.create(&owner(), post).await.unwrap();

    assert_eq!(created.content.media[0].version_id, None);
}
