//! Reads against `fixtures/snapshot.json`: synthetic responses written from
//! Close's documented API v1 shapes, in the order the snapshot asks.

use super::*;
use http::{HeaderMap, HeaderValue, StatusCode};
use pipedream_mcp::domain::ports::ProxyResponse;

#[path = "../../../import_tracker/test_support.rs"]
mod support;

fn connections(proxy: &Arc<support::Proxy>) -> CloseConnections<support::Store, support::Proxy> {
    CloseConnections(Connections::new(
        Arc::new(support::Store),
        Some(proxy.clone()),
        "close",
        Duration::ZERO,
    ))
}

#[tokio::test(start_paused = true)]
async fn a_snapshot_follows_every_page_and_maps_each_record() {
    let fixture: Vec<Value> =
        serde_json::from_str(include_str!("../../fixtures/snapshot.json")).unwrap();
    let proxy = Arc::new(support::Proxy::new(fixture));
    let user = MacroUserIdStr::try_from_email("owner@example.com").unwrap();
    let snapshot = connections(&proxy)
        .snapshot(&user, &ReadOptions::default(), &|_, _| {})
        .await
        .unwrap();

    assert_eq!(snapshot.account, "orga_test1");
    let requests = proxy.requests.lock().unwrap();
    assert_eq!(requests.len(), 5);
    assert!(requests[3].1.contains("_skip=1"), "{}", requests[3].1);

    assert_eq!(snapshot.companies.len(), 2);
    let acme = &snapshot.companies[0];
    assert_eq!(acme.domain.as_deref(), Some("https://acme-anvils.example"));
    let labels: Vec<&str> = acme.properties.iter().map(|p| p.label.as_str()).collect();
    assert_eq!(labels, ["Lead source", "Seats"]);
    assert_eq!(snapshot.contacts.len(), 2);
    assert_eq!(
        snapshot.contacts[0].email.as_deref(),
        Some("wile@acme-anvils.example")
    );
    assert_eq!(snapshot.contacts[0].companies[0].as_str(), "lead_acme1");
    assert_eq!(snapshot.contacts[1].name, None);
    assert_eq!(snapshot.contacts[1].email, None);
    assert_eq!(snapshot.pipelines[0].stages[1].name, "Won");

    let deal = &snapshot.deals[0];
    assert_eq!(deal.amount, Some(12500.5), "cents become units");
    assert_eq!(deal.stage.as_ref().unwrap().as_str(), "stat_won1");
    assert_eq!(deal.status.as_deref(), Some("won"));
    assert_eq!(deal.properties[0].value, "Restock order");
    assert_eq!(
        deal.url.as_deref(),
        Some("https://app.close.com/lead/lead_acme1/")
    );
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
                HeaderValue::from_static("2"),
            )]),
            body: r#"{"error":{"message":"API call rate limit exceeded"}}"#.into(),
        });
        responses.push_back(ProxyResponse {
            status: StatusCode::OK,
            headers: HeaderMap::new(),
            body: r#"{"data":[],"has_more":false}"#.into(),
        });
    }
    let session = connections(&proxy)
        .0
        .open(&MacroUserIdStr::try_from_email("owner@example.com").unwrap())
        .await
        .unwrap();
    let client = Client {
        reader: Reader::new(session, "Close"),
    };
    let started = tokio::time::Instant::now();
    let users = client
        .pages("users", |skip| CloseRead::Users { skip }, &|_| {})
        .await
        .unwrap();
    assert!(users.is_empty());
    assert!(started.elapsed() >= Duration::from_secs(2));
}

#[tokio::test(start_paused = true)]
async fn an_empty_page_that_has_more_fails_instead_of_looping() {
    let proxy = Arc::new(support::Proxy::new(vec![
        serde_json::json!({"data": [], "has_more": true}),
    ]));
    let session = connections(&proxy)
        .0
        .open(&MacroUserIdStr::try_from_email("owner@example.com").unwrap())
        .await
        .unwrap();
    let client = Client {
        reader: Reader::new(session, "Close"),
    };
    assert!(matches!(
        client
            .pages("leads", |skip| CloseRead::Leads { skip }, &|_| {})
            .await,
        Err(CrmError::Decode(_))
    ));
}
