use macro_db_migrator::MACRO_DB_MIGRATIONS;
use serde_json::json;

use super::*;
use crate::domain::bounce::handle_received;

const LINK: Uuid = uuid::uuid!("0b000000-0000-0000-0000-00000000001a");
const TEAM: Uuid = uuid::uuid!("0b000000-0000-0000-0000-0000000000aa");
const SENT: Uuid = uuid::uuid!("0b000000-0000-0000-0000-0000000000e1");
const NDR: Uuid = uuid::uuid!("0b000000-0000-0000-0000-0000000000e2");
const ORIGINAL: &str = "SN6PR04MB1234ABCD@SN6PR04MB1234.namprd04.prod.outlook.com";

fn owner() -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str("macro|bounce-owner@test.com").unwrap()
}

async fn set_report(pool: &PgPool, headers: serde_json::Value, html: &str) {
    sqlx::query!(
        "UPDATE email_messages SET headers_jsonb = $2, body_html_sanitized = $3 WHERE id = $1",
        NDR,
        headers,
        html,
    )
    .execute(pool)
    .await
    .unwrap();
}

async fn held(pool: &PgPool) -> Vec<(String, String)> {
    sqlx::query!(
        "SELECT address, source FROM crm_contact_dnd
         WHERE team_id = $1 AND channel = 'email' AND state = 'blocked' ORDER BY address",
        TEAM,
    )
    .fetch_all(pool)
    .await
    .unwrap()
    .into_iter()
    .map(|row| (row.address, row.source))
    .collect()
}

const NDR_HTML: &str = "<p>Your message to <a href=\"mailto:lead@example.com\">lead@example.com</a> couldn&#39;t be delivered.</p><p>Remote server returned '550 5.1.10 RESOLVER.ADR.RecipientNotFound'</p><p>Original message headers:</p><pre>To: lead@example.com, other@example.com</pre>";

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../fixtures", scripts("email_bounces"))
)]
async fn an_ndr_holds_its_failed_recipient_once(pool: PgPool) {
    set_report(
        &pool,
        json!([
            {"name": "X-MS-Exchange-Message-Is-Ndr", "value": ""},
            {"name": "In-Reply-To", "value": format!("<{ORIGINAL}>")},
        ]),
        NDR_HTML,
    )
    .await;
    let store = PgBounceStore::new(pool.clone());
    let addresses = handle_received(&store, LINK, &owner(), NDR).await.unwrap();
    assert_eq!(addresses, vec!["lead@example.com".to_owned()]);
    assert_eq!(
        held(&pool).await,
        vec![("lead@example.com".to_owned(), "bounce".to_owned())]
    );
    let recorded = sqlx::query!(
        "SELECT address, sent_message_id, status, team_ids FROM email_bounces WHERE report_message_id = $1",
        NDR,
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].address, "lead@example.com");
    assert_eq!(recorded[0].sent_message_id, Some(SENT));
    assert_eq!(recorded[0].status.as_deref(), Some("5.1.10"));
    assert_eq!(recorded[0].team_ids, vec![TEAM]);

    // The same event again changes nothing.
    handle_received(&store, LINK, &owner(), NDR).await.unwrap();
    let rows = sqlx::query_scalar!("SELECT count(*) AS \"n!\" FROM email_bounces")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 1);
    let audits = sqlx::query_scalar!(
        "SELECT count(*) AS \"n!\" FROM crm_contact_dnd_audit WHERE team_id = $1",
        TEAM
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(audits, 1);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../fixtures", scripts("email_bounces"))
)]
async fn without_its_message_id_the_report_is_matched_in_its_thread(pool: PgPool) {
    set_report(
        &pool,
        json!([{"name": "X-MS-Exchange-Message-Is-Ndr", "value": ""}]),
        NDR_HTML,
    )
    .await;
    let store = PgBounceStore::new(pool.clone());
    let addresses = handle_received(&store, LINK, &owner(), NDR).await.unwrap();
    assert_eq!(addresses, vec!["lead@example.com".to_owned()]);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../fixtures", scripts("email_bounces"))
)]
async fn a_report_naming_someone_the_message_never_reached_holds_nobody(pool: PgPool) {
    set_report(
        &pool,
        json!([{"name": "X-Failed-Recipients", "value": "stranger@example.net"}]),
        "<p>Your message to stranger@example.net couldn't be delivered. 550 5.1.1</p>",
    )
    .await;
    let store = PgBounceStore::new(pool.clone());
    assert!(
        handle_received(&store, LINK, &owner(), NDR)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(held(&pool).await.is_empty());
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../fixtures", scripts("email_bounces"))
)]
async fn a_message_in_another_inbox_or_a_sent_one_is_not_read(pool: PgPool) {
    let store = PgBounceStore::new(pool.clone());
    assert!(store.report(Uuid::now_v7(), NDR).await.unwrap().is_none());
    assert!(store.report(LINK, SENT).await.unwrap().is_none());
    assert!(store.report(LINK, NDR).await.unwrap().is_some());
}

