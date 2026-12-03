//! Connecting a mailbox through a Composio connected account.
//!
//! Starting asks Composio for a consent link. Completing verifies the
//! account is active and was connected for this user, reads the mailbox's
//! address once through the proxy, then creates the link (or, on a
//! reconnect, points the existing one at the new account) with its sync
//! policy in one transaction. The caller starts the first import afterwards.

use super::{Toolkit, store};
use anyhow::Context;
use macro_user_id::email::EmailStr;
use macro_user_id::user_id::MacroUserIdStr;
use models_email::service::link::{Link, UserProvider};
use pipedream_mcp::domain::models::{ConnectStart, PipedreamConnection};
use pipedream_mcp::domain::ports::{ConnectedAppProxy, PipedreamConnect, StartConnectionError};
use sqlx::PgPool;
use uuid::Uuid;

/// Gmail's profile: the address and the history id incremental sync starts
/// from (`users.getProfile`).
pub const GMAIL_PROFILE_URL: &str = "https://gmail.googleapis.com/gmail/v1/users/me/profile";

/// The Google account's primary calendar, whose id is the account's address
/// (`calendars.get`).
pub const GOOGLE_PRIMARY_CALENDAR_URL: &str =
    "https://www.googleapis.com/calendar/v3/calendars/primary";

/// The signed-in Microsoft user (`GET /me`).
pub const GRAPH_ME_URL: &str =
    "https://graph.microsoft.com/v1.0/me?$select=id,mail,userPrincipalName";

/// What the Composio `outlook` toolkit authorizes, in the spelling the
/// Microsoft grant projection uses, so the Outlook mail and calendar loops
/// treat the link like a native one.
pub const OUTLOOK_SCOPES: [&str; 6] = [
    "Calendars.ReadWrite",
    "Contacts.Read",
    "Mail.ReadWrite",
    "Mail.Send",
    "MailboxSettings.ReadWrite",
    "User.Read",
];

/// Why a Composio mail connection did not complete.
#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    /// The account is not active yet, or was not connected for this user.
    #[error("connected account not found for this user")]
    NotFound,
    /// The request does not describe a valid connection.
    #[error("{0}")]
    BadRequest(&'static str),
    /// Another account holds this mailbox, or it is being disconnected.
    #[error("{0}")]
    Conflict(&'static str),
    /// A new inbox would pass the per-person inbox limit.
    #[error("{}", email::domain::inbox_entitlement::INBOX_LIMIT_MESSAGE)]
    InboxLimitReached,
    /// Composio or the mail provider failed.
    #[error("the mail provider could not be reached")]
    Provider(#[source] anyhow::Error),
    /// Anything else.
    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

impl From<sqlx::Error> for ConnectError {
    fn from(error: sqlx::Error) -> Self {
        Self::Internal(error.into())
    }
}

/// Who is connecting.
#[derive(Clone, Debug)]
pub struct ConnectActor {
    /// The Macro user.
    pub macro_id: MacroUserIdStr<'static>,
    /// Their FusionAuth user id, the link's `fusionauth_user_id`.
    pub fusion_user_id: String,
}

/// Start a consent flow for `toolkit`. Returns the consent page and the
/// pending account the flow activates.
pub async fn start<C: PipedreamConnect>(
    composio: &C,
    actor: &ConnectActor,
    toolkit: Toolkit,
) -> Result<(String, String), ConnectError> {
    let start = composio
        .start_connection(
            &composio.external_user_id(&actor.macro_id),
            Some(toolkit.slug()),
        )
        .await
        .map_err(|error| match error {
            StartConnectionError::AppRequired | StartConnectionError::UnknownApp(_) => {
                ConnectError::BadRequest("this mail provider cannot be connected")
            }
            StartConnectionError::Internal(error) => ConnectError::Provider(error),
        })?;
    match start {
        ConnectStart::Redirect {
            redirect_url,
            account_id,
        } => Ok((redirect_url, account_id)),
        ConnectStart::HostedUi(_) => Err(ConnectError::Internal(anyhow::anyhow!(
            "the connections provider did not answer with a redirect"
        ))),
    }
}

/// The active account `account_id`, verified to be `toolkit`'s and to belong
/// to `actor`.
pub async fn verify_account<C: PipedreamConnect>(
    composio: &C,
    actor: &ConnectActor,
    toolkit: Toolkit,
    account_id: &str,
) -> Result<PipedreamConnection, ConnectError> {
    let account = composio
        .get_account(account_id)
        .await
        .map_err(ConnectError::Provider)?
        .ok_or(ConnectError::NotFound)?;
    if account.external_user_id.as_deref()
        != Some(composio.external_user_id(&actor.macro_id).as_str())
        || account.app_slug != toolkit.slug()
    {
        return Err(ConnectError::NotFound);
    }
    Ok(PipedreamConnection {
        user_id: actor.macro_id.clone(),
        app_slug: account.app_slug,
        server_name: toolkit.slug().to_owned(),
        account_id: account.id,
        enabled: true,
        provider: Default::default(),
    })
}

/// A Gmail mailbox as its profile describes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GmailProfile {
    /// The mailbox address.
    pub email: String,
    /// Where incremental sync starts.
    pub history_id: String,
}

/// An Outlook mailbox as Graph describes its user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlookIdentity {
    /// The mailbox address.
    pub email: String,
    /// Graph's id for the user, stable across address changes.
    pub mailbox_id: String,
}

/// Read Gmail's profile through the proxy.
pub async fn read_gmail_profile<C: ConnectedAppProxy>(
    composio: &C,
    connection: &PipedreamConnection,
) -> Result<GmailProfile, ConnectError> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Profile {
        email_address: String,
        history_id: String,
    }
    let profile: Profile = proxy_json(composio, connection, GMAIL_PROFILE_URL).await?;
    Ok(GmailProfile {
        email: profile.email_address,
        history_id: profile.history_id,
    })
}

