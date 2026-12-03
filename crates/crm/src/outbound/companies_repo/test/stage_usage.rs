use super::helpers::*;
use crate::domain::stages::labels::StageUsage;
use crate::outbound::companies_repo::*;
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use sqlx::PgPool;
use system_properties::{StageOption, SystemPropertyKey};
use uuid::Uuid;

async fn set_stage(pool: &PgPool, company_id: Uuid, stage: Uuid) -> anyhow::Result<()> {
    sqlx::query!(
        r#"INSERT INTO entity_properties (id, entity_id, entity_type, property_definition_id, values)
           VALUES ($1, $2, 'COMPANY', $3, jsonb_build_object('type', 'SelectOption', 'value', jsonb_build_array($4::text)))"#,
        Uuid::now_v7(),
        company_id.to_string(),
        SystemPropertyKey::STAGE_UUID,
        stage.to_string(),
    )
    .execute(pool)
    .await?;
    Ok(())
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn counts_only_this_teams_companies_on_each_stage(pool: PgPool) -> anyhow::Result<()> {
    let team_id = Uuid::now_v7();
    let other_team_id = Uuid::now_v7();
    seed_team(&pool, team_id, "macro|owner@test.com").await?;
    seed_team(&pool, other_team_id, "macro|other@test.com").await?;
    let demo = StageOption::Demo.uuid();
    let churned = StageOption::Churned.uuid();
    for domain in ["a.com", "b.com"] {
        let company = insert_company(&pool, team_id, false, &[domain]).await?;
        set_stage(&pool, company, demo).await?;
    }
    let lead_company = insert_company(&pool, team_id, false, &["c.com"]).await?;
    set_stage(&pool, lead_company, StageOption::Lead.uuid()).await?;
    let other = insert_company(&pool, other_team_id, false, &["d.com"]).await?;
    set_stage(&pool, other, churned).await?;

    let counts = CompaniesRepositoryImpl::new(pool)
        .records_at_stages(&team_id, &SystemPropertyKey::STAGE_UUID, &[demo, churned])
        .await?;

    assert_eq!(counts, std::collections::HashMap::from([(demo, 2)]));
    Ok(())
}
