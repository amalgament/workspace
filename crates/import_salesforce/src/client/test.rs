//! Reads against `fixtures/snapshot.json`: synthetic responses written from
//! Salesforce's documented REST query shapes, in the order the snapshot asks.

use super::*;

#[path = "../../../import_tracker/test_support.rs"]
mod support;

fn connections(
    proxy: &Arc<support::Proxy>,
) -> SalesforceConnections<support::Store, support::Proxy> {
    SalesforceConnections(Connections::new(
        Arc::new(support::Store),
        Some(proxy.clone()),
        "salesforce",
        Duration::ZERO,
    ))
}

#[tokio::test(start_paused = true)]
async fn a_snapshot_follows_continuations_and_maps_each_record() {
    let fixture: Vec<Value> =
        serde_json::from_str(include_str!("../../fixtures/snapshot.json")).unwrap();
    let proxy = Arc::new(support::Proxy::new(fixture));
    let user = MacroUserIdStr::try_from_email("owner@example.com").unwrap();
    let snapshot = connections(&proxy)
        .snapshot(&user, &ReadOptions::default(), &|_, _| {})
        .await
        .unwrap();

    let requests = proxy.requests.lock().unwrap();
    assert_eq!(requests.len(), 8);
    assert!(requests[0].1.contains("FROM%20Organization"));
    assert!(
        requests[0]
            .1
            .starts_with("/services/data/v60.0/query?q=SELECT%20Id")
    );
    assert_eq!(
        requests[4].1,
        "/services/data/v60.0/query/01gD0000002HU6KIAW-2000"
    );

    assert_eq!(snapshot.account, "00D000000000001EAA");
    assert_eq!(snapshot.companies.len(), 2);
    let acme = &snapshot.companies[0];
    assert_eq!(acme.domain.as_deref(), Some("www.acme-anvils.example"));
    assert_eq!(acme.properties.len(), 1, "empty values are not kept");
    assert_eq!(snapshot.contacts[0].companies[0], acme.id);
    let pipeline = &snapshot.pipelines[0];
    assert_eq!(pipeline.stages[1].name, "Closed Won");
    let deal = &snapshot.deals[0];
    assert_eq!(deal.stage, Some(pipeline.stages[1].id.clone()));
    assert_eq!(deal.status.as_deref(), Some("won"));
    assert_eq!(deal.contacts, vec![snapshot.contacts[0].id.clone()]);
}

#[test]
fn only_query_continuations_are_followed() {
    assert!(continuation("/services/data/v60.0/query/01gD0000002HU6KIAW-2000").is_some());
    assert!(continuation("/services/data/v60.0/sobjects/Account").is_none());
    assert!(continuation("/services/data/v60.0/query/../../sobjects").is_none());
    assert!(continuation("https://evil.example/services/data/v60.0/query/x").is_none());
}
