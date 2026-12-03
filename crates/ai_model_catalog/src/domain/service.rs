//! The daily refresh and the allowed-model set.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;

use super::ports::{
    CatalogRepo, CatalogRow, Existing, Listing, ModelRoutes, ModelSource, Route, RouteRepo,
};
use super::pricing::{CatalogPrice, DEFAULT_FEE_BPS, STANDARD_MESSAGE, Tier, provider_set};

#[cfg(test)]
mod test;

/// How long a model's price is trusted without a refresh. The allowed set
/// leaves out a model whose row is older, so a price the refresh cannot read
/// (a failing endpoint read, lost tool endpoints) stops models from running
/// at a stale rate.
pub const MAX_PRICE_AGE: Duration = Duration::from_secs(2 * 86_400);

/// How usage and the router name a catalog model: `openrouter/<id>`.
pub const OPENROUTER_ROUTE_PREFIX: &str = "openrouter/";

/// How usage and the router name a Vercel AI Gateway model from
/// `ai_gateway_catalog`: `vercel/<id>`.
pub const VERCEL_ROUTE_PREFIX: &str = "vercel/";

/// What one refresh did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RefreshReport {
    /// Models OpenRouter lists that accept tools.
    pub listed: u32,
    /// Models priced and written.
    pub priced: u32,
    /// Models left as they were: their endpoints could not be read, or none
    /// accepts tools.
    pub skipped: u32,
    /// Allowed models the refresh stopped allowing.
    pub unallowed: u32,
    /// Models marked unlisted because OpenRouter no longer lists them.
    pub unlisted: u64,
}

/// The row the refresh writes for a model, given its current row.
///
/// The refresh never allows a model. It keeps an operator's allowance only
/// while the model has no unbilled charges, accepts tools, has not moved to
/// a dearer tier, and is served only by providers the operator reviewed; any
/// other change must be reviewed again.
pub fn plan_row(listing: Listing, price: CatalogPrice, existing: Option<Existing>) -> CatalogRow {
    let existing = existing.as_ref();
    let fee_bps = existing.map_or(DEFAULT_FEE_BPS, |row| row.fee_bps);
    let message_cost_pico = price.request_cost_pico(STANDARD_MESSAGE, fee_bps);
    let tier = Tier::of_message_cost(
        existing
            .and_then(|row| row.measured_message_cost_pico)
            .unwrap_or(message_cost_pico),
    );
    // A measured cost sets the tier, but a rise in list prices still forces
    // a review: the estimate may not pass 1.25x of the estimate the operator
    // reviewed, so a price cannot creep up refresh by refresh.
    let allowed = existing.is_some_and(|row| {
        row.allowed
            && tier <= row.tier
            && row
                .reviewed_message_cost_pico
                .is_some_and(|reviewed| message_cost_pico <= reviewed.saturating_mul(5) / 4)
            && price.unbilled.is_empty()
            && listing.supports_tools
            // A provider that was not in the reviewed set has unreviewed
            // data terms.
            && !price.providers.is_empty()
            && price.providers.iter().all(|p| row.providers.contains(p))
    });
    CatalogRow {
        listing,
        price,
        fee_bps,
        message_cost_pico,
        tier,
        allowed,
    }
}

/// The catalog: refreshes from OpenRouter into MacroDB.
pub struct ModelCatalog<S, R> {
    source: S,
    repo: R,
}

impl<S: ModelSource, R: CatalogRepo> ModelCatalog<S, R> {
    /// A catalog over `source` and `repo`.
    pub fn new(source: S, repo: R) -> Self {
        Self { source, repo }
    }