/// Read the Microsoft user through the proxy.
pub async fn read_outlook_identity<C: ConnectedAppProxy>(
    composio: &C,
    connection: &PipedreamConnection,
) -> Result<OutlookIdentity, ConnectError> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Me {
        id: String,
        mail: Option<String>,
        user_principal_name: Option<String>,
    }
    let me: Me = proxy_json(composio, connection, GRAPH_ME_URL).await?;
    let email = me
        .mail
        .filter(|mail| !mail.is_empty())
        .or(me.user_principal_name)
        .ok_or(ConnectError::BadRequest(
            "this Microsoft account has no mailbox address",
        ))?;
    Ok(OutlookIdentity {
        email,
        mailbox_id: me.id,
    })
}

/// Read the Google account a Google Calendar connection is for: its primary
/// calendar's id, which is the account's address.
pub async fn read_google_calendar_identity<C: ConnectedAppProxy>(
    composio: &C,
    connection: &PipedreamConnection,
) -> Result<String, ConnectError> {
    #[derive(serde::Deserialize)]
    struct Calendar {
        id: String,
    }
    let calendar: Calendar = proxy_json(composio, connection, GOOGLE_PRIMARY_CALENDAR_URL).await?;
    Ok(calendar.id)
}

async fn proxy_json<C: ConnectedAppProxy, T: serde::de::DeserializeOwned>(
    composio: &C,
    connection: &PipedreamConnection,
    url: &str,
) -> Result<T, ConnectError> {
    let response = composio
        .proxy(
            connection,
            http::Method::GET,
            url,
            &http::HeaderMap::new(),
            None,
            None,
        )
        .await
        .map_err(ConnectError::Provider)?;
    if !response.status.is_success() {
        return Err(ConnectError::Provider(anyhow::anyhow!(
            "the provider answered {}",
            response.status
        )));
    }
    serde_json::from_str(&response.body)
        .context("decoding the provider's answer")
        .map_err(ConnectError::Provider)
}

/// The outcome of a completed connection.
#[derive(Clone, Debug)]
pub struct Connected {
    /// The link the account now backs.
    pub link: Link,
    /// Whether the link was created, so its first import must start.
    pub created: bool,
    /// The account this one replaced, to delete at Composio.
    pub replaced_account: Option<String>,
}

struct ExistingLink {
    id: Uuid,
    owned: bool,
    disconnecting: bool,
}

