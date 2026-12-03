//! Reads against `fixtures/snapshot.json`: synthetic responses written from
//! HubSpot's documented CRM v3 shapes, in the order the snapshot asks.

use super::*;
use http::{HeaderMap, HeaderValue, StatusCode};
use pipedream_mcp::domain::ports::ProxyResponse;

#[path = "../../../import_tracker/test_support.rs"]
mod support;

fn fixture() -> Vec<Value> {
    serde_json::from_str(include_str!("../../fixtures/snapshot.json")).unwrap()
}

fn connections(proxy: &Arc<support::Proxy>) -> HubSpotConnections<support::Store, support::Proxy> {
    HubSpotConnections(Connections::new(
        Arc::new(support::Store),
        Some(proxy.clone()),
        "hubspot",
        Duration::ZERO,
    ))
}

#[tokio::test(start_paused = true)]
async fn a_snapshot_follows_every_page_and_maps_each_record() {
    let proxy = Arc::new(support::Proxy::new(fixture()));
    let user = MacroUserIdStr::try_from_email("owner@example.com").unwrap();
    let progress = std::sync::Mutex::new(Vec::new());
    let snapshot = connections(&proxy)
        .snapshot(&user, &ReadOptions::default(), &|records, pipelines| {
            progress.lock().unwrap().push((records, pipelines));
        })
        .await
        .unwrap();

    assert_eq!(snapshot.account, "9990001");
    let requests = proxy.requests.lock().unwrap();
    assert_eq!(requests.len(), 10);
    assert!(
        requests
            .iter()
            .all(|(method, _, body)| method == http::Method::GET && body.is_none())
    );
    let companies_page_two = &requests[5].1;
    assert!(
        companies_page_two.contains("after=101"),
        "{companies_page_two}"
    );
    assert!(companies_page_two.contains("properties=name,domain,website,hubspot_owner_id,tier"));
    assert!(!companies_page_two.contains("hidden_score"));
    assert!(requests[9].1.contains("associations=companies,contacts"));

    assert_eq!(snapshot.owners.len(), 2);
    assert_eq!(snapshot.owners[0].name, "Olive Owner");
    let stages: Vec<&str> = snapshot.pipelines[0]
        .stages
        .iter()
        .map(|stage| stage.name.as_str())
        .collect();
    assert_eq!(
        stages,
        ["Appointment Scheduled", "Contract Sent", "Closed Won"]
    );

    assert_eq!(snapshot.companies.len(), 2);
    let acme = &snapshot.companies[0];
    assert_eq!(acme.domain.as_deref(), Some("acme-anvils.example"));
    assert_eq!(acme.owner.as_ref().unwrap().as_str(), "501");
    assert_eq!(
        acme.properties,
        vec![Property {
            label: "Customer tier".into(),
            value: "Gold".into()
        }]
    );
    assert_eq!(
        acme.url.as_deref(),
        Some("https://app.hubspot.com/contacts/9990001/record/0-2/101")
    );
    let globex = &snapshot.companies[1];
    assert_eq!(
        globex.domain.as_deref(),
        Some("https://www.globex.example/about")
    );
    assert!(globex.properties.is_empty(), "empty values are not kept");

    let wile = &snapshot.contacts[0];
    assert_eq!(wile.name.as_deref(), Some("Wile Coyote"));
    assert_eq!(wile.companies[0].as_str(), "101");
    assert_eq!(wile.properties[0].label, "Favorite anvil");
    assert_eq!(snapshot.contacts[1].name.as_deref(), Some("Hank"));

    let deal = &snapshot.deals[0];
    assert_eq!(deal.amount, Some(12500.5));
    assert_eq!(deal.pipeline.as_ref().unwrap().as_str(), "default");
    assert_eq!(deal.stage.as_ref().unwrap().as_str(), "contractsent");
    assert_eq!(deal.contacts[0].as_str(), "201");
    assert_eq!(deal.properties[0].value, "Q2");

    assert_eq!(snapshot.warnings.len(), 1, "{:?}", snapshot.warnings);
    assert_eq!(progress.lock().unwrap().last(), Some(&(5, 1)));
}

#[tokio::test(start_paused = true)]
async fn a_rate_limited_read_waits_for_retry_after_then_continues() {
    let proxy = Arc::new(support::Proxy::new(Vec::new()));
    {
        let mut responses = proxy.responses.lock().unwrap();
        responses.push_back(ProxyResponse {
            status: StatusCode::TOO_MANY_REQUESTS,
            headers: HeaderMap::from_iter([(
                http::header::RETRY_AFTER,
                HeaderValue::from_static("7"),
            )]),
            body: r#"{"status":"error","category":"RATE_LIMITS"}"#.into(),
        });
        responses.push_back(ProxyResponse {
            status: StatusCode::OK,
            headers: HeaderMap::new(),
            body: r#"{"results":[{"id":"9","email":null}]}"#.into(),
        });
    }
    let session = connections(&proxy)
        .0
        .open(&MacroUserIdStr::try_from_email("owner@example.com").unwrap())
        .await
        .unwrap();
    let client = Client {
        reader: Reader::new(session, "HubSpot"),
    };
    let started = tokio::time::Instant::now();
    let owners = client
        .pages("owners", |after| HubSpotRead::Owners { after }, &|_| {})
        .await
        .unwrap();
    assert_eq!(owners.len(), 1);
    assert!(started.elapsed() >= Duration::from_secs(7));
    assert_eq!(proxy.requests.lock().unwrap().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_repeated_cursor_fails_instead_of_looping() {
    let page = serde_json::json!({"results": [], "paging": {"next": {"after": "same"}}});
    let proxy = Arc::new(support::Proxy::new(vec![page.clone(), page]));
    let session = connections(&proxy)
        .0
        .open(&MacroUserIdStr::try_from_email("owner@example.com").unwrap())
        .await
        .unwrap();
    let client = Client {
        reader: Reader::new(session, "HubSpot"),
    };
    assert!(matches!(
        client
            .pages("owners", |after| HubSpotRead::Owners { after }, &|_| {})
            .await,
        Err(CrmError::Decode(_))
    ));
}

#[test]
fn reads_are_fixed_hubspot_urls() {
    let read = HubSpotRead::Objects {
        object: HubSpotObject::Deals,
        properties: vec!["dealname".into()],
        after: Some("a&b=c".into()),
    };
    assert_eq!(
        read.url(),
        "https://api.hubapi.com/crm/v3/objects/deals?limit=100&archived=false&properties=dealname&associations=companies,contacts&after=a%26b%3Dc"
    );
    assert!(!plain_name("bad,name"));
    assert!(plain_name("renewal_quarter"));
}
