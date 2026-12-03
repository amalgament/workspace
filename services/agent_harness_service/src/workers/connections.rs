//! Connected apps for running workers (Workers phase 2): the running
//! person's own connection from the same rows chat reads, the provider's
//! tool call (Composio `execute_tool`), the do-not-contact gate every
//! agent's connected-app call passes, and the process's outside-action
//! meter, which leaves listed staff unbilled. No credential ever reaches
//! the sandbox: the program only names an app, an action and arguments.

#[cfg(test)]
mod test;

use std::sync::Arc;

use async_trait::async_trait;
use macro_user_id::user_id::MacroUserIdStr;
use pipedream_mcp::domain::ports::ProxyPurpose;
use pipedream_mcp::domain::ports::{ActionMetadata, ConnectedAppProxy, ConnectionStore};
use serde_json::Value;
use workspace_workers::domain::run::models::{ConnectionAnswer, ConnectionFailure, ConnectionGate};
use workspace_workers::domain::run::ports::WorkerConnections;

/// Told to the program when its connection cannot be read; nothing ran.
const STORE_FAILED: &str =
    "Nothing was sent: your connection could not be checked right now. Try again shortly.";
/// Told to the program when the provider fails; its own text is logged.
/// The action may have run before the failure, so the program is told to
/// check rather than retry blindly.
const PROVIDER_FAILED: &str = "The app did not answer this action, so it may or may not have run. Check before trying it again.";

/// Told to the program when its send's unsubscribe link could not be
/// made; nothing was sent.
const LINK_FAILED: &str = "Nothing was sent: this email's unsubscribe link could not be made right now. Try again shortly.";

/// Where unsubscribe links are kept, and the public URL they are served
/// below.
struct Unsubscribes {
    store: crm::outbound::dnd::PgDndRepo,
    /// `None` when this host has no public https address: every email a
    /// worker sends is then refused.
    public_base: Option<String>,
}

/// [`WorkerConnections`] over the connection store and the provider.
pub struct HostConnections<Store, Provider> {
    store: Arc<Store>,
    provider: Option<Arc<Provider>>,
    unsubscribes: Option<Unsubscribes>,
}

impl<Store, Provider> HostConnections<Store, Provider> {
    /// Connected apps over `store`, run through `provider` (none when the
    /// host has no connections provider, which refuses every call).
    pub fn new(store: Arc<Store>, provider: Option<Arc<Provider>>) -> Self {
        Self {
            store,
            provider,
            unsubscribes: None,
        }
    }

    /// Give each email a worker sends to one person an unsubscribe link,
    /// kept in `store` and served below `public_base` (the edge's public
    /// https route to the harness, `ai_tools::unsubscribe_public_base`).
    /// Without one, every worker email is refused with the reason.
    pub fn with_unsubscribe_links(
        mut self,
        store: crm::outbound::dnd::PgDndRepo,
        public_base: Option<String>,
    ) -> Self {
        self.unsubscribes = Some(Unsubscribes { store, public_base });
        self
    }
}

/// What the provider counts the call as.
fn purpose(tool: &str, read_only: Option<bool>) -> ProxyPurpose {
    if crm::domain::dnd::outside::looks_like_send(tool) {
        ProxyPurpose::Send
    } else if read_only == Some(true) {
        ProxyPurpose::Metadata
    } else {
        ProxyPurpose::Write
    }
}

