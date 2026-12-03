use serde_json::json;
use wiremock::matchers::{body_partial_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;

fn edge(server: &MockServer) -> CloudflareEdge {
    CloudflareEdge::new(CloudflareSettings {
        api: server.uri(),
        token: "token".to_owned(),
        account_id: "acct".to_owned(),
        zone_id: "zone".to_owned(),
        routes_namespace_id: "ns".to_owned(),
        turnstile_site_key: "key".to_owned(),
    })
    .expect("client")
}

fn host() -> Hostname {
    Hostname::parse("tools.example.com").expect("host")
}

#[test]
fn the_widget_takes_ten_hostnames() {
    let nine: Vec<String> = (0..9).map(|n| format!("h{n}.example.com")).collect();
    assert_eq!(
        with_host(&nine, "new.example.com").map(|d| d.len()),
        Some(10)
    );
    let ten = with_host(&nine, "new.example.com").expect("ten");
    assert_eq!(with_host(&ten, "more.example.com"), None);
    assert_eq!(with_host(&ten, "new.example.com"), Some(ten.clone()));
}

#[tokio::test]
async fn a_new_hostname_reads_back_with_its_certificate_records() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/zones/zone/custom_hostnames"))
        .and(header("authorization", "Bearer token"))
        .and(body_partial_json(json!({"hostname": "tools.example.com", "ssl": {"method": "http"}})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "success": true,
            "errors": [],
            "result": {
                "id": "ch-1",
                "status": "pending",
                "ssl": {
                    "status": "pending_validation",
                    "validation_records": [{"txt_name": "_acme.tools.example.com", "txt_value": "abc"}]
                }
            }
        })))
        .mount(&server)
        .await;
    let created = edge(&server)
        .create_hostname(&host())
        .await
        .expect("created");
    assert_eq!(created.id, "ch-1");
    assert_eq!(
        created.ssl_txt,
        vec![("_acme.tools.example.com".to_owned(), "abc".to_owned())]
    );
    assert!(!created.is_ready());
}

#[tokio::test]
async fn a_refusal_carries_cloudflares_message() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/zones/zone/custom_hostnames"))
        .respond_with(ResponseTemplate::new(409).set_body_json(json!({
            "success": false,
            "errors": [{"code": 1406, "message": "Duplicate custom hostname found."}],
            "result": null
        })))
        .mount(&server)
        .await;
    let error = edge(&server)
        .create_hostname(&host())
        .await
        .expect_err("refused");
    assert!(format!("{error:?}").contains("Duplicate custom hostname"));
}

#[tokio::test]
async fn a_gone_hostname_reads_as_none() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/zones/zone/custom_hostnames/ch-1"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    assert_eq!(edge(&server).hostname("ch-1").await.expect("read"), None);
}

#[tokio::test]
async fn a_route_is_written_with_its_team_metadata() {
    let server = MockServer::start().await;
    Mock::given(method("PUT"))
        .and(path("/accounts/acct/storage/kv/namespaces/ns/bulk"))
        .and(body_partial_json(json!([{
            "key": "host:tools.example.com",
            "metadata": {"team": "t", "project": "published-apps"}
        }])))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"success": true, "errors": [], "result": null})),
        )
        .expect(1)
        .mount(&server)
        .await;
    edge(&server)
        .put_route(
            &host(),
            &RouteRecord {
                script: "p-published-apps".to_owned(),
                team: "t".to_owned(),
                project: "published-apps".to_owned(),
                env: "prod".to_owned(),
                deployment: "d".to_owned(),
                allow: Vec::new(),
            },
        )
        .await
        .expect("written");
}

#[tokio::test]
async fn a_full_widget_is_left_alone() {
    let server = MockServer::start().await;
    let domains: Vec<String> = (0..10).map(|n| format!("h{n}.example.com")).collect();
    Mock::given(method("GET"))
        .and(path("/accounts/acct/challenges/widgets/key"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "success": true, "errors": [],
            "result": {"domains": domains, "name": "apps", "mode": "managed"}
        })))
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&server)
        .await;
    assert_eq!(
        edge(&server)
            .list_challenge_host(&host())
            .await
            .expect("checked"),
        ChallengeHost::Full
    );
}
