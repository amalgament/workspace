//! A mailbox whose token can't be had waits as a whole, not one folder at a
//! time.

use super::fixture;
use crate::domain::mailbox::*;
use email_api_client::domain::models::{
    EmailApiError, MailFolder, MailboxChangePage, MailboxMessage, ProviderId, StreamToken,
};
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use sqlx::PgPool;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use uuid::Uuid;

/// Refuses every folder page the way a missing token does, and counts them.
#[derive(Default)]
struct NoToken {
    pages: Arc<AtomicUsize>,
}

impl MailboxGateway for NoToken {
    async fn folders(&self, _: MailboxKey) -> Result<Vec<MailFolder>, EmailApiError> {
        Ok(Vec::new())
    }
    async fn changes(
        &self,
        _: MailboxKey,
        _: &ProviderId,
        _: Option<&StreamToken>,
    ) -> Result<MailboxChangePage, EmailApiError> {
        self.pages.fetch_add(1, Ordering::SeqCst);
        Err(EmailApiError::CredentialsUnavailable {
            message: "Microsoft authorization is temporarily unavailable: test".into(),
        })
    }
    async fn message(
        &self,
        _: MailboxKey,
        _: &ProviderId,
        _: &[MailFolder],
    ) -> Result<Option<MailboxMessage>, EmailApiError> {
        Ok(None)
    }
    async fn admitted_requests(&self, _: MailboxKey) -> Option<u64> {
        None
    }
}

async fn add_folder(db: &PgPool, link: Uuid, scope: &str) {
    sqlx::query!(
        "INSERT INTO email_sync_streams (id,link_id,generation,kind,scope_id) VALUES ($1,$2,1,'mail_folder',$3)",
        Uuid::now_v7(),
        link,
        scope
    )
    .execute(db)
    .await
    .unwrap();
}

/// Seconds until each of the link's folder streams is due, soonest first.
async fn waits(db: &PgPool, link: Uuid) -> Vec<f64> {
    sqlx::query_scalar!(
        r#"SELECT EXTRACT(EPOCH FROM next_run_at - now())::float8 AS "wait!" FROM email_sync_streams
           WHERE link_id = $1 AND kind = 'mail_folder' ORDER BY next_run_at"#,
        link
    )
    .fetch_all(db)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_token_refusal_defers_every_folder_of_the_mailbox(db: PgPool) {
    let (repo, link) = fixture(&db).await;
    for scope in ["inbox", "sent", "archive"] {
        add_folder(&db, link, scope).await;
    }
    // Another mailbox's folder is not held back.
    let other = Uuid::now_v7();
    sqlx::query!(r#"
        INSERT INTO email_links (id,macro_id,fusionauth_user_id,email_address,provider,grant_generation)
        VALUES ($1,'macro|outlook-other@example.com','outlook-other','outlook-other@example.com','OUTLOOK',1)
    "#,other).execute(&db).await.unwrap();
    add_folder(&db, other, "inbox").await;
    let provider = NoToken::default();
    let pages = provider.pages.clone();
    let service = MailboxSyncService::new(repo.clone(), provider, repo.clone());

    let first = service.enumerate_once().await;
    assert!(matches!(
        first,
        Err(MailboxError::Provider(
            EmailApiError::CredentialsUnavailable { .. }
        ))
    ));
    // The other mailbox's folder is still due: it is claimed and refused too.
    assert!(service.enumerate_once().await.is_err());
    // Nothing of either mailbox is due any more, so one refusal per mailbox
    // asked for a token, not one per folder.
    assert!(!service.enumerate_once().await.unwrap());
    assert_eq!(pages.load(Ordering::SeqCst), 2);

    for wait in waits(&db, link).await {
        assert!(wait > 20.0, "folder due again in {wait} s");
    }
    for wait in waits(&db, other).await {
        assert!(wait > 20.0, "folder due again in {wait} s");
    }
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_deferral_never_brings_a_later_folder_forward(db: PgPool) {
    let (repo, link) = fixture(&db).await;
    add_folder(&db, link, "later").await;
    sqlx::query!(
        "UPDATE email_sync_streams SET next_run_at = now() + interval '1 hour' WHERE link_id = $1 AND scope_id = 'later'",
        link
    )
    .execute(&db)
    .await
    .unwrap();
    let mailbox = MailboxKey {
        link_id: link,
        sync_generation: 1,
        grant_generation: 1,
    };

    repo.defer_streams(mailbox, 30).await.unwrap();

    let waits = waits(&db, link).await;
    assert!(waits[0] > 20.0 && waits[0] <= 30.0, "{waits:?}");
    assert!(waits[1] > 3000.0, "{waits:?}");
}
