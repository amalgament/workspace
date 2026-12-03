//! Reads against `fixtures/snapshot.json`: synthetic responses written from
//! Pipedrive's documented API v1 shapes, in the order the snapshot asks.

use super::*;
use http::{HeaderMap, HeaderValue, StatusCode};
use pipedream_mcp::domain::ports::ProxyResponse;

#[path = "../../../import_tracker/test_support.rs"]
mod support;

fn connections(
    proxy: &Arc<support::Proxy>,
) -> PipedriveConnections<support::Store, support::Proxy> {
    PipedriveConnections(Connections::new(
        Arc::new(support::Store),
        Some(proxy.clone()),
        "pipedrive",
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

    assert_eq!(snapshot.account, "7700001");
    let requests = proxy.requests.lock().unwrap();
    assert_eq!(requests.len(), 11);
    assert!(
        requests
            .iter()
            .all(|(method, _, _)| method == http::Method::GET)
    );
    assert_eq!(
        requests[6].1,
        "https://api.pipedrive.com/v1/organizations?start=500&limit=500"
    );
    assert!(requests[10].1.contains("status=all_not_deleted"));

    let names: Vec<&str> = snapshot.pipelines.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["New business", "Renewals"]);
    let stages: Vec<&str> = snapshot.pipelines[0]
        .stages
        .iter()
        .map(|stage| stage.name.as_str())
        .collect();
    assert_eq!(stages, ["Qualified", "Proposal made", "Negotiation"]);

    let acme = &snapshot.companies[0];
    assert_eq!(acme.domain.as_deref(), Some("https://acme-anvils.example"));
    assert_eq!(acme.owner.as_ref().unwrap().as_str(), "11");
    assert_eq!(
        acme.url.as_deref(),
        Some("https://anvils-example.pipedrive.com/organization/101")
    );
    let industry = acme
        .properties
        .iter()
        .find(|property| property.label == "Industry")
        .unwrap();
    assert_eq!(industry.value, "Manufacturing", "option ids read as labels");
    assert_eq!(acme.properties[0].label, "Address");
    let globex = &snapshot.companies[1];
    assert_eq!(globex.owner.as_ref().unwrap().as_str(), "12");
    assert_eq!(globex.domain, None);

    let wile = &snapshot.contacts[0];
    assert_eq!(wile.email.as_deref(), Some("wile@acme-anvils.example"));
    assert_eq!(wile.companies[0].as_str(), "101");
    assert_eq!(snapshot.contacts[1].email, None);
    assert!(snapshot.contacts[1].companies.is_empty());

    let deal = &snapshot.deals[0];
    assert_eq!(deal.amount, Some(12500.5));
    assert_eq!(deal.stage.as_ref().unwrap().as_str(), "11");
    assert_eq!(deal.close_date.as_deref(), Some("2026-03-31"));
    assert_eq!(deal.status.as_deref(), Some("open"));
    assert_eq!(deal.owner.as_ref().unwrap().as_str(), "11");
    assert_eq!(deal.contacts[0].as_str(), "201");
    assert_eq!(deal.properties[0].value, "Trade show");
    assert!(snapshot.warnings.is_empty(), "{:?}", snapshot.warnings);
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
                HeaderValue::from_static("3"),
            )]),
            body: r#"{"success":false,"error":"Request over limit"}"#.into(),
        });
        responses.push_back(ProxyResponse {
            status: StatusCode::OK,
            headers: HeaderMap::new(),
            body: r#"{"success":true,"data":[{"id":1,"name":"A","email":null}]}"#.into(),
        });
    }
    let session = connections(&proxy)
        .0
        .open(&MacroUserIdStr::try_from_email("owner@example.com").unwrap())
        .await
        .unwrap();
    let client = Client {
        reader: Reader::new(session, "Pipedrive"),
    };
    let started = tokio::time::Instant::now();
    let users = client.page("users", PipedriveRead::Users).await.unwrap();
    assert_eq!(users.data.unwrap().len(), 1);
    assert!(started.elapsed() >= Duration::from_secs(3));
}

#[tokio::test(start_paused = true)]
async fn more_items_without_a_next_start_fails_instead_of_truncating() {
    let page = serde_json::json!({
        "success": true,
        "data": [],
        "additional_data": {"pagination": {"more_items_in_collection": true}}
    });
    let proxy = Arc::new(support::Proxy::new(vec![page]));
    let session = connections(&proxy)
        .0
        .open(&MacroUserIdStr::try_from_email("owner@example.com").unwrap())
        .await
        .unwrap();
    let client = Client {
        reader: Reader::new(session, "Pipedrive"),
    };
    assert!(matches!(
        client
            .pages(
                "deals",
                |start| PipedriveRead::Records {
                    object: PipedriveObject::Deals,
                    start
                },
                &|_| {}
            )
            .await,
        Err(CrmError::Decode(_))
    ));
}
