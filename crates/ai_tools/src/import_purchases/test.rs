use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

/// Answers from a script, counting how often it is asked.
struct Script {
    answers: Mutex<Vec<Result<PlatformImportCheck, rootcause::Report>>>,
    asked: AtomicUsize,
}

impl Script {
    fn answering(answers: Vec<Result<PlatformImportCheck, rootcause::Report>>) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(answers),
            asked: AtomicUsize::new(0),
        })
    }
}

impl ImportChecks for Script {
    fn check<'a>(&'a self, _user: &'a str) -> CheckFuture<'a> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        let answer = self.answers.lock().unwrap().remove(0);
        Box::pin(async move { answer })
    }
}

fn user() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from("macro|buyer@example.com".to_owned()).unwrap()
}

/// A purchase is kept; anything else is asked again after a minute; an
/// outage keeps the free allowance; a host without the platform has none.
#[tokio::test(start_paused = true)]
async fn a_purchase_is_kept_and_anything_else_is_asked_again() {
    let script = Script::answering(vec![
        Err(rootcause::report!("down")),
        Ok(PlatformImportCheck::NotPurchased),
        Ok(PlatformImportCheck::Purchased),
    ]);
    let purchases = PlatformImportPurchases::new(Some(script.clone()));

    assert_eq!(purchases.purchase(&user()).await, Purchase::Unknown);
    assert_eq!(purchases.purchase(&user()).await, Purchase::Unknown);
    assert_eq!(script.asked.load(Ordering::SeqCst), 1);

    tokio::time::advance(RECHECK).await;
    assert_eq!(purchases.purchase(&user()).await, Purchase::NotPurchased);
    tokio::time::advance(RECHECK).await;
    assert_eq!(purchases.purchase(&user()).await, Purchase::Purchased);
    tokio::time::advance(RECHECK * 10).await;
    assert_eq!(purchases.purchase(&user()).await, Purchase::Purchased);
    assert_eq!(script.asked.load(Ordering::SeqCst), 3);

    let outside = PlatformImportPurchases::<Script>::new(None);
    assert_eq!(outside.purchase(&user()).await, Purchase::NotLinked);
}
