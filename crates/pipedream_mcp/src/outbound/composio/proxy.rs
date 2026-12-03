//! Calling a connected app's own API through Composio's proxy, which injects
//! the connected account's credentials. The call itself is
//! `provider_transport::ComposioProxy::call`, shared with mail and calendar.
//!
//! Docs: <https://docs.composio.dev/reference/api-reference/tools/postToolsExecuteProxy>.

use super::{ComposioClient, composio_user_id};
use crate::domain::models::PipedreamConnection;
use crate::domain::ports::{AppToolAnswer, ConnectedAppProxy, ProxyPurpose, ProxyResponse};
use anyhow::Context;
use provider_transport::{ProxyCall, ProxyParameter, ToolExecution};

impl ConnectedAppProxy for ComposioClient {
    async fn proxy(
        &self,
        connection: &PipedreamConnection,
        method: http::Method,
        url: &str,
        headers: &http::HeaderMap,
        body: Option<&serde_json::Value>,
        purpose: Option<ProxyPurpose>,
    ) -> anyhow::Result<ProxyResponse> {
        let user_id = composio_user_id(connection.user_id.as_ref());
        self.proxy_as(
            &user_id,
            connection,
            AppRequest {
                method,
                url,
                headers,
                body,
                purpose,
            },
        )
        .await
    }

    /// Runs a Composio tool of the connection's toolkit, which Composio
    /// sends to the app's own API host (the proxy only reaches the
    /// toolkit's base domain). Counted like a proxy call.
    async fn execute_tool(
        &self,
        connection: &PipedreamConnection,
        tool: &str,
        arguments: &serde_json::Value,
        purpose: ProxyPurpose,
    ) -> anyhow::Result<AppToolAnswer> {
        let user_id = composio_user_id(connection.user_id.as_ref());
        let outcome = self
            .proxy
            .execute_tool(ToolExecution {
                tool_slug: tool,
                connected_account_id: &connection.account_id,
                composio_user_id: &user_id,
                toolkit: super::toolkit_slug(&connection.app_slug),
                purpose,
                arguments: arguments.clone(),
            })
            .await
            .context("running a Composio tool")?;
        Ok(AppToolAnswer {
            successful: outcome.successful,
            data: outcome.data,
            error: outcome.error,
        })
    }
}

/// One request to a connected app's API, as [`ConnectedAppProxy::proxy`]
/// takes it.
pub(super) struct AppRequest<'a> {
    pub(super) method: http::Method,
    pub(super) url: &'a str,
    pub(super) headers: &'a http::HeaderMap,
    pub(super) body: Option<&'a serde_json::Value>,
    pub(super) purpose: Option<ProxyPurpose>,
}

impl ComposioClient {
    /// Proxy a call for `connection`'s account, which Composio holds under
    /// `user_id`, counted as `purpose` when the client counts calls.
    #[tracing::instrument(skip_all, err, fields(app = %connection.app_slug, user_id = %connection.user_id, method = ?request.method))]
    pub(super) async fn proxy_as(
        &self,
        user_id: &str,
        connection: &PipedreamConnection,
        request: AppRequest<'_>,
    ) -> anyhow::Result<ProxyResponse> {
        let AppRequest {
            method,
            url,
            headers,
            body,
            purpose,
        } = request;
        if headers.contains_key(http::header::AUTHORIZATION) {
            anyhow::bail!("the Composio proxy injects Authorization; callers may not set it");
        }
        let parameters = headers
            .iter()
            .map(|(name, value)| {
                Ok(ProxyParameter::Header {
                    name: name.as_str().to_owned(),
                    value: value
                        .to_str()
                        .with_context(|| format!("header {name} is not text"))?
                        .to_owned(),
                })
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        // A Composio error is an error; the app's own answer, whatever its
        // status, arrives inside a successful response.
        let answer = self
            .proxy
            .call(ProxyCall {
                connected_account_id: &connection.account_id,
                composio_user_id: user_id,
                toolkit: super::toolkit_slug(&connection.app_slug),
                link_id: None,
                method: &method,
                endpoint: url,
                parameters,
                body: body.cloned(),
                purpose,
            })
            .await
            .context("calling the Composio proxy")?;

        let body = match answer.data {
            None | Some(serde_json::Value::Null) => String::new(),
            Some(serde_json::Value::String(text)) => text,
            Some(data) => data.to_string(),
        };
        Ok(ProxyResponse {
            status: answer.status,
            headers: answer.headers,
            body,
        })
    }
}