/// Make the report come from `address`, a contact of the inbox.
async fn report_from(pool: &PgPool, address: &str) {
    let contact = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO email_contacts (id, link_id, email_address, created_at, updated_at)
         VALUES ($1, $2, $3, NOW(), NOW())",
        contact,
        LINK,
        address,
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE email_messages SET from_contact_id = $2 WHERE id = $1",
        NDR,
        contact,
    )
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../fixtures", scripts("email_bounces"))
)]
async fn a_crafted_bounce_sent_into_the_thread_holds_nothing(pool: PgPool) {
    // Someone writes into the thread with report headers and a postmaster
    // address, naming a person the inbox never wrote to.
    report_from(&pool, "postmaster@attacker.example").await;
    set_report(
        &pool,
        json!([
            {"name": "X-Failed-Recipients", "value": "victim@example.org"},
            {"name": "Content-Type", "value": "multipart/report; report-type=delivery-status"},
        ]),
        "<p>Your message to victim@example.org couldn't be delivered. 550 5.1.1 User unknown</p>",
    )
    .await;
    let store = PgBounceStore::new(pool.clone());
    assert!(
        handle_received(&store, LINK, &owner(), NDR)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(held(&pool).await.is_empty());
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../fixtures", scripts("email_bounces"))
)]
async fn a_bounce_never_holds_its_own_sender(pool: PgPool) {
    // A recipient of the sent message writes into the thread posing as a
    // report about themselves: nothing is held.
    sqlx::query!(
        "UPDATE email_messages SET from_contact_id = $2 WHERE id = $1",
        NDR,
        uuid::uuid!("0b000000-0000-0000-0000-0000000000c3"),
    )
    .execute(&pool)
    .await
    .unwrap();
    set_report(
        &pool,
        json!([
            {"name": "X-MS-Exchange-Message-Is-Ndr", "value": ""},
            {"name": "X-Failed-Recipients", "value": "other@example.com"},
        ]),
        "<p>Your message to other@example.com couldn't be delivered. 550 5.1.1</p>",
    )
    .await;
    let store = PgBounceStore::new(pool.clone());
    assert!(
        handle_received(&store, LINK, &owner(), NDR)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(held(&pool).await.is_empty());
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../fixtures", scripts("email_bounces"))
)]
async fn a_report_naming_a_message_this_inbox_never_sent_is_not_matched_by_thread(pool: PgPool) {
    set_report(
        &pool,
        json!([
            {"name": "X-MS-Exchange-Message-Is-Ndr", "value": ""},
            {"name": "In-Reply-To", "value": "<someone-elses@example.net>"},
        ]),
        NDR_HTML,
    )
    .await;
    let store = PgBounceStore::new(pool.clone());
    assert!(
        handle_received(&store, LINK, &owner(), NDR)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(held(&pool).await.is_empty());
}
