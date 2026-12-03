use chrono::TimeZone as _;
use sqlx::{Pool, Postgres};

use super::*;

const CHANNEL: Uuid = Uuid::from_u128(0x11111111_1111_1111_1111_111111111111);

fn at(minute: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 16, 12, 0, 0).unwrap() + chrono::Duration::minutes(minute)
}

fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

async fn insert_message(
    pool: &Pool<Postgres>,
    message_id: Uuid,
    parent_type: &str,
    parent_id: &str,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    edited_at: Option<DateTime<Utc>>,
    deleted_at: Option<DateTime<Utc>>,
) -> anyhow::Result<()> {
    sqlx::query!(
        r#"
        INSERT INTO comms_messages
            (id, parent_entity_type, parent_entity_id, sender_id, content, created_at, updated_at, edited_at, deleted_at)
        VALUES ($1, $2, $3, 'macro|user1@test.com', 'hello', $4, $5, $6, $7)
        "#,
        message_id,
        parent_type,
        parent_id,
        created_at,
        updated_at,
        edited_at.map(|t| t.naive_utc()),
        deleted_at.map(|t| t.naive_utc()),
    )
    .execute(pool)
    .await?;
    Ok(())
}

#[sqlx::test(
    migrations = "../../crates/macro_db_client/migrations",
    fixtures(
        path = "../../../../../crates/comms_db_client/fixtures",
        scripts("channels")
    )
)]
async fn channel_changes_cover_new_edited_and_deleted_messages(
    pool: Pool<Postgres>,
) -> anyhow::Result<()> {
    let channel = CHANNEL.to_string();
    insert_message(
        &pool,
        id(1),
        "channel",
        &channel,
        at(-60),
        at(-60),
        None,
        None,
    )
    .await?;
    insert_message(
        &pool,
        id(2),
        "channel",
        &channel,
        at(-60),
        at(-60),
        Some(at(1)),
        None,
    )
    .await?;
    insert_message(
        &pool,
        id(3),
        "channel",
        &channel,
        at(-60),
        at(-60),
        None,
        Some(at(2)),
    )
    .await?;
    insert_message(&pool, id(4), "channel", &channel, at(3), at(3), None, None).await?;
    insert_message(
        &pool,
        id(5),
        "channel",
        &channel,
        at(-60),
        at(4),
        None,
        None,
    )
    .await?;
    // A document discussion is not a channel message.
    insert_message(
        &pool,
        id(6),
        "document",
        "doc-reconcile-test",
        at(5),
        at(5),
        None,
        None,
    )
    .await?;

    let changed = changed_channel_messages(&pool, at(0), None, 10).await?;

    assert_eq!(
        changed
            .iter()
            .map(|row| (row.message_id, row.changed_at))
            .collect::<Vec<_>>(),
        vec![
            (id(2), at(1)),
            (id(3), at(2)),
            (id(4), at(3)),
            (id(5), at(4))
        ]
    );
    assert!(changed.iter().all(|row| row.channel_id == CHANNEL));

    // Keyset paging resumes after the last row and ends on an empty page.
    let first = changed_channel_messages(&pool, at(0), None, 3).await?;
    let last = first.last().expect("three rows");
    let rest =
        changed_channel_messages(&pool, at(0), Some((last.changed_at, last.message_id)), 3).await?;
    assert_eq!(first.len(), 3);
    assert_eq!(
        rest.iter().map(|row| row.message_id).collect::<Vec<_>>(),
        vec![id(5)]
    );
    Ok(())
}

