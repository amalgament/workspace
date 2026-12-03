use super::*;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{method, path},
};

const LINK: uuid::Uuid = uuid::Uuid::from_u128(0x01a1_f650_2d74_790d_92a4_bc05de34b0ce);

async fn token(url: String) -> Result<MicrosoftAccessToken, AuthServiceClientError> {
    AuthServiceClient::new("internal-key".to_string(), url)
        .get_microsoft_access_token(LINK, 2, 2, false)
        .await
}

fn message(error: AuthServiceClientError) -> String {
    match error {
        AuthServiceClientError::Generic(GenericErrorResponse { message }) => message,
        other => panic!("expected a described failure, got {other:?}"),
    }
}

async fn answering(status: u16) -> Result<MicrosoftAccessToken, AuthServiceClientError> {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/internal/microsoft_access_token"))
        .respond_with(ResponseTemplate::new(status))
        .expect(1)
        .mount(&server)
        .await;
    token(server.uri()).await
}

#[tokio::test]
async fn an_unreachable_service_names_the_transport_cause() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let text = message(
        token(format!("http://127.0.0.1:{port}"))
            .await
            .err()
            .unwrap(),
    );
    assert!(
        text.starts_with("authentication service unreachable: "),
        "{text}"
    );
    // reqwest's own text is only the outer layer; the sources follow it.
    assert!(text.matches(": ").count() >= 2, "{text}");
    assert!(!text.contains("link_id"), "the query must stay out: {text}");
}

#[tokio::test]
async fn an_unresolvable_name_says_dns() {
    let text = message(
        token("http://authentication-service.invalid:8080".into())
            .await
            .err()
            .unwrap(),
    );
    assert!(
        text.starts_with("authentication service unreachable: "),
        "{text}"
    );
    assert!(text.to_lowercase().contains("dns"), "{text}");
}

#[tokio::test]
async fn an_unexpected_status_is_named() {
    assert_eq!(
        message(answering(503).await.err().unwrap()),
        "authentication service answered 503 Service Unavailable"
    );
    assert_eq!(
        message(answering(400).await.err().unwrap()),
        "authentication service answered 400 Bad Request"
    );
}

#[tokio::test]
async fn refusals_keep_their_variants() {
    assert!(matches!(
        answering(401).await,
        Err(AuthServiceClientError::Unauthorized)
    ));
    assert!(matches!(
        answering(404).await,
        Err(AuthServiceClientError::NotFound)
    ));
}

#[tokio::test]
async fn an_unreadable_answer_is_named() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/internal/microsoft_access_token"))
        .respond_with(ResponseTemplate::new(200).set_body_string("not json"))
        .mount(&server)
        .await;
    let text = message(token(server.uri()).await.err().unwrap());
    assert!(
        text.starts_with("authentication service answer could not be read: "),
        "{text}"
    );
}
