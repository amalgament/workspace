//! Runs in its own process, where nothing sets a staff domain: proves that
//! by default the admin routes' policy (`POST /cognition/ai-cost/usage` and
//! `POST /cognition/ai-cost/pricing`) refuses everyone, `@macro.com` included.

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use ai_usage::{
    CompletionUsage, ModelPricing, SYSTEM_USER_ID, UsageApiParams, UsageRepo, UsageService,
    domain::{
        ports::{Result, UsageError},
        service::UsageServiceImpl,
    },
};
use macro_user_id::{
    staff::{STAFF_EMAIL_DOMAIN_ENV, staff_domain_configured},
    user_id::MacroUserIdStr,
};

/// Counts every storage call, so a request the policy let through shows.
#[derive(Clone, Default)]
struct Reached(Arc<AtomicUsize>);

impl UsageRepo for Reached {
    async fn insert_usage(&self, _: &CompletionUsage, _: bool) -> Result<()> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn get_pricing(&self, _: &str) -> Result<Option<ModelPricing>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(None)
    }

    async fn set_pricing(&self, _: &str, _: ModelPricing) -> Result<()> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn query_usage(&self, _: &UsageApiParams) -> Result<Vec<CompletionUsage>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn with_no_staff_domain_nobody_reads_usage_or_changes_prices() {
    assert!(
        std::env::var_os(STAFF_EMAIL_DOMAIN_ENV).is_none(),
        "run this test with {STAFF_EMAIL_DOMAIN_ENV} unset"
    );
    assert!(!staff_domain_configured());
    let repo = Reached::default();
    let service = UsageServiceImpl::new(repo.clone());

    for actor in [
        MacroUserIdStr::try_from_email("teo@macro.com").unwrap(),
        MacroUserIdStr::try_from_email("teo+admin@macro.com").unwrap(),
        MacroUserIdStr::try_from_email("someone@example.com").unwrap(),
        SYSTEM_USER_ID.clone(),
    ] {
        let usage = service
            .get_usage(actor.clone(), UsageApiParams::default())
            .await;
        let pricing = service
            .set_pricing(
                actor.clone(),
                "whisper-1".into(),
                ModelPricing::Tokens {
                    input: 0.0,
                    output: 0.0,
                    cache_read: None,
                    cache_write: None,
                },
            )
            .await;

        assert!(matches!(usage, Err(UsageError::Forbidden)), "{actor:?}");
        assert!(matches!(pricing, Err(UsageError::Forbidden)), "{actor:?}");
    }
    assert_eq!(repo.0.load(Ordering::SeqCst), 0);
}
