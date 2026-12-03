//! The support full access rule against Postgres, through the service: a
//! listed staff seat reaches what its own team owns and nothing else.

use super::user_id;
use crate::domain::{
    models::{
        AccessError, AccessLevel, EditAccessLevel, EntityPermission, EntityType, OwnerAccessLevel,
        SupportAccessAction, SupportAccessUse, ViewAccessLevel,
    },
    ports::{AccessibleDatabases, EntityAccessService},
    service::EntityAccessServiceImpl,
};
use crate::outbound::pg_access_repo::PgAccessRepository;
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use sqlx::PgPool;
use uuid::{Uuid, uuid};

const TEAM_A: Uuid = uuid!("a5000000-0000-0000-0000-00000000000a");
const SEAT_A: &str = "macro|sfa-seat-a@example.com";
const SEAT_A_STAFF_PERSON: Uuid = uuid!("a5000000-0000-0000-0000-0000000000f1");
const UNLISTED_SEAT_A: &str = "macro|sfa-unlisted-a@example.com";
const BOB: &str = "macro|sfa-bob@example.com";

const ALICE_DOCUMENT: Uuid = uuid!("a5000000-0000-0000-0000-0000000000d1");
const CAROL_DOCUMENT: Uuid = uuid!("a5000000-0000-0000-0000-0000000000d2");
const TEAMLESS_DOCUMENT: Uuid = uuid!("a5000000-0000-0000-0000-0000000000d3");
const CAROL_DOCUMENT_SHARED_WITH_ALICE: Uuid = uuid!("a5000000-0000-0000-0000-0000000000d4");
const ALICE_AND_CAROL_DOCUMENT: Uuid = uuid!("a5000000-0000-0000-0000-0000000000d5");
const TEAM_A_DOCUMENT: Uuid = uuid!("a5000000-0000-0000-0000-0000000000d6");
const BOB_CHAT: Uuid = uuid!("a5000000-0000-0000-0000-0000000000c1");
const BOB_FOLDER: Uuid = uuid!("a5000000-0000-0000-0000-0000000000e1");
const ALICE_DATABASE: Uuid = uuid!("a5000000-0000-0000-0000-0000000000b1");
const ALICE_DATABASE_ROW: Uuid = uuid!("a5000000-0000-0000-0000-0000000000b5");
const CAROL_DATABASE_ROW: Uuid = uuid!("a5000000-0000-0000-0000-0000000000b6");
const ALICE_MAIL_THREAD: Uuid = uuid!("a5000000-0000-0000-0000-000000000092");
const ALICE_MAIL_ATTACHMENT_DOCUMENT: Uuid = uuid!("a5000000-0000-0000-0000-0000000000d7");
const ALICE_SESSION: Uuid = uuid!("a5000000-0000-0000-0000-000000000071");
const ALICE_CALL_SESSION: Uuid = uuid!("a5000000-0000-0000-0000-000000000072");
const ALICE_PRIVATE_AGENT_SESSION: Uuid = uuid!("a5000000-0000-0000-0000-000000000073");
const ALICE_CHANNEL_MENTION_SESSION: Uuid = uuid!("a5000000-0000-0000-0000-000000000076");
const ALICE_CHANNEL_THREAD_SESSION: Uuid = uuid!("a5000000-0000-0000-0000-000000000077");
const ALICE_CHANNEL_AGENT_SESSION: Uuid = uuid!("a5000000-0000-0000-0000-000000000078");
const ALICE_DOCUMENT_SESSION: Uuid = uuid!("a5000000-0000-0000-0000-000000000079");
const ALICE_APP: Uuid = uuid!("a5000000-0000-0000-0000-0000000000a1");
const ALICE_ROUTINE: Uuid = uuid!("a5000000-0000-0000-0000-0000000000a2");

fn service(pool: &PgPool) -> EntityAccessServiceImpl<PgAccessRepository> {
    EntityAccessServiceImpl::new(PgAccessRepository::new(pool.clone()))
}

