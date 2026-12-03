use super::*;
use macro_user_id::cowlike::CowLike;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Answers support, counting how often it was asked; fails while `down`.
#[derive(Default)]
struct Platform {
    asked: AtomicUsize,
    down: AtomicBool,
}

#[async_trait::async_trait]
impl SupportRoles for Platform {
    async fn is_support(&self, _: &MacroUserIdStr<'static>) -> anyhow::Result<bool> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        if self.down.load(Ordering::SeqCst) {
            anyhow::bail!("the platform did not answer");
        }
        Ok(true)
    }
}

fn user() -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str("macro|support@example.com")
        .unwrap()
        .into_owned()
}

#[tokio::test(start_paused = true)]
async fn an_answer_is_reused_for_a_minute_and_an_error_never_is() {
    let platform = Arc::new(Platform::default());
    let cached = CachedSupportRoles::new(platform.clone());

    platform.down.store(true, Ordering::SeqCst);
    assert!(cached.is_support(&user()).await.is_err());
    assert!(cached.is_support(&user()).await.is_err());
    assert_eq!(platform.asked.load(Ordering::SeqCst), 2);

    platform.down.store(false, Ordering::SeqCst);
    assert!(cached.is_support(&user()).await.unwrap());
    assert!(cached.is_support(&user()).await.unwrap());
    assert_eq!(platform.asked.load(Ordering::SeqCst), 3);

    tokio::time::advance(SUPPORT_ANSWER_TTL + Duration::from_secs(1)).await;
    platform.down.store(true, Ordering::SeqCst);
    assert!(
        cached.is_support(&user()).await.is_err(),
        "a stale answer is not used"
    );
}
