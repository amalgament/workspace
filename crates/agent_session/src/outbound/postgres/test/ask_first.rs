use super::*;
use crate::domain::ask_first::AskFirstSettings;
use crate::domain::coding_preferences::CodingPreferences;

/// A person who never chose is not asked (off for launch, 2026-11-21); a
/// choice round-trips, and the other preferences on the same row leave it
/// alone.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn ask_first_defaults_off_and_round_trips(pool: PgPool) {
    let repo = test_repo(&pool);
    create_test_bot(&pool).await;
    let owner = user_id(OWNER);
    assert!(
        !repo.asks_first(&owner).await.unwrap(),
        "no saved setting does not ask"
    );

    // A row written for another preference takes the column's default: off.
    AgentSessionRepo::set_user_coding_preferences(
        &repo,
        &owner,
        CodingPreferences {
            create_tasks: true,
            open_pull_requests: false,
        },
    )
    .await
    .unwrap();
    assert!(
        !repo.asks_first(&owner).await.unwrap(),
        "another preference's row does not ask"
    );

    repo.set_asks_first(&owner, true).await.unwrap();
    assert!(repo.asks_first(&owner).await.unwrap());
    repo.set_asks_first(&owner, false).await.unwrap();
    assert!(!repo.asks_first(&owner).await.unwrap());
    AgentSessionRepo::set_user_coding_preferences(
        &repo,
        &owner,
        CodingPreferences {
            create_tasks: false,
            open_pull_requests: true,
        },
    )
    .await
    .unwrap();
    assert!(
        !repo.asks_first(&owner).await.unwrap(),
        "kept across other writes"
    );

    repo.set_asks_first(&owner, true).await.unwrap();
    assert!(repo.asks_first(&owner).await.unwrap());
}
