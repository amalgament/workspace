use std::sync::Arc;

use macro_db_migrator::MACRO_DB_MIGRATIONS;
use sqlx::PgPool;

use super::*;
use crate::domain::models::Secrets;
use crate::domain::ports::{CallSlot, SecretSealer};
use crate::outbound::aes_gcm_sealer::AesGcmSealer;
use crate::test_support::{settings, stored};

const TEAM_A: Uuid = Uuid::from_u128(0xa000_0000_0000_0000_0000_0000_0000_000a);
const TEAM_B: Uuid = Uuid::from_u128(0xb000_0000_0000_0000_0000_0000_0000_000b);

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn connections_are_kept_per_team_with_the_login_sealed(pool: PgPool) {
    let repo = PgConnectionRepo::new(pool.clone());
    let sealer: Arc<dyn SecretSealer> = Arc::new(AesGcmSealer::new(&[1; 32]));
    let secrets = Secrets {
        token: Some("tok-SECRET-pg".to_owned()),
        ..Secrets::default()
    };
    let mut row = stored(
        &sealer,
        TEAM_A,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        Some(&secrets),
        false,
    );
    row.connection.name = "Lender".to_owned();

    assert!(repo.insert(&row).await.unwrap());
    let mut same_name = stored(
        &sealer,
        TEAM_A,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        None,
        false,
    );
    same_name.connection.name = "LENDER".to_owned();
    assert!(!repo.insert(&same_name).await.unwrap(), "one name per team");
    let mut other_team = same_name.clone();
    other_team.connection.team_id = TEAM_B;
    assert!(repo.insert(&other_team).await.unwrap());

    let read = repo.get(row.connection.id).await.unwrap().unwrap();
    assert_eq!(read.connection.hosts, vec!["api.example.com".to_owned()]);
    assert_eq!(read.connection.auth.kind, AuthKind::Bearer);
    let raw: Vec<u8> = sqlx::query_scalar("SELECT secrets FROM custom_connections WHERE id = $1")
        .bind(row.connection.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!String::from_utf8_lossy(&raw).contains("tok-SECRET-pg"));
    assert_eq!(repo.list(TEAM_A).await.unwrap().len(), 1);

    assert!(
        !repo
            .set_secrets(row.connection.id, TEAM_B, b"x", None)
            .await
            .unwrap()
    );
    assert!(
        repo.set_secrets(row.connection.id, TEAM_A, b"y", None)
            .await
            .unwrap()
    );
    let replaced = repo.get(row.connection.id).await.unwrap().unwrap();
    assert_eq!(replaced.connection.secret_version, 1);
    assert_eq!(replaced.sealed.as_deref(), Some(&b"y"[..]));

    assert!(!repo.delete(row.connection.id, TEAM_B).await.unwrap());
    assert!(repo.delete(row.connection.id, TEAM_A).await.unwrap());
    assert!(repo.get(row.connection.id).await.unwrap().is_none());
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn parallel_calls_never_pass_a_connections_cap(pool: PgPool) {
    let repo = PgConnectionRepo::new(pool.clone());
    let sealer: Arc<dyn SecretSealer> = Arc::new(AesGcmSealer::new(&[1; 32]));
    let row = stored(
        &sealer,
        TEAM_A,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        None,
        false,
    );
    assert!(repo.insert(&row).await.unwrap());
    let id = row.connection.id;

    // Thirty calls at once against a cap of five: exactly five count.
    let taken = futures::future::join_all((0..30).map(|_| {
        let repo = repo.clone();
        async move { repo.take_call(id, 5, 1_000).await.unwrap() == CallSlot::Taken }
    }))
    .await;

    assert_eq!(taken.iter().filter(|taken| **taken).count(), 5);
    let counted: i32 = sqlx::query_scalar(
        "SELECT calls FROM custom_connection_calls WHERE connection_id = $1 AND window_kind = 'minute'",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(counted, 5);
    // Another connection has its own count.
    let other = stored(
        &sealer,
        TEAM_A,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        None,
        false,
    );
    assert!(repo.insert(&other).await.unwrap());
    assert_eq!(
        repo.take_call(other.connection.id, 5, 1_000).await.unwrap(),
        CallSlot::Taken
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn parallel_calls_never_pass_a_connections_daily_cap(pool: PgPool) {
    let repo = PgConnectionRepo::new(pool.clone());
    let sealer: Arc<dyn SecretSealer> = Arc::new(AesGcmSealer::new(&[1; 32]));
    let row = stored(
        &sealer,
        TEAM_A,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        None,
        false,
    );
    assert!(repo.insert(&row).await.unwrap());
    let id = row.connection.id;

    // Thirty calls at once against a day of four and a roomy minute.
    let slots = futures::future::join_all((0..30).map(|_| {
        let repo = repo.clone();
        async move { repo.take_call(id, 1_000, 4).await.unwrap() }
    }))
    .await;

    assert_eq!(
        slots
            .iter()
            .filter(|slot| **slot == CallSlot::Taken)
            .count(),
        4
    );
    assert_eq!(
        slots
            .iter()
            .filter(|slot| **slot == CallSlot::DayFull)
            .count(),
        26
    );
    let day: i32 = sqlx::query_scalar(
        "SELECT calls FROM custom_connection_calls WHERE connection_id = $1 AND window_kind = 'day'",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(day, 4);
}

/// A split sign-in: one API host, the sign-in on another.
fn split_sign_in(sealer: &Arc<dyn SecretSealer>, team: Uuid) -> StoredConnection {
    let mut row = stored(
        sealer,
        team,
        &["api.example.com"],
        crate::domain::models::AuthSettings {
            token_url: Some("https://sso.example.com/adfs/oauth2/token".to_owned()),
            ..settings(AuthKind::OauthPassword)
        },
        None,
        false,
    );
    row.connection.name = format!("Split sign-in {}", row.connection.id);
    row
}

async fn update(pool: &PgPool, id: Uuid, set: &str) -> Result<(), sqlx::Error> {
    // Test-only statements against the schema's CHECK; never cached.
    sqlx::query(&format!(
        "UPDATE custom_connections SET {set} WHERE id = $1"
    ))
    .bind(id)
    .execute(pool)
    .await
    .map(|_| ())
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn the_schema_keeps_one_api_host_and_the_token_url_on_it_or_the_token_host(pool: PgPool) {
    let repo = PgConnectionRepo::new(pool.clone());
    let sealer: Arc<dyn SecretSealer> = Arc::new(AesGcmSealer::new(&[1; 32]));
    let row = split_sign_in(&sealer, TEAM_A);
    assert!(repo.insert(&row).await.unwrap());
    let id = row.connection.id;
    let read = repo.get(id).await.unwrap().unwrap();
    assert_eq!(
        read.connection.token_host.as_deref(),
        Some("sso.example.com")
    );

    for (what, set) in [
        (
            "two API hosts",
            "hosts = ARRAY['api.example.com', 'sso.example.com']",
        ),
        (
            "a token URL on a third host",
            "token_url = 'https://evil.example.net/token'",
        ),
        (
            "a token host that is not the token URL's",
            "token_host = 'login.example.com'",
        ),
        (
            "a token host equal to the API host",
            "token_url = 'https://api.example.com/token', token_host = 'api.example.com'",
        ),
        ("a token host with no token URL", "token_url = NULL"),
        (
            "a token URL off the API host with no token host",
            "token_host = NULL",
        ),
        (
            "a token URL that is not https",
            "token_url = 'http://sso.example.com/token'",
        ),
    ] {
        assert!(
            update(&pool, id, set).await.is_err(),
            "{what} must be refused"
        );
    }

    // Rows the one-host check allowed stay valid: no token host, the token
    // URL on the API host in any case or with a trailing dot.
    let legacy = stored(
        &sealer,
        TEAM_A,
        &["api.example.com"],
        crate::domain::models::AuthSettings {
            token_url: Some("https://API.example.com./oauth/token".to_owned()),
            ..settings(AuthKind::OauthClientCredentials)
        },
        None,
        false,
    );
    assert_eq!(legacy.connection.token_host, None);
    assert!(repo.insert(&legacy).await.unwrap());
    let bearer = stored(
        &sealer,
        TEAM_A,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        None,
        false,
    );
    assert!(repo.insert(&bearer).await.unwrap());

    // The same token host, moved within it, is still valid.
    update(&pool, id, "token_url = 'https://sso.example.com/v2/token'")
        .await
        .unwrap();
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_new_token_host_unconfirms_and_a_stale_confirmation_is_refused(pool: PgPool) {
    let repo = PgConnectionRepo::new(pool.clone());
    let sealer: Arc<dyn SecretSealer> = Arc::new(AesGcmSealer::new(&[1; 32]));
    let mut row = split_sign_in(&sealer, TEAM_A);
    row.connection.access_confirmed = false;
    assert!(repo.insert(&row).await.unwrap());
    let id = row.connection.id;
    let reads = row.connection.read_paths.clone();
    let confirmed = |pool: PgPool| async move {
        sqlx::query_scalar::<_, bool>(
            "SELECT access_confirmed FROM custom_connections WHERE id = $1",
        )
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap()
    };

    // A confirmation names the token host it was shown.
    assert!(
        !repo
            .set_access(id, TEAM_A, &reads, &[], None)
            .await
            .unwrap()
    );
    assert!(
        !repo
            .set_access(id, TEAM_A, &reads, &[], Some("login.example.com"))
            .await
            .unwrap()
    );
    assert!(!confirmed(pool.clone()).await);
    assert!(
        repo.set_access(id, TEAM_A, &reads, &[], Some("sso.example.com"))
            .await
            .unwrap()
    );
    assert!(confirmed(pool.clone()).await);

    // Same host: still confirmed. Another host: un-confirmed.
    assert!(
        repo.set_token_url(
            id,
            TEAM_A,
            "https://sso.example.com/v2/token",
            Some("sso.example.com")
        )
        .await
        .unwrap()
    );
    assert!(confirmed(pool.clone()).await);
    assert!(
        !repo
            .set_token_url(
                id,
                TEAM_B,
                "https://login.example.com/token",
                Some("login.example.com")
            )
            .await
            .unwrap()
    );
    assert!(
        repo.set_token_url(
            id,
            TEAM_A,
            "https://login.example.com/token",
            Some("login.example.com")
        )
        .await
        .unwrap()
    );
    assert!(!confirmed(pool.clone()).await);

    // Whatever writes the row, the schema un-confirms a new token host.
    assert!(
        repo.set_access(id, TEAM_A, &reads, &[], Some("login.example.com"))
            .await
            .unwrap()
    );
    update(
        &pool,
        id,
        "token_url = 'https://auth.example.com/token', token_host = 'auth.example.com', access_confirmed = TRUE",
    )
    .await
    .unwrap();
    assert!(!confirmed(pool.clone()).await);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn a_new_token_host_clears_the_login_and_a_stale_login_is_refused(pool: PgPool) {
    let repo = PgConnectionRepo::new(pool.clone());
    let sealer: Arc<dyn SecretSealer> = Arc::new(AesGcmSealer::new(&[1; 32]));
    let mut row = split_sign_in(&sealer, TEAM_A);
    row.sealed = Some(b"sealed-login".to_vec());
    assert!(repo.insert(&row).await.unwrap());
    let id = row.connection.id;
    let read = || async { repo.get(id).await.unwrap().unwrap() };

    // Another path on the same token host keeps the login.
    assert!(
        repo.set_token_url(
            id,
            TEAM_A,
            "https://sso.example.com/v2/token",
            Some("sso.example.com")
        )
        .await
        .unwrap()
    );
    let kept = read().await;
    assert_eq!(kept.sealed, row.sealed);
    assert_eq!(kept.connection.secret_version, 0);

    // Another token host clears it and moves the secret version on, once.
    assert!(
        repo.set_token_url(
            id,
            TEAM_A,
            "https://login.example.com/token",
            Some("login.example.com")
        )
        .await
        .unwrap()
    );
    let moved = read().await;
    assert_eq!(moved.sealed, None);
    assert_eq!(moved.connection.secret_version, 1);
    assert!(!moved.connection.access_confirmed);

    // A login typed on a page that showed the old host is refused.
    assert!(
        !repo
            .set_secrets(id, TEAM_A, b"stale", Some("sso.example.com"))
            .await
            .unwrap()
    );
    assert!(!repo.set_secrets(id, TEAM_A, b"stale", None).await.unwrap());
    assert_eq!(read().await.sealed, None);
    assert!(
        repo.set_secrets(id, TEAM_A, b"fresh", Some("login.example.com"))
            .await
            .unwrap()
    );
    let fresh = read().await;
    assert_eq!(fresh.sealed.as_deref(), Some(&b"fresh"[..]));
    assert_eq!(fresh.connection.secret_version, 2);

    // Moving the sign-in onto the API host is a new host too.
    assert!(
        repo.set_token_url(id, TEAM_A, "https://api.example.com/token", None)
            .await
            .unwrap()
    );
    let on_api = read().await;
    assert_eq!(on_api.sealed, None);
    assert_eq!(on_api.connection.secret_version, 3);

    // Whatever writes the row, the schema clears the login of a new token
    // host and moves the version on.
    assert!(repo.set_secrets(id, TEAM_A, b"again", None).await.unwrap());
    update(
        &pool,
        id,
        "token_url = 'https://auth.example.com/token', token_host = 'auth.example.com'",
    )
    .await
    .unwrap();
    let outside = read().await;
    assert_eq!(outside.sealed, None);
    assert_eq!(outside.connection.secret_version, 5);
}
