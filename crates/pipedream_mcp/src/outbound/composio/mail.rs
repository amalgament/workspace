//! Composio as connected inboxes see it: the same client, but every account
//! is held under the user's mail id ([`composio_mail_user_id`]), never the
//! id their AI app connections use.

use std::sync::Arc;

use super::{ComposioClient, composio_mail_user_id};
use crate::domain::models::{ConnectStart, MacroUserIdStr, PipedreamAccount, PipedreamConnection};
use crate::domain::ports::{
    ConnectedAppProxy, PipedreamConnect, ProxyResponse, StartConnectionError,
};

/// The Composio client for connecting and reading inboxes.
#[derive(Clone)]
pub struct ComposioMail(pub Arc<ComposioClient>);

impl PipedreamConnect for ComposioMail {
    fn external_user_id(&self, user: &MacroUserIdStr<'static>) -> String {
        composio_mail_user_id(user.as_ref())
    }

    async fn start_connection(
        &self,
        external_user_id: &str,
        app_slug: Option<&str>,
    ) -> Result<ConnectStart, StartConnectionError> {
        self.0.start_connection(external_user_id, app_slug).await
    }

    async fn get_account(&self, account_id: &str) -> anyhow::Result<Option<PipedreamAccount>> {
        self.0.get_account(account_id).await
    }

    async fn list_accounts(
        &self,
        external_user_id: &str,
        app_slug: &str,
    ) -> anyhow::Result<Vec<PipedreamAccount>> {
        self.0.list_accounts(external_user_id, app_slug).await
    }

    async fn delete_account(&self, account_id: &str) -> anyhow::Result<()> {
        self.0.delete_account(account_id).await
    }
}

impl ConnectedAppProxy for ComposioMail {
    async fn proxy(
        &self,
        connection: &PipedreamConnection,
        method: http::Method,
        url: &str,
        headers: &http::HeaderMap,
        body: Option<&serde_json::Value>,
        purpose: Option<crate::domain::ports::ProxyPurpose>,
    ) -> anyhow::Result<ProxyResponse> {
        let user_id = composio_mail_user_id(connection.user_id.as_ref());
        self.0
            .proxy_as(
                &user_id,
                connection,
                super::proxy::AppRequest {
                    method,
                    url,
                    headers,
                    body,
                    purpose,
                },
            )
            .await
    }
}
