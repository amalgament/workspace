use chrono::Duration as ChronoDuration;
use chrono_tz::Tz;

use super::*;
use crate::domain::models::{
    ApprovalState, Delivery, PostContent, PostId, PostStatus, ScheduledPost, Target,
};
use crate::domain::platforms::Platform;
use crate::test_support::{FakeActions, FakeApprovals, FakeMedia, MemoryRepo, owner};

#[tokio::test(start_paused = true)]
async fn an_approved_post_goes_out_within_one_round_of_its_time_and_only_once() {
    let base = Utc::now();
    let start = tokio::time::Instant::now();
    let clock =
        move || base + ChronoDuration::from_std(start.elapsed()).unwrap_or(ChronoDuration::zero());
    let repo = MemoryRepo::default();
    let approvals = FakeApprovals::default();
    let actions = FakeActions::default();
    let post = ScheduledPost {
        id: PostId::generate(),
        user_id: owner(),
        content: PostContent {
            text: "Doors open at nine".to_owned(),
            ..PostContent::default()
        },
        deliveries: vec![Delivery::pending(Target {
            platform: Platform::Twitter,
            destination: String::new(),
        })],
        scheduled_at: Some(base + ChronoDuration::minutes(2)),
        time_zone: Tz::UTC,
        status: PostStatus::Scheduled,
        approval: ApprovalState::NotAsked,
        approval_id: None,
        error: None,
        revision: 0,
        created_at: base,
        updated_at: base,
    };
    repo.put(post.clone());
    let scheduler = Arc::new(
        PostScheduler::new(
            repo.clone(),
            approvals.clone(),
            actions.clone(),
            FakeMedia::default(),
        )
        .with_gate(Arc::new(crate::domain::gate::AlwaysOn)),
    );
    let cancel = CancellationToken::new();
    let tracker = TaskTracker::new();
    let (sender, mut reports) = mpsc::unbounded_channel();
    spawn(
        scheduler,
        EVERY,
        clock,
        cancel.clone(),
        &tracker,
        Some(sender),
    );

    let first = reports.recv().await.unwrap();
    approvals.approve_all();
    let mut sent_after = None;
    for _ in 0..20 {
        let report = reports.recv().await.unwrap();
        if report.posted == 1 {
            sent_after = Some(start.elapsed());
            break;
        }
        assert!(
            actions.calls().is_empty(),
            "nothing goes out before its time"
        );
    }
    for _ in 0..4 {
        reports.recv().await.unwrap();
    }
    cancel.cancel();
    tracker.close();
    tracker.wait().await;

    let sent_after = sent_after.unwrap();
    assert_eq!(first.asked, 1);
    assert!(sent_after >= Duration::from_secs(120));
    assert!(sent_after < Duration::from_secs(120) + EVERY);
    assert_eq!(actions.calls().len(), 1);
    assert_eq!(repo.post(post.id).status, PostStatus::Posted);
}