async fn level(
    pool: &PgPool,
    viewer: &str,
    entity_type: EntityType,
    entity_id: Uuid,
) -> Result<Option<AccessLevel>, AccessError> {
    service(pool)
        .get_access_level(Some(&user_id(viewer)), &entity_id.to_string(), entity_type)
        .await
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("support_full_access"))
)]
async fn a_listed_staff_seat_reads_and_edits_a_private_document_in_its_team(
    pool: PgPool,
) -> anyhow::Result<()> {
    let service = service(&pool);
    let seat = user_id(SEAT_A);

    let read = service
        .generate_entity_access_receipt::<ViewAccessLevel>(
            &seat,
            None,
            &ALICE_DOCUMENT.to_string(),
            EntityType::Document,
        )
        .await?;
    let edit = service
        .generate_entity_access_receipt::<EditAccessLevel>(
            &seat,
            None,
            &ALICE_DOCUMENT.to_string(),
            EntityType::Document,
        )
        .await?;

    for receipt in [read.entity_permission(), edit.entity_permission()] {
        assert_eq!(
            *receipt,
            EntityPermission::AccessLevel {
                access_level: AccessLevel::Owner
            }
        );
    }
    Ok(())
}

const OWNER_GATED: [(EntityType, Uuid); 3] = [
    (EntityType::Document, ALICE_DOCUMENT),
    (EntityType::Project, BOB_FOLDER),
    (EntityType::Database, ALICE_DATABASE),
];

async fn set_rule_level(pool: &PgPool, level: &str) -> anyhow::Result<()> {
    sqlx::query("UPDATE amalgament_support_settings SET access_level = $1::\"AccessLevel\"")
        .bind(level)
        .execute(pool)
        .await?;
    Ok(())
}

/// What each owner-only route reports once it knows the level, with the
/// request it came from.
const OWNER_ONLY_REQUESTS: [(SupportAccessAction, &str, &str); 4] = [
    (SupportAccessAction::Delete, "delete", "DELETE /items/x"),
    (
        SupportAccessAction::PermanentDelete,
        "permanent_delete",
        "DELETE /items/x/permanent",
    ),
    (
        SupportAccessAction::Share,
        "share",
        "PUT /items/x/permissions",
    ),
    (
        SupportAccessAction::OwnerChange,
        "owner_change",
        "PUT /items/x/revert_delete",
    ),
];

async fn owner_only_audit(
    pool: &PgPool,
) -> anyhow::Result<Vec<(String, Uuid, String, bool, String)>> {
    let mut rows: Vec<(String, Uuid, String, bool, String)> = sqlx::query!(
        r#"SELECT entity_type, entity_id, action, allowed, detail
           FROM amalgament_support_access_audit WHERE action <> 'read'"#
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(|row| {
        (
            row.entity_type,
            row.entity_id,
            row.action,
            row.allowed,
            row.detail.unwrap_or_default(),
        )
    })
    .collect();
    rows.sort();
    Ok(rows)
}

fn expected_owner_only_audit(allowed: bool) -> Vec<(String, Uuid, String, bool, String)> {
    let mut rows: Vec<(String, Uuid, String, bool, String)> = OWNER_GATED
        .iter()
        .flat_map(|(entity_type, entity_id)| {
            OWNER_ONLY_REQUESTS.map(|(_, action, detail)| {
                (
                    entity_type.as_ref().to_string(),
                    *entity_id,
                    action.to_string(),
                    allowed,
                    detail.to_string(),
                )
            })
        })
        .collect();
    rows.sort();
    rows
}

/// The stored setting is owner unless changed. Under it a listed staff seat
/// may delete, permanently delete, share and make other owner-only changes
/// to what its team owns, and each is recorded as what it is.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("support_full_access"))
)]
async fn under_the_owner_setting_owner_only_acts_are_given_and_recorded(
    pool: PgPool,
) -> anyhow::Result<()> {
    let service = service(&pool);
    let seat = user_id(SEAT_A);
    for (entity_type, entity_id) in OWNER_GATED {
        let level = service
            .get_access_level(Some(&seat), &entity_id.to_string(), entity_type)
            .await?;
        assert_eq!(level, Some(AccessLevel::Owner), "{entity_type:?}");
        for (action, _, detail) in OWNER_ONLY_REQUESTS {
            assert_eq!(
                service
                    .support_access_use(
                        &seat,
                        &entity_id.to_string(),
                        entity_type,
                        action,
                        Some(detail)
                    )
                    .await?,
                SupportAccessUse::Allowed
            );
        }
    }
    assert_eq!(
        owner_only_audit(&pool).await?,
        expected_owner_only_audit(true)
    );
    Ok(())
}