    /// Price every tool-capable model OpenRouter lists and store it, then
    /// unlist models it no longer lists. A short list (under half of what is
    /// listed now) unlists nothing, so a partial answer cannot switch models off.
    #[tracing::instrument(name = "ai_model_catalog.refresh", skip_all, err, fields(
        listed = tracing::field::Empty,
        priced = tracing::field::Empty,
        skipped = tracing::field::Empty,
        unallowed = tracing::field::Empty,
        unlisted = tracing::field::Empty,
    ))]
    pub async fn refresh(&self) -> Result<RefreshReport, super::ports::CatalogError> {
        let listings: Vec<Listing> = self
            .source
            .models()
            .await?
            .into_iter()
            .filter(|listing| listing.supports_tools)
            .collect();
        let mut report = RefreshReport {
            listed: u32::try_from(listings.len()).unwrap_or(u32::MAX),
            ..RefreshReport::default()
        };
        // Models still offered with tools. A failed endpoint read keeps a
        // model listed (its row ages out of the allowed set instead); a model
        // with no tool endpoint left is unlisted.
        let mut present = Vec::with_capacity(listings.len());

        for listing in listings {
            let endpoints = match self.source.tool_endpoints(&listing.id).await {
                Ok(endpoints) => endpoints,
                Err(error) => {
                    tracing::warn!(error = ?error, model = %listing.id, "reading a model's endpoints failed");
                    present.push(listing.id.clone());
                    report.skipped += 1;
                    continue;
                }
            };
            let chosen = provider_set(&endpoints, listing.id.vendor());
            let Some(price) = CatalogPrice::highest(&chosen) else {
                report.skipped += 1;
                continue;
            };
            present.push(listing.id.clone());
            let id = listing.id.clone();
            let mut was_allowed = false;
            let row = self
                .repo
                .upsert_with(&id, |existing| {
                    was_allowed = existing.as_ref().is_some_and(|row| row.allowed);
                    plan_row(listing, price, existing)
                })
                .await?;
            report.priced += 1;
            if was_allowed && !row.allowed {
                report.unallowed += 1;
                tracing::warn!(
                    model = %id,
                    tier = row.tier.as_str(),
                    unbilled = row.price.unbilled.len(),
                    "a model's price changed, so it is no longer allowed until reviewed again"
                );
            }
        }

        let listed_now = self.repo.listed_count().await?;
        if (present.len() as u64) * 2 >= listed_now {
            report.unlisted = self.repo.unlist_missing(&present).await?;
        } else {
            tracing::warn!(
                listed = present.len(),
                stored = listed_now,
                "OpenRouter listed under half the stored models; unlisting nothing"
            );
        }

        let span = tracing::Span::current();
        span.record("listed", report.listed);
        span.record("priced", report.priced);
        span.record("skipped", report.skipped);
        span.record("unallowed", report.unallowed);
        span.record("unlisted", report.unlisted);
        Ok(report)
    }
}

/// Refresh now, then every `every`, until `cancel` fires. Run it under the
/// composition root's `TaskTracker`.
pub async fn run_refresh_loop<S: ModelSource, R: CatalogRepo>(
    catalog: ModelCatalog<S, R>,
    every: Duration,
    cancel: CancellationToken,
) {
    loop {
        let refreshed = catalog.refresh().await;
        if let Err(error) = refreshed {
            tracing::error!(error = ?error, "refreshing the OpenRouter catalog failed");
        }
        tokio::select! {
            () = cancel.cancelled() => return,
            () = tokio::time::sleep(every) => {}
        }
    }
}

/// How long [`CachedModelRoutes`] keeps a read.
pub const ROUTES_CACHE_TTL: Duration = Duration::from_secs(60);

type Routes = Arc<HashMap<String, Route>>;

/// Allowed routes, read from the catalog at most once a minute. A failed
/// read yields no routes and is not cached.
pub struct CachedModelRoutes<R> {
    repo: R,
    cached: Mutex<Option<(Instant, Routes)>>,
}

impl<R: RouteRepo> CachedModelRoutes<R> {
    /// A cache over `repo`.
    pub fn new(repo: R) -> Self {
        Self {
            repo,
            cached: Mutex::new(None),
        }
    }

    fn fresh(&self) -> Option<Routes> {
        let cached = self.cached.lock().ok()?;
        cached
            .as_ref()
            .filter(|(at, _)| at.elapsed() < ROUTES_CACHE_TTL)
            .map(|(_, routes)| Arc::clone(routes))
    }

    async fn routes(&self) -> Routes {
        if let Some(routes) = self.fresh() {
            return routes;
        }
        match self.repo.allowed_routes().await {
            Ok(routes) => {
                let routes = Arc::new(routes);
                if let Ok(mut cached) = self.cached.lock() {
                    *cached = Some((Instant::now(), Arc::clone(&routes)));
                }
                routes
            }
            Err(error) => {
                tracing::error!(error = ?error, "reading gateway routes failed; routing none");
                Arc::new(HashMap::new())
            }
        }
    }
}

impl<R: RouteRepo> ModelRoutes for CachedModelRoutes<R> {
    fn route<'a>(
        &'a self,
        route_id: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Route>> + Send + 'a>> {
        Box::pin(async move { self.routes().await.get(route_id).cloned() })
    }
}
