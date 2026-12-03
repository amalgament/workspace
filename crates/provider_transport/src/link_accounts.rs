//! Which email links connect through Composio.
//!
//! `email_link_composio_accounts` is created and written by the Composio
//! connect flow; this crate only reads it.

use std::future::Future;

use uuid::Uuid;

use crate::credential::{ComposioAccount, ComposioToolkit};

/// The `status` of an account whose grant Composio will act for. The connect
/// flow writes `active` or `needs_reauth` (the table's check constraint).
pub const ACTIVE_STATUS: &str = "active";

/// An email link's Composio connected account for one toolkit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposioLinkAccount {
    /// The account, ready to use as a [`crate::Credential`].
    pub account: ComposioAccount,
    /// Whether the account's last known status is [`ACTIVE_STATUS`]. An
    /// inactive account needs the user to reconnect.
    pub active: bool,
}

/// Lookup of a link's Composio account. A link with no row connects with
/// its own OAuth grant, as before.
pub trait ComposioLinkAccounts: Send + Sync {
    /// The link's account for `toolkit`, or `None` for a non-Composio link.
    fn find(
        &self,
        link_id: Uuid,
        toolkit: ComposioToolkit,
    ) -> impl Future<Output = Result<Option<ComposioLinkAccount>, LinkAccountsError>> + Send;
}

/// The lookup could not be answered.
#[derive(Debug, thiserror::Error)]
#[error("looking up the link's Composio account failed: {0}")]
pub struct LinkAccountsError(pub String);

/// Why a Composio link yields no credential.
#[derive(Debug, thiserror::Error)]
pub enum ComposioCredentialError {
    /// The connected account is not active; the user must reconnect it.
    #[error("the link's Composio connected account is not active")]
    Inactive,
    /// The lookup failed; retrying may help.
    #[error(transparent)]
    Lookup(#[from] LinkAccountsError),
}

/// The credential a token source returns for `link_id` when it connects
/// through Composio, or `None` when it does not (it uses its own grant).
pub async fn composio_credential<A: ComposioLinkAccounts>(
    accounts: &A,
    link_id: Uuid,
    toolkit: ComposioToolkit,
) -> Result<Option<crate::Credential>, ComposioCredentialError> {
    match accounts.find(link_id, toolkit).await? {
        None => Ok(None),
        Some(link) if link.active => Ok(Some(crate::Credential::Composio(link.account))),
        Some(_) => Err(ComposioCredentialError::Inactive),
    }
}

/// Postgres implementation over `email_link_composio_accounts`.
#[cfg(feature = "postgres")]
#[derive(Debug, Clone)]
pub struct PgComposioLinkAccounts {
    pool: sqlx::PgPool,
}

#[cfg(feature = "postgres")]
impl PgComposioLinkAccounts {
    /// Read from the MacroDB pool `pool`.
    pub fn new(pool: sqlx::PgPool) -> Self {
        Self { pool }
    }
}

#[cfg(feature = "postgres")]
impl ComposioLinkAccounts for PgComposioLinkAccounts {
    #[expect(
        clippy::disallowed_methods,
        reason = "runtime query: the table belongs to the connect flow in email_service"
    )]
    async fn find(
        &self,
        link_id: Uuid,
        toolkit: ComposioToolkit,
    ) -> Result<Option<ComposioLinkAccount>, LinkAccountsError> {
        let row: Option<(String, String, String)> = sqlx::query_as(
            r#"
            SELECT connected_account_id, composio_user_id, status
            FROM email_link_composio_accounts
            WHERE link_id = $1 AND toolkit = $2
            "#,
        )
        .bind(link_id)
        .bind(toolkit.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(|error| LinkAccountsError(error.to_string()))?;
        Ok(row.map(
            |(connected_account_id, composio_user_id, status)| ComposioLinkAccount {
                account: ComposioAccount {
                    connected_account_id,
                    composio_user_id,
                    toolkit,
                    link_id: Some(link_id),
                },
                active: status == ACTIVE_STATUS,
            },
        ))
    }
}
