//! Connecting and disconnecting apps from a tool, finished by the person.
//!
//! A tool never connects an app or handles a credential. It records a
//! connect intent and hands back a link to a workspace page; that page needs
//! the person's own session, shows the app and the purpose (which they may
//! change), and only then starts the provider's flow. A forwarded or leaked
//! link is useless to anyone else: the intent belongs to one person.
//!
//! Disconnecting from a tool takes two calls: the first answers what would
//! be disconnected and a code, the second names the code. That guards
//! against a disconnect nobody meant; the person can always reconnect.

#[cfg(test)]
mod test;

use chrono::{DateTime, Duration, Utc};
use uuid::Uuid;

use super::connect::disconnect_mcp_server;
use crate::domain::models::{
    ConnectionIntent, ConnectionPurpose, IntentKind, MacroUserIdStr, PipedreamConnection,
};
use crate::domain::ports::{
    ConnectionIntents, ConnectionStore, IntentError, MacroConnect, PipedreamConnect,
};

/// How long a connect link stays usable.
pub const CONNECT_LINK_MINUTES: i64 = 30;
/// How long a disconnect code stays usable.
pub const DISCONNECT_CODE_MINUTES: i64 = 5;
/// Most connects and disconnects one person may ask for in an hour.
pub const MAX_INTENTS_PER_HOUR: i64 = 20;
/// Longest app slug.
const MAX_SLUG_CHARS: usize = 100;

/// Why a tool's connect or disconnect could not go ahead.
#[derive(Debug, thiserror::Error)]
pub enum ConnectionToolError {
    /// The app name is not one a slug can be.
    #[error("{0:?} is not an app name; use the app's slug, such as hubspot")]
    BadApp(String),
    /// The person has no connection to that app.
    #[error("{0} is not connected")]
    NotConnected(String),
    /// The provider cannot connect that app at all, so no link was made.
    #[error("{}", not_connectable_text(.0))]
    NotConnectable(String),
    /// The confirmation code is wrong, used, or expired.
    #[error("that confirmation code is not valid; ask again to get a new one")]
    BadCode,
    /// Too many requests in the last hour.
    #[error("too many connection requests; try again in a while")]
    RateLimited,
    /// Anything else.
    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

impl From<IntentError> for ConnectionToolError {
    fn from(error: IntentError) -> Self {
        match error {
            IntentError::RateLimited => Self::RateLimited,
            IntentError::Internal(error) => Self::Internal(error),
        }
    }
}

fn checked_slug(app_slug: &str) -> Result<String, ConnectionToolError> {
    let slug = app_slug.trim().to_ascii_lowercase();
    let valid = !slug.is_empty()
        && slug.chars().count() <= MAX_SLUG_CHARS
        && slug
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if valid {
        Ok(slug)
    } else {
        Err(ConnectionToolError::BadApp(
            app_slug.chars().take(MAX_SLUG_CHARS).collect(),
        ))
    }
}

/// What the agent is told when `app_slug` cannot be connected through the
/// built-in connect flow: plain words, and no link that can only fail.
pub fn not_connectable_text(app_slug: &str) -> String {
    match app_slug {
        "zapier" => "Zapier can't be connected this way, so no link was made and nothing was \
            connected. Add Zapier's MCP server for the person instead: call ConnectMcpServer \
            with url zapier and server name Zapier. Once they approve it, give them the link \
            it returns, where they turn it on and sign in to Zapier. Do not ask them for an \
            address or a key."
            .to_owned(),
        app => {
            let mut chars = app.chars();
            let name: String = chars
                .next()
                .map(|first| first.to_uppercase().chain(chars).collect())
                .unwrap_or_default();
            format!(
                "{name} can't be connected this way yet, so no link was made and nothing was \
                 connected. Tell the person plainly; do not try to connect it another way."
            )
        }
    }
}

/// Whether `provider` can connect `app_slug`, asked before a link is made.
/// A check that cannot be completed lets the link through (the connect page
/// says what went wrong), so a flaky provider never blocks every connect.
pub async fn ensure_connectable<P: PipedreamConnect>(
    provider: &P,
    app_slug: &str,
) -> Result<(), ConnectionToolError> {
    let slug = checked_slug(app_slug)?;
    match provider.can_connect(&slug).await {
        Ok(true) => Ok(()),
        Ok(false) => Err(ConnectionToolError::NotConnectable(slug)),
        Err(error) => {
            tracing::warn!(error = ?error, app = %slug, "could not check whether the app connects; making the link");
            Ok(())
        }
    }
}

/// Record that `user` should connect `app_slug` for `purpose`; the caller
/// turns the intent's id into the page link.
pub async fn start_connection<I: ConnectionIntents>(
    intents: &I,
    user: &MacroUserIdStr<'static>,
    app_slug: &str,
    purpose: ConnectionPurpose,
    now: DateTime<Utc>,
) -> Result<ConnectionIntent, ConnectionToolError> {
    let intent = ConnectionIntent {
        id: Uuid::now_v7(),
        user_id: user.clone(),
        app_slug: checked_slug(app_slug)?,
        kind: IntentKind::Connect,
        purpose: Some(purpose),
        created_at: now,
        expires_at: now + Duration::minutes(CONNECT_LINK_MINUTES),
        confirmed_at: None,
        used_at: None,
    };
    intents.create(&intent, MAX_INTENTS_PER_HOUR).await?;
    Ok(intent)
}

/// Where a two-call disconnect stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Disconnect {
    /// Nothing happened yet: call again with this code to disconnect.
    Confirm {
        /// The code the second call names.
        code: Uuid,
        /// When the code stops working.
        expires_at: DateTime<Utc>,
    },
    /// Disconnected: the connection as it was.
    Done(PipedreamConnection),
}

