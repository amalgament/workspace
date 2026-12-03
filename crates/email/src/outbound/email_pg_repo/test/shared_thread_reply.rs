use super::*;
use crate::domain::models::{CreateDraftInput, EmailErr};
use crate::domain::ports::NoOpEnqueuer;
use crate::domain::service::EmailServiceImpl;
use crate::domain::shared_thread_replies::{
    NoSharedThreadReplies, ReplyTargetInboxFuture, SharedThreadReplyAccess,
};
use crm::domain::service::NoOpCrmService;
use frecency::{domain::services::FrecencyQueryServiceImpl, outbound::postgres::FrecencyPgStorage};
use macro_event_broker::NoopMacroEventBroker;

/// Grants a reply into `inbox` for any message, as an edit share would.
struct GrantsInbox(Uuid);

impl SharedThreadReplyAccess for GrantsInbox {
    fn reply_target_inbox<'a>(
        &'a self,
        _actor: &'a MacroUserIdStr<'static>,
        _message_id: Uuid,
    ) -> ReplyTargetInboxFuture<'a> {
        let inbox = self.0;
        Box::pin(async move { Ok(Some(inbox)) })
    }
}

fn service(
    pool: Pool<Postgres>,
    shared_thread_replies: impl SharedThreadReplyAccess,
) -> EmailServiceImpl<
    EmailPgRepo,
    FrecencyQueryServiceImpl<FrecencyPgStorage>,
    NoOpEnqueuer,
    NoOpCrmService,
    (),
> {
    EmailServiceImpl {
        sender_provider: Arc::new(crate::domain::senders::UnavailableEmailSenderProvider),
        contact_gate: Arc::new(crate::domain::service::AllowAllContactGate),
        shared_thread_replies: Arc::new(shared_thread_replies),
        email_repo: EmailPgRepo::new(pool.clone()),
        frecency_service: FrecencyQueryServiceImpl::new(FrecencyPgStorage::new(pool)),
        enqueuer: NoOpEnqueuer,
        crm_service: NoOpCrmService,
        entity_access_management_service: (),
        macro_event_broker: NoopMacroEventBroker,
        sent_undo_delay_secs: 5,
    }
}

/// A second user with an inbox of their own; user1's thread is shared with them.
async fn insert_recipient_inbox(pool: &Pool<Postgres>) -> anyhow::Result<Uuid> {
    let inbox = Uuid::parse_str("dddddddd-dddd-dddd-dddd-dddddddddddd")?;
    sqlx::query!(
        "INSERT INTO email_links (id, macro_id, fusionauth_user_id, email_address, provider, is_sync_active, created_at, updated_at)
         VALUES ($1, 'macro|user2@example.com', 'fa-user-2', 'user2@example.com', 'GMAIL', true, NOW(), NOW())",
        inbox
    )
    .execute(pool)
    .await?;
    Ok(inbox)
}

fn recipient() -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str("macro|user2@example.com").unwrap()
}

