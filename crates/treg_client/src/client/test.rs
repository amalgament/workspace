use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_json, header, method, path, query_param},
};

use super::*;

fn client(server: &MockServer) -> TregClient {
    TregClient::with_base_url(Some("test-key".to_owned()), &server.uri())
}

fn endpoint(name: &str) -> TregEndpoint {
    TregEndpoint::new(name).unwrap()
}

#[tokio::test]
async fn posts_the_body_with_the_key_and_reads_the_charge_and_call_id() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/call/icypeas.companies.search"))
        .and(header("X-Treg-Token", "test-key"))
        .and(header("X-Treg-Route-Max-Cost", "0.05"))
        .and(body_json(serde_json::json!({"industry": "dental", "city": "Denver"})))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("X-Treg-Cost-Micro", "400")
                .insert_header("X-Treg-Call-Id", "c_123")
                .set_body_json(serde_json::json!({"results": [{"name": "A"}]})),
        )
        .expect(1)
        .mount(&server)
        .await;
    let answer = client(&server)
        .call(&TregCall {
            endpoint: endpoint("icypeas.companies.search"),
            query: vec![],
            body: Some(serde_json::json!({"industry": "dental", "city": "Denver"})),
            route_max_cost_micros: Some(50_000),
        })
        .await
        .unwrap();
    assert_eq!(answer.charge, Charge::Reported(400));
    assert_eq!(answer.call_id.as_deref(), Some("c_123"));
    assert_eq!(answer.body["results"][0]["name"], "A");
    server.verify().await;
}

#[tokio::test]
async fn gets_with_query_and_says_when_no_charge_or_an_async_reserve_was_reported() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/call/treg.web.search"))
        .and(query_param("q", "dentists"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/call/slow.thing"))
        .respond_with(
            ResponseTemplate::new(202)
                .insert_header("X-Treg-Cost-Micro", "9000")
                .insert_header("X-Treg-Async", "{}")
                .set_body_json(serde_json::json!({})),
        )
        .mount(&server)
        .await;
    let call = |name: &str, query: Vec<(String, String)>| TregCall {
        endpoint: endpoint(name),
        query,
        body: None,
        route_max_cost_micros: None,
    };
    let plain = client(&server)
        .call(&call("treg.web.search", vec![("q".to_owned(), "dentists".to_owned())]))
        .await
        .unwrap();
    assert_eq!(plain.charge, Charge::NotReported);
    let slow = client(&server).call(&call("slow.thing", vec![])).await.unwrap();
    assert_eq!(slow.charge, Charge::Reserved(9000));
}

#[tokio::test]
async fn a_refusal_keeps_its_charge_and_an_outage_says_it_may_have_run() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/call/per.call"))
        .respond_with(
            ResponseTemplate::new(422)
                .insert_header("X-Treg-Cost-Micro", "1000")
                .insert_header("X-Treg-Error", "no match")
                .set_body_string("nope"),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/call/down.now"))
        .respond_with(ResponseTemplate::new(503).set_body_string("upstream down"))
        .mount(&server)
        .await;
    let call = |name: &str| TregCall {
        endpoint: endpoint(name),
        query: vec![],
        body: None,
        route_max_cost_micros: None,
    };
    match client(&server).call(&call("per.call")).await {
        Err(TregError::Refused {
            status: 422,
            message,
            charge: Charge::Reported(1000),
        }) => assert_eq!(message, "no match"),
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        client(&server).call(&call("down.now")).await,
        Err(TregError::Unavailable { sent: true, .. })
    ));
}

#[tokio::test]
async fn nothing_is_sent_without_a_key_or_to_an_unreachable_host() {
    let unset = TregClient::with_base_url(None, "http://127.0.0.1:9");
    let call = TregCall {
        endpoint: endpoint("a.b"),
        query: vec![],
        body: None,
        route_max_cost_micros: None,
    };
    assert!(!unset.configured());
    assert!(matches!(unset.call(&call).await, Err(TregError::NotConfigured)));
    // Port 9 (discard) refuses the connection: provably never sent.
    let refused = TregClient::with_base_url(Some("k".to_owned()), "http://127.0.0.1:9");
    assert!(matches!(
        refused.call(&call).await,
        Err(TregError::Unavailable { sent: false, .. })
    ));
}

#[test]
fn endpoint_names_are_checked_and_ceilings_written_in_dollars() {
    for good in ["icypeas.companies.search", "treg.google.serp.maps", "a-b.c_d.e2"] {
        assert!(TregEndpoint::new(good).is_ok(), "{good}");
    }
    for bad in ["", "nodot", ".a.b", "a.b.", "a..b", "A.b", "a/b.c", "a.b?x=1"] {
        assert!(TregEndpoint::new(bad).is_err(), "{bad}");
    }
    assert_eq!(dollars(50_000), "0.05");
    assert_eq!(dollars(1_000_000), "1");
    assert_eq!(dollars(1_234_500), "1.2345");
    assert_eq!(dollars(1), "0.000001");
}
