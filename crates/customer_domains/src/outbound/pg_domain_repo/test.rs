//! The repository on a migrated database.

use chrono::Utc;
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use sqlx::PgPool;
use uuid::uuid;

use super::*;

const TEAM_A: Uuid = uuid!("a0000000-0000-0000-0000-00000000000a");

fn record(host: &str, primary: bool) -> DomainRecord {
    DomainRecord {
        hostname: Hostname::parse(host).unwrap(),
        team_id: TEAM_A,
        state: DomainState::Pending,
        primary,
        custom_hostname_id: None,
        challenge: Some(Challenge {
            name: format!("_amalgament-challenge.{host}"),
            value: "v".to_owned(),
        }),
        added_at: Utc::now(),
        added_by: "macro|alice@test.com".to_owned(),
    }
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn a_hostname_is_claimed_once_and_reads_back(pool: PgPool) {
    let repo = PgDomainRepo::new(pool);
    let first = repo
        .claim(&record("tools.example.com", true))
        .await
        .unwrap();
    assert_eq!(
        first.challenge.as_ref().map(|c| c.value.as_str()),
        Some("v")
    );
    let again = repo
        .claim(&DomainRecord {
            added_by: "someone else".to_owned(),
            ..record("tools.example.com", false)
        })
        .await
        .unwrap();
    assert_eq!(again.added_by, first.added_by);
    repo.set_custom_hostname_id(&first.hostname, "ch-1")
        .await
        .unwrap();
    repo.set_state(&first.hostname, DomainState::Active)
        .await
        .unwrap();
    let read = repo.get(&first.hostname).await.unwrap().unwrap();
    assert_eq!(read.custom_hostname_id.as_deref(), Some("ch-1"));
    assert_eq!(read.state, DomainState::Active);
    assert!(repo.pending(10).await.unwrap().is_empty());
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn one_primary_per_business(pool: PgPool) {
    let repo = PgDomainRepo::new(pool);
    repo.claim(&record("a.example.com", true)).await.unwrap();
    repo.claim(&record("b.example.com", false)).await.unwrap();
    let b = Hostname::parse("b.example.com").unwrap();
    repo.set_primary(TEAM_A, &b).await.unwrap();
    let primaries: Vec<String> = repo
        .for_team(TEAM_A)
        .await
        .unwrap()
        .into_iter()
        .filter(|record| record.primary)
        .map(|record| record.hostname.to_string())
        .collect();
    assert_eq!(primaries, vec!["b.example.com".to_owned()]);
    repo.remove(&b).await.unwrap();
    assert_eq!(repo.get(&b).await.unwrap(), None);
}
