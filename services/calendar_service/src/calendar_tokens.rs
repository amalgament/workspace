//! Access-token adapter for user-initiated calendar mutations.

use authentication_service_client::{AuthServiceClient, error::AuthServiceClientError};
use calendar_events::domain::{
    models::{CalendarLinkTokenIdentity, CalendarProvider},
    ports::{CalendarAccessTokenProvider, CalendarTokenError},
};
use email_utils::token_cache_key::TokenCacheKey;
use google_token::fetch_gmail_access_token;
use redis::aio::MultiplexedConnection;
use std::sync::Arc;

/// Acquires provider credentials through the owning authentication service.
#[derive(Clone)]
pub struct CalendarTokenProviderAdapter {
    redis_conn: MultiplexedConnection,
    auth_service_client: Arc<AuthServiceClient>,
    /// Which links connect through Composio; without it every link is
    /// treated as holding its own provider grant.
    composio_accounts: Option<provider_transport::PgComposioLinkAccounts>,
}

impl CalendarTokenProviderAdapter {
    /// Construct the adapter from the shared Redis connection and auth client.
    pub fn new(
        redis_conn: MultiplexedConnection,
        auth_service_client: Arc<AuthServiceClient>,
    ) -> Self {
        Self {
            redis_conn,
            auth_service_client,
            composio_accounts: None,
        }
    }

    /// Answer Composio links with their connected account instead of a
    /// provider token.
    pub fn with_composio_accounts(
        mut self,
        accounts: provider_transport::PgComposioLinkAccounts,
    ) -> Self {
        self.composio_accounts = Some(accounts);
        self
    }

    /// The link's Composio connected account for its calendar toolkit, when
    /// it connects through Composio.
    async fn composio_credential(
        &self,
        identity: &CalendarLinkTokenIdentity,
    ) -> Result<Option<provider_transport::Credential>, CalendarTokenError> {
        let (Some(accounts), Some(binding)) = (&self.composio_accounts, identity.binding) else {
            return Ok(None);
        };
        let toolkit = if identity.provider == CalendarProvider::Outlook {
            provider_transport::ComposioToolkit::Outlook
        } else {
            provider_transport::ComposioToolkit::GoogleCalendar
        };
        provider_transport::composio_credential(accounts, binding.link_id, toolkit)
            .await
            .map_err(|error| match error {
                provider_transport::ComposioCredentialError::Inactive => {
                    CalendarTokenError::ReauthRequired("Reconnect the calendar".into())
                }
                provider_transport::ComposioCredentialError::Lookup(error) => {
                    CalendarTokenError::Transient(error.to_string())
                }
            })
    }
}

impl CalendarAccessTokenProvider for CalendarTokenProviderAdapter {
    async fn fetch_access_token(
        &self,
        identity: &CalendarLinkTokenIdentity,
    ) -> Result<provider_transport::Credential, CalendarTokenError> {
        if let Some(credential) = self.composio_credential(identity).await? {
            return Ok(credential);
        }
        if identity.provider == CalendarProvider::Outlook {
            let binding = identity.binding.ok_or_else(|| {
                CalendarTokenError::ReauthRequired("Microsoft calendar binding is missing".into())
            })?;
            let token = self
                .auth_service_client
                .get_microsoft_access_token(
                    binding.link_id,
                    binding.grant_generation,
                    binding.sync_generation,
                    false,
                )
                .await
                .map_err(|error| match error {
                    AuthServiceClientError::Forbidden
                    | AuthServiceClientError::NotFound
                    | AuthServiceClientError::Unauthorized => {
                        CalendarTokenError::ReauthRequired("Reconnect Microsoft calendar".into())
                    }
                    error => CalendarTokenError::Transient(format!(
                        "Microsoft calendar credentials are temporarily unavailable: {error}"
                    )),
                })?;
            if !token
                .scopes
                .iter()
                .any(|scope| scope.eq_ignore_ascii_case("Calendars.ReadWrite"))
            {
                return Err(CalendarTokenError::ReauthRequired(
                    "Microsoft calendar permission is required".into(),
                ));
            }
            return Ok(provider_transport::Credential::new(token.access_token));
        }
        let key = TokenCacheKey::new(
            &identity.fusionauth_user_id,
            &identity.email_address,
            identity.provider.link_provider(),
        );
        fetch_gmail_access_token(&key, &self.redis_conn, &self.auth_service_client)
            .await
            .map(provider_transport::Credential::new)
            .map_err(|error| {
                let reauth = error.chain().any(|cause| {
                    cause
                        .downcast_ref::<AuthServiceClientError>()
                        .is_some_and(|cause| {
                            matches!(
                                cause,
                                AuthServiceClientError::Forbidden
                                    | AuthServiceClientError::NotFound
                            )
                        })
                });
                if reauth {
                    CalendarTokenError::ReauthRequired(format!("{error:?}"))
                } else {
                    CalendarTokenError::Transient(format!("{error:?}"))
                }
            })
    }
}

impl email_api_client::domain::ports::MailboxRejectedTokenRefresh for CalendarTokenProviderAdapter {
    fn refresh(
        &self,
        mailbox: email_api_client::domain::models::MailboxAccess,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = Result<
                        email_api_client::domain::models::AccessToken,
                        email_api_client::domain::models::EmailApiError,
                    >,
                > + Send
                + '_,
        >,
    > {
        Box::pin(async move {
            use email_api_client::domain::models::{AccessToken, EmailApiError};
            let token = self
                .auth_service_client
                .get_microsoft_access_token(
                    mailbox.link_id,
                    mailbox.grant_generation,
                    mailbox.sync_generation,
                    true,
                )
                .await
                .map_err(|error| match error {
                    AuthServiceClientError::Unauthorized
                    | AuthServiceClientError::Forbidden
                    | AuthServiceClientError::NotFound => EmailApiError::AuthRequired,
                    error => EmailApiError::Transient {
                        message: format!(
                            "Microsoft calendar credentials are temporarily unavailable: {error}"
                        ),
                    },
                })?;
            if !token.scopes.iter().any(|s| {
                s.rsplit('/')
                    .next()
                    .is_some_and(|s| s.eq_ignore_ascii_case("Calendars.ReadWrite"))
            }) {
                return Err(EmailApiError::AuthRequired);
            }
            Ok(AccessToken::new(token.access_token))
        })
    }
}
