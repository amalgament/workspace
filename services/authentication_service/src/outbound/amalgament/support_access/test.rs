//! The stored staff answers against a migrated MacroDB, read back through the
//! rule's own SQL (`support_full_access_team`).

use macro_db_migrator::MACRO_DB_MIGRATIONS;
use sqlx::PgPool;

use super::*;
use crate::domain::amalgament::{
    credits::{
        ChargeBatch, ChargeFailure, CheckPurpose, CreditDecision, PendingUsage, PlatformCredits,
    },
    support_access::{SUPPORT_SEAT_RECENT_WINDOW, confirm_listed_staff, refresh_recent_seats},
};

const TEAM: Uuid = Uuid::from_u128(0xcccc_cccc_3333_4333_8333_cccc_cccc_cccc);
const PLATFORM_ORG: Uuid = Uuid::from_u128(0xaaaa_aaaa_1111_4111_8111_aaaa_aaaa_aaaa);
const STAFF_PERSON: Uuid = Uuid::from_u128(0xbbbb_bbbb_2222_4222_8222_bbbb_bbbb_bbbb);
const SEAT: &str = "macro|seat@seat.invalid";
const MEMBER: &str = "macro|member@seat.invalid";

/// The platform's answer for everyone: listed, not listed, or no answer.
struct Platform(Result<bool, BridgeError>);

impl PlatformCredits for Platform {
    async fn check_credit(
        &self,
        _platform_user: PlatformUserId,
        _platform_org: PlatformOrgId,
        _pending: PendingUsage,
        _purpose: CheckPurpose,
    ) -> Result<CreditDecision, BridgeError> {
        Ok(CreditDecision::Allowed)
    }

    async fn charge_batch(&self, _batch: &ChargeBatch) -> Result<i64, ChargeFailure> {
        Err(ChargeFailure::Unavailable)
    }

    async fn is_staff(
        &self,
        _platform_user: PlatformUserId,
        _platform_org: PlatformOrgId,
    ) -> Result<bool, BridgeError> {
        self.0
    }
}

fn user(id: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from(id.to_string()).unwrap()
}

/// One linked team with a member and a support seat on it.
async fn seat_fixture(pool: &PgPool) {
    for (index, id) in [SEAT, MEMBER].into_iter().enumerate() {
        let macro_user = Uuid::from_u128(0xffff_0000 + index as u128);
        let email = id.trim_start_matches("macro|");
        sqlx::query!(
            "INSERT INTO macro_user (id, username, email, stripe_customer_id)
             VALUES ($1, $2, $2, $2)",
            macro_user,
            email,
        )
        .execute(pool)
        .await
        .unwrap();
        sqlx::query!(
            r#"INSERT INTO "User" (id, email, macro_user_id) VALUES ($1, $2, $3)"#,
            id,
            email,
            macro_user,
        )
        .execute(pool)
        .await
        .unwrap();
    }
    sqlx::query!(
        "INSERT INTO team (id, name, owner_id) VALUES ($1, 'Operations', $2)",
        TEAM,
        MEMBER,
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO team_user (team_id, user_id, team_role)
         VALUES ($1, $2, 'owner'), ($1, $3, 'admin')",
        TEAM,
        MEMBER,
        SEAT,
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO amalgament_team_link (platform_org_id, macro_team_id) VALUES ($1, $2)",
        PLATFORM_ORG,
        TEAM,
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO amalgament_staff_seat (platform_user_id, platform_org_id, macro_user_id)
         VALUES ($1, $2, $3)",
        STAFF_PERSON,
        PLATFORM_ORG,
        SEAT,
    )
    .execute(pool)
    .await
    .unwrap();
}

