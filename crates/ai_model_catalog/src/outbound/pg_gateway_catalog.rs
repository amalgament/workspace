//! `ai_gateway_catalog` in MacroDB: the reviewed models a non-OpenRouter
//! gateway may serve, and how.

use std::collections::HashMap;

use sqlx::PgPool;

use crate::domain::ports::{CatalogError, Route, RouteLimits, RouteRepo};

#[cfg(test)]
mod test;

/// One gateway's rows of the gateway catalog over a MacroDB pool.
#[derive(Clone)]
pub struct PgGatewayCatalogRepo {
    pool: PgPool,
    gateway: &'static str,
}

impl PgGatewayCatalogRepo {
    /// Vercel AI Gateway's rows (`gateway = 'vercel'`), routed as `vercel/<id>`.
    pub fn vercel(pool: PgPool) -> Self {
        Self {
            pool,
            gateway: "vercel",
        }
    }
}

/// A model the gateway may serve, as a model picker lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayCatalogModel {
    /// The id a request names and usage records: `<gateway>/<model_id>`
    /// (`vercel/anthropic/claude-haiku-4.5`).
    pub route_id: String,
    /// The model's name (`Claude Haiku 4.5`).
    pub display_name: String,
    /// The vendor heading it is listed under (`Anthropic`).
    pub vendor_name: String,
}

impl PgGatewayCatalogRepo {
    /// The allowed models in picker order: Anthropic's first, then each
    /// vendor by name; within a vendor by name. The same rows
    /// [`RouteRepo::allowed_routes`] serves, so a listed model can run.
    pub async fn allowed_models(&self) -> Result<Vec<GatewayCatalogModel>, CatalogError> {
        let rows = sqlx::query!(
            r#"
            SELECT gateway || '/' || model_id AS "route_id!", display_name, vendor_name
            FROM ai_gateway_catalog
            WHERE gateway = $1 AND allowed AND zdr AND cardinality(provider_slugs) > 0
              AND context_window_tokens > 0 AND max_output_tokens > 0
            ORDER BY split_part(model_id, '/', 1) = 'anthropic' DESC, vendor_name, display_name
            "#,
            self.gateway,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        Ok(rows
            .into_iter()
            .map(|row| GatewayCatalogModel {
                route_id: row.route_id,
                display_name: row.display_name,
                vendor_name: row.vendor_name,
            })
            .collect())
    }
}

fn db(error: sqlx::Error) -> CatalogError {
    CatalogError::Db(rootcause::Report::new(error).into_dynamic())
}

impl RouteRepo for PgGatewayCatalogRepo {
    /// Every allowed row with zero data retention, a provider set and both
    /// size limits, keyed `<gateway>/<model_id>`, with its limits and its
    /// long price tier's threshold (read from the same row, so a tier added
    /// by any later migration or operator update reaches the hold). The table
    /// already refuses `allowed` without the limits; the filter repeats it so
    /// a dropped (or not yet validated) constraint cannot open a route, and a
    /// limit that does not fit `u64` leaves the row out too.
    ///
    /// Each route also carries the window its uncountable prompt may be held
    /// for, only when the row's own model has a passing probe in
    /// `ai_gateway_window_probes` on every slug the row pins, at the row's
    /// current window (enforcement is per model: another model passing on
    /// the same slug proves nothing): the larger of the row's window and the
    /// stated limit where the refusal stated one, else 1.03 x the row's
    /// window rounded up; the largest over the slugs. Otherwise none: the
    /// row is bytes-only.
    async fn allowed_routes(&self) -> Result<HashMap<String, Route>, CatalogError> {
        let rows = sqlx::query!(
            r#"
            SELECT gateway || '/' || model_id AS "route_id!", provider_slugs, zdr,
                   context_window_tokens AS "context_window_tokens!",
                   max_output_tokens AS "max_output_tokens!",
                   long_threshold_tokens,
                   (SELECT CASE
                               WHEN bool_and(p.passed IS TRUE
                                             AND p.probed_window_tokens = c.context_window_tokens)
                               THEN max(CASE
                                            WHEN p.stated_limit_tokens IS NOT NULL
                                            THEN GREATEST(c.context_window_tokens, p.stated_limit_tokens)
                                            ELSE (c.context_window_tokens * 103 + 99) / 100
                                        END)
                           END
                    FROM unnest(c.provider_slugs) AS s (slug)
                    LEFT JOIN ai_gateway_window_probes AS p
                      ON p.gateway = c.gateway
                     AND p.model_id = c.model_id
                     AND p.provider_slug = s.slug) AS "held_window_tokens?"
            FROM ai_gateway_catalog AS c
            WHERE gateway = $1 AND allowed AND zdr AND cardinality(provider_slugs) > 0
              AND context_window_tokens > 0 AND max_output_tokens > 0
            "#,
            self.gateway,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        Ok(rows
            .into_iter()
            .filter_map(|row| {
                let long_threshold_tokens = match row.long_threshold_tokens {
                    Some(threshold) => Some(u64::try_from(threshold).ok()?),
                    None => None,
                };
                let limits = RouteLimits {
                    context_window_tokens: u64::try_from(row.context_window_tokens).ok()?,
                    max_output_tokens: u64::try_from(row.max_output_tokens).ok()?,
                    long_threshold_tokens,
                    // Fails closed: a value that does not fit is no hold.
                    held_window_tokens: row
                        .held_window_tokens
                        .and_then(|held| u64::try_from(held).ok()),
                };
                Some((
                    row.route_id,
                    Route {
                        providers: row.provider_slugs,
                        zdr: row.zdr,
                        limits: Some(limits),
                    },
                ))
            })
            .collect())
    }
}
