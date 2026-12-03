//! The model catalogs behind the agent crate's gateways.
//!
//! Gateway calls run only on a route a catalog allows
//! ([`agent::GatewayRoutes`]): `openrouter/<id>` from the OpenRouter catalog,
//! whose prices and endpoints a daily refresh keeps fresh, and `vercel/<id>`
//! from the hand-kept gateway allowlist (`ai_gateway_catalog`). This installs
//! both once at startup.

use std::sync::Arc;
use std::time::Duration;

use ai_model_catalog::{
    CachedModelRoutes, ModelCatalog, ModelRoutes, VERCEL_ROUTE_PREFIX,
    outbound::{
        openrouter::OpenRouterSource,
        pg_catalog::PgCatalogRepo,
        pg_gateway_catalog::{GatewayCatalogModel, PgGatewayCatalogRepo},
    },
    run_refresh_loop,
};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

#[cfg(test)]
mod test;

/// How often the catalog re-reads OpenRouter's models and endpoints.
const REFRESH_EVERY: Duration = Duration::from_secs(86_400);

/// The catalogs' routes, as the agent crate's gateway reads them: a
/// `vercel/` id only from the gateway allowlist, anything else only from the
/// OpenRouter catalog, so neither can open the other's models.
pub(crate) struct CatalogRoutes {
    pub(crate) openrouter: Arc<dyn ModelRoutes>,
    pub(crate) vercel: Arc<dyn ModelRoutes>,
}

impl agent::GatewayRoutes for CatalogRoutes {
    fn route<'a>(&'a self, id: &'a str) -> agent::RouteFuture<'a> {
        Box::pin(async move {
            let routes = if id.starts_with(VERCEL_ROUTE_PREFIX) {
                &self.vercel
            } else {
                &self.openrouter
            };
            routes.route(id).await.map(|route| agent::GatewayRoute {
                providers: route.providers,
                zdr: route.zdr,
                limits: route.limits.map(|limits| agent::ModelLimits {
                    context_window: limits.context_window_tokens,
                    max_output: limits.max_output_tokens,
                    long_tier_threshold: limits.long_threshold_tokens,
                    held_window: limits.held_window_tokens,
                }),
            })
        })
    }
}

/// Install the catalog's routes for gateway calls and start its daily
/// refresh under `tasks`, stopping when `cancel` fires.
pub(crate) fn start(
    pool: &PgPool,
    tasks: &TaskTracker,
    cancel: CancellationToken,
) -> Result<(), ai_model_catalog::CatalogError> {
    let routes = CatalogRoutes {
        openrouter: Arc::new(CachedModelRoutes::new(PgCatalogRepo::new(pool.clone()))),
        vercel: Arc::new(CachedModelRoutes::new(PgGatewayCatalogRepo::vercel(
            pool.clone(),
        ))),
    };
    if !agent::set_gateway_routes(Arc::new(routes)) {
        tracing::warn!("gateway routes were already installed");
    }
    let catalog = ModelCatalog::new(OpenRouterSource::new()?, PgCatalogRepo::new(pool.clone()));
    tasks.spawn(run_refresh_loop(catalog, REFRESH_EVERY, cancel.clone()));
    tasks.spawn(publish_gateway_models(
        PgGatewayCatalogRepo::vercel(pool.clone()),
        cancel,
    ));
    Ok(())
}

/// How often the picker's gateway models are re-read from the allowlist.
const PICKER_REFRESH_EVERY: Duration = Duration::from_secs(60);

/// Publish the gateway allowlist to the model picker
/// ([`agent::set_gateway_models`]) now and every minute, until `cancel`
/// fires. Pickers show it only while Claude is routed through Vercel. A
/// failed read keeps the last list: every listed model is still checked
/// against the allowlist before a call is sent.
async fn publish_gateway_models(repo: PgGatewayCatalogRepo, cancel: CancellationToken) {
    let mut interval = tokio::time::interval(PICKER_REFRESH_EVERY);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            () = cancel.cancelled() => return,
            _ = interval.tick() => {}
        }
        match repo.allowed_models().await {
            Ok(models) => {
                let count = models.len();
                if agent::set_gateway_models(picker_models(models)) {
                    tracing::info!(count, "gateway models published to the model picker");
                }
            }
            Err(error) => {
                tracing::error!(error = ?error, "reading the gateway allowlist for the picker failed");
            }
        }
    }
}

/// The allowlist rows as the picker's models, in the allowlist's order.
fn picker_models(models: Vec<GatewayCatalogModel>) -> Vec<agent::GatewayModel> {
    models
        .into_iter()
        .map(|model| agent::GatewayModel {
            id: model.route_id,
            name: model.display_name,
            vendor: model.vendor_name,
        })
        .collect()
}
