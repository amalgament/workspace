use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicU32, Ordering};

use super::*;
use crate::domain::model_id::OpenRouterModelId;
use crate::domain::ports::CatalogError;
use crate::domain::pricing::{EndpointPrice, Rates};

fn id(text: &str) -> OpenRouterModelId {
    OpenRouterModelId::new(text).unwrap()
}

fn listing(text: &str, supports_tools: bool) -> Listing {
    Listing {
        id: id(text),
        name: text.to_owned(),
        context_length: Some(128_000),
        supports_tools,
    }
}

/// $1 in / $5 out per million: a medium-tier message with the fee.
fn endpoint(prompt: u64) -> EndpointPrice {
    tagged("host-a", prompt)
}

fn tagged(provider: &str, prompt: u64) -> EndpointPrice {
    EndpointPrice {
        provider: provider.to_owned(),
        base: Rates {
            prompt,
            completion: 5 * prompt,
            cache_read: Some(prompt / 10),
            cache_write: Some(prompt * 5 / 4),
        },
        ..EndpointPrice::default()
    }
}

const MEDIUM_PROMPT: u64 = 1_000_000;
const PREMIUM_PROMPT: u64 = 10_000_000;

#[derive(Default)]
struct FakeSource {
    models: Vec<Listing>,
    endpoints: BTreeMap<String, Result<Vec<EndpointPrice>, ()>>,
}

impl ModelSource for FakeSource {
    async fn models(&self) -> Result<Vec<Listing>, CatalogError> {
        Ok(self.models.clone())
    }

    async fn tool_endpoints(
        &self,
        id: &OpenRouterModelId,
    ) -> Result<Vec<EndpointPrice>, CatalogError> {
        match self.endpoints.get(id.as_str()) {
            Some(Ok(endpoints)) => Ok(endpoints.clone()),
            _ => Err(CatalogError::SourceMalformed),
        }
    }
}

#[derive(Default)]
struct FakeRepo {
    rows: Mutex<BTreeMap<String, (CatalogRow, bool)>>,
    /// The estimate recorded when each model was allowed.
    reviewed: Mutex<BTreeMap<String, u128>>,
    allowed_reads: AtomicU32,
    fail_allowed: bool,
}

impl FakeRepo {
    fn allow(&self, model: &str) {
        let mut rows = self.rows.lock().unwrap();
        let row = &mut rows.get_mut(model).unwrap().0;
        row.allowed = true;
        self.reviewed
            .lock()
            .unwrap()
            .insert(model.to_owned(), row.message_cost_pico);
    }

    fn row(&self, model: &str) -> (CatalogRow, bool) {
        self.rows.lock().unwrap().get(model).unwrap().clone()
    }
}

impl CatalogRepo for FakeRepo {
    async fn upsert_with<F>(
        &self,
        id: &OpenRouterModelId,
        write: F,
    ) -> Result<CatalogRow, CatalogError>
    where
        F: FnOnce(Option<Existing>) -> CatalogRow + Send,
    {
        let mut rows = self.rows.lock().unwrap();
        let existing = rows.get(id.as_str()).map(|(row, _)| Existing {
            tier: row.tier,
            allowed: row.allowed,
            fee_bps: row.fee_bps,
            providers: row.price.providers.clone(),
            measured_message_cost_pico: None,
            reviewed_message_cost_pico: self.reviewed.lock().unwrap().get(id.as_str()).copied(),
        });
        let row = write(existing);
        rows.insert(id.as_str().to_owned(), (row.clone(), true));
        Ok(row)
    }

    async fn listed_count(&self) -> Result<u64, CatalogError> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .values()
            .filter(|(_, listed)| *listed)
            .count() as u64)
    }

    async fn unlist_missing(&self, present: &[OpenRouterModelId]) -> Result<u64, CatalogError> {
        let present: BTreeSet<&str> = present.iter().map(OpenRouterModelId::as_str).collect();
        let mut changed = 0;
        for (model, (row, listed)) in self.rows.lock().unwrap().iter_mut() {
            if *listed && !present.contains(model.as_str()) {
                *listed = false;
                row.allowed = false;
                changed += 1;
            }
        }
        Ok(changed)
    }

    async fn allowed_routes(&self) -> Result<HashMap<String, Route>, CatalogError> {
        self.allowed_reads.fetch_add(1, Ordering::SeqCst);
        if self.fail_allowed {
            return Err(CatalogError::SourceMalformed);
        }
        Ok(self
            .rows
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, (row, listed))| row.allowed && *listed)
            .map(|(model, (row, _))| {
                (
                    format!("{OPENROUTER_ROUTE_PREFIX}{model}"),
                    Route {
                        providers: row.price.providers.clone(),
                        zdr: false,
                        limits: None,
                    },
                )
            })
            .collect())
    }
}

