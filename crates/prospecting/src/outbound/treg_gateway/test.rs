use serde_json::json;
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::{method, path}};

use super::*;

fn call(endpoint: &'static str) -> DataCall {
    DataCall { endpoint, body: json!({"q": "x"}), route_max_cost_micros: None, worst_micros: 1 }
}

#[tokio::test]
async fn answers_refusals_and_outages_map_to_their_charge() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).and(path("/call/a.ok"))
        .respond_with(ResponseTemplate::new(200).insert_header("X-Treg-Cost-Micro", "380").set_body_json(json!({"leads": []})))
        .mount(&server).await;
    Mock::given(method("POST")).and(path("/call/a.free"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .mount(&server).await;
    Mock::given(method("POST")).and(path("/call/a.refused"))
        .respond_with(ResponseTemplate::new(422).insert_header("X-Treg-Cost-Micro", "1000"))
        .mount(&server).await;
    Mock::given(method("POST")).and(path("/call/a.down"))
        .respond_with(ResponseTemplate::new(502))
        .mount(&server).await;
    Mock::given(method("POST")).and(path("/call/a.garbled"))
        .respond_with(ResponseTemplate::new(200).set_body_string("<html>"))
        .mount(&server).await;
    let gateway = TregGateway::new(TregClient::with_base_url(Some("k".into()), &server.uri()));
    assert!(gateway.configured());
    assert_eq!(gateway.call(&call("a.ok")).await, CallOutcome::Answered { body: json!({"leads": []}), cost_micros: 380 });
    assert_eq!(gateway.call(&call("a.free")).await, CallOutcome::Answered { body: json!({}), cost_micros: 0 });
    assert_eq!(gateway.call(&call("a.refused")).await, CallOutcome::Refused { cost_micros: 1_000 });
    assert_eq!(gateway.call(&call("a.down")).await, CallOutcome::Unavailable { sent: true });
    assert_eq!(gateway.call(&call("a.garbled")).await, CallOutcome::Unavailable { sent: true });
    let unset = TregGateway::new(TregClient::with_base_url(None, &server.uri()));
    assert!(!unset.configured());
    assert_eq!(unset.call(&call("a.ok")).await, CallOutcome::Unavailable { sent: false });
}