async fn insert_session(
    pool: &Pool<Postgres>,
    session_id: Uuid,
    created_at: DateTime<Utc>,
    modified_at: DateTime<Utc>,
) -> anyhow::Result<()> {
    sqlx::query!(
        r#"
        INSERT INTO agent_session
            (id, owner_id, bot_id, model, harness, workspace, for_warming, created_at, modified_at)
        VALUES ($1, 'macro|owner@example.com', $2, 'test', 'macrod', '/workspace', false, $3, $4)
        "#,
        session_id,
        Uuid::from_u128(0xa9e7),
        created_at,
        modified_at,
    )
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_log(
    pool: &Pool<Postgres>,
    session_id: Uuid,
    created_at: DateTime<Utc>,
) -> anyhow::Result<()> {
    sqlx::query!(
        r#"
        INSERT INTO agent_session_log (id, agent_session_id, direction, content, created_at)
        VALUES ($1, $2, 'to_server', '{}'::jsonb, $3)
        "#,
        macro_uuid::generate_uuid_v7(),
        session_id,
        created_at,
    )
    .execute(pool)
    .await?;
    Ok(())
}

#[sqlx::test(migrations = "../../crates/macro_db_client/migrations")]
async fn session_changes_cover_new_renamed_and_active_sessions(
    pool: Pool<Postgres>,
) -> anyhow::Result<()> {
    // Untouched since long before the window.
    insert_session(&pool, id(1), at(-60), at(-60)).await?;
    insert_log(&pool, id(1), at(-50)).await?;
    // Old session, but a turn appended to its log inside the window. The
    // append does not move `modified_at`.
    insert_session(&pool, id(2), at(-60), at(-60)).await?;
    insert_log(&pool, id(2), at(-50)).await?;
    insert_log(&pool, id(2), at(1)).await?;
    // Renamed inside the window.
    insert_session(&pool, id(3), at(-60), at(2)).await?;
    // Created inside the window, no log yet.
    insert_session(&pool, id(4), at(3), at(3)).await?;

    let changed = changed_agent_sessions(&pool, at(0), None, 10).await?;

    assert_eq!(
        changed
            .iter()
            .map(|row| (row.id, row.changed_at))
            .collect::<Vec<_>>(),
        vec![(id(2), at(1)), (id(3), at(2)), (id(4), at(3))]
    );

    let first = changed_agent_sessions(&pool, at(0), None, 2).await?;
    let last = first.last().expect("two rows");
    let rest = changed_agent_sessions(&pool, at(0), Some((last.changed_at, last.id)), 2).await?;
    assert_eq!(
        rest.iter().map(|row| row.id).collect::<Vec<_>>(),
        vec![id(4)]
    );

    // Epoch reads every session: this is the full sweep.
    let all = changed_agent_sessions(&pool, DateTime::<Utc>::UNIX_EPOCH, None, 10).await?;
    assert_eq!(all.len(), 4);
    Ok(())
}

#[sqlx::test(
    migrations = "../../crates/macro_db_client/migrations",
    fixtures(
        path = "../../../../../crates/comms_db_client/fixtures",
        scripts("channels")
    )
)]
async fn the_source_turns_changed_rows_into_indexing_work(
    pool: Pool<Postgres>,
) -> anyhow::Result<()> {
    insert_message(
        &pool,
        id(7),
        "channel",
        &CHANNEL.to_string(),
        at(1),
        at(1),
        None,
        None,
    )
    .await?;
    insert_session(&pool, id(8), at(2), at(2)).await?;
    let source = PgReconcileSource::new(pool.clone(), 1);

    let channels = source.changed(ReconcileKind::Channels, at(0), None).await?;
    assert_eq!(channels.rows, 1);
    assert_eq!(
        channels.next,
        Some(ReconcileCursor {
            changed_at: at(1),
            id: id(7).to_string()
        })
    );
    match channels.work.as_slice() {
        [ReconcileWork::Queue(SearchQueueMessage::ChannelMessageUpdate(update))] => {
            assert_eq!(update.channel_id, CHANNEL.to_string());
            assert_eq!(update.message_id, id(7).to_string());
            assert_eq!(update.index_override, None);
        }
        other => panic!("unexpected channel work {other:?}"),
    }
    // The page after the last row is empty, which ends a run.
    let after = source
        .changed(ReconcileKind::Channels, at(0), channels.next)
        .await?;
    assert_eq!(after.rows, 0);

    let sessions = source
        .changed(ReconcileKind::AgentSessions, at(0), None)
        .await?;
    match sessions.work.as_slice() {
        [ReconcileWork::AgentSession(session)] => assert_eq!(*session, id(8)),
        other => panic!("unexpected session work {other:?}"),
    }

    // Kinds served by the backfill source return empty pages on an empty
    // database instead of failing.
    for kind in [
        ReconcileKind::Documents,
        ReconcileKind::Projects,
        ReconcileKind::Chats,
        ReconcileKind::CalendarEvents,
        ReconcileKind::Calls,
        ReconcileKind::Emails,
    ] {
        let page = source.changed(kind, at(0), None).await?;
        assert_eq!(page.rows, 0, "{kind:?}");
        assert!(page.next.is_none(), "{kind:?}");
    }
    Ok(())
}