#[tokio::test]
async fn refresh_prices_tool_models_and_never_allows_one() {
    let source = FakeSource {
        models: vec![
            listing("openai/gpt-test", true),
            listing("vendor/no-tools", false),
            listing("vendor/broken", true),
        ],
        endpoints: BTreeMap::from([
            (
                "openai/gpt-test".to_owned(),
                Ok(vec![endpoint(MEDIUM_PROMPT)]),
            ),
            (
                "vendor/no-tools".to_owned(),
                Ok(vec![endpoint(MEDIUM_PROMPT)]),
            ),
            ("vendor/broken".to_owned(), Err(())),
        ]),
    };
    let catalog = ModelCatalog::new(source, FakeRepo::default());
    let report = catalog.refresh().await.unwrap();
    assert_eq!(
        report,
        RefreshReport {
            listed: 2,
            priced: 1,
            skipped: 1,
            unallowed: 0,
            unlisted: 0,
        }
    );
    let (row, listed) = catalog.repo.row("openai/gpt-test");
    assert!(listed);
    assert!(!row.allowed);
    assert_eq!(row.tier, Tier::Medium);
    assert_eq!(row.fee_bps, DEFAULT_FEE_BPS);
    assert!(
        catalog
            .repo
            .rows
            .lock()
            .unwrap()
            .get("vendor/no-tools")
            .is_none()
    );
}

#[tokio::test]
async fn an_allowed_model_stays_allowed_until_it_moves_to_a_dearer_tier() {
    let mut source = FakeSource {
        models: vec![listing("openai/gpt-test", true)],
        endpoints: BTreeMap::from([(
            "openai/gpt-test".to_owned(),
            Ok(vec![endpoint(MEDIUM_PROMPT)]),
        )]),
    };
    let repo = FakeRepo::default();
    let catalog = ModelCatalog::new(source, repo);
    catalog.refresh().await.unwrap();
    catalog.repo.allow("openai/gpt-test");

    // Same price: still allowed.
    let report = catalog.refresh().await.unwrap();
    assert_eq!(report.unallowed, 0);
    assert!(catalog.repo.row("openai/gpt-test").0.allowed);

    // A cheaper price keeps the allowance.
    source = FakeSource {
        models: vec![listing("openai/gpt-test", true)],
        endpoints: BTreeMap::from([(
            "openai/gpt-test".to_owned(),
            Ok(vec![endpoint(MEDIUM_PROMPT / 10)]),
        )]),
    };
    let catalog = ModelCatalog::new(source, catalog.repo);
    catalog.refresh().await.unwrap();
    assert!(catalog.repo.row("openai/gpt-test").0.allowed);
    assert_eq!(catalog.repo.row("openai/gpt-test").0.tier, Tier::Cheap);

    // Up to premium: dearer than the stored cheap tier, so it is unallowed.
    let source = FakeSource {
        models: vec![listing("openai/gpt-test", true)],
        endpoints: BTreeMap::from([(
            "openai/gpt-test".to_owned(),
            Ok(vec![endpoint(PREMIUM_PROMPT)]),
        )]),
    };
    let catalog = ModelCatalog::new(source, catalog.repo);
    let report = catalog.refresh().await.unwrap();
    assert_eq!(report.unallowed, 1);
    let (row, _) = catalog.repo.row("openai/gpt-test");
    assert!(!row.allowed);
    assert_eq!(row.tier, Tier::Premium);
}

#[tokio::test]
async fn an_unbilled_charge_unallows_a_model() {
    let mut priced = endpoint(MEDIUM_PROMPT);
    let source = FakeSource {
        models: vec![listing("openai/gpt-test", true)],
        endpoints: BTreeMap::from([("openai/gpt-test".to_owned(), Ok(vec![priced.clone()]))]),
    };
    let catalog = ModelCatalog::new(source, FakeRepo::default());
    catalog.refresh().await.unwrap();
    catalog.repo.allow("openai/gpt-test");

    priced.unbilled.insert("request".to_owned());
    let source = FakeSource {
        models: vec![listing("openai/gpt-test", true)],
        endpoints: BTreeMap::from([("openai/gpt-test".to_owned(), Ok(vec![priced]))]),
    };
    let catalog = ModelCatalog::new(source, catalog.repo);
    assert_eq!(catalog.refresh().await.unwrap().unallowed, 1);
    assert!(!catalog.repo.row("openai/gpt-test").0.allowed);
}

