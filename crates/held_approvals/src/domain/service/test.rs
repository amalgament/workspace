use std::sync::Arc;

use chrono::Utc;
use macro_user_id::user_id::MacroUserIdStr;
use serde_json::json;

use super::*;
use crate::outbound::memory::MemoryHeldActions as Memory;

fn user(email: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from(format!("macro|{email}")).unwrap()
}

fn ask<'a>(user: &'a MacroUserIdStr<'static>, arguments: &'a serde_json::Value) -> Ask<'a> {
    Ask {
        user,
        tool: "QueryDatabase",
        arguments,
        binding: json!({ "rows": ["r1", "r2"] }),
        summary: "Delete 2 rows from Leads".to_owned(),
        requester: Some("Claude".to_owned()),
    }
}

#[tokio::test]
async fn an_approved_hold_runs_once_for_exactly_the_same_call() {
    let memory = Arc::new(Memory::default());
    let held = HeldActions::new(Arc::clone(&memory));
    let pat = user("pat@example.com");
    let args = json!({ "sql": "DELETE FROM Leads WHERE Name = 'x'", "databaseId": "d" });

    let Admission::Waiting {
        held: first,
        new: true,
    } = held.admit(ask(&pat, &args)).await.unwrap()
    else {
        panic!("a new call waits");
    };
    // The same call again, keys in another order, still waits on the same hold.
    let reordered = json!({ "databaseId": "d", "sql": "DELETE FROM Leads WHERE Name = 'x'" });
    let Admission::Waiting {
        held: again,
        new: false,
    } = held.admit(ask(&pat, &reordered)).await.unwrap()
    else {
        panic!("still waiting, on the same hold");
    };
    assert_eq!(again.id, first.id);

    held.decide(first.id, &pat, true).await.unwrap();
    let Admission::Run(ran) = held.admit(ask(&pat, &args)).await.unwrap() else {
        panic!("approved: it runs");
    };
    assert_eq!(ran.id, first.id);

    // Single use: the next identical call asks anew.
    let Admission::Waiting { held: next, .. } = held.admit(ask(&pat, &args)).await.unwrap() else {
        panic!("used: asks again");
    };
    assert_ne!(next.id, first.id);
}

#[tokio::test]
async fn an_approval_covers_no_other_call_rows_or_person() {
    let memory = Arc::new(Memory::default());
    let held = HeldActions::new(Arc::clone(&memory));
    let pat = user("pat@example.com");
    let sam = user("sam@example.com");
    let args = json!({ "sql": "DELETE FROM Leads WHERE Name = 'x'" });
    let Admission::Waiting { held: first, .. } = held.admit(ask(&pat, &args)).await.unwrap() else {
        panic!();
    };
    assert!(matches!(
        held.decide(first.id, &sam, true).await,
        Err(HeldError::NotFound)
    ));
    held.decide(first.id, &pat, true).await.unwrap();

    let other_sql = json!({ "sql": "DELETE FROM Leads" });
    assert!(matches!(
        held.admit(ask(&pat, &other_sql)).await.unwrap(),
        Admission::Waiting { .. }
    ));
    let other_rows = Ask {
        binding: json!({ "rows": ["r1", "r2", "r3"] }),
        ..ask(&pat, &args)
    };
    assert!(matches!(
        held.admit(other_rows).await.unwrap(),
        Admission::Waiting { .. }
    ));
    assert!(matches!(
        held.admit(ask(&sam, &args)).await.unwrap(),
        Admission::Waiting { .. }
    ));
    assert!(matches!(
        held.admit(ask(&pat, &args)).await.unwrap(),
        Admission::Run(_)
    ));
}

#[tokio::test]
async fn a_declined_or_expired_hold_never_runs() {
    let memory = Arc::new(Memory::default());
    let held = HeldActions::new(Arc::clone(&memory));
    let pat = user("pat@example.com");
    let args = json!({ "sql": "DROP TABLE Leads" });
    let Admission::Waiting { held: first, .. } = held.admit(ask(&pat, &args)).await.unwrap() else {
        panic!();
    };
    held.decide(first.id, &pat, false).await.unwrap();
    assert!(matches!(
        held.admit(ask(&pat, &args)).await.unwrap(),
        Admission::Declined(_)
    ));
    assert!(matches!(
        held.decide(first.id, &pat, true).await,
        Err(HeldError::NotPending)
    ));

    // An approval past its expiry is not run.
    let args = json!({ "sql": "TRUNCATE Leads" });
    let Admission::Waiting { held: second, .. } = held.admit(ask(&pat, &args)).await.unwrap()
    else {
        panic!();
    };
    held.decide(second.id, &pat, true).await.unwrap();
    memory.expire_all(Utc::now() - chrono::Duration::seconds(1));
    let Admission::Waiting { held: fresh, .. } = held.admit(ask(&pat, &args)).await.unwrap() else {
        panic!("an expired approval asks again");
    };
    assert_ne!(fresh.id, second.id);
}

/// Two identical calls at once make one hold, announced once: the second is
/// answered with the first's hold, so approving cannot run the call twice.
#[tokio::test]
async fn two_identical_calls_at_once_make_one_hold() {
    let memory = Arc::new(Memory::default());
    let held = HeldActions::new(Arc::clone(&memory));
    let pat = user("pat@example.com");
    let args = json!({ "sql": "DELETE FROM Leads" });
    let (first, second) = tokio::join!(held.admit(ask(&pat, &args)), held.admit(ask(&pat, &args)));
    let ids: Vec<_> = [first.unwrap(), second.unwrap()]
        .into_iter()
        .map(|admission| match admission {
            Admission::Waiting { held, new } => (held.id, new),
            other => panic!("waiting, got {other:?}"),
        })
        .collect();
    assert_eq!(ids[0].0, ids[1].0);
    assert_eq!(ids.iter().filter(|(_, new)| *new).count(), 1);
    assert_eq!(memory.all().len(), 1);

    // Its time runs out: the next identical call holds anew, and the old
    // one is marked expired.
    memory.expire_all(Utc::now() - chrono::Duration::seconds(1));
    let Admission::Waiting { held: fresh, new } = held.admit(ask(&pat, &args)).await.unwrap()
    else {
        panic!("waiting");
    };
    assert!(new);
    assert_ne!(fresh.id, ids[0].0);
    assert_eq!(memory.all()[0].status, HeldStatus::Expired);
}

#[tokio::test]
async fn a_hold_for_a_set_time_stays_open_until_then_and_runs_once() {
    let memory = Arc::new(Memory::default());
    let held = HeldActions::new(Arc::clone(&memory));
    let pat = user("pat@example.com");
    let args = json!({ "post": "p1", "text": "Open late Friday" });
    let until = Utc::now() + chrono::Duration::days(3);

    let Admission::Waiting { held: card, .. } =
        held.admit_until(ask(&pat, &args), until).await.unwrap()
    else {
        panic!("a new post waits");
    };
    held.decide(card.id, &pat, true).await.unwrap();
    let first = held.admit_until(ask(&pat, &args), until).await.unwrap();
    let second = held.admit_until(ask(&pat, &args), until).await.unwrap();

    assert_eq!(card.expires_at, until);
    assert!(matches!(first, Admission::Run(_)));
    assert!(matches!(second, Admission::Waiting { new: true, .. }));
}
