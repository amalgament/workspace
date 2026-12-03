use wiremock::matchers::{method, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;

async fn resolver(name: &str, answer: serde_json::Value) -> (MockServer, DnsOverHttps) {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(query_param("name", name))
        .respond_with(ResponseTemplate::new(200).set_body_json(answer))
        .mount(&server)
        .await;
    let dns = DnsOverHttps::new(&server.uri()).expect("client");
    (server, dns)
}

#[tokio::test]
async fn nameservers_are_read_from_ns_answers() {
    let (_server, dns) = resolver(
        "example.com",
        serde_json::json!({"Status": 0, "Answer": [
            {"type": 2, "data": "Ada.NS.Cloudflare.com."},
            {"type": 5, "data": "elsewhere.example.net."}
        ]}),
    )
    .await;
    assert_eq!(
        dns.nameservers("example.com").await.expect("answered"),
        vec!["ada.ns.cloudflare.com".to_owned()]
    );
}

#[tokio::test]
async fn a_name_that_does_not_exist_has_no_nameservers() {
    let (_server, dns) = resolver(
        "new.example.com",
        serde_json::json!({"Status": 3, "Authority": []}),
    )
    .await;
    assert!(
        dns.nameservers("new.example.com")
            .await
            .expect("NXDOMAIN is an answer")
            .is_empty()
    );
}

#[tokio::test]
async fn a_failed_lookup_is_an_error_not_an_empty_answer() {
    for status in [2, 5] {
        let (_server, dns) = resolver("example.com", serde_json::json!({"Status": status})).await;
        assert!(dns.nameservers("example.com").await.is_err(), "{status}");
        assert!(dns.txt("example.com").await.is_err(), "{status}");
    }
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let dns = DnsOverHttps::new(&server.uri()).expect("client");
    assert!(dns.nameservers("example.com").await.is_err());
}
