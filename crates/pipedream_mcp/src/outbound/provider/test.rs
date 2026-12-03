use super::{ConnectionsClient, ConnectionsProvider};
use crate::outbound::api::{DEFAULT_API_URL, DEFAULT_MCP_URL, PipedreamClient, PipedreamConfig};
use crate::outbound::composio::{ComposioConfig, DEFAULT_API_URL as COMPOSIO_API_URL};

fn pipedream() -> anyhow::Result<Option<PipedreamClient>> {
    Ok(Some(PipedreamClient::new(PipedreamConfig {
        client_id: "client".to_owned(),
        client_secret: "secret".to_owned(),
        project_id: "proj_test".to_owned(),
        environment: "development".to_owned(),
        allowed_origins: Vec::new(),
        api_url: DEFAULT_API_URL.to_owned(),
        mcp_url: DEFAULT_MCP_URL.to_owned(),
    })?))
}

fn composio() -> Option<ComposioConfig> {
    Some(ComposioConfig {
        api_key: "test-key".to_owned(),
        api_url: COMPOSIO_API_URL.to_owned(),
        callback_url: None,
    })
}

#[test]
fn an_unset_setting_keeps_pipedream() {
    let provider = ConnectionsProvider::from_setting(None).unwrap();
    assert_eq!(provider, ConnectionsProvider::Pipedream);
    assert_eq!(
        ConnectionsProvider::from_setting(Some("  ")).unwrap(),
        ConnectionsProvider::Pipedream
    );

    let client = ConnectionsClient::select(provider, pipedream, composio())
        .unwrap()
        .expect("a client");
    assert_eq!(client.provider(), ConnectionsProvider::Pipedream);
}

#[test]
fn composio_selects_the_composio_adapters() {
    let provider = ConnectionsProvider::from_setting(Some("composio")).unwrap();
    assert_eq!(provider, ConnectionsProvider::Composio);

    let client = ConnectionsClient::select(
        provider,
        || panic!("a Composio deployment never builds the Pipedream client"),
        composio(),
    )
    .unwrap()
    .expect("a client");
    assert_eq!(client.provider(), ConnectionsProvider::Composio);
}

#[test]
fn composio_without_its_key_fails_startup() {
    let error = ConnectionsClient::select(ConnectionsProvider::Composio, pipedream, None)
        .err()
        .expect("missing config is an error");
    assert!(
        error.to_string().contains("COMPOSIO_API_KEY_SECRET_NAME"),
        "{error}"
    );
}

#[test]
fn an_unknown_provider_is_refused() {
    assert!(ConnectionsProvider::from_setting(Some("zapier")).is_err());
}

#[test]
fn pipedream_without_credentials_is_off() {
    let client =
        ConnectionsClient::select(ConnectionsProvider::Pipedream, || Ok(None), composio()).unwrap();
    assert!(client.is_none());
}