/// Turning the setting to edit needs no deploy: the same seat keeps edit
/// access and every owner-only request is refused and recorded as refused.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("support_full_access"))
)]
async fn under_the_edit_setting_owner_only_acts_are_refused_and_recorded(
    pool: PgPool,
) -> anyhow::Result<()> {
    set_rule_level(&pool, "edit").await?;
    let service = service(&pool);
    let seat = user_id(SEAT_A);
    for (entity_type, entity_id) in OWNER_GATED {
        let level = service
            .get_access_level(Some(&seat), &entity_id.to_string(), entity_type)
            .await?;
        assert_eq!(level, Some(AccessLevel::Edit), "{entity_type:?}");
        service
            .generate_entity_access_receipt::<EditAccessLevel>(
                &seat,
                None,
                &entity_id.to_string(),
                entity_type,
            )
            .await?;
        let owner = service
            .generate_entity_access_receipt::<OwnerAccessLevel>(
                &seat,
                None,
                &entity_id.to_string(),
                entity_type,
            )
            .await;
        assert!(
            matches!(owner, Err(AccessError::Unauthorized)),
            "{entity_type:?}"
        );
        assert!(
            service
                .check_access(
                    Some(&seat),
                    &entity_id.to_string(),
                    entity_type,
                    AccessLevel::Owner
                )
                .await
                .is_err()
        );
        for (action, _, detail) in OWNER_ONLY_REQUESTS {
            assert_eq!(
                service
                    .support_access_use(
                        &seat,
                        &entity_id.to_string(),
                        entity_type,
                        action,
                        Some(detail)
                    )
                    .await?,
                SupportAccessUse::Refused
            );
        }
    }
    let mut recorded = owner_only_audit(&pool).await?;
    // The edit receipts are on record too; they are not what this checks.
    recorded.retain(|row| row.2 != "edit");
    // The refused owner receipt was recorded first, with no request detail,
    // and the route's own report of the same hour does not replace it.
    let mut expected = expected_owner_only_audit(false);
    for row in &mut expected {
        if row.2 == "owner_change" {
            row.4.clear();
        }
    }
    assert_eq!(recorded, expected);

    // The lists follow the setting as well.
    assert_eq!(
        service.accessible_databases(&seat).await?,
        vec![(ALICE_DATABASE, AccessLevel::Edit)]
    );
    Ok(())
}

/// A delete refused under the edit setting and then allowed under the owner
/// setting in the same hour is two rows: the refusal does not hide the
/// delete that went through.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("support_full_access"))
)]
async fn a_refused_then_allowed_delete_in_one_hour_keeps_both_rows(
    pool: PgPool,
) -> anyhow::Result<()> {
    let service = service(&pool);
    let seat = user_id(SEAT_A);
    let document = ALICE_DOCUMENT.to_string();
    let delete = || {
        service.support_access_use(
            &seat,
            &document,
            EntityType::Document,
            SupportAccessAction::Delete,
            Some("DELETE /documents/x"),
        )
    };

    set_rule_level(&pool, "edit").await?;
    assert_eq!(delete().await?, SupportAccessUse::Refused);
    set_rule_level(&pool, "owner").await?;
    assert_eq!(delete().await?, SupportAccessUse::Allowed);
    assert_eq!(delete().await?, SupportAccessUse::Allowed);

    let outcomes: Vec<bool> = sqlx::query_scalar!(
        r#"SELECT allowed FROM amalgament_support_access_audit
           WHERE action = 'delete' ORDER BY allowed"#
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(outcomes, vec![false, true]);
    Ok(())
}

/// A setting nobody stored reads as the lesser level.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("support_full_access"))
)]
async fn a_missing_setting_reads_as_edit(pool: PgPool) -> anyhow::Result<()> {
    sqlx::query("DELETE FROM amalgament_support_settings")
        .execute(&pool)
        .await?;
    assert_eq!(
        level(&pool, SEAT_A, EntityType::Document, ALICE_DOCUMENT).await?,
        Some(AccessLevel::Edit)
    );
    Ok(())
}

