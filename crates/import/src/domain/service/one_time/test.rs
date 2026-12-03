use std::sync::Mutex;

use chrono::SubsecRound;
use futures::future::BoxFuture;
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use macro_user_id::cowlike::CowLike;
use macro_user_id::user_id::MacroUserIdStr;
use sqlx::PgPool;

use super::*;
use crate::outbound::pg_import_repo::PgImportRepo;

#[derive(Default)]
struct Connections {
    listed: Vec<OneTimeConnection>,
    disconnected: Mutex<Vec<String>>,
}

impl OneTimeConnections for Connections {
    fn list(&self, _: u32) -> BoxFuture<'_, anyhow::Result<Vec<OneTimeConnection>>> {
        Box::pin(async { Ok(self.listed.clone()) })
    }

    fn disconnect<'a>(
        &'a self,
        connection: &'a OneTimeConnection,
    ) -> BoxFuture<'a, anyhow::Result<bool>> {
        Box::pin(async move {
            self.disconnected
                .lock()
                .unwrap()
                .push(connection.app_slug.clone());
            Ok(true)
        })
    }

    fn retry_provider_deletes(&self) -> BoxFuture<'_, anyhow::Result<u32>> {
        Box::pin(async { Ok(0) })
    }
}

async fn person(pool: &PgPool, label: &str) -> MacroUserIdStr<'static> {
    let id = uuid::Uuid::now_v7();
    let email = format!("{label}@example.com");
    let user_id = format!("macro|{email}");
    sqlx::query!(
        "INSERT INTO macro_user (id, username, email, stripe_customer_id) VALUES ($1, $2, $3, $2)",
        id,
        label,
        email,
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO \"User\" (id, email, macro_user_id) VALUES ($1, $2, $3)",
        user_id,
        email,
        id,
    )
    .execute(pool)
    .await
    .unwrap();
    MacroUserIdStr::parse_from_str(&user_id)
        .unwrap()
        .into_owned()
}

async fn run(
    pool: &PgPool,
    user: &MacroUserIdStr<'static>,
    source: &str,
    status: &str,
    at: DateTime<Utc>,
) {
    sqlx::query!(
        r#"INSERT INTO import_run (user_id, source, status, updated_at)
           VALUES ($1, $2, $3::text::import_run_status, $4)"#,
        user.as_ref(),
        source,
        status,
        at,
    )
    .execute(pool)
    .await
    .unwrap();
}

fn connection(user: &MacroUserIdStr<'static>, app: &str, at: DateTime<Utc>) -> OneTimeConnection {
    OneTimeConnection {
        user: user.clone(),
        app_slug: app.into(),
        account_id: format!("ca_{app}"),
        connected_at: at,
    }
}

/// Only a connection whose app's latest import finished cleanly, after it
/// was connected and at least the grace period ago, is disconnected.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn only_a_connection_whose_import_finished_cleanly_long_enough_ago_goes(pool: PgPool) {
    let repo = PgImportRepo::new(pool.clone());
    let user = person(&pool, "one-time-sweep").await;
    let now = Utc::now().trunc_subsecs(0);
    let connected = now - Duration::hours(48);

    // HubSpot: imported cleanly 30 hours ago, after connecting. Goes.
    run(
        &pool,
        &user,
        "hubspot",
        "completed",
        now - Duration::hours(30),
    )
    .await;
    // Notion: imported cleanly an hour ago. Stays for the grace period.
    run(
        &pool,
        &user,
        "notion",
        "completed",
        now - Duration::hours(1),
    )
    .await;
    // Linear: a plan waits for approval. Stays.
    run(&pool, &user, "linear", "ready", now - Duration::hours(40)).await;
    // Jira: the import failed. Stays so it can be retried.
    run(&pool, &user, "jira", "failed", now - Duration::hours(40)).await;
    // Asana: the clean import was before this connection was made. Stays.
    run(
        &pool,
        &user,
        "asana",
        "completed",
        now - Duration::hours(60),
    )
    .await;
    let connections = Arc::new(Connections {
        listed: ["hubspot", "notion", "linear", "jira", "asana", "pipedrive"]
            .into_iter()
            .map(|app| connection(&user, app, connected))
            .collect(),
        ..Connections::default()
    });
    let sweep = OneTimeSweep {
        connections: connections.clone(),
        grace: ONE_TIME_GRACE,
    };

    let disconnected = disconnect_finished(&repo, &sweep, now).await.unwrap();
    assert_eq!(disconnected, 1);
    // Pipedrive never imported: kept too.
    assert_eq!(
        *connections.disconnected.lock().unwrap(),
        vec!["hubspot".to_string()]
    );
}

#[test]
fn a_clean_import_waits_out_the_grace_period_and_must_follow_the_connection() {
    let user = MacroUserIdStr::parse_from_str("macro|a@example.com")
        .unwrap()
        .into_owned();
    let now = Utc::now();
    let connected = now - Duration::hours(48);
    let item = connection(&user, "hubspot", connected);
    let clean = |hours| AppImportActivity::Clean {
        finished_at: now - Duration::hours(hours),
    };
    assert!(finished_with(&item, clean(24), ONE_TIME_GRACE, now));
    assert!(!finished_with(&item, clean(23), ONE_TIME_GRACE, now));
    assert!(
        !finished_with(&item, clean(49), ONE_TIME_GRACE, now),
        "before connecting"
    );
    for kept in [
        AppImportActivity::Busy,
        AppImportActivity::Unclean,
        AppImportActivity::Never,
    ] {
        assert!(!finished_with(&item, kept, ONE_TIME_GRACE, now), "{kept:?}");
    }
}
