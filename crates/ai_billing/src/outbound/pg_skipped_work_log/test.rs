use super::*;
use chrono::Utc;
use macro_db_migrator::MACRO_DB_MIGRATIONS;

fn user(id: &'static str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from(id).unwrap()
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../fixtures", scripts("entitlement_teams"))
)]
async fn counts_add_up_per_day_and_team_features_are_shared(pool: PgPool) {
    let log = PgSkippedWorkLog::new(pool);
    let owner = user("macro|paid-owner@example.com");
    let member = user("macro|paid-member@example.com");
    let outsider = user("macro|canceled-owner@example.com");
    for _ in 0..3 {
        log.record(&member, AiFeature::EmailFocus).await.unwrap();
    }
    log.record(&member, AiFeature::CallSummary).await.unwrap();
    log.record(&owner, AiFeature::CallSummary).await.unwrap();
    log.record(&owner, AiFeature::ChatRename).await.unwrap();
    log.record(&outsider, AiFeature::CallSummary).await.unwrap();

    let today = Utc::now().date_naive();
    // The owner sees the team's call summaries but only their own chat names,
    // never a teammate's mail or another team's calls.
    assert_eq!(
        log.counts(&owner, today).await.unwrap(),
        BTreeMap::from([(AiFeature::CallSummary, 2), (AiFeature::ChatRename, 1)])
    );
    assert_eq!(
        log.counts(&member, today).await.unwrap(),
        BTreeMap::from([(AiFeature::CallSummary, 2), (AiFeature::EmailFocus, 3)])
    );
    assert_eq!(
        log.counts(&outsider, today).await.unwrap(),
        BTreeMap::from([(AiFeature::CallSummary, 1)])
    );
    assert!(
        log.counts(&owner, today + chrono::Duration::days(1))
            .await
            .unwrap()
            .is_empty()
    );
}
