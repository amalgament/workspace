use super::super::ComposioConfig;
use super::*;
use wiremock::matchers::{body_json, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: &str = "test-api-key";
const TOKEN: &str = "pit-test-0000";

fn client(server: &MockServer) -> ComposioClient {
    ComposioClient::new(ComposioConfig {
        api_key: KEY.to_owned(),
        api_url: server.uri(),
        callback_url: None,
    })
    .expect("client")
}

fn toolkit(required: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "slug": "highlevel_mcp",
        "name": "HighLevel MCP",
        "auth_config_details": [{
            "mode": "API_KEY",
            "name": "HighLevel MCP Api Key",
            "fields": {
                "auth_config_creation": { "required": [], "optional": [] },
                "connected_account_initiation": { "required": required, "optional": [] }
            }
        }]
    })
}

async fn mount_toolkit(server: &MockServer, required: serde_json::Value) {
    Mock::given(method("GET"))
        .and(path("/toolkits/highlevel_mcp"))
        .and(header("x-api-key", KEY))
        .respond_with(ResponseTemplate::new(200).set_body_json(toolkit(required)))
        .mount(server)
        .await;
}

fn token() -> ProviderToken {
    ProviderToken::new(TOKEN).unwrap()
}

#[tokio::test]
async fn a_pasted_token_becomes_a_connected_account_under_a_custom_auth_config() {
    let server = MockServer::start().await;
    mount_toolkit(
        &server,
        serde_json::json!([{
            "name": "generic_api_key",
            "displayName": "API Key",
            "type": "string",
            "is_secret": true
        }]),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/auth_configs"))
        .and(query_param("toolkit_slug", "highlevel_mcp"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "items": [{ "id": "ac_oauth", "status": "ENABLED", "auth_scheme": "OAUTH2" }]
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/auth_configs"))
        .and(body_json(serde_json::json!({
            "toolkit": { "slug": "highlevel_mcp" },
            "auth_config": { "type": "use_custom_auth", "authScheme": "API_KEY", "credentials": {} }
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "toolkit": { "slug": "highlevel_mcp" },
            "auth_config": { "id": "ac_token", "auth_scheme": "API_KEY", "is_composio_managed": false }
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/connected_accounts"))
        .and(body_json(serde_json::json!({
            "auth_config": { "id": "ac_token" },
            "connection": {
                "user_id": "macro-user",
                "state": {
                    "authScheme": "API_KEY",
                    "val": { "status": "ACTIVE", "generic_api_key": TOKEN }
                }
            }
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "id": "ca_new",
            "connectionData": { "authScheme": "API_KEY", "val": {} },
            "status": "ACTIVE"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let account = client(&server)
        .connect_with_token("macro-user", "highlevel_mcp", &token(), None)
        .await
        .unwrap();
    assert_eq!(account, "ca_new");
}

#[tokio::test]
async fn a_toolkit_needing_more_than_the_token_is_refused_with_its_fields() {
    let server = MockServer::start().await;
    mount_toolkit(
        &server,
        serde_json::json!([
            { "name": "generic_api_key", "displayName": "API Key", "is_secret": true },
            { "name": "full", "displayName": "Base URL", "is_secret": false }
        ]),
    )
    .await;

    let error = client(&server)
        .connect_with_token("macro-user", "highlevel_mcp", &token(), None)
        .await
        .unwrap_err();
    assert!(
        matches!(&error, TokenConnectError::MissingFields(fields) if fields == &["Base URL"]),
        "{error:?}"
    );
}

#[tokio::test]
async fn a_highlevel_location_id_fills_the_toolkits_one_other_field() {
    // Composio's highlevel_mcp toolkit, as read 2026-11-13: the token and a
    // non-secret location_id are both required to connect.
    let server = MockServer::start().await;
    mount_toolkit(
        &server,
        serde_json::json!([
            { "name": "generic_api_key", "displayName": "Private Integration Token", "is_secret": true },
            { "name": "location_id", "displayName": "Location ID", "is_secret": false }
        ]),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/auth_configs"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "items": [{ "id": "ac_token", "status": "ENABLED", "auth_scheme": "API_KEY" }]
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/connected_accounts"))
        .and(body_json(serde_json::json!({
            "auth_config": { "id": "ac_token" },
            "connection": {
                "user_id": "macro-user",
                "state": {
                    "authScheme": "API_KEY",
                    "val": { "status": "ACTIVE", "generic_api_key": TOKEN, "location_id": "loc_123" }
                }
            }
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({ "id": "ca_ghl" })))
        .expect(1)
        .mount(&server)
        .await;

    let account = client(&server)
        .connect_with_token("macro-user", "highlevel_mcp", &token(), Some("loc_123"))
        .await
        .unwrap();
    assert_eq!(account, "ca_ghl");
}

#[tokio::test]
async fn without_a_location_id_highlevel_is_refused_with_its_label() {
    let server = MockServer::start().await;
    mount_toolkit(
        &server,
        serde_json::json!([
            { "name": "generic_api_key", "displayName": "Private Integration Token", "is_secret": true },
            { "name": "location_id", "displayName": "Location ID", "is_secret": false }
        ]),
    )
    .await;

    let error = client(&server)
        .connect_with_token("macro-user", "highlevel_mcp", &token(), None)
        .await
        .unwrap_err();
    assert!(
        matches!(&error, TokenConnectError::MissingFields(fields) if fields == &["Location ID"]),
        "{error:?}"
    );
}

#[tokio::test]
async fn an_account_never_fills_a_second_secret() {
    let server = MockServer::start().await;
    mount_toolkit(
        &server,
        serde_json::json!([
            { "name": "generic_api_key", "displayName": "API Key", "is_secret": true },
            { "name": "client_secret", "displayName": "Client secret", "is_secret": true }
        ]),
    )
    .await;

    let error = client(&server)
        .connect_with_token("macro-user", "highlevel_mcp", &token(), Some("loc_123"))
        .await
        .unwrap_err();
    assert!(
        matches!(error, TokenConnectError::MissingFields(_)),
        "{error:?}"
    );
}

#[tokio::test]
async fn a_token_the_app_refuses_is_reported_as_rejected() {
    let server = MockServer::start().await;
    mount_toolkit(
        &server,
        serde_json::json!([{ "name": "api_key", "is_secret": true }]),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/auth_configs"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "items": [{ "id": "ac_token", "status": "ENABLED", "auth_scheme": "API_KEY" }]
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/connected_accounts"))
        .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({
            "error": { "slug": "ConnectedAccount_CredentialValidationRejected" }
        })))
        .mount(&server)
        .await;

    let error = client(&server)
        .connect_with_token("macro-user", "highlevel_mcp", &token(), None)
        .await
        .unwrap_err();
    assert!(matches!(error, TokenConnectError::Rejected), "{error:?}");
}

#[tokio::test]
async fn an_oauth_only_toolkit_does_not_take_a_token() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/toolkits/highlevel"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "slug": "highlevel",
            "auth_config_details": [{
                "mode": "OAUTH2",
                "fields": { "connected_account_initiation": { "required": [] } }
            }]
        })))
        .mount(&server)
        .await;

    let error = client(&server)
        .connect_with_token("macro-user", "highlevel", &token(), None)
        .await
        .unwrap_err();
    assert!(
        matches!(error, TokenConnectError::Unsupported(_)),
        "{error:?}"
    );
}

#[test]
fn a_token_never_prints() {
    assert_eq!(format!("{:?}", token()), "ProviderToken(<redacted>)");
}

#[test]
fn a_token_must_be_present_and_at_most_8_kib() {
    use crate::domain::models::{MAX_PROVIDER_TOKEN_BYTES, ProviderTokenError};
    assert_eq!(
        ProviderToken::new("  ").map(|_| ()),
        Err(ProviderTokenError::Empty)
    );
    let longest = "k".repeat(MAX_PROVIDER_TOKEN_BYTES);
    assert_eq!(ProviderToken::new(&longest).unwrap().expose(), longest);
    assert_eq!(
        ProviderToken::new(&format!("{longest}k")).map(|_| ()),
        Err(ProviderTokenError::TooLong)
    );
}