/// The team the rule gives `viewer` full access to, as every reader asks it.
async fn full_access_team(pool: &PgPool, viewer: &str) -> Option<Uuid> {
    sqlx::query_scalar!("SELECT support_full_access_team($1)", viewer)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_seat_confirmed_as_listed_staff_opens_the_rule_for_its_team(pool: PgPool) {
    seat_fixture(&pool).await;
    let links = PgTeamMemberLinks::new(pool.clone());
    assert_eq!(full_access_team(&pool, SEAT).await, None);

    let seat = links.note_seat_session(&user(SEAT)).await.unwrap().unwrap();
    assert_eq!(seat.platform_user.as_uuid(), STAFF_PERSON);
    assert_eq!(seat.platform_org.as_uuid(), PLATFORM_ORG);
    // Seen, but not yet answered for: still closed.
    assert_eq!(full_access_team(&pool, SEAT).await, None);

    confirm_listed_staff(&links, &Platform(Ok(true)), &seat).await;
    assert_eq!(full_access_team(&pool, SEAT).await, Some(TEAM));
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_member_is_never_noted_as_a_seat(pool: PgPool) {
    seat_fixture(&pool).await;
    let links = PgTeamMemberLinks::new(pool.clone());

    assert_eq!(links.note_seat_session(&user(MEMBER)).await.unwrap(), None);
    assert!(
        links
            .recent_seats(SUPPORT_SEAT_RECENT_WINDOW)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(full_access_team(&pool, MEMBER).await, None);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_seat_the_platform_does_not_list_stays_closed(pool: PgPool) {
    seat_fixture(&pool).await;
    let links = PgTeamMemberLinks::new(pool.clone());
    links.note_seat_session(&user(SEAT)).await.unwrap();

    assert_eq!(
        refresh_recent_seats(&links, &Platform(Ok(false)))
            .await
            .unwrap(),
        1
    );
    assert_eq!(full_access_team(&pool, SEAT).await, None);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_staff_check_error_closes_an_open_rule_at_once(pool: PgPool) {
    seat_fixture(&pool).await;
    let links = PgTeamMemberLinks::new(pool.clone());
    links.note_seat_session(&user(SEAT)).await.unwrap();
    refresh_recent_seats(&links, &Platform(Ok(true)))
        .await
        .unwrap();
    assert_eq!(full_access_team(&pool, SEAT).await, Some(TEAM));

    refresh_recent_seats(&links, &Platform(Err(BridgeError::Unavailable)))
        .await
        .unwrap();

    assert_eq!(full_access_team(&pool, SEAT).await, None);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_seat_not_seen_recently_is_no_longer_asked_about(pool: PgPool) {
    seat_fixture(&pool).await;
    let links = PgTeamMemberLinks::new(pool.clone());
    links.note_seat_session(&user(SEAT)).await.unwrap();
    sqlx::query!(
        "UPDATE amalgament_support_staff_verdict
         SET session_seen_at = NOW() - INTERVAL '13 hours'"
    )
    .execute(&pool)
    .await
    .unwrap();

    assert_eq!(
        refresh_recent_seats(&links, &Platform(Ok(true)))
            .await
            .unwrap(),
        0
    );
    assert_eq!(full_access_team(&pool, SEAT).await, None);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn noting_a_session_keeps_the_stored_answer(pool: PgPool) {
    seat_fixture(&pool).await;
    let links = PgTeamMemberLinks::new(pool.clone());
    let seat = links.note_seat_session(&user(SEAT)).await.unwrap().unwrap();
    confirm_listed_staff(&links, &Platform(Ok(true)), &seat).await;

    links.note_seat_session(&user(SEAT)).await.unwrap();

    assert_eq!(full_access_team(&pool, SEAT).await, Some(TEAM));
}

async fn db_now(pool: &PgPool) -> DateTime<Utc> {
    sqlx::query_scalar!(r#"SELECT NOW() AS "now!""#)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Two refreshes race: the one asked first hears "listed" but writes last.
/// The newer "not listed" stands.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_listed_answer_asked_before_the_stored_one_is_dropped(pool: PgPool) {
    seat_fixture(&pool).await;
    let links = PgTeamMemberLinks::new(pool.clone());
    links.note_seat_session(&user(SEAT)).await.unwrap();
    let now = db_now(&pool).await;
    let asked_first = now - chrono::Duration::seconds(20);
    let asked_second = now - chrono::Duration::seconds(10);

    links
        .set_not_listed(&user(SEAT), Some(asked_second))
        .await
        .unwrap();
    links.set_listed(&user(SEAT), asked_first).await.unwrap();
    assert_eq!(full_access_team(&pool, SEAT).await, None);

    // The same question answered twice changes nothing either.
    links.set_listed(&user(SEAT), asked_second).await.unwrap();
    assert_eq!(full_access_team(&pool, SEAT).await, None);

    // A question asked after the stored answer is a newer answer.
    links.set_listed(&user(SEAT), now).await.unwrap();
    assert_eq!(full_access_team(&pool, SEAT).await, Some(TEAM));
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn not_listed_always_wins_and_blocks_older_listed_answers(pool: PgPool) {
    seat_fixture(&pool).await;
    let links = PgTeamMemberLinks::new(pool.clone());
    links.note_seat_session(&user(SEAT)).await.unwrap();
    let now = db_now(&pool).await;
    links.set_listed(&user(SEAT), now).await.unwrap();
    assert_eq!(full_access_team(&pool, SEAT).await, Some(TEAM));

    // Even one asked before the stored "listed", and one with no ask time.
    links
        .set_not_listed(&user(SEAT), Some(now - chrono::Duration::seconds(30)))
        .await
        .unwrap();
    assert_eq!(full_access_team(&pool, SEAT).await, None);
    links.set_listed(&user(SEAT), now).await.unwrap();
    assert_eq!(full_access_team(&pool, SEAT).await, None);

    links
        .set_listed(&user(SEAT), db_now(&pool).await)
        .await
        .unwrap();
    assert_eq!(full_access_team(&pool, SEAT).await, Some(TEAM));
    links.set_not_listed(&user(SEAT), None).await.unwrap();
    assert_eq!(full_access_team(&pool, SEAT).await, None);
}

/// The rule's five minutes run from when the platform was asked, not from
/// when the answer was written.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn an_answer_is_trusted_from_when_it_was_asked(pool: PgPool) {
    seat_fixture(&pool).await;
    let links = PgTeamMemberLinks::new(pool.clone());
    links.note_seat_session(&user(SEAT)).await.unwrap();
    let asked_long_ago = db_now(&pool).await - chrono::Duration::minutes(6);

    links.set_listed(&user(SEAT), asked_long_ago).await.unwrap();

    assert_eq!(full_access_team(&pool, SEAT).await, None);
}
