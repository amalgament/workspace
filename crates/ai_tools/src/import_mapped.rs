//! Wiring imports from any connected app through an approved mapping into
//! a host's import service.

use std::sync::Arc;

use pipedream_mcp::outbound::pg_connection_repo::PgConnectionRepo;
use pipedream_mcp::outbound::provider::ConnectionsClient;

use crate::ToolImportService;

/// `service` with mapped imports, when the host's connections go through
/// Composio: records are read through the user's Composio connections, each
/// tool call counted in `composio_proxy_usage_daily`, and proposals funded
/// through `funding` (refused without it). Unchanged on Pipedream.
pub fn with_mapped_import(
    service: ToolImportService,
    pool: sqlx::PgPool,
    connections: Arc<PgConnectionRepo>,
    client: Option<&ConnectionsClient>,
    funding: Option<Arc<dyn agent::FundedRuns>>,
    purchases: Option<Arc<dyn import::domain::ports::ImportPurchases>>,
) -> ToolImportService {
    let Some(proxy) = client.and_then(|client| {
        client.counted_composio_proxy(Arc::new(provider_transport::PgUsageRecorder::new(
            pool.clone(),
        )))
    }) else {
        return service;
    };
    service.with_mapped_import(
        Arc::new(import::outbound::composio_records::ComposioRecords::new(
            connections,
            proxy,
        )),
        Arc::new(import::outbound::pg_import_repo::PgImportRepo::new(pool)),
        funding,
        purchases,
    )
}