/// AI chats, conversations and mail under another name stay closed inside
/// the team: every agent session, whether started on a document the team
/// owns, from a call, from a channel or direct message, or as a conversation
/// with an agent, a legacy AI chat, and a document imported from a mailbox
/// attachment. None of them is opened, listed, or answered in, and nothing is
/// recorded, while what the team owns otherwise still opens.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("support_full_access"))
)]
async fn ai_chats_conversations_and_mail_attachments_stay_closed(
    pool: PgPool,
) -> anyhow::Result<()> {
    // An app and a routine of Alice's, beside the fixture's own kinds.
    sqlx::query!(
        "INSERT INTO entity_access (entity_id, entity_type, source_id, source_type, access_level)
         VALUES ($1, 'app', $3, 'user', 'owner'), ($2, 'scheduled_action', $3, 'user', 'owner')",
        ALICE_APP,
        ALICE_ROUTINE,
        "macro|sfa-alice@example.com",
    )
    .execute(&pool)
    .await?;
    for (entity_type, entity_id) in [
        (EntityType::Document, ALICE_DOCUMENT),
        (EntityType::Database, ALICE_DATABASE),
        (EntityType::App, ALICE_APP),
        (EntityType::ScheduledAction, ALICE_ROUTINE),
    ] {
        assert_eq!(
            level(&pool, SEAT_A, entity_type, entity_id).await?,
            Some(AccessLevel::Owner),
            "{entity_type:?}"
        );
    }

    let closed = [
        (EntityType::AgentSession, ALICE_SESSION),
        (EntityType::AgentSession, ALICE_DOCUMENT_SESSION),
        (EntityType::AgentSession, ALICE_CALL_SESSION),
        (EntityType::AgentSession, ALICE_PRIVATE_AGENT_SESSION),
        (EntityType::AgentSession, ALICE_CHANNEL_MENTION_SESSION),
        (EntityType::AgentSession, ALICE_CHANNEL_THREAD_SESSION),
        (EntityType::AgentSession, ALICE_CHANNEL_AGENT_SESSION),
        (EntityType::Chat, BOB_CHAT),
        (EntityType::Document, ALICE_MAIL_ATTACHMENT_DOCUMENT),
    ];
    let service = service(&pool);
    let seat = user_id(SEAT_A);
    for (entity_type, entity_id) in closed {
        assert_eq!(
            level(&pool, SEAT_A, entity_type, entity_id).await?,
            None,
            "{entity_type:?} {entity_id}"
        );
        let read = service
            .generate_entity_access_receipt::<ViewAccessLevel>(
                &seat,
                None,
                &entity_id.to_string(),
                entity_type,
            )
            .await;
        assert!(read.is_err(), "{entity_type:?} {entity_id}");
    }
    for (entity_type, entity_id) in [
        (EntityType::AgentSession, ALICE_SESSION),
        (EntityType::Chat, BOB_CHAT),
    ] {
        for action in [SupportAccessAction::Read, SupportAccessAction::Answer] {
            assert_eq!(
                service
                    .support_access_use(&seat, &entity_id.to_string(), entity_type, action, None)
                    .await?,
                SupportAccessUse::NotSupportAccess,
                "{entity_type:?} {action:?}"
            );
        }
    }

    // The rule's own SQL lists neither kind, whoever asks it.
    for kind in ["agent_session", "chat"] {
        let listed: Vec<Uuid> = sqlx::query_scalar!(
            r#"SELECT id AS "id!" FROM support_full_access_entities($1, $2) AS covered(id)"#,
            SEAT_A,
            kind,
        )
        .fetch_all(&pool)
        .await?;
        assert!(listed.is_empty(), "{kind}");
    }
    let session_covered = sqlx::query_scalar!(
        r#"SELECT support_full_access_covers($1, 'agent_session', $2) AS "covered!""#,
        SEAT_A,
        ALICE_SESSION,
    )
    .fetch_one(&pool)
    .await?;
    assert!(!session_covered);
    let recorded = sqlx::query_scalar!(
        r#"SELECT COUNT(*) AS "count!" FROM amalgament_support_access_audit
           WHERE entity_type IN ('agent_session', 'chat')"#
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(recorded, 0);
    Ok(())
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("support_full_access"))
)]
async fn the_rule_reaches_every_kind_the_team_owns(pool: PgPool) -> anyhow::Result<()> {
    for (entity_type, entity_id) in [
        (EntityType::Document, ALICE_DOCUMENT),
        (EntityType::Project, BOB_FOLDER),
        (EntityType::Database, ALICE_DATABASE),
        (EntityType::DatabaseRow, ALICE_DATABASE_ROW),
    ] {
        assert_eq!(
            level(&pool, SEAT_A, entity_type, entity_id).await?,
            Some(AccessLevel::Owner),
            "{entity_type:?}"
        );
    }
    Ok(())
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("support_full_access"))
)]
async fn nothing_outside_the_seats_team_is_reached(pool: PgPool) -> anyhow::Result<()> {
    for (entity_type, entity_id) in [
        (EntityType::Document, CAROL_DOCUMENT),
        (EntityType::Document, TEAMLESS_DOCUMENT),
        // Shared with a member of the seat's team, but owned by another team.
        (EntityType::Document, CAROL_DOCUMENT_SHARED_WITH_ALICE),
        // Owned by a member of the seat's team and by someone on another team.
        (EntityType::Document, ALICE_AND_CAROL_DOCUMENT),
        (EntityType::DatabaseRow, CAROL_DATABASE_ROW),
    ] {
        assert_eq!(
            level(&pool, SEAT_A, entity_type, entity_id).await?,
            None,
            "{entity_type:?} {entity_id}"
        );
    }
    Ok(())
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("support_full_access"))
)]
async fn an_owner_on_a_second_team_refuses_the_entity(pool: PgPool) -> anyhow::Result<()> {
    assert_eq!(
        level(&pool, SEAT_A, EntityType::Project, BOB_FOLDER).await?,
        Some(AccessLevel::Owner)
    );
    sqlx::query!("ALTER TABLE team_user DROP CONSTRAINT team_user_user_id_unique")
        .execute(&pool)
        .await?;
    sqlx::query!(
        "INSERT INTO team_user (team_id, user_id, team_role)
         VALUES ('a5000000-0000-0000-0000-00000000000b', $1, 'member')",
        BOB,
    )
    .execute(&pool)
    .await?;

    assert_eq!(
        level(&pool, SEAT_A, EntityType::Project, BOB_FOLDER).await?,
        None
    );
    Ok(())
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("support_full_access"))
)]
async fn a_seat_on_a_second_team_gets_nothing(pool: PgPool) -> anyhow::Result<()> {
    sqlx::query!("ALTER TABLE team_user DROP CONSTRAINT team_user_user_id_unique")
        .execute(&pool)
        .await?;
    sqlx::query!(
        "INSERT INTO team_user (team_id, user_id, team_role)
         VALUES ('a5000000-0000-0000-0000-00000000000b', $1, 'member')",
        SEAT_A,
    )
    .execute(&pool)
    .await?;

    assert_eq!(
        level(&pool, SEAT_A, EntityType::Document, ALICE_DOCUMENT).await?,
        None
    );
    assert_eq!(
        level(&pool, SEAT_A, EntityType::Document, CAROL_DOCUMENT).await?,
        None
    );
    Ok(())
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("support_full_access"))
)]
async fn a_seat_that_is_not_listed_staff_gets_nothing(pool: PgPool) -> anyhow::Result<()> {
    assert_eq!(
        level(&pool, UNLISTED_SEAT_A, EntityType::Document, ALICE_DOCUMENT).await?,
        None
    );
    let edit = service(&pool)
        .generate_entity_access_receipt::<EditAccessLevel>(
            &user_id(UNLISTED_SEAT_A),
            None,
            &ALICE_DOCUMENT.to_string(),
            EntityType::Document,
        )
        .await;
    assert!(matches!(edit, Err(AccessError::Unauthorized)));
    Ok(())
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("support_full_access"))
)]
async fn an_ordinary_member_gets_nothing_from_the_rule(pool: PgPool) -> anyhow::Result<()> {
    assert_eq!(
        level(&pool, BOB, EntityType::Document, ALICE_DOCUMENT).await?,
        None
    );
    Ok(())
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("support_full_access"))
)]
async fn the_teams_switch_turns_the_rule_off(pool: PgPool) -> anyhow::Result<()> {
    sqlx::query!(
        "UPDATE team SET support_full_access = FALSE WHERE id = $1",
        TEAM_A,
    )
    .execute(&pool)
    .await?;

    assert_eq!(
        level(&pool, SEAT_A, EntityType::Document, ALICE_DOCUMENT).await?,
        None
    );
    assert!(
        service(&pool)
            .accessible_databases(&user_id(SEAT_A))
            .await?
            .is_empty()
    );
    Ok(())
}

