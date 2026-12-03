use super::*;
use crate::domain::models::PipedreamConnection;
use crate::domain::ports::ConnectionStore;
use chrono::TimeZone;
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use sqlx::PgPool;

const OWNER: &str = "macro|owner@example.com";
const OTHER: &str = "macro|other@example.com";
const STAFF: &str = "macro|staff@example.com";
const TEAM: Uuid = Uuid::from_u128(0x019a0000_0000_7000_8000_0000000000a1);

fn id(user_id: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str(user_id)
        .unwrap()
        .into_owned()
}

fn at(minute: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 13, 12, minute, 0).unwrap()
}

async fn connect_github(repo: &PgConnectionRepo) {
    repo.save(&PipedreamConnection {
        user_id: id(OWNER),
        app_slug: "github".into(),
        server_name: "GitHub".into(),
        account_id: "ca_owner".into(),
        enabled: true,
        provider: crate::domain::models::ConnectionProvider::Pipedream,
    })
    .await
    .unwrap();
}

fn share(grantee: ShareGrantee, mode: ShareMode, minute: u32) -> ConnectionShare {
    ConnectionShare {
        id: Uuid::now_v7(),
        owner_id: id(OWNER),
        app_slug: "github".into(),
        account_id: "ca_owner".into(),
        team_id: TEAM,
        grantee,
        mode,
        routine_id: None,
        granted_by: id(OWNER),
        created_at: at(minute),
        revoked_at: None,
    }
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("users", "other_user", "team"))
)]
async fn memberships_name_the_team_and_staff_seats(pool: PgPool) {
    let repo = PgConnectionRepo::new(pool);
    assert_eq!(
        repo.membership(&id(OWNER)).await.unwrap(),
        Some(TeamMembership {
            team_id: TEAM,
            staff_seat: false
        })
    );
    assert_eq!(
        repo.membership(&id(STAFF)).await.unwrap(),
        Some(TeamMembership {
            team_id: TEAM,
            staff_seat: true
        })
    );
    assert_eq!(
        repo.membership(&id("macro|nobody@example.com"))
            .await
            .unwrap(),
        None
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("users", "other_user", "team"))
)]
async fn routine_draft_grants_live_beside_people_grants(pool: PgPool) {
    let repo = PgConnectionRepo::new(pool);
    connect_github(&repo).await;
    let people = share(ShareGrantee::Team, ShareMode::ReadOnly, 0);
    repo.insert_share(&people).await.unwrap();
    let routines = share(ShareGrantee::Team, ShareMode::RoutineDrafts, 1);
    repo.insert_share(&routines).await.unwrap();
    let one_routine = ConnectionShare {
        routine_id: Some(Uuid::from_u128(7)),
        ..share(ShareGrantee::Team, ShareMode::RoutineDrafts, 2)
    };
    repo.insert_share(&one_routine).await.unwrap();
    // Sharing again replaces only the grant in the same place.
    let routines_again = share(ShareGrantee::Team, ShareMode::RoutineDrafts, 3);
    repo.insert_share(&routines_again).await.unwrap();

    let live = repo.live_shares_of(&id(OWNER), "github").await.unwrap();
    let ids: Vec<Uuid> = live.iter().map(|share| share.id).collect();
    assert_eq!(ids, [people.id, one_routine.id, routines_again.id]);
    assert_eq!(live[1].routine_id, Some(Uuid::from_u128(7)));
    assert_eq!(live[2].mode, ShareMode::RoutineDrafts);

    // Sharing with the team's people again leaves the routine grants alone.
    let people_again = share(ShareGrantee::Team, ShareMode::ReadWrite, 4);
    repo.insert_share(&people_again).await.unwrap();
    let ids: Vec<Uuid> = repo
        .live_shares_of(&id(OWNER), "github")
        .await
        .unwrap()
        .into_iter()
        .map(|share| share.id)
        .collect();
    assert_eq!(ids, [one_routine.id, routines_again.id, people_again.id]);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("users", "other_user", "team"))
)]
async fn a_grant_of_an_unknown_mode_is_skipped_by_readers(pool: PgPool) {
    let repo = PgConnectionRepo::new(pool.clone());
    connect_github(&repo).await;
    let people = share(ShareGrantee::Team, ShareMode::ReadOnly, 0);
    repo.insert_share(&people).await.unwrap();
    // A newer build's mode, as an older build would meet it.
    sqlx::query!("ALTER TABLE connection_shares DROP CONSTRAINT connection_shares_mode_check")
        .execute(&pool)
        .await
        .unwrap();
    let future = Uuid::now_v7();
    sqlx::query!(
        r#"
        INSERT INTO connection_shares
            (id, owner_id, app_slug, account_id, team_id, grantee_id, mode, granted_by, created_at)
        VALUES ($1, $2, 'github', 'ca_owner', $3, $4, 'future_mode', $2, $5)
        "#,
        future,
        OWNER,
        TEAM,
        OTHER,
        at(1),
    )
    .execute(&pool)
    .await
    .unwrap();

    let live: Vec<Uuid> = repo
        .live_shares_of(&id(OWNER), "github")
        .await
        .unwrap()
        .into_iter()
        .map(|share| share.id)
        .collect();
    assert_eq!(live, [people.id]);
    let reaching: Vec<Uuid> = repo
        .live_shares_reaching(&id(OTHER), TEAM)
        .await
        .unwrap()
        .into_iter()
        .map(|share| share.id)
        .collect();
    assert_eq!(reaching, [people.id]);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("users", "other_user", "team"))
)]
async fn sharing_again_replaces_the_live_grant_and_revoking_is_the_owners(pool: PgPool) {
    let repo = PgConnectionRepo::new(pool);
    connect_github(&repo).await;
    let team_read = share(ShareGrantee::Team, ShareMode::ReadOnly, 0);
    repo.insert_share(&team_read).await.unwrap();
    let member = share(ShareGrantee::Member(id(OTHER)), ShareMode::ReadWrite, 1);
    repo.insert_share(&member).await.unwrap();
    let team_write = share(ShareGrantee::Team, ShareMode::ReadWrite, 2);
    repo.insert_share(&team_write).await.unwrap();

    let live: Vec<Uuid> = repo
        .live_shares_of(&id(OWNER), "github")
        .await
        .unwrap()
        .into_iter()
        .map(|share| share.id)
        .collect();
    assert_eq!(live, [member.id, team_write.id]);

    let reaching = repo.live_shares_reaching(&id(OTHER), TEAM).await.unwrap();
    assert_eq!(reaching.len(), 2);
    assert_eq!(reaching[0].grantee, ShareGrantee::Member(id(OTHER)));
    assert_eq!(reaching[1].mode, ShareMode::ReadWrite);
    // A team-wide grant to another team reaches no one here.
    assert!(
        repo.live_shares_reaching(&id(OTHER), Uuid::from_u128(9))
            .await
            .unwrap()
            .iter()
            .all(|share| share.grantee != ShareGrantee::Team)
    );

    assert!(
        !repo
            .revoke_share(&id(OTHER), member.id, at(3))
            .await
            .unwrap()
    );
    assert!(
        repo.revoke_share(&id(OWNER), member.id, at(3))
            .await
            .unwrap()
    );
    assert!(
        !repo
            .revoke_share(&id(OWNER), member.id, at(4))
            .await
            .unwrap()
    );
    assert_eq!(
        repo.live_shares_reaching(&id(OTHER), TEAM)
            .await
            .unwrap()
            .len(),
        1
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("users", "other_user", "team"))
)]
async fn disconnecting_deletes_grants_and_keeps_the_use_log(pool: PgPool) {
    let repo = PgConnectionRepo::new(pool);
    connect_github(&repo).await;
    let granted = share(ShareGrantee::Team, ShareMode::ReadWrite, 0);
    repo.insert_share(&granted).await.unwrap();
    for (minute, tool, outcome) in [
        (1, "GITHUB_LIST_REPOSITORIES", UseOutcome::Ok),
        (2, "GITHUB_CREATE_AN_ISSUE", UseOutcome::Refused),
    ] {
        repo.record_use(&ShareUse {
            id: Uuid::now_v7(),
            share_id: Some(granted.id),
            owner_id: id(OWNER),
            app_slug: "github".into(),
            account_id: "ca_owner".into(),
            grantee_id: id(OTHER),
            tool: tool.into(),
            read_only: true,
            outcome,
            used_at: at(minute),
        })
        .await
        .unwrap();
    }

    repo.delete(&id(OWNER), "github").await.unwrap();
    assert!(
        repo.live_shares_reaching(&id(OTHER), TEAM)
            .await
            .unwrap()
            .is_empty()
    );

    let owners = repo.uses_of(&id(OWNER), "github", 10).await.unwrap();
    assert_eq!(
        owners
            .iter()
            .map(|used| (used.tool.as_str(), used.outcome))
            .collect::<Vec<_>>(),
        [
            ("GITHUB_CREATE_AN_ISSUE", UseOutcome::Refused),
            ("GITHUB_LIST_REPOSITORIES", UseOutcome::Ok),
        ]
    );
    assert_eq!(repo.uses_by(&id(OTHER), 1).await.unwrap().len(), 1);
    assert!(repo.uses_by(&id(OWNER), 10).await.unwrap().is_empty());
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("users", "other_user", "team"))
)]
async fn a_grant_needs_a_connection(pool: PgPool) {
    let repo = PgConnectionRepo::new(pool);
    let refused = repo
        .insert_share(&share(ShareGrantee::Team, ShareMode::ReadOnly, 0))
        .await;
    assert!(refused.is_err());
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("users", "other_user", "team"))
)]
async fn counts_finishes_and_prunes_uses(pool: PgPool) {
    let repo = PgConnectionRepo::new(pool);
    connect_github(&repo).await;
    let granted = share(ShareGrantee::Team, ShareMode::ReadWrite, 0);
    repo.insert_share(&granted).await.unwrap();
    let record = |minute: u32, read_only: bool, outcome: UseOutcome| ShareUse {
        id: Uuid::now_v7(),
        share_id: Some(granted.id),
        owner_id: id(OWNER),
        app_slug: "github".into(),
        account_id: "ca_owner".into(),
        grantee_id: id(OTHER),
        tool: "GITHUB_ANYTHING".into(),
        read_only,
        outcome,
        used_at: at(minute),
    };
    let pending = record(30, false, UseOutcome::Pending);
    for used in [
        record(1, true, UseOutcome::Ok),
        record(29, false, UseOutcome::Error),
        record(30, true, UseOutcome::Refused),
        pending.clone(),
    ] {
        repo.record_use(&used).await.unwrap();
    }
    // Another share of the same connection counts toward the connection's
    // limits, never the first share's own.
    let member = share(ShareGrantee::Member(id(OTHER)), ShareMode::ReadOnly, 2);
    repo.insert_share(&member).await.unwrap();
    repo.record_use(&ShareUse {
        share_id: Some(member.id),
        read_only: true,
        ..record(30, true, UseOutcome::Ok)
    })
    .await
    .unwrap();
    let shared = crate::domain::models::SharedConnection {
        share_id: granted.id,
        connection: PipedreamConnection {
            user_id: id(OWNER),
            app_slug: "github".into(),
            server_name: "GitHub".into(),
            account_id: "ca_owner".into(),
            enabled: true,
            provider: crate::domain::models::ConnectionProvider::Pipedream,
        },
        mode: ShareMode::ReadWrite,
    };
    // Refusals do not count; a pending call does.
    assert_eq!(
        repo.share_use_counts(&shared, at(29), at(0)).await.unwrap(),
        ShareUseCounts {
            last_minute: 2,
            connection_last_minute: 3,
            today: 4,
            writes_today: 2
        }
    );
    assert_eq!(
        repo.share_use_counts(&shared, at(29), at(10))
            .await
            .unwrap()
            .today,
        3
    );
    // Another account of the same app is another connection.
    let other_account = crate::domain::models::SharedConnection {
        connection: PipedreamConnection {
            account_id: "ca_other".into(),
            ..shared.connection.clone()
        },
        ..shared.clone()
    };
    assert_eq!(
        repo.share_use_counts(&other_account, at(29), at(0))
            .await
            .unwrap(),
        ShareUseCounts::default()
    );

    repo.finish_use(pending.id, UseOutcome::Ok).await.unwrap();
    let outcomes: Vec<UseOutcome> = repo
        .uses_by(&id(OTHER), 10)
        .await
        .unwrap()
        .into_iter()
        .map(|used| used.outcome)
        .collect();
    assert!(outcomes.contains(&UseOutcome::Ok));
    assert!(!outcomes.contains(&UseOutcome::Pending));
    // A finished use is not finished again.
    repo.finish_use(pending.id, UseOutcome::Error)
        .await
        .unwrap();
    assert!(
        !repo
            .uses_by(&id(OTHER), 10)
            .await
            .unwrap()
            .iter()
            .any(|used| used.id == pending.id && used.outcome == UseOutcome::Error)
    );

    assert_eq!(repo.delete_uses_before(at(29)).await.unwrap(), 1);
    assert_eq!(repo.uses_by(&id(OTHER), 10).await.unwrap().len(), 4);
}

