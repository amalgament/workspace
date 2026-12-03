//! Mail and calendar connected through Composio connected accounts.
//!
//! A Composio link is an `email_links` row with one or more rows in
//! `email_link_composio_accounts`: Composio holds the grant, and every
//! provider call goes through its proxy (see `docs/amalgament-composio-mail.md`).
//! Each proxied call costs money, so a Composio link never opens a push watch
//! and is never health-probed; it polls on the interval in
//! `email_link_sync_policy` instead, with "Refresh now" for one sync on demand.
//!
//! - [`connect`]: starting and completing a connect flow, reconnecting, and
//!   deleting the Composio accounts when the link is torn down.
//! - [`store`]: the two tables and the due-work changes "Refresh now" makes.
//! - [`poll`]: the Gmail poll schedule and its backoff.
//! - [`cadence`]: daily or hourly, by whether the organization bought credits.
//! - [`deletions`]: deleting unused Composio accounts, retried until done.
//!
//! Composio knows a user's inboxes by a mail id of their own
//! (`pipedream_mcp::outbound::composio::ComposioMail`), never the id of
//! their AI app connections, so neither can stand in for the other.

pub mod cadence;
pub mod connect;
pub mod deletions;
pub mod poll;
pub mod store;

#[cfg(test)]
mod test;

use anyhow::Context;
use macro_env::Environment;
use macro_env_var::maybe_env_var;
use pipedream_mcp::outbound::composio::{ComposioClient, ComposioConfig, DEFAULT_API_URL};
use secretsmanager_client::SecretManager;
use std::sync::Arc;

/// Poll interval when a link's policy leaves it unset: hourly, for an
/// organization that has bought credits (see [`cadence`]).
pub const DEFAULT_INTERVAL_SECS: i64 = 3600;

/// Poll interval of a link whose organization has never bought credits.
pub const FREE_INTERVAL_SECS: i64 = 24 * 3600;

/// The longest a failing link waits between polls.
pub const MAX_BACKOFF_SECS: i64 = 24 * 3600;

/// "Refresh now" runs at most once per this many seconds per link.
pub const REFRESH_THROTTLE_SECS: i64 = 60;

/// "Refresh now" uses a link on the daily cadence gets per UTC day.
pub const DAILY_MANUAL_REFRESHES: i16 = 3;

/// The receive-time floor of a mail backfill job for `link_id`: for a
/// Composio link,
/// [`email_api_client::domain::models::COMPOSIO_BACKFILL_WINDOW_DAYS`] before the job was created;
/// `None` (the whole mailbox) for any other link. Anchoring on the job's
/// creation keeps every step of one job on the same window, so the job's
/// counted total and its listings agree.
pub async fn backfill_received_after(
    db: &sqlx::PgPool,
    link_id: uuid::Uuid,
    job_created_at: chrono::DateTime<chrono::Utc>,
) -> sqlx::Result<Option<chrono::DateTime<chrono::Utc>>> {
    Ok(store::is_composio_link(db, link_id).await?.then(|| {
        job_created_at
            - chrono::Duration::days(
                email_api_client::domain::models::COMPOSIO_BACKFILL_WINDOW_DAYS,
            )
    }))
}

/// The page Composio returns the user to after they authorize an app; the
/// same page the app connectors use (`ai_tools::CONNECT_COMPLETE_PATH`).
const CONNECT_COMPLETE_PATH: &str = "/app/connect-complete.html";

/// A Composio toolkit a mail link connects through.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, utoipa::ToSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Toolkit {
    /// Gmail mail.
    Gmail,
    /// Google Calendar, attached to a Gmail link.
    Googlecalendar,
    /// Outlook mail and calendar.
    Outlook,
}

impl Toolkit {
    /// Composio's toolkit slug, also the `toolkit` column value.
    pub fn slug(self) -> &'static str {
        match self {
            Self::Gmail => "gmail",
            Self::Googlecalendar => "googlecalendar",
            Self::Outlook => "outlook",
        }
    }
}

maybe_env_var! {
    struct ComposioMailEnv {
        /// The Composio project API key: its Secrets Manager name in dev and
        /// prod, the key itself locally. Unset leaves Composio mail off.
        ComposioApiKeySecretName,
    }
}

/// The Composio client mail connects through, or `None` when
/// `COMPOSIO_API_KEY_SECRET_NAME` is unset.
pub async fn client_from_env(
    secrets: &impl SecretManager,
    environment: Environment,
) -> anyhow::Result<Option<Arc<ComposioClient>>> {
    let env = ComposioMailEnv::new();
    let Some(secret_name) = env
        .composio_api_key_secret_name
        .as_ref()
        .and_then(|value| value.value())
    else {
        return Ok(None);
    };
    let api_key = secrets
        .get_maybe_secret_value(environment, secret_name)
        .await
        .map_err(|error| anyhow::anyhow!("failed to load the Composio API key: {error:?}"))?;
    let app = macro_service_urls::AppServiceUrl::new()?.to_string();
    let client = ComposioClient::new(ComposioConfig {
        api_key: api_key.as_ref().to_owned(),
        api_url: DEFAULT_API_URL.to_owned(),
        callback_url: Some(format!(
            "{}{CONNECT_COMPLETE_PATH}",
            app.trim_end_matches('/')
        )),
    })
    .context("building the Composio client")?;
    Ok(Some(Arc::new(client)))
}