async fn existing_link(
    conn: &mut sqlx::PgConnection,
    actor: &ConnectActor,
    provider: &str,
    email: &str,
    mailbox_id: Option<&str>,
) -> sqlx::Result<Option<ExistingLink>> {
    let row = sqlx::query!(
        r#"SELECT l.id,
            (l.macro_id = $1) AS "owned!",
            (l.disconnect_requested_at IS NOT NULL OR l.deleting_at IS NOT NULL) AS "disconnecting!"
        FROM email_links l
        WHERE l.provider::text = $2 AND (lower(l.email_address) = lower($3)
            OR ($4::text IS NOT NULL AND l.provider_mailbox_id = $4))
        ORDER BY (l.macro_id = $1) DESC, l.id
        LIMIT 1 FOR UPDATE OF l"#,
        actor.macro_id.as_ref(),
        provider,
        email,
        mailbox_id,
    )
    .fetch_optional(&mut *conn)
    .await?;
    Ok(row.map(|row| ExistingLink {
        id: row.id,
        owned: row.owned,
        disconnecting: row.disconnecting,
    }))
}

/// Reconnect `existing`: point it at the new account and resume its sync.
async fn reconnect(
    tx: &mut sqlx::PgConnection,
    existing: &ExistingLink,
    toolkit: Toolkit,
    connection: &PipedreamConnection,
    composio_user_id: &str,
) -> Result<Option<String>, ConnectError> {
    if existing.disconnecting {
        return Err(ConnectError::Conflict(
            "this inbox is disconnecting; try again once it is gone",
        ));
    }
    if !existing.owned {
        return Err(ConnectError::Conflict(
            "this inbox is already connected by another account",
        ));
    }
    let replaced = store::upsert_account(
        tx,
        existing.id,
        toolkit,
        &connection.account_id,
        composio_user_id,
    )
    .await?;
    store::activate_policy(tx, existing.id).await?;
    sqlx::query!(
        r#"UPDATE email_links SET needs_reauth = false, is_sync_active = true,
            last_sync_error_at = NULL, updated_at = now() WHERE id = $1"#,
        existing.id,
    )
    .execute(&mut *tx)
    .await?;
    Ok(replaced)
}

/// The native (non-Composio) Gmail link a Gmail connection for `email`
/// would take over, when there is one `actor` can reconnect. Its native
/// grant must be torn down before the takeover, while its own token can
/// still stop its watch: afterwards every call uses the Composio account.
pub async fn native_gmail_link(
    db: &PgPool,
    actor: &ConnectActor,
    email: &str,
) -> Result<Option<Link>, ConnectError> {
    let existing = {
        let mut tx = db.begin().await?;
        existing_link(&mut tx, actor, "GMAIL", email, None).await?
    };
    let Some(existing) = existing.filter(|link| link.owned && !link.disconnecting) else {
        return Ok(None);
    };
    if !store::accounts_for_link(db, existing.id).await?.is_empty() {
        return Ok(None);
    }
    Ok(Some(load_link(db, existing.id).await?))
}

async fn lock_entitlement(
    tx: &mut sqlx::PgConnection,
    actor: &ConnectActor,
    provider: crate::outbound::mailbox_init::InboxProvider,
    email: &str,
) -> Result<(), ConnectError> {
    crate::outbound::mailbox_init::lock_inbox_connection(
        tx,
        actor.macro_id.as_ref(),
        provider,
        email,
    )
    .await
    .map_err(|error| match error {
        email::domain::mailbox::initialization::InitializationError::InboxLimitReached => {
            ConnectError::InboxLimitReached
        }
        error => {
            ConnectError::Internal(anyhow::anyhow!("mailbox entitlement check failed: {error}"))
        }
    })
}

async fn load_link(db: &PgPool, link_id: Uuid) -> Result<Link, ConnectError> {
    email_db_client::links::get::fetch_link_by_id(db, link_id)
        .await?
        .ok_or_else(|| ConnectError::Internal(anyhow::anyhow!("the connected link vanished")))
}