#[tokio::test]
async fn models_that_leave_the_list_are_unlisted_unless_the_list_is_short() {
    let models: Vec<String> = (0..4).map(|n| format!("vendor/model-{n}")).collect();
    let source = FakeSource {
        models: models.iter().map(|m| listing(m, true)).collect(),
        endpoints: models
            .iter()
            .map(|m| (m.clone(), Ok(vec![endpoint(MEDIUM_PROMPT)])))
            .collect(),
    };
    let catalog = ModelCatalog::new(source, FakeRepo::default());
    catalog.refresh().await.unwrap();
    catalog.repo.allow("vendor/model-0");

    // One of four leaves: three of four is over half, so it is unlisted.
    let source = FakeSource {
        models: models[1..].iter().map(|m| listing(m, true)).collect(),
        endpoints: models
            .iter()
            .map(|m| (m.clone(), Ok(vec![endpoint(MEDIUM_PROMPT)])))
            .collect(),
    };
    let catalog = ModelCatalog::new(source, catalog.repo);
    assert_eq!(catalog.refresh().await.unwrap().unlisted, 1);
    let (row, listed) = catalog.repo.row("vendor/model-0");
    assert!(!listed);
    assert!(!row.allowed);

    // One model listed out of three stored: under half, nothing is unlisted.
    let source = FakeSource {
        models: vec![listing(&models[1], true)],
        endpoints: models
            .iter()
            .map(|m| (m.clone(), Ok(vec![endpoint(MEDIUM_PROMPT)])))
            .collect(),
    };
    let catalog = ModelCatalog::new(source, catalog.repo);
    assert_eq!(catalog.refresh().await.unwrap().unlisted, 0);
    assert!(catalog.repo.row("vendor/model-3").1);
}

#[test]
fn plan_keeps_an_operator_fee_and_a_measured_tier() {
    let price = CatalogPrice::highest(&[endpoint(MEDIUM_PROMPT)]).unwrap();
    let existing = Existing {
        tier: Tier::Cheap,
        allowed: true,
        fee_bps: 0,
        providers: vec!["host-a".to_owned()],
        // Measured at under a cent: the tier follows it, not the estimate.
        measured_message_cost_pico: Some(5_000_000_000),
        reviewed_message_cost_pico: Some(39_118_000_000),
    };
    let row = plan_row(listing("openai/gpt-test", true), price, Some(existing));
    assert_eq!(row.fee_bps, 0);
    assert_eq!(row.message_cost_pico, 39_118_000_000);
    assert_eq!(row.tier, Tier::Cheap);
    assert!(row.allowed);
}