/// The platform's answer is trusted for five minutes. A staff check that
/// errors clears it and one that stops running lets it lapse; either way the
/// rule closes.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("support_full_access"))
)]
async fn a_cleared_or_lapsed_staff_answer_closes_the_rule(pool: PgPool) -> anyhow::Result<()> {
    sqlx::query!(
        "UPDATE amalgament_support_staff_verdict
         SET staff_confirmed_at = NOW() - INTERVAL '6 minutes' WHERE macro_user_id = $1",
        SEAT_A,
    )
    .execute(&pool)
    .await?;
    assert_eq!(
        level(&pool, SEAT_A, EntityType::Document, ALICE_DOCUMENT).await?,
        None
    );

    sqlx::query!(
        "UPDATE amalgament_support_staff_verdict
         SET staff_confirmed_at = NOW() - INTERVAL '4 minutes' WHERE macro_user_id = $1",
        SEAT_A,
    )
    .execute(&pool)
    .await?;
    assert_eq!(
        level(&pool, SEAT_A, EntityType::Document, ALICE_DOCUMENT).await?,
        Some(AccessLevel::Owner)
    );

    sqlx::query!(
        "UPDATE amalgament_support_staff_verdict
         SET staff_confirmed_at = NULL WHERE macro_user_id = $1",
        SEAT_A,
    )
    .execute(&pool)
    .await?;
    assert_eq!(
        level(&pool, SEAT_A, EntityType::Document, ALICE_DOCUMENT).await?,
        None
    );
    Ok(())
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("support_full_access"))
)]
async fn lists_include_what_the_rule_gives(pool: PgPool) -> anyhow::Result<()> {
    assert_eq!(
        service(&pool)
            .accessible_databases(&user_id(SEAT_A))
            .await?,
        vec![(ALICE_DATABASE, AccessLevel::Owner)]
    );
    // The listing itself is on record, under the team's id.
    let listed = sqlx::query!(
        r#"SELECT entity_type, entity_id, action FROM amalgament_support_access_audit"#
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].entity_type, "database");
    assert_eq!(listed[0].entity_id, TEAM_A);
    assert_eq!(listed[0].action, "list");
    assert!(
        service(&pool)
            .accessible_databases(&user_id(UNLISTED_SEAT_A))
            .await?
            .is_empty()
    );

    let documents: Vec<Uuid> = sqlx::query_scalar!(
        r#"SELECT id AS "id!" FROM support_full_access_entities($1, 'document') AS covered(id)
           ORDER BY id"#,
        SEAT_A,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(documents, vec![ALICE_DOCUMENT, TEAM_A_DOCUMENT]);
    Ok(())
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("support_full_access"))
)]
async fn a_connected_mailbox_stays_closed(pool: PgPool) -> anyhow::Result<()> {
    assert_eq!(
        level(&pool, SEAT_A, EntityType::EmailThread, ALICE_MAIL_THREAD).await?,
        None
    );
    let receipts = service(&pool)
        .generate_email_thread_view_access_receipts(
            &user_id(SEAT_A),
            None,
            &[ALICE_MAIL_THREAD.to_string()],
        )
        .await;
    assert!(matches!(
        receipts[&ALICE_MAIL_THREAD.to_string()],
        Err(AccessError::Unauthorized)
    ));
    // The rule's own SQL refuses the kind too, whoever asks it.
    let covered = sqlx::query_scalar!(
        r#"SELECT support_full_access_covers($1, 'email_thread', $2) AS "covered!""#,
        SEAT_A,
        ALICE_MAIL_THREAD,
    )
    .fetch_one(&pool)
    .await?;
    assert!(!covered);
    let audited =
        sqlx::query_scalar!(r#"SELECT COUNT(*) AS "count!" FROM amalgament_support_access_audit"#)
            .fetch_one(&pool)
            .await?;
    assert_eq!(audited, 0);
    Ok(())
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("support_full_access"))
)]
async fn each_grant_is_recorded_once_per_entity_action_and_hour(
    pool: PgPool,
) -> anyhow::Result<()> {
    let service = service(&pool);
    let seat = user_id(SEAT_A);
    for _ in 0..3 {
        service
            .generate_entity_access_receipt::<ViewAccessLevel>(
                &seat,
                None,
                &ALICE_DOCUMENT.to_string(),
                EntityType::Document,
            )
            .await?;
    }
    service
        .generate_entity_access_receipt::<EditAccessLevel>(
            &seat,
            None,
            &ALICE_DOCUMENT.to_string(),
            EntityType::Document,
        )
        .await?;
    // Refused, so not recorded.
    let _ = level(&pool, SEAT_A, EntityType::Document, CAROL_DOCUMENT).await?;

    let rows = sqlx::query!(
        r#"SELECT macro_user_id, platform_user_id, team_id, entity_type, entity_id, action,
                  hour_bucket = date_trunc('hour', occurred_at) AS "in_its_hour!"
           FROM amalgament_support_access_audit ORDER BY action"#
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(rows.len(), 2);
    for (row, action) in rows.iter().zip(["edit", "read"]) {
        assert_eq!(row.macro_user_id, SEAT_A);
        assert_eq!(row.platform_user_id, SEAT_A_STAFF_PERSON);
        assert_eq!(row.team_id, TEAM_A);
        assert_eq!(row.entity_type, "document");
        assert_eq!(row.entity_id, ALICE_DOCUMENT);
        assert_eq!(row.action, action);
        assert!(row.in_its_hour);
    }
    Ok(())
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("support_full_access"))
)]
async fn the_audit_record_is_append_only_until_it_is_two_years_old(
    pool: PgPool,
) -> anyhow::Result<()> {
    level(&pool, SEAT_A, EntityType::Document, ALICE_DOCUMENT).await?;

    let update = sqlx::query!("UPDATE amalgament_support_access_audit SET action = 'edit'")
        .execute(&pool)
        .await;
    assert!(update.is_err());
    let delete = sqlx::query!("DELETE FROM amalgament_support_access_audit")
        .execute(&pool)
        .await;
    assert!(delete.is_err());
    let truncate = sqlx::query!("TRUNCATE amalgament_support_access_audit")
        .execute(&pool)
        .await;
    assert!(truncate.is_err());

    // Only a row past its retention may go. Aging one needs the trigger out
    // of the way, which nothing but this test does.
    sqlx::query!(
        "ALTER TABLE amalgament_support_access_audit
         DISABLE TRIGGER amalgament_support_access_audit_append_only"
    )
    .execute(&pool)
    .await?;
    sqlx::query!(
        "UPDATE amalgament_support_access_audit SET occurred_at = NOW() - INTERVAL '3 years'"
    )
    .execute(&pool)
    .await?;
    sqlx::query!(
        "ALTER TABLE amalgament_support_access_audit
         ENABLE TRIGGER amalgament_support_access_audit_append_only"
    )
    .execute(&pool)
    .await?;
    let deleted = sqlx::query!("DELETE FROM amalgament_support_access_audit")
        .execute(&pool)
        .await?;
    assert_eq!(deleted.rows_affected(), 1);
    Ok(())
}