/// Disconnect `user`'s `app_slug`: without `code`, answer a code; with a
/// valid one, disconnect.
pub async fn disconnect_with_code<S, P, I>(
    store: &S,
    provider: &P,
    intents: &I,
    user: &MacroUserIdStr<'static>,
    app_slug: &str,
    code: Option<Uuid>,
    now: DateTime<Utc>,
) -> Result<Disconnect, ConnectionToolError>
where
    S: ConnectionStore,
    P: PipedreamConnect + MacroConnect,
    I: ConnectionIntents,
    anyhow::Error: From<S::Err>,
{
    let slug = checked_slug(app_slug)?;
    if store
        .load(user, &slug)
        .await
        .map_err(anyhow::Error::from)?
        .is_none()
    {
        return Err(ConnectionToolError::NotConnected(slug));
    }
    let Some(code) = code else {
        let intent = ConnectionIntent {
            id: Uuid::now_v7(),
            user_id: user.clone(),
            app_slug: slug,
            kind: IntentKind::Disconnect,
            purpose: None,
            created_at: now,
            expires_at: now + Duration::minutes(DISCONNECT_CODE_MINUTES),
            confirmed_at: None,
            used_at: None,
        };
        intents.create(&intent, MAX_INTENTS_PER_HOUR).await?;
        return Ok(Disconnect::Confirm {
            code: intent.id,
            expires_at: intent.expires_at,
        });
    };
    if intents
        .consume(code, user, IntentKind::Disconnect, &slug, now)
        .await?
        .is_none()
    {
        return Err(ConnectionToolError::BadCode);
    }
    match disconnect_mcp_server(store, provider, user, &slug).await? {
        Some(connection) => Ok(Disconnect::Done(connection)),
        None => Err(ConnectionToolError::NotConnected(slug)),
    }
}

/// After `user` completed a connection to `app_slug` from the page for
/// `intent`, record the purpose they confirmed there. Nothing when the
/// intent is not theirs, not for that app, unconfirmed, used or expired:
/// the connection then keeps the default, kept on purpose.
pub async fn apply_confirmed_purpose<I: ConnectionIntents>(
    intents: &I,
    user: &MacroUserIdStr<'static>,
    app_slug: &str,
    intent: Uuid,
    now: DateTime<Utc>,
) -> anyhow::Result<Option<ConnectionPurpose>> {
    let Some(used) = intents
        .consume(intent, user, IntentKind::Connect, app_slug, now)
        .await?
    else {
        return Ok(None);
    };
    let Some(purpose) = used.purpose else {
        return Ok(None);
    };
    intents.set_purpose(user, app_slug, purpose).await?;
    Ok(Some(purpose))
}