#[tokio::test]
async fn routes_are_cached_and_fail_closed() {
    let source = FakeSource {
        models: vec![listing("openai/gpt-test", true)],
        endpoints: BTreeMap::from([(
            "openai/gpt-test".to_owned(),
            Ok(vec![endpoint(MEDIUM_PROMPT)]),
        )]),
    };
    let catalog = ModelCatalog::new(source, FakeRepo::default());
    catalog.refresh().await.unwrap();
    catalog.repo.allow("openai/gpt-test");

    let routes = CachedModelRoutes::new(catalog.repo);
    assert_eq!(
        routes.route("openrouter/openai/gpt-test").await,
        Some(Route {
            providers: vec!["host-a".to_owned()],
            zdr: false,
            limits: None,
        })
    );
    assert_eq!(routes.route("openrouter/openai/other").await, None);
    assert_eq!(routes.repo.allowed_reads.load(Ordering::SeqCst), 1);

    let failing = CachedModelRoutes::new(FakeRepo {
        fail_allowed: true,
        ..FakeRepo::default()
    });
    assert_eq!(failing.route("openrouter/openai/gpt-test").await, None);
    // Failures are not cached.
    assert_eq!(failing.route("openrouter/openai/gpt-test").await, None);
    assert_eq!(failing.repo.allowed_reads.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_new_provider_in_the_set_clears_an_allowance() {
    let source = FakeSource {
        models: vec![listing("openai/gpt-test", true)],
        endpoints: BTreeMap::from([(
            "openai/gpt-test".to_owned(),
            Ok(vec![tagged("host-a", MEDIUM_PROMPT)]),
        )]),
    };
    let catalog = ModelCatalog::new(source, FakeRepo::default());
    catalog.refresh().await.unwrap();
    catalog.repo.allow("openai/gpt-test");

    let source = FakeSource {
        models: vec![listing("openai/gpt-test", true)],
        endpoints: BTreeMap::from([(
            "openai/gpt-test".to_owned(),
            // host-b is now cheaper, so it replaces the reviewed host-a.
            Ok(vec![
                tagged("host-a", MEDIUM_PROMPT),
                tagged("host-b", MEDIUM_PROMPT / 2),
            ]),
        )]),
    };
    let catalog = ModelCatalog::new(source, catalog.repo);
    assert_eq!(catalog.refresh().await.unwrap().unallowed, 1);
    let (row, _) = catalog.repo.row("openai/gpt-test");
    assert_eq!(row.price.providers, vec!["host-b".to_owned()]);
    assert!(!row.allowed);
}

#[tokio::test(start_paused = true)]
async fn the_refresh_loop_stops_when_cancelled() {
    let catalog = ModelCatalog::new(FakeSource::default(), FakeRepo::default());
    let cancel = CancellationToken::new();
    let task = tokio::spawn(run_refresh_loop(
        catalog,
        Duration::from_secs(86_400),
        cancel.clone(),
    ));
    cancel.cancel();
    task.await.unwrap();
}

#[test]
fn a_measured_tier_does_not_hide_a_list_price_rise() {
    let existing = Existing {
        tier: Tier::Cheap,
        allowed: true,
        fee_bps: 0,
        providers: vec!["host-a".to_owned()],
        measured_message_cost_pico: Some(5_000_000_000),
        // The estimate was medium; the measured cost keeps the tier cheap.
        reviewed_message_cost_pico: Some(39_118_000_000),
    };
    // Ten times the price: the estimate moves to premium.
    let price = CatalogPrice::highest(&[endpoint(PREMIUM_PROMPT)]).unwrap();
    let row = plan_row(listing("openai/gpt-test", true), price, Some(existing));
    assert_eq!(row.tier, Tier::Cheap);
    assert!(!row.allowed);
}

#[tokio::test]
async fn a_model_with_no_tool_endpoint_left_is_unlisted_but_a_failed_read_is_not() {
    let models = ["vendor/a", "vendor/b", "vendor/c"];
    let source = FakeSource {
        models: models.iter().map(|m| listing(m, true)).collect(),
        endpoints: models
            .iter()
            .map(|m| ((*m).to_owned(), Ok(vec![endpoint(MEDIUM_PROMPT)])))
            .collect(),
    };
    let catalog = ModelCatalog::new(source, FakeRepo::default());
    catalog.refresh().await.unwrap();

    let source = FakeSource {
        models: models.iter().map(|m| listing(m, true)).collect(),
        endpoints: BTreeMap::from([
            ("vendor/a".to_owned(), Ok(vec![])),
            ("vendor/b".to_owned(), Err(())),
            ("vendor/c".to_owned(), Ok(vec![endpoint(MEDIUM_PROMPT)])),
        ]),
    };
    let catalog = ModelCatalog::new(source, catalog.repo);
    let report = catalog.refresh().await.unwrap();
    assert_eq!(report.unlisted, 1);
    assert!(!catalog.repo.row("vendor/a").1);
    assert!(catalog.repo.row("vendor/b").1);
}

#[tokio::test]
async fn a_price_cannot_creep_past_a_quarter_over_the_reviewed_estimate() {
    let refresh_at = |prompt: u64, repo: FakeRepo| async move {
        let source = FakeSource {
            models: vec![listing("openai/gpt-test", true)],
            endpoints: BTreeMap::from([("openai/gpt-test".to_owned(), Ok(vec![endpoint(prompt)]))]),
        };
        let catalog = ModelCatalog::new(source, repo);
        catalog.refresh().await.unwrap();
        catalog.repo
    };
    // About $0.021 a message, so 1.44x stays in the medium tier.
    let base = MEDIUM_PROMPT / 2;
    let repo = refresh_at(base, FakeRepo::default()).await;
    repo.allow("openai/gpt-test");
    // +20%: inside the band, still allowed.
    let repo = refresh_at(base * 6 / 5, repo).await;
    assert!(repo.row("openai/gpt-test").0.allowed);
    // Another +20% (1.44x the reviewed estimate, same tier): cleared.
    let repo = refresh_at(base * 36 / 25, repo).await;
    let (row, _) = repo.row("openai/gpt-test");
    assert_eq!(row.tier, Tier::Medium);
    assert!(!row.allowed);
}
