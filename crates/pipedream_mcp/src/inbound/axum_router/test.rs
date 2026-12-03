use super::{PipedreamTokenConnectRequest, pipedream_webhook_router, token_text};
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use tower::ServiceExt;

const SECRET: &str = "s3cret";
const SUCCESS_BODY: &str = r#"{"event":"CONNECTION_SUCCESS"}"#;

fn router() -> axum::Router {
    pipedream_webhook_router(SECRET.to_owned())
}

async fn post_webhook(uri: &str, body: &'static str) -> StatusCode {
    router()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn webhook_rejects_missing_secret() {
    assert_eq!(
        post_webhook("/pipedream/mcp/webhook", SUCCESS_BODY).await,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn webhook_rejects_wrong_secret() {
    assert_eq!(
        post_webhook("/pipedream/mcp/webhook?secret=wrong", SUCCESS_BODY).await,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn webhook_accepts_matching_secret() {
    assert_eq!(
        post_webhook("/pipedream/mcp/webhook?secret=s3cret", SUCCESS_BODY).await,
        StatusCode::NO_CONTENT
    );
}

/// A token that is not text is refused with a fixed message that repeats
/// nothing of it, where axum's own JSON rejection would quote the value.
#[test]
fn a_token_that_is_not_text_is_refused_without_echoing_it() {
    for token in [
        serde_json::json!(98765432123_u64),
        serde_json::json!({"secret": "pit-leaked"}),
        serde_json::json!(["pit-leaked"]),
    ] {
        let body: PipedreamTokenConnectRequest = serde_json::from_value(serde_json::json!({
            "app_slug": "highlevel_mcp",
            "token": token,
        }))
        .expect("any JSON token deserializes");
        let message = token_text(&body.token).unwrap_err().to_string();
        assert_eq!(message, "the token must be text");
    }
    let body: PipedreamTokenConnectRequest = serde_json::from_value(serde_json::json!({
        "app_slug": "highlevel_mcp",
        "token": "pit-abc",
    }))
    .unwrap();
    assert_eq!(token_text(&body.token).unwrap(), "pit-abc");
}

/// Only a person in their own session chooses a connection's purpose in a
/// connect dialog: an MCP or SDK token, an agent or a code run cannot mark
/// someone's connection to be disconnected after an import.
#[sqlx::test(
    migrator = "macro_db_migrator::MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../fixtures", scripts("users"))
)]
async fn only_a_person_chooses_a_connections_purpose_in_the_dialog(pool: sqlx::PgPool) {
    use crate::domain::models::{ConnectionPurpose, PipedreamConnection};
    use crate::domain::ports::{ConnectionIntents, ConnectionStore};
    use crate::outbound::pg_connection_repo::PgConnectionRepo;
    use axum::http::{HeaderMap, HeaderValue};
    use macro_authorization::CredentialOrigin;
    use macro_user_id::cowlike::CowLike;
    use macro_user_id::user_id::MacroUserIdStr;

    const OWNER: &str = "macro|owner@example.com";
    let owner = MacroUserIdStr::parse_from_str(OWNER).unwrap().into_owned();
    let store = PgConnectionRepo::new(pool);
    store
        .save(&PipedreamConnection {
            user_id: owner.clone(),
            app_slug: "hubspot".into(),
            server_name: "HubSpot".into(),
            account_id: "ca_1".into(),
            enabled: true,
            provider: crate::domain::models::ConnectionProvider::Pipedream,
        })
        .await
        .unwrap();
    let caller = |origin: &'static CredentialOrigin, agent: bool| super::Caller {
        origin,
        agent_attributed: agent,
        user: &owner,
    };
    let purpose = || async {
        store
            .purposes(&owner)
            .await
            .unwrap()
            .get("hubspot")
            .copied()
    };
    let none = HeaderMap::new();
    let mut code = HeaderMap::new();
    code.insert("x-macro-code-execution", HeaderValue::from_static("1"));
    let one_time = Some(ConnectionPurpose::OneTimeImport);

    for (who, headers) in [
        (caller(&CredentialOrigin::MacroApiJwt, false), &none),
        (caller(&CredentialOrigin::UserApiKey, false), &none),
        (caller(&CredentialOrigin::Session, true), &none),
        (caller(&CredentialOrigin::Session, false), &code),
    ] {
        super::record_chosen_purpose(&store, who, headers, "hubspot", one_time).await;
        assert_eq!(
            purpose().await,
            Some(ConnectionPurpose::Keep),
            "{:?}",
            who.origin
        );
    }
    super::record_chosen_purpose(
        &store,
        caller(&CredentialOrigin::Session, false),
        &none,
        "hubspot",
        one_time,
    )
    .await;
    assert_eq!(purpose().await, one_time, "the person chose it");
}
