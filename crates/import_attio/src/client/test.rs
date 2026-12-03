//! Reads against `fixtures/snapshot.json`: synthetic responses written from
//! Attio's documented API v2 shapes, in the order the snapshot asks.

use super::*;
use http::{HeaderMap, StatusCode};
use pipedream_mcp::domain::ports::ProxyResponse;

#[path = "../../../import_tracker/test_support.rs"]
mod support;

fn connections(proxy: &Arc<support::Proxy>) -> AttioConnections<support::Store, support::Proxy> {
    AttioConnections(Connections::new(
        Arc::new(support::Store),
        Some(proxy.clone()),
        "attio",
        Duration::ZERO,
    ))
}

#[tokio::test(start_paused = true)]
async fn a_snapshot_maps_companies_people_and_deals() {
    let fixture: Vec<Value> =
        serde_json::from_str(include_str!("../../fixtures/snapshot.json")).unwrap();
    let proxy = Arc::new(support::Proxy::new(fixture));
    let user = MacroUserIdStr::try_from_email("owner@example.com").unwrap();
    let snapshot = connections(&proxy)
        .snapshot(&user, &ReadOptions::default(), &|_, _| {})
        .await
        .unwrap();

    assert_eq!(snapshot.account, "11111111-1111-4111-8111-111111111111");
    let requests = proxy.requests.lock().unwrap();
    assert_eq!(requests.len(), 8);
    let (method, url, body) = &requests[3];
    assert_eq!(*method, http::Method::POST);
    assert_eq!(
        url,
        "https://api.attio.com/v2/objects/companies/records/query"
    );
    assert_eq!(body.as_ref().unwrap()["offset"], 0);

    assert_eq!(snapshot.owners[0].name, "Olive Owner");
    let acme = &snapshot.companies[0];
    assert_eq!(acme.name, "Acme Anvils");
    assert_eq!(acme.domain.as_deref(), Some("acme-anvils.example"));
    assert_eq!(
        acme.properties,
        vec![Property {
            label: "Customer tier".into(),
            value: "Gold".into()
        }]
    );
    let wile = &snapshot.contacts[0];
    assert_eq!(wile.name.as_deref(), Some("Wile Coyote"));
    assert_eq!(wile.companies, vec![acme.id.clone()]);
    assert_eq!(wile.properties[0].value, "Heavy");

    let stages: Vec<&str> = snapshot.pipelines[0]
        .stages
        .iter()
        .map(|stage| stage.name.as_str())
        .collect();
    assert_eq!(stages, ["Lead", "Won"], "archived stages are left out");
    let deal = &snapshot.deals[0];
    assert_eq!(deal.stage, Some(snapshot.pipelines[0].stages[1].id.clone()));
    assert_eq!(deal.amount, Some(12500.5));
    assert_eq!(deal.currency.as_deref(), Some("USD"));
    assert_eq!(deal.owner, Some(snapshot.owners[0].id.clone()));
    assert_eq!(deal.contacts, vec![wile.id.clone()]);
    assert_eq!(deal.properties[0].label, "Renewal quarter");
}

#[tokio::test(start_paused = true)]
async fn a_workspace_without_deals_imports_its_companies_and_people() {
    let proxy = Arc::new(support::Proxy::new(Vec::new()));
    {
        let ok = |body: &str| ProxyResponse {
            status: StatusCode::OK,
            headers: HeaderMap::new(),
            body: body.into(),
        };
        let mut responses = proxy.responses.lock().unwrap();
        responses.push_back(ok(
            r#"{"data":[{"id":{"workspace_id":"w1","workspace_member_id":"m1"}}]}"#,
        ));
        responses.push_back(ProxyResponse {
            status: StatusCode::NOT_FOUND,
            headers: HeaderMap::new(),
            body: r#"{"status_code":404,"type":"invalid_request_error","code":"not_found"}"#.into(),
        });
        for _ in 0..4 {
            responses.push_back(ok(r#"{"data":[]}"#));
        }
    }
    let user = MacroUserIdStr::try_from_email("owner@example.com").unwrap();
    let snapshot = connections(&proxy)
        .snapshot(&user, &ReadOptions::default(), &|_, _| {})
        .await
        .unwrap();
    assert!(snapshot.deals.is_empty());
    assert!(snapshot.pipelines.is_empty());
    assert_eq!(snapshot.warnings.len(), 1);
    assert_eq!(proxy.requests.lock().unwrap().len(), 6);
}