/// Every action is a write, so the write limit is the one in play.
struct AllWrites;

impl crate::domain::ports::ActionMetadata for AllWrites {
    async fn read_only(&self, _: &str, _: &str) -> anyhow::Result<Option<bool>> {
        Ok(Some(false))
    }
}

/// Concurrent calls through a share racing for the last writes of the day:
/// the limit check and the pending record are one step per connection, so
/// exactly the calls that fit are allowed and recorded, never more.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("users", "other_user", "team"))
)]
async fn concurrent_shared_calls_never_pass_a_limit(pool: PgPool) {
    use crate::domain::service::sharing::{
        ConnectionUse, UseGrant, UseRefusal, authorize_connection_use, limits,
    };

    let repo = PgConnectionRepo::new(pool.clone());
    connect_github(&repo).await;
    let granted = ShareGrantee::Team;
    let made = share(granted, ShareMode::ReadWrite, 0);
    repo.insert_share(&made).await.unwrap();
    // Five writes left today, used earlier than the last minute.
    let now = Utc::now();
    let day_start = now.date_naive().and_hms_opt(0, 0, 0).unwrap().and_utc();
    let earlier = (now - chrono::Duration::minutes(2)).max(day_start);
    for _ in 0..limits::CONNECTION_WRITES_PER_DAY - 5 {
        repo.record_use(&ShareUse {
            id: Uuid::now_v7(),
            share_id: Some(made.id),
            owner_id: id(OWNER),
            app_slug: "github".into(),
            account_id: "ca_owner".into(),
            grantee_id: id(OTHER),
            tool: "GITHUB_CREATE_AN_ISSUE".into(),
            read_only: false,
            outcome: UseOutcome::Ok,
            used_at: earlier,
        })
        .await
        .unwrap();
    }

    let principal = id(OTHER);
    let owner = id(OWNER);
    let decisions = futures::future::join_all((0..24).map(|_| {
        authorize_connection_use(
            &repo,
            &AllWrites,
            &crate::domain::ports::NoSupportRoles,
            ConnectionUse {
                principal: &principal,
                owner: &owner,
                app_slug: "github",
                action: "GITHUB_CREATE_AN_ISSUE",
            },
        )
    }))
    .await;

    let allowed: Vec<Uuid> = decisions
        .iter()
        .filter_map(|decision| match decision {
            Ok(UseGrant::Shared { use_id, .. }) => Some(*use_id),
            _ => None,
        })
        .collect();
    assert_eq!(allowed.len(), 5, "{decisions:?}");
    assert!(
        decisions
            .iter()
            .all(|decision| matches!(decision, Ok(_) | Err(UseRefusal::Limit))),
        "{decisions:?}"
    );
    // Each allowed call is already on record as pending, before dispatch.
    let pending: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM connection_share_uses WHERE outcome = 'pending' AND id = ANY($1)",
    )
    .bind(&allowed)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(pending, 5);
    let writes: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM connection_share_uses WHERE NOT read_only AND outcome <> 'refused'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(writes, i64::from(limits::CONNECTION_WRITES_PER_DAY));
}
