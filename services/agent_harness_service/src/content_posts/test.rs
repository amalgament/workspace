use std::time::Duration;

use feature_flags::outbound::fake::FakeFeatureFlags;
use feature_flags::{FlagSnapshot, FlagValue};

use super::*;

fn person(name: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from(format!("macro|{name}@example.com")).unwrap()
}

fn flags(on: &MacroUserIdStr<'static>, off: &MacroUserIdStr<'static>) -> FakeFeatureFlags {
    let mut flags = FakeFeatureFlags::default();
    flags.set(
        on.clone(),
        Ok(FlagSnapshot::new([(
            FLAG.to_owned(),
            FlagValue::Boolean(true),
        )])),
    );
    flags.set(
        off.clone(),
        Ok(FlagSnapshot::new([(
            FLAG.to_owned(),
            FlagValue::Boolean(false),
        )])),
    );
    flags
}

#[tokio::test]
async fn the_scheduler_is_on_only_where_the_owners_flag_reads_on() {
    let (on, off, unread) = (person("on"), person("off"), person("unread"));
    let gate = PostHogContentGate::new(Some(flags(&on, &off)), Duration::ZERO);

    assert!(gate.enabled(&on).await);
    assert!(!gate.enabled(&off).await);
    assert!(!gate.enabled(&unread).await, "an unreadable flag is off");

    let no_client = PostHogContentGate::<FakeFeatureFlags>::new(None, FLAG_TTL);
    assert!(
        !no_client.enabled(&on).await,
        "no flag key: off for everyone"
    );
}

/// Counts loads; each one never answers, answers on, or fails, as set.
#[derive(Clone)]
struct Scripted {
    loads: Arc<std::sync::atomic::AtomicU32>,
    answer: Arc<std::sync::Mutex<Answer>>,
}

#[derive(Clone, Copy)]
enum Answer {
    Hang,
    On,
    Fail,
}

impl Scripted {
    fn new(answer: Answer) -> Self {
        Self {
            loads: Arc::default(),
            answer: Arc::new(std::sync::Mutex::new(answer)),
        }
    }

    fn set(&self, answer: Answer) {
        *self.answer.lock().unwrap() = answer;
    }

    fn loads(&self) -> u32 {
        self.loads.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl FeatureFlags for Scripted {
    async fn load(&self, _user_id: &MacroUserIdStr<'_>) -> Result<FlagSnapshot, rootcause::Report> {
        self.loads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let answer = *self.answer.lock().unwrap();
        match answer {
            Answer::Hang => std::future::pending().await,
            Answer::On => Ok(FlagSnapshot::new([(
                FLAG.to_owned(),
                FlagValue::Boolean(true),
            )])),
            Answer::Fail => Err(rootcause::report!("flag service down")),
        }
    }
}

/// Let spawned refreshes run (time is paused in these tests).
async fn settle() {
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_tool_list_never_waits_on_the_flag_and_refreshes_once_per_person() {
    let flags = Scripted::new(Answer::Hang);
    let gate = Arc::new(PostHogContentGate::new(Some(flags.clone()), FLAG_TTL));
    let user = person("lister");

    // 50 concurrent listings while PostHog hangs: each answers at once
    // (not listed, nothing known yet) and only one refresh starts.
    let listings: Vec<_> = (0..50)
        .map(|_| {
            let gate = Arc::clone(&gate);
            let user = user.clone();
            tokio::spawn(async move { gate.listed(&user) })
        })
        .collect();
    for listing in listings {
        assert!(!listing.await.unwrap());
    }
    settle().await;
    assert_eq!(flags.loads(), 1, "one refresh for 50 listings");

    // The hung refresh gives up after its timeout; the next one answers.
    flags.set(Answer::On);
    tokio::time::advance(REFRESH_TIMEOUT + Duration::from_millis(1)).await;
    settle().await;
    assert!(!gate.listed(&user), "still unknown inside its ttl");
    tokio::time::advance(FLAG_TTL).await;
    assert!(!gate.listed(&user), "answers the last known value at once");
    settle().await;
    assert_eq!(flags.loads(), 2);
    assert!(
        gate.listed(&user),
        "a later listing sees the refreshed value"
    );

    // A failing refresh keeps the last good answer.
    flags.set(Answer::Fail);
    tokio::time::advance(FLAG_TTL).await;
    assert!(gate.listed(&user));
    settle().await;
    assert_eq!(flags.loads(), 3);
    assert!(gate.listed(&user), "the last good answer is kept");
}

#[tokio::test]
async fn hidden_tools_follow_the_flag_without_waiting() {
    use ai_toolset::hidden::HiddenTools;
    use content_scheduler::inbound::toolset::HiddenWhenOff;

    let (on, off) = (person("on"), person("off"));
    let gate: Arc<dyn ContentGate> =
        Arc::new(PostHogContentGate::new(Some(flags(&on, &off)), FLAG_TTL));
    let hidden = HiddenWhenOff(Arc::clone(&gate));
    let all = content_scheduler::domain::gate::TOOLS.to_vec();

    // Nothing known yet: hidden, and a refresh starts.
    assert_eq!(hidden.hidden(&on).await, all);
    assert_eq!(hidden.hidden(&off).await, all);
    for _ in 0..100 {
        if gate.listed(&on) {
            break;
        }
        tokio::task::yield_now().await;
    }

    assert!(hidden.hidden(&on).await.is_empty());
    assert_eq!(hidden.hidden(&off).await, all);
    let no_client = PostHogContentGate::<FakeFeatureFlags>::new(None, FLAG_TTL);
    assert!(!no_client.listed(&on));
}