fn reply_to(message: Uuid) -> CreateDraftInput {
    CreateDraftInput {
        frozen_signature_html: None,
        draft_generation: 0,
        sender_email: None,
        db_id: None,
        provider_id: None,
        replying_to_id: Some(message),
        provider_thread_id: None,
        thread_db_id: None,
        subject: "Re: Hello World".to_string(),
        to: vec![],
        cc: vec![],
        bcc: vec![],
        body_text: Some("Replying from my own inbox".to_string()),
        body_html: None,
        body_macro: None,
        headers_json: None,
        send_time: None,
        include_signature: None,
        actor: None,
        draft_client_binding: None,
        thread_client_binding: None,
    }
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("email_draft"))
)]
async fn shared_thread_reply_starts_a_thread_in_the_recipients_inbox(
    pool: Pool<Postgres>,
) -> anyhow::Result<()> {
    let owner_inbox = Uuid::parse_str("aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa")?;
    let owner_thread = Uuid::parse_str("11111111-1111-1111-1111-111111111111")?;
    let parent = Uuid::parse_str("ee000001-0000-0000-0000-000000000001")?;
    let recipient_inbox = insert_recipient_inbox(&pool).await?;
    let service = service(pool.clone(), GrantsInbox(owner_inbox));

    let saved = service
        .save_draft_for_user_impl(recipient(), Some(recipient_inbox), reply_to(parent))
        .await?;

    assert_eq!(saved.draft.link_id, recipient_inbox);
    assert_eq!(saved.draft.replying_to_id, Some(parent));
    assert_ne!(saved.draft.thread_db_id, owner_thread);
    assert_eq!(saved.draft.provider_thread_id, None);
    assert_eq!(
        saved.draft.headers_json,
        Some(serde_json::json!([{ "Macro-In-Reply-To": parent.to_string() }]))
    );

    // Saving again (an autosave with the server id) keeps the same reply.
    let mut autosave = reply_to(parent);
    autosave.db_id = Some(saved.draft.db_id);
    autosave.draft_generation = saved.draft.draft_generation;
    let resaved = service
        .save_draft_for_user_impl(recipient(), Some(recipient_inbox), autosave)
        .await?;
    assert_eq!(resaved.draft.db_id, saved.draft.db_id);

    // The owner's thread is untouched.
    let owner_messages = sqlx::query_scalar!(
        "SELECT COUNT(*) AS \"count!\" FROM email_messages WHERE thread_id = $1",
        owner_thread
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(owner_messages, 2);
    Ok(())
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("email_draft"))
)]
async fn reply_to_an_unshared_thread_is_not_found(pool: Pool<Postgres>) -> anyhow::Result<()> {
    let parent = Uuid::parse_str("ee000001-0000-0000-0000-000000000001")?;
    let recipient_inbox = insert_recipient_inbox(&pool).await?;
    let service = service(pool, NoSharedThreadReplies);

    let result = service
        .save_draft_for_user_impl(recipient(), Some(recipient_inbox), reply_to(parent))
        .await;

    assert!(matches!(result, Err(EmailErr::MessageNotFound(id)) if id == parent));
    Ok(())
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("email_draft"))
)]
async fn reply_cannot_adopt_a_draft_planted_for_an_unshared_message(
    pool: Pool<Postgres>,
) -> anyhow::Result<()> {
    let parent = Uuid::parse_str("ee000001-0000-0000-0000-000000000001")?;
    let recipient_inbox = insert_recipient_inbox(&pool).await?;
    let service = service(pool, NoSharedThreadReplies);

    // A draft whose client-written header names a message in another inbox.
    let mut planted = reply_to(parent);
    planted.replying_to_id = None;
    planted.headers_json = Some(serde_json::json!([{ "Macro-In-Reply-To": parent.to_string() }]));
    service
        .save_draft_for_user_impl(recipient(), Some(recipient_inbox), planted)
        .await?;

    let result = service
        .save_draft_for_user_impl(recipient(), Some(recipient_inbox), reply_to(parent))
        .await;

    assert!(matches!(result, Err(EmailErr::MessageNotFound(id)) if id == parent));
    Ok(())
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("email_draft"))
)]
async fn revoked_share_keeps_the_reply_draft_when_switching_inboxes(
    pool: Pool<Postgres>,
) -> anyhow::Result<()> {
    let owner_inbox = Uuid::parse_str("aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa")?;
    let parent = Uuid::parse_str("ee000001-0000-0000-0000-000000000001")?;
    let recipient_inbox = insert_recipient_inbox(&pool).await?;
    let other_inbox = Uuid::parse_str("dddddddd-0000-0000-0000-00000000000e")?;
    sqlx::query!(
        "INSERT INTO email_links (id, macro_id, fusionauth_user_id, email_address, provider, is_sync_active, created_at, updated_at)
         VALUES ($1, 'macro|user2@example.com', 'fa-user-2', 'user2-alt@example.com', 'GMAIL', true, NOW(), NOW())",
        other_inbox
    )
    .execute(&pool)
    .await?;
    let saved = service(pool.clone(), GrantsInbox(owner_inbox))
        .save_draft_for_user_impl(recipient(), Some(recipient_inbox), reply_to(parent))
        .await?;

    // The share is revoked, then the recipient picks their other inbox.
    let mut switch = reply_to(parent);
    switch.db_id = Some(saved.draft.db_id);
    switch.draft_generation = saved.draft.draft_generation;
    let result = service(pool.clone(), NoSharedThreadReplies)
        .save_draft_for_user_impl(recipient(), Some(other_inbox), switch)
        .await;

    assert!(matches!(result, Err(EmailErr::MessageNotFound(id)) if id == parent));
    let kept = sqlx::query_scalar!(
        "SELECT link_id FROM email_messages WHERE id = $1",
        saved.draft.db_id
    )
    .fetch_optional(&pool)
    .await?;
    assert_eq!(kept, Some(recipient_inbox));
    Ok(())
}