/// Create or reconnect the Gmail link `connection` backs.
pub async fn connect_gmail(
    db: &PgPool,
    actor: &ConnectActor,
    connection: &PipedreamConnection,
    composio_user_id: &str,
    profile: &GmailProfile,
) -> Result<Connected, ConnectError> {
    let address = EmailStr::try_from(profile.email.clone())
        .map_err(|_| ConnectError::BadRequest("the mailbox address is not valid"))?;
    let mut tx = db.begin().await?;
    lock_entitlement(
        &mut tx,
        actor,
        crate::outbound::mailbox_init::InboxProvider::Gmail,
        &profile.email,
    )
    .await?;
    if let Some(existing) = existing_link(&mut tx, actor, "GMAIL", &profile.email, None).await? {
        let replaced = reconnect(
            &mut tx,
            &existing,
            Toolkit::Gmail,
            connection,
            composio_user_id,
        )
        .await?;
        tx.commit().await?;
        return Ok(Connected {
            link: load_link(db, existing.id).await?,
            created: false,
            replaced_account: replaced,
        });
    }
    let link = email_db_client::links::insert::upsert_link(
        &mut tx,
        Link {
            id: macro_uuid::generate_uuid_v7(),
            is_primary: Link::derive_is_primary(&actor.macro_id, &address),
            macro_id: actor.macro_id.clone(),
            fusionauth_user_id: actor.fusion_user_id.clone(),
            email_address: address,
            provider: UserProvider::Gmail,
            is_sync_active: true,
            needs_reauth: false,
            last_sync_error_at: None,
            created_at: Default::default(),
            updated_at: Default::default(),
        },
    )
    .await?;
    email_db_client::histories::upsert_gmail_history(&mut *tx, link.id, &profile.history_id)
        .await?;
    store::upsert_account(
        &mut tx,
        link.id,
        Toolkit::Gmail,
        &connection.account_id,
        composio_user_id,
    )
    .await?;
    store::activate_policy(&mut tx, link.id).await?;
    tx.commit().await?;
    Ok(Connected {
        link,
        created: true,
        replaced_account: None,
    })
}

/// Attach Google Calendar's account to the Gmail link `link_id`, which
/// `actor` must own and whose address must be `calendar_email`, the Google
/// account the calendar connection is for. Returns the account it replaced.
pub async fn attach_google_calendar(
    db: &PgPool,
    actor: &ConnectActor,
    link_id: Uuid,
    connection: &PipedreamConnection,
    composio_user_id: &str,
    calendar_email: &str,
) -> Result<Option<String>, ConnectError> {
    let mut tx = db.begin().await?;
    let owned = sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM email_links l
            JOIN email_link_composio_accounts a ON a.link_id = l.id AND a.toolkit = 'gmail'
            WHERE l.id = $1 AND l.macro_id = $2 AND l.provider = 'GMAIL'
              AND l.disconnect_requested_at IS NULL AND l.deleting_at IS NULL) AS "owned!""#,
        link_id,
        actor.macro_id.as_ref(),
    )
    .fetch_one(&mut *tx)
    .await?;
    if !owned {
        return Err(ConnectError::NotFound);
    }
    let link = load_link(db, link_id).await?;
    if !link
        .email_address
        .0
        .as_ref()
        .eq_ignore_ascii_case(calendar_email.trim())
    {
        return Err(ConnectError::Conflict(
            "this Google Calendar is for a different Google account than the inbox; connect the calendar of the inbox's account",
        ));
    }
    let replaced = store::upsert_account(
        &mut tx,
        link_id,
        Toolkit::Googlecalendar,
        &connection.account_id,
        composio_user_id,
    )
    .await?;
    tx.commit().await?;
    Ok(replaced)
}

