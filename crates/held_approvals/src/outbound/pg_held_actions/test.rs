use chrono::Duration;
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use serde_json::json;

use super::*;

fn hold(user: &MacroUserIdStr<'static>, now: DateTime<Utc>) -> HeldAction {
    HeldAction {
        id: HeldActionId::generate(),
        user: user.clone(),
        tool: "SendConfirmedEmail".to_owned(),
        arguments: json!({ "to": [{ "email": "a@example.com" }] }),
        binding: serde_json::Value::Null,
        summary: "Send an email".to_owned(),
        requester: Some("Your routine".to_owned()),
        fingerprint: "same-call".to_owned(),
        status: HeldStatus::Pending,
        created_at: now,
        expires_at: now + Duration::minutes(30),
        decided_at: None,
        used_at: None,
    }
}

/// The database keeps one active hold per person and call: a second insert
/// of the same call is answered with the first; once the first's time ran
/// out, it is marked expired and a new one is kept.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn one_active_hold_per_person_and_call(pool: PgPool) {
    let store = PgHeldActions::new(pool);
    let user = MacroUserIdStr::try_from("macro|pat@example.com".to_owned()).unwrap();
    let now = Utc::now();
    let first = hold(&user, now);
    let kept = store.insert(&first).await.unwrap();
    assert_eq!(kept.id, first.id);
    let again = store.insert(&hold(&user, now)).await.unwrap();
    assert_eq!(
        again.id, first.id,
        "the identical call keeps the first hold"
    );

    let later = now + Duration::minutes(31);
    let fresh = hold(&user, later);
    let kept = store.insert(&fresh).await.unwrap();
    assert_eq!(kept.id, fresh.id);
    let old = store.get(first.id).await.unwrap().unwrap();
    assert_eq!(old.status, HeldStatus::Expired);
}