#[async_trait]
impl<Store, Provider> WorkerConnections for HostConnections<Store, Provider>
where
    Store: ConnectionStore,
    Provider: ConnectedAppProxy + ActionMetadata,
{
    async fn read_only(&self, app: &str, action: &str) -> Option<bool> {
        let provider = self.provider.as_ref()?;
        provider
            .read_only(app, action)
            .await
            .inspect_err(|error| tracing::warn!(error = ?error, "action metadata unavailable"))
            .ok()
            .flatten()
    }

    async fn check_send(
        &self,
        user: &MacroUserIdStr<'static>,
        tool: &str,
        arguments: &Value,
    ) -> Result<(), String> {
        // Workers run with nobody watching each call, so a call naming a
        // recipient is checked whatever the action is called.
        agent_harness_service::contact_gate::check_reaching(user, tool, arguments).await
    }

    async fn check_fetch_send(
        &self,
        user: &MacroUserIdStr<'static>,
        tool: &str,
        arguments: &Value,
    ) -> Result<(), String> {
        agent_harness_service::contact_gate::check_custom_write(user, tool, arguments).await
    }

    async fn admit(
        &self,
        user: &MacroUserIdStr<'static>,
        tool: &str,
        unattended: bool,
    ) -> Result<ConnectionGate, rootcause::Report> {
        // The same meter as chat's connectors and session egress. With
        // outside actions off (no meter installed) nothing is metered,
        // there or here.
        let Some(meter) = ai_toolset::outside::meter() else {
            // Unattended work runs uncharged only where metering is off on
            // purpose; a process that never wired a meter refuses it.
            if unattended && !ai_toolset::outside::declared_unmetered() {
                return Ok(ConnectionGate::Refuse(
                    ai_toolset::outside::NO_METER.to_owned(),
                ));
            }
            return Ok(ConnectionGate::Run { charge: None });
        };
        let origin = if unattended {
            ai_toolset::outside::CallOrigin::Unattended
        } else {
            ai_toolset::outside::CallOrigin::Person
        };
        // A worker's connection call is not handed its arguments here, so it
        // cannot be known to be self-only: it needs a past purchase.
        match meter
            .admit(user, tool, origin, ai_toolset::outside::Reach::Others)
            .await
        {
            Ok(ai_toolset::outside::OutsideGate::Run { charge }) => Ok(ConnectionGate::Run {
                charge: charge.map(|charge| charge.0),
            }),
            Ok(ai_toolset::outside::OutsideGate::Refuse(text)) => Ok(ConnectionGate::Refuse(text)),
            Err(()) => Err(rootcause::report!(
                "the outside-action meter could not answer"
            )),
        }
    }

    async fn finish(&self, user: &MacroUserIdStr<'static>, charge: String, succeeded: bool) {
        if let Some(meter) = ai_toolset::outside::meter() {
            meter
                .finish(user, ai_toolset::outside::OutsideCharge(charge), succeeded)
                .await;
        }
    }

    async fn execute(
        &self,
        user: &MacroUserIdStr<'static>,
        app: &str,
        action: &str,
        arguments: &Value,
    ) -> Result<ConnectionAnswer, ConnectionFailure> {
        let provider = self
            .provider
            .as_ref()
            .ok_or(ConnectionFailure::Unavailable)?;
        // The person's own live connection only, the owner's branch of the
        // shared-connection rule: never a connection shared with them.
        let connection = self
            .store
            .load(user, app)
            .await
            .map_err(|error| {
                tracing::warn!(error = ?error, "could not read a worker's connection");
                ConnectionFailure::Provider(STORE_FAILED.to_owned())
            })?
            .filter(|connection| connection.enabled)
            .ok_or_else(|| ConnectionFailure::NotConnected(app.to_owned()))?;
        let tool = format!("{app}:{action}");
        let read_only = self.read_only(app, action).await;
        let answer = provider
            .execute_tool(&connection, action, arguments, purpose(&tool, read_only))
            .await
            .map_err(|error| {
                tracing::warn!(error = ?error, app, action, "a worker's connected-app call failed");
                ConnectionFailure::Provider(PROVIDER_FAILED.to_owned())
            })?;
        Ok(ConnectionAnswer {
            successful: answer.successful,
            data: answer.data,
            error: answer.error,
        })
    }

    async fn unsubscribe_link(
        &self,
        team: uuid::Uuid,
        recipient: &str,
    ) -> Result<Option<crm::domain::dnd::unsubscribe::UnsubscribeLink>, String> {
        let Some(unsubscribes) = &self.unsubscribes else {
            return Ok(None);
        };
        let Some(base) = unsubscribes.public_base.as_deref() else {
            return Err(crm::domain::dnd::DndError::NoPublicUrl.to_string());
        };
        crm::domain::dnd::unsubscribe::issue(&unsubscribes.store, base, &[team], recipient)
            .await
            .map_err(|error| {
                tracing::warn!(error = ?error, "could not make a worker send's unsubscribe link");
                LINK_FAILED.to_owned()
            })
    }
}
