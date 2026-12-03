//! The owner's connected social accounts, over `pipedream_mcp`'s connection
//! store and provider (Composio when `CONNECTIONS_PROVIDER=composio`).
//!
//! A post goes out as the person's own click on its approval card, so each
//! publish is metered as their outside action (`CallOrigin::Person`, as a
//! held confirmed send is): admitted before the call, charged only when it
//! succeeds. A multi-call publish (Instagram's container, then publish) is
//! metered once, on its last call.
//!
//! A call runs only through the connected account the owner approved: the
//! connection is loaded for the owner and toolkit and must be on, theirs,
//! and the same Composio connected account, or nothing is called. A call
//! whose answer never came is reported as unknown (it may have posted);
//! Composio's `tools/execute` takes no idempotency key, so none is sent.
//! A platform's refusal is kept only as a category and our own message,
//! never its text, and logged errors have their URLs taken out.

#[cfg(test)]
mod test;

use std::sync::Arc;

use ai_toolset::outside::{CallOrigin, OutsideActionMeter, metered_outside};
use macro_user_id::user_id::MacroUserIdStr;
use pipedream_mcp::domain::ports::{
    AppToolAnswer, ConnectedAppProxy, ConnectionStore, ProxyPurpose,
};

use crate::domain::models::{DeliveryError, ErrorCategory};
use crate::domain::platforms::Platform;
use crate::domain::ports::{ActionAnswer, AppCall, SocialAccounts, SocialActions};
use crate::domain::redact::redact_urls;

/// The connection store failed.
#[derive(Debug, thiserror::Error)]
#[error("the connection store failed: {0}")]
pub struct ConnectionsError(String);

/// [`SocialAccounts`] over the connection store.
pub struct ConnectedSocialAccounts<Store> {
    store: Arc<Store>,
}

impl<Store> ConnectedSocialAccounts<Store> {
    /// Over `store`.
    pub fn new(store: Arc<Store>) -> Self {
        Self { store }
    }
}

impl<Store: ConnectionStore> SocialAccounts for ConnectedSocialAccounts<Store> {
    type Err = ConnectionsError;

    async fn connected(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> Result<Vec<String>, ConnectionsError> {
        let connections = self
            .store
            .list(user)
            .await
            .map_err(|error| ConnectionsError(redact_urls(&format!("{error:?}"))))?;
        Ok(connections
            .into_iter()
            .filter(|connection| connection.enabled)
            .filter(|connection| Platform::for_toolkit(&connection.app_slug).is_some())
            .map(|connection| connection.app_slug)
            .collect())
    }
}

/// [`SocialActions`] over the person's connection and the provider.
pub struct ComposioSocialActions<Store, Proxy> {
    store: Arc<Store>,
    proxy: Arc<Proxy>,
    meter: Option<Arc<dyn OutsideActionMeter>>,
}

impl<Store, Proxy> ComposioSocialActions<Store, Proxy> {
    /// Over `store` and `proxy`, metering through `meter` (the process's
    /// installed meter; `None` runs a person's call uncharged).
    pub fn new(
        store: Arc<Store>,
        proxy: Arc<Proxy>,
        meter: Option<Arc<dyn OutsideActionMeter>>,
    ) -> Self {
        Self {
            store,
            proxy,
            meter,
        }
    }
}

/// How the provider part of a call ended, seen from inside the meter.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reached {
    /// The meter refused it before the call.
    No,
    /// The provider answered.
    Answered,
    /// The call was made and no answer came: it may have run.
    Lost,
}

/// Shown when the platform refused a post: never its own words, which can
/// echo the request (presigned media URLs, the text).
const REFUSED: &str = crate::domain::scheduler::REFUSED;

/// The answer's data, or the platform's refusal as a failed call (so the
/// meter charges only a post that went out). The refusal's text is dropped.
fn answer(tool: AppToolAnswer) -> ai_toolset::ToolResult<serde_json::Value> {
    if tool.successful {
        return Ok(tool.data);
    }
    Err(ai_toolset::ToolCallError {
        internal_error: anyhow::anyhow!("the platform refused the call"),
        description: REFUSED.to_owned(),
    })
}

impl<Store: ConnectionStore, Proxy: ConnectedAppProxy> SocialActions
    for ComposioSocialActions<Store, Proxy>
{
    type Err = ConnectionsError;

    async fn account(
        &self,
        user: &MacroUserIdStr<'static>,
        toolkit: &'static str,
    ) -> Result<Option<String>, ConnectionsError> {
        let connection = self
            .store
            .load(user, toolkit)
            .await
            .map_err(|error| ConnectionsError(redact_urls(&format!("{error:?}"))))?;
        Ok(connection
            .filter(|connection| connection.enabled && connection.user_id == *user)
            .map(|connection| connection.account_id))
    }

    #[tracing::instrument(
        name = "content.publish_call",
        skip_all,
        fields(toolkit = call.toolkit, action = call.action, metered = call.metered),
        err
    )]
    async fn execute(&self, call: AppCall<'_>) -> Result<ActionAnswer, ConnectionsError> {
        let connection = self
            .store
            .load(call.user, call.toolkit)
            .await
            .map_err(|error| ConnectionsError(redact_urls(&format!("{error:?}"))))?;
        // Only the account the owner approved, still theirs and still on.
        let Some(connection) = connection.filter(|connection| {
            connection.enabled
                && connection.user_id == *call.user
                && connection.account_id == call.connection_id
        }) else {
            return Ok(ActionAnswer::AccountChanged);
        };

        let reached = std::sync::Mutex::new(Reached::No);
        let run = async {
            let result = self
                .proxy
                .execute_tool(
                    &connection,
                    call.action,
                    call.arguments,
                    ProxyPurpose::Write,
                )
                .await;
            let lost = result.is_err();
            if let Ok(mut reached) = reached.lock() {
                *reached = if lost {
                    Reached::Lost
                } else {
                    Reached::Answered
                };
            }
            result
                .map_err(|error| {
                    tracing::warn!(
                        error = %redact_urls(&format!("{error:#}")),
                        "a publish call did not complete"
                    );
                    ai_toolset::ToolCallError {
                        internal_error: error,
                        description: REFUSED.to_owned(),
                    }
                })
                .and_then(answer)
        };

        let result = if call.metered {
            let tool = format!("{}:{}", call.toolkit, call.action);
            metered_outside(
                self.meter.as_ref(),
                call.user,
                CallOrigin::Person,
                &tool,
                call.arguments,
                run,
            )
            .await
        } else {
            run.await
        };
        let reached = reached.lock().map_or(Reached::Lost, |reached| *reached);

        Ok(match (result, reached) {
            (Ok(data), _) => ActionAnswer::Done(data),
            (Err(_), Reached::Lost) => ActionAnswer::Unknown,
            (Err(_), Reached::Answered) => {
                ActionAnswer::Refused(DeliveryError::new(ErrorCategory::Refused, REFUSED))
            }
            // The meter's own message (a limit or a pause), never the
            // provider's.
            (Err(refused), Reached::No) => ActionAnswer::Refused(DeliveryError::new(
                ErrorCategory::Limited,
                refused.description,
            )),
        })
    }
}