/// A gate holding one address on email and recording what it was asked.
struct HoldsOne(&'static str, std::sync::Mutex<Vec<String>>);

impl crm::domain::dnd::ContactGate for HoldsOne {
    fn check<'a>(
        &'a self,
        _: &'a MacroUserIdStr<'_>,
        channel: crm::domain::dnd::ContactChannel,
        recipients: &'a [String],
    ) -> futures::future::BoxFuture<'a, Result<(), crm::domain::dnd::Refusal>> {
        Box::pin(async move {
            self.1.lock().unwrap().extend(recipients.iter().cloned());
            let held: Vec<String> = recipients
                .iter()
                .filter(|address| address.eq_ignore_ascii_case(self.0))
                .cloned()
                .collect();
            if held.is_empty() {
                Ok(())
            } else {
                Err(crm::domain::dnd::Refusal::Held {
                    channel,
                    addresses: held,
                })
            }
        })
    }
}

/// The undo-window send (the path the API and agent tools use), on a reply
/// to a shared thread, asks do-not-contact before anything is stored: a held
/// recipient refuses the send whole and names them.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("email_draft"))
)]
async fn shared_thread_reply_send_to_someone_held_is_refused(
    pool: Pool<Postgres>,
) -> anyhow::Result<()> {
    let owner_inbox = Uuid::parse_str("aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa")?;
    let parent = Uuid::parse_str("ee000001-0000-0000-0000-000000000001")?;
    let recipient_inbox = insert_recipient_inbox(&pool).await?;
    let gate = Arc::new(HoldsOne("held@example.com", Default::default()));
    let mut service = service(pool.clone(), GrantsInbox(owner_inbox));
    service.contact_gate = gate.clone();

    let mut input = reply_to(parent);
    for email in ["free@example.com", "Held@Example.com"] {
        input.to.push(crate::domain::models::ContactInfo {
            email: email.into(),
            name: None,
            photo_url: None,
        });
    }
    let refused = service
        .send_message_for_user_impl(recipient(), Some(recipient_inbox), input)
        .await;
    let Err(EmailErr::InvalidDraft(reason)) = refused else {
        panic!("expected a refusal, got {refused:?}");
    };
    assert!(reason.contains("Held@Example.com"), "{reason}");
    assert!(!reason.contains("free@example.com"), "{reason}");
    assert_eq!(
        *gate.1.lock().unwrap(),
        ["free@example.com", "Held@Example.com"],
        "the gate saw every recipient"
    );
    let stored: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM email_messages WHERE link_id = $1")
            .bind(recipient_inbox)
            .fetch_one(&pool)
            .await?;
    assert_eq!(stored, 0, "a refused send stores nothing");
    Ok(())
}
