//! The host's connections made once to import, for the import sweeper that
//! disconnects them once their import finished cleanly.

use std::sync::Arc;

use futures::future::BoxFuture;
use import::domain::models::OneTimeConnection;
use pipedream_mcp::domain::models::OneTimeConnection as StoredConnection;
use pipedream_mcp::domain::ports::ConnectionIntents;
use pipedream_mcp::outbound::pg_connection_repo::PgConnectionRepo;
use pipedream_mcp::outbound::provider::ConnectionsClient;

/// One-time connections over the connection store, disconnected through
/// the provider.
pub struct OneTimeImportConnections {
    store: PgConnectionRepo,
    client: Arc<ConnectionsClient>,
}

impl OneTimeImportConnections {
    /// Over `store`, deleting provider accounts through `client`.
    pub fn new(store: PgConnectionRepo, client: Arc<ConnectionsClient>) -> Self {
        Self { store, client }
    }
}

impl import::domain::ports::OneTimeConnections for OneTimeImportConnections {
    fn list(&self, limit: u32) -> BoxFuture<'_, anyhow::Result<Vec<OneTimeConnection>>> {
        Box::pin(async move {
            Ok(self
                .store
                .one_time_connections(limit)
                .await?
                .into_iter()
                .map(|stored| OneTimeConnection {
                    user: stored.user_id,
                    app_slug: stored.app_slug,
                    account_id: stored.account_id,
                    connected_at: stored.connected_at,
                })
                .collect())
        })
    }

    fn disconnect<'a>(
        &'a self,
        connection: &'a OneTimeConnection,
    ) -> BoxFuture<'a, anyhow::Result<bool>> {
        Box::pin(async move {
            let stored = StoredConnection {
                user_id: connection.user.clone(),
                app_slug: connection.app_slug.clone(),
                account_id: connection.account_id.clone(),
                connected_at: connection.connected_at,
            };
            // The row goes only while unchanged since it was listed; the
            // provider account follows, queued for retry if that fails.
            pipedream_mcp::domain::service::one_time::disconnect_one_time(
                &self.store,
                self.client.as_ref(),
                &stored,
            )
            .await
        })
    }

    fn retry_provider_deletes(&self) -> BoxFuture<'_, anyhow::Result<u32>> {
        Box::pin(async move {
            pipedream_mcp::domain::service::one_time::retry_provider_deletes(
                &self.store,
                self.client.as_ref(),
            )
            .await
        })
    }
}
