use super::*;
use entity_access::{domain::service::EntityAccessServiceImpl, outbound::PgAccessRepository};
use macro_db_migrator::MACRO_DB_MIGRATIONS;

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn document_summary_requires_team_ownership_and_entity_access(pool: sqlx::PgPool) {
    let user = "macro|reader@bridged.invalid";
    let user_uuid = Uuid::parse_str("bbbbbbbb-2222-4222-8222-bbbbbbbbbbbb").unwrap();
    let team = Uuid::parse_str("aaaaaaaa-1111-4111-8111-aaaaaaaaaaaa").unwrap();
    let other_team = Uuid::parse_str("dddddddd-4444-4444-8444-dddddddddddd").unwrap();
    let own_doc = Uuid::parse_str("cccccccc-3333-4333-8333-cccccccccccc").unwrap();
    let other_doc = Uuid::parse_str("eeeeeeee-5555-4555-8555-eeeeeeeeeeee").unwrap();
    sqlx::query(
        "INSERT INTO macro_user (id, username, email, stripe_customer_id) VALUES ($1, $2, $3, $4)",
    )
    .bind(user_uuid)
    .bind(user)
    .bind("reader@bridged.invalid")
    .bind("cus_reader_fixture")
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(r#"INSERT INTO "User" (id, email, macro_user_id) VALUES ($1, $2, $3)"#)
        .bind(user)
        .bind("reader@bridged.invalid")
        .bind(user_uuid)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO team (id, name, owner_id) VALUES ($1, 'Reader team', $2)")
        .bind(team)
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO team_user (team_id, user_id, team_role) VALUES ($1, $2, 'member')")
        .bind(team)
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
    for (id, owner) in [(own_doc, team), (other_doc, other_team)] {
        sqlx::query(r#"INSERT INTO "Document" (id, name, owner) VALUES ($1, 'Synthetic', $2)"#)
            .bind(id.to_string())
            .bind(owner.to_string())
            .execute(&pool)
            .await
            .unwrap();
    }
    for (id, source, source_type) in [
        (own_doc, team.to_string(), "team"),
        (other_doc, user.to_string(), "user"),
    ] {
        sqlx::query("INSERT INTO entity_access (entity_id, entity_type, source_id, source_type, access_level) VALUES ($1, 'document', $2, $3::text::entity_access_source_type, 'view')")
            .bind(id).bind(source).bind(source_type).execute(&pool).await.unwrap();
    }
    let actor = MacroUserIdStr::parse_from_str(user).unwrap().into_owned();
    let access = Arc::new(EntityAccessServiceImpl::new(PgAccessRepository::new(
        pool.clone(),
    )));
    let resources = PgTeamDocumentResources::new(pool.clone(), access);
    assert!(resources.can_view(&actor, own_doc).await.unwrap());
    assert_eq!(
        resources.team_document_name(team, own_doc).await.unwrap(),
        Some("Synthetic".to_string())
    );
    // Macro grants a direct user share, but the team-scoped metadata port denies the other owner.
    assert!(resources.can_view(&actor, other_doc).await.unwrap());
    assert!(
        resources
            .team_document_name(team, other_doc)
            .await
            .unwrap()
            .is_none()
    );
    sqlx::query("DELETE FROM entity_access WHERE entity_id = $1")
        .bind(own_doc)
        .execute(&pool)
        .await
        .unwrap();
    assert!(!resources.can_view(&actor, own_doc).await.unwrap());
}
