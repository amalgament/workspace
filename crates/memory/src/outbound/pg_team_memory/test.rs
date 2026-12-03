use super::PgMemoryRepo;
use crate::domain::{models::*, ports::*};
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use macro_user_id::user_id::MacroUserIdStr;
use sqlx::PgPool;

/// A user and a team they own.
async fn team(pool: &PgPool) -> macro_uuid::Uuid {
    sqlx::query!(
        r#"WITH created AS (
        INSERT INTO macro_user (id, username, email, stripe_customer_id)
        VALUES ($1, 'team-memory@example.com', 'team-memory@example.com', 'stripe_team_memory') RETURNING id
    ) INSERT INTO "User" (id, email, macro_user_id)
    SELECT 'macro|team-memory@example.com', 'team-memory@example.com', id FROM created"#,
        macro_uuid::generate_uuid_v7()
    )
    .execute(pool)
    .await
    .unwrap();
    let team = macro_uuid::generate_uuid_v7();
    sqlx::query!(
        "INSERT INTO team (id, name, owner_id) VALUES ($1, 'Lending', 'macro|team-memory@example.com')",
        team
    )
    .execute(pool)
    .await
    .unwrap();
    team
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn team_edits_compare_revisions_log_changes_and_cascade(pool: PgPool) {
    let team = team(&pool).await;
    let repo = PgMemoryRepo::new(pool.clone());
    let user = MacroUserIdStr::parse_from_str("macro|team-memory@example.com").unwrap();
    assert_eq!(repo.team_memory(team).await.unwrap().revision, 0);
    let first = repo
        .save_team_memory(
            team,
            &user,
            0,
            "We sell mortgages",
            TeamMemoryAction::Insert,
            Some("We sell mortgages"),
        )
        .await
        .unwrap();
    assert_eq!(first.revision, 1);
    assert!(matches!(
        repo.save_team_memory(
            team,
            &user,
            0,
            "Again",
            TeamMemoryAction::Insert,
            Some("Again")
        )
        .await,
        Err(MemoryError::Conflict)
    ));
    let events = sqlx::query_scalar!(
        "SELECT action FROM team_memory_event WHERE team_id = $1",
        team
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(events, ["insert"]);
    sqlx::query!("DELETE FROM team WHERE id = $1", team)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(repo.team_memory(team).await.unwrap().revision, 0);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_proposal_queues_once_and_is_decided_once(pool: PgPool) {
    let team = team(&pool).await;
    let repo = PgMemoryRepo::new(pool.clone());
    let user = MacroUserIdStr::parse_from_str("macro|team-memory@example.com").unwrap();
    let proposal = repo
        .propose_team_memory(team, &user, "A file is a loan file")
        .await
        .unwrap();
    let again = repo
        .propose_team_memory(team, &user, "A file is a loan file")
        .await
        .unwrap();
    assert_eq!(proposal.id, again.id);
    assert_eq!(repo.pending_proposals(team).await.unwrap().len(), 1);
    // Nothing reaches team memory until it is accepted.
    assert_eq!(repo.team_memory(team).await.unwrap().content, "");

    let saved = repo
        .accept_proposal(proposal.id, &user, 0, "A file is a loan file")
        .await
        .unwrap();
    assert_eq!(saved.revision, 1);
    assert_eq!(saved.content, "A file is a loan file");
    assert!(repo.pending_proposal(proposal.id).await.unwrap().is_none());
    assert!(matches!(
        repo.accept_proposal(proposal.id, &user, 1, "twice").await,
        Err(MemoryError::ProposalNotFound)
    ));
    assert!(matches!(
        repo.dismiss_proposal(proposal.id, &user).await,
        Err(MemoryError::ProposalNotFound)
    ));

    // A stale revision rolls the decision back, so the proposal stays pending.
    let stale = repo
        .propose_team_memory(team, &user, "Quotes go out from the Quotes app")
        .await
        .unwrap();
    assert!(matches!(
        repo.accept_proposal(stale.id, &user, 0, "lost").await,
        Err(MemoryError::Conflict)
    ));
    assert!(repo.pending_proposal(stale.id).await.unwrap().is_some());
    repo.dismiss_proposal(stale.id, &user).await.unwrap();
    assert!(repo.pending_proposals(team).await.unwrap().is_empty());
    assert_eq!(repo.team_memory(team).await.unwrap().revision, 1);
}
