use super::*;
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use sqlx::{PgPool, Pool, Postgres};

const LINK_ID: &str = "00000000-0000-0000-0000-000000000001";
const THREAD_ID: &str = "10000000-0000-0000-0000-000000000001";

async fn insert_message(pool: &PgPool, replying_to_id: Option<Uuid>) -> anyhow::Result<Uuid> {
    let id = Uuid::now_v7();
    sqlx::query!(
        r#"
        INSERT INTO email_messages (id, link_id, thread_id, replying_to_id)
        VALUES ($1, $2, $3, $4)
        "#,
        id,
        Uuid::parse_str(LINK_ID)?,
        Uuid::parse_str(THREAD_ID)?,
        replying_to_id,
    )
    .execute(pool)
    .await?;
    Ok(id)
}

async fn row_version(pool: &PgPool, id: Uuid) -> anyhow::Result<String> {
    Ok(sqlx::query_scalar!(
        r#"SELECT xmin::text AS "xmin!" FROM email_messages WHERE id = $1"#,
        id
    )
    .fetch_one(pool)
    .await?)
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../fixtures", scripts("links", "threads"))
)]
async fn unchanged_replying_to_id_is_found_without_a_rewrite(
    pool: Pool<Postgres>,
) -> anyhow::Result<()> {
    let link_id = Uuid::parse_str(LINK_ID)?;
    let parent = insert_message(&pool, None).await?;
    let reply = insert_message(&pool, Some(parent)).await?;
    let before = row_version(&pool, reply).await?;

    let found = update_db_message_replying_to_id(&pool, link_id, reply, Some(parent)).await?;

    assert!(found);
    assert_eq!(row_version(&pool, reply).await?, before);
    Ok(())
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../fixtures", scripts("links", "threads"))
)]
async fn changed_replying_to_id_is_written(pool: Pool<Postgres>) -> anyhow::Result<()> {
    let link_id = Uuid::parse_str(LINK_ID)?;
    let parent = insert_message(&pool, None).await?;
    let reply = insert_message(&pool, None).await?;

    let found = update_db_message_replying_to_id(&pool, link_id, reply, Some(parent)).await?;

    assert!(found);
    let stored = sqlx::query_scalar!(
        r#"SELECT replying_to_id FROM email_messages WHERE id = $1"#,
        reply
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(stored, Some(parent));
    Ok(())
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../fixtures", scripts("links", "threads"))
)]
async fn missing_message_is_not_found(pool: Pool<Postgres>) -> anyhow::Result<()> {
    let link_id = Uuid::parse_str(LINK_ID)?;
    let parent = insert_message(&pool, None).await?;

    let found =
        update_db_message_replying_to_id(&pool, link_id, Uuid::now_v7(), Some(parent)).await?;

    assert!(!found);
    Ok(())
}

async fn insert_threaded_message(
    pool: &PgPool,
    global_id: &str,
    in_reply_to: Option<&str>,
) -> anyhow::Result<Uuid> {
    let id = Uuid::now_v7();
    let headers =
        in_reply_to.map(|parent| serde_json::json!([{"name": "In-Reply-To", "value": parent}]));
    sqlx::query!(
        r#"
        INSERT INTO email_messages (id, link_id, thread_id, global_id, headers_jsonb)
        VALUES ($1, $2, $3, $4, $5)
        "#,
        id,
        Uuid::parse_str(LINK_ID)?,
        Uuid::parse_str(THREAD_ID)?,
        global_id,
        headers,
    )
    .execute(pool)
    .await?;
    Ok(id)
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../fixtures", scripts("links", "threads"))
)]
async fn replies_match_message_ids_from_the_old_send_domain(
    pool: Pool<Postgres>,
) -> anyhow::Result<()> {
    // Scheduled sends were named under `send.macro.com` before the brand's
    // domain; replies to them carry that id and must still find them.
    let old = "<0190f0a0-0000-7000-8000-000000000001.0190f0a0-0000-7000-8000-000000000002@send.macro.com>";
    let new = "<0190f0a0-0000-7000-8000-000000000003.0190f0a0-0000-7000-8000-000000000004@send.amalgament.com>";
    let old_parent = insert_threaded_message(&pool, old, None).await?;
    let old_reply = insert_threaded_message(&pool, "<reply-1@mail.example>", Some(old)).await?;
    let new_parent = insert_threaded_message(&pool, new, None).await?;
    let new_reply = insert_threaded_message(&pool, "<reply-2@mail.example>", Some(new)).await?;

    let mut conn = pool.acquire().await?;
    update_thread_messages_replying_to(
        &mut conn,
        Uuid::parse_str(THREAD_ID)?,
        Uuid::parse_str(LINK_ID)?,
    )
    .await?;

    let replying_to = |id: Uuid| {
        sqlx::query_scalar!(
            r#"SELECT replying_to_id FROM email_messages WHERE id = $1"#,
            id
        )
        .fetch_one(&pool)
    };
    assert_eq!(replying_to(old_reply).await?, Some(old_parent));
    assert_eq!(replying_to(new_reply).await?, Some(new_parent));
    Ok(())
}
