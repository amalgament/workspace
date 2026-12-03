//! A connected-app proxy for one import source that counts each call
//! against the import limits (see [`crate::domain::models::calls`]) before it
//! is made.

#[cfg(test)]
mod test;

use std::sync::Arc;

use pipedream_mcp::domain::models::PipedreamConnection;
use pipedream_mcp::domain::ports::{AppToolAnswer, ConnectedAppProxy, ProxyPurpose, ProxyResponse};

use crate::domain::models::ImportSource;
use crate::domain::models::calls::{
    CALL_CEILING_REACHED, CallLimits, FREE_IMPORTS_USED, ImportCall, ORG_CALLS_USED,
    OUTSIDE_RUN_CALLS_USED,
};
use crate::domain::ports::{ImportCalls, ImportPurchases};

/// What every counted proxy in a host shares: the counter, and where to
/// learn whether a person's organization has bought credits.
pub struct ImportMeter<Calls> {
    calls: Arc<Calls>,
    purchases: Arc<dyn ImportPurchases>,
}

impl<Calls> ImportMeter<Calls> {
    /// Count with `calls`, lifting the free allowance for organizations
    /// `purchases` says have bought credits.
    pub fn new(calls: Arc<Calls>, purchases: Arc<dyn ImportPurchases>) -> Self {
        Self { calls, purchases }
    }
}

/// `Inner`, with each call by `source`'s importer counted first.
pub struct CountedProxy<Inner, Calls> {
    inner: Arc<Inner>,
    meter: Arc<ImportMeter<Calls>>,
    source: ImportSource,
}

impl<Inner, Calls> CountedProxy<Inner, Calls> {
    /// Count `source`'s calls through `inner` with `meter`.
    pub fn new(inner: Arc<Inner>, meter: Arc<ImportMeter<Calls>>, source: ImportSource) -> Self {
        Self {
            inner,
            meter,
            source,
        }
    }

    /// `proxy` counted for `source`, when there is one: the shape importers
    /// take it in.
    pub fn wrap(
        proxy: &Option<Arc<Inner>>,
        meter: &Arc<ImportMeter<Calls>>,
        source: ImportSource,
    ) -> Option<Arc<Self>> {
        proxy
            .as_ref()
            .map(|proxy| Arc::new(Self::new(proxy.clone(), meter.clone(), source)))
    }
}

impl<Inner, Calls: ImportCalls> CountedProxy<Inner, Calls> {
    /// Count one call by `connection`'s person, refusing it past a limit.
    /// A count that cannot be taken refuses the call: an uncounted call
    /// could run past a limit.
    async fn admit(&self, connection: &PipedreamConnection) -> anyhow::Result<()> {
        let purchase = self.meter.purchases.purchase(&connection.user_id).await;
        match self
            .meter
            .calls
            .count_call(
                &connection.user_id,
                self.source,
                CallLimits::for_call(self.source, purchase),
            )
            .await
        {
            Ok(ImportCall::Allowed) => Ok(()),
            Ok(ImportCall::CeilingReached) => anyhow::bail!(CALL_CEILING_REACHED),
            Ok(ImportCall::DailyCapReached) => anyhow::bail!(OUTSIDE_RUN_CALLS_USED),
            Ok(ImportCall::OrgCapReached) => anyhow::bail!(ORG_CALLS_USED),
            Ok(ImportCall::FreeAllowanceUsed) => anyhow::bail!(FREE_IMPORTS_USED),
            Err(error) => {
                tracing::warn!(error = ?error, source = self.source.as_ref(), "could not count an import call");
                anyhow::bail!("could not count this import's calls; try again shortly");
            }
        }
    }
}

impl<Inner: ConnectedAppProxy, Calls: ImportCalls> ConnectedAppProxy
    for CountedProxy<Inner, Calls>
{
    async fn proxy(
        &self,
        connection: &PipedreamConnection,
        method: http::Method,
        url: &str,
        headers: &http::HeaderMap,
        body: Option<&serde_json::Value>,
        purpose: Option<ProxyPurpose>,
    ) -> anyhow::Result<ProxyResponse> {
        self.admit(connection).await?;
        self.inner
            .proxy(connection, method, url, headers, body, purpose)
            .await
    }

    async fn execute_tool(
        &self,
        connection: &PipedreamConnection,
        tool: &str,
        arguments: &serde_json::Value,
        purpose: ProxyPurpose,
    ) -> anyhow::Result<AppToolAnswer> {
        self.admit(connection).await?;
        self.inner
            .execute_tool(connection, tool, arguments, purpose)
            .await
    }
}
