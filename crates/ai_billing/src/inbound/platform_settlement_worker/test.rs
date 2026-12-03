use super::*;

#[test]
fn a_held_run_waits_while_later_runs_keep_settling() {
    let now = Instant::now();
    let mut retry = RetryAfter::default();
    let held = RunId::new();
    let next = RunId::new();

    assert!(!retry.unavailable(held, now));
    assert!(!retry.ready(held, now));
    assert!(retry.ready(next, now));
    retry.settled(next);
    assert!(!retry.ready(held, now + Duration::from_secs(59)));
    assert!(retry.ready(held, now + Duration::from_secs(60)));

    // A second refusal doubles the wait, up to an hour.
    assert!(!retry.unavailable(held, now + Duration::from_secs(60)));
    assert!(!retry.ready(held, now + Duration::from_secs(179)));
    assert!(retry.ready(held, now + Duration::from_secs(180)));
    for _ in 0..20 {
        retry.unavailable(held, now);
        retry.settled(next);
    }
    assert!(retry.ready(held, now + LAST_RETRY));
}

#[test]
fn only_a_streak_of_unavailable_runs_pauses_the_pass() {
    let now = Instant::now();
    let mut retry = RetryAfter::default();
    assert!(!retry.unavailable(RunId::new(), now));
    assert!(!retry.unavailable(RunId::new(), now));
    retry.settled(RunId::new());
    assert!(!retry.unavailable(RunId::new(), now));
    assert!(!retry.unavailable(RunId::new(), now));
    assert!(retry.unavailable(RunId::new(), now));
    retry.pass_ended(now);
    assert!(!retry.unavailable(RunId::new(), now));
}

#[test]
fn forgotten_runs_are_pruned_after_their_last_wait() {
    let now = Instant::now();
    let mut retry = RetryAfter::default();
    let run = RunId::new();
    retry.unavailable(run, now);
    retry.pass_ended(now + FIRST_RETRY);
    assert_eq!(retry.runs.len(), 1);
    retry.pass_ended(now + FIRST_RETRY + LAST_RETRY);
    assert!(retry.runs.is_empty());
}
