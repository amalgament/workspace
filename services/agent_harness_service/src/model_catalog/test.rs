use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

use agent::GatewayRoutes as _;
use ai_model_catalog::Route;

use super::*;

struct Fixed(HashMap<String, Route>);

impl ModelRoutes for Fixed {
    fn route<'a>(
        &'a self,
        route_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<Route>> + Send + 'a>> {
        Box::pin(async move { self.0.get(route_id).cloned() })
    }
}

fn anthropic_zdr() -> Route {
    Route {
        providers: vec!["anthropic".to_owned()],
        zdr: true,
        limits: None,
    }
}

/// The gateway sees exactly the catalog's provider set and data policy, and
/// a model the catalog has no route for has none.
#[tokio::test]
async fn catalog_routes_reach_the_gateway_unchanged() {
    let routes = CatalogRoutes {
        openrouter: Arc::new(Fixed(HashMap::from([(
            "openrouter/anthropic/claude-haiku-4.5".to_owned(),
            anthropic_zdr(),
        )]))),
        vercel: Arc::new(Fixed(HashMap::new())),
    };
    assert_eq!(
        routes.route("openrouter/anthropic/claude-haiku-4.5").await,
        Some(agent::GatewayRoute {
            providers: vec!["anthropic".to_owned()],
            zdr: true,
            limits: None,
        })
    );
    assert_eq!(
        routes.route("openrouter/anthropic/claude-opus-5").await,
        None
    );
}

/// A `vercel/` id is answered only by the gateway allowlist and any other id
/// only by the OpenRouter catalog, even when a catalog holds the other's key.
#[tokio::test]
async fn vercel_ids_route_only_from_the_gateway_allowlist() {
    let routes = CatalogRoutes {
        openrouter: Arc::new(Fixed(HashMap::from([(
            "vercel/openai/gpt-5.5".to_owned(),
            anthropic_zdr(),
        )]))),
        vercel: Arc::new(Fixed(HashMap::from([
            (
                "vercel/anthropic/claude-haiku-4.5".to_owned(),
                anthropic_zdr(),
            ),
            (
                "openrouter/anthropic/claude-haiku-4.5".to_owned(),
                anthropic_zdr(),
            ),
        ]))),
    };
    assert!(
        routes
            .route("vercel/anthropic/claude-haiku-4.5")
            .await
            .is_some()
    );
    // A row's reviewed limits reach the gateway with its providers.
    let limited = CatalogRoutes {
        openrouter: Arc::new(Fixed(HashMap::new())),
        vercel: Arc::new(Fixed(HashMap::from([(
            "vercel/amazon/nova-micro".to_owned(),
            Route {
                providers: vec!["bedrock".to_owned()],
                zdr: true,
                limits: Some(ai_model_catalog::RouteLimits {
                    context_window_tokens: 128_000,
                    max_output_tokens: 8_192,
                    long_threshold_tokens: Some(100_000),
                    held_window_tokens: Some(131_840),
                }),
            },
        )]))),
    };
    assert_eq!(
        limited
            .route("vercel/amazon/nova-micro")
            .await
            .and_then(|route| route.limits),
        Some(agent::ModelLimits {
            context_window: 128_000,
            max_output: 8_192,
            long_tier_threshold: Some(100_000),
            held_window: Some(131_840),
        })
    );
    assert_eq!(routes.route("vercel/openai/gpt-5.5").await, None);
    assert_eq!(
        routes.route("openrouter/anthropic/claude-haiku-4.5").await,
        None
    );
}

/// The picker gets each allowlist row's id, name and vendor, in order.
#[test]
fn allowlist_rows_become_picker_models() {
    let models = picker_models(vec![
        GatewayCatalogModel {
            route_id: "vercel/anthropic/claude-haiku-4.5".to_owned(),
            display_name: "Claude Haiku 4.5".to_owned(),
            vendor_name: "Anthropic".to_owned(),
        },
        GatewayCatalogModel {
            route_id: "vercel/openai/gpt-5.4".to_owned(),
            display_name: "GPT-5.4".to_owned(),
            vendor_name: "OpenAI".to_owned(),
        },
    ]);
    assert_eq!(
        models,
        vec![
            agent::GatewayModel {
                id: "vercel/anthropic/claude-haiku-4.5".to_owned(),
                name: "Claude Haiku 4.5".to_owned(),
                vendor: "Anthropic".to_owned(),
            },
            agent::GatewayModel {
                id: "vercel/openai/gpt-5.4".to_owned(),
                name: "GPT-5.4".to_owned(),
                vendor: "OpenAI".to_owned(),
            },
        ]
    );
}