/// Create or reconnect the Outlook link `connection` backs, with the rows a
/// native Outlook connection starts its import from, but no subscription
/// work: Composio links never open Graph subscriptions.
pub async fn connect_outlook(
    db: &PgPool,
    actor: &ConnectActor,
    connection: &PipedreamConnection,
    composio_user_id: &str,
    identity: &OutlookIdentity,
) -> Result<Connected, ConnectError> {
    EmailStr::try_from(identity.email.clone())
        .map_err(|_| ConnectError::BadRequest("the mailbox address is not valid"))?;
    let mut tx = db.begin().await?;
    lock_entitlement(
        &mut tx,
        actor,
        crate::outbound::mailbox_init::InboxProvider::Outlook,
        &identity.email,
    )
    .await?;
    if let Some(existing) = existing_link(
        &mut tx,
        actor,
        "OUTLOOK",
        &identity.email,
        Some(&identity.mailbox_id),
    )
    .await?
    {
        let replaced = reconnect(
            &mut tx,
            &existing,
            Toolkit::Outlook,
            connection,
            composio_user_id,
        )
        .await?;
        // A native link handing over to Composio gives up its Microsoft
        // grant now, not at disconnect: the revocation is queued and the
        // grant, custodians and Graph subscriptions are unbound.
        let retired = email::outbound::mailbox_pg::retire_microsoft_grant(&mut tx, existing.id)
            .await
            .map_err(|error| {
                ConnectError::Internal(anyhow::anyhow!(
                    "failed to retire the native Microsoft grant: {error:?}"
                ))
            })?;
        // A new grant generation is how the Outlook loops learn the
        // credentials changed: calendar work leaves `reauth_required` and
        // stale leases are fenced.
        if replaced.is_some() || retired {
            sqlx::query!(
                "UPDATE email_links SET grant_generation = grant_generation + 1 WHERE id = $1",
                existing.id,
            )
            .execute(&mut *tx)
            .await?;
            sqlx::query!(
                r#"UPDATE email_link_microsoft_scopes s SET grant_generation = l.grant_generation, updated_at = now()
                FROM email_links l WHERE l.id = s.link_id AND s.link_id = $1"#,
                existing.id,
            )
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        return Ok(Connected {
            link: load_link(db, existing.id).await?,
            created: false,
            replaced_account: replaced,
        });
    }

    let id = macro_uuid::generate_uuid_v7();
    let scopes = OUTLOOK_SCOPES.map(str::to_owned);
    let sync_generation = sqlx::query_scalar!(
        r#"INSERT INTO email_links (id, macro_id, fusionauth_user_id, email_address, provider,
            grant_generation, provider_mailbox_id, is_sync_active)
        VALUES ($1, $2, $3, $4, 'OUTLOOK', 1, $5, true)
        RETURNING sync_generation"#,
        id,
        actor.macro_id.as_ref(),
        actor.fusion_user_id,
        identity.email,
        identity.mailbox_id,
    )
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query!(
        "INSERT INTO email_settings (link_id) VALUES ($1) ON CONFLICT DO NOTHING",
        id
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        r#"INSERT INTO email_link_microsoft_scopes (link_id, grant_generation, granted_scopes)
        VALUES ($1, 1, $2)"#,
        id,
        &scopes,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        r#"INSERT INTO email_sync_streams (id, link_id, generation, kind, scope_id)
        VALUES ($1, $2, $3, 'folder_catalog', 'mail') ON CONFLICT DO NOTHING"#,
        macro_uuid::generate_uuid_v7(),
        id,
        sync_generation,
    )
    .execute(&mut *tx)
    .await?;
    for kind in ["contacts_catalog", "contacts_profile"] {
        sqlx::query!(
            r#"INSERT INTO email_sync_streams (id, link_id, generation, kind, scope_id)
            VALUES ($1, $2, $3, $4, 'address_book') ON CONFLICT DO NOTHING"#,
            macro_uuid::generate_uuid_v7(),
            id,
            sync_generation,
            kind,
        )
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query!(
        r#"INSERT INTO email_mailbox_settings_work (id, link_id, kind, resource_key)
        VALUES ($1, $2, 'catalog', '') ON CONFLICT (link_id, kind, resource_key) DO NOTHING"#,
        macro_uuid::generate_uuid_v7(),
        id,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        r#"INSERT INTO calendar_accounts (id, owner_id, email_link_id, provider, provider_account_id)
        VALUES ($1, $2, $3, 'outlook', $4) ON CONFLICT (email_link_id) DO NOTHING"#,
        macro_uuid::generate_uuid_v7(),
        actor.macro_id.as_ref(),
        id,
        identity.email,
    )
    .execute(&mut *tx)
    .await?;
    let event = serde_json::json!({
        "kind": "link_connected",
        "actor_id": actor.macro_id.as_ref(),
        "is_new": true,
    });
    sqlx::query!(
        "INSERT INTO email_projection_outbox (id, link_id, generation, payload) VALUES ($1, $2, $3, $4)",
        macro_uuid::generate_uuid_v7(),
        id,
        sync_generation,
        event,
    )
    .execute(&mut *tx)
    .await?;
    store::upsert_account(
        &mut tx,
        id,
        Toolkit::Outlook,
        &connection.account_id,
        composio_user_id,
    )
    .await?;
    store::activate_policy(&mut tx, id).await?;
    tx.commit().await?;
    Ok(Connected {
        link: load_link(db, id).await?,
        created: true,
        replaced_account: None,
    })
}
