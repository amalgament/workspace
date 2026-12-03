use super::*;
use crate::INTERNAL_AUTH_HEADER_KEY;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_json, header, method, path, path_regex},
};

const ACTING: &str = "macro|admin@example.invalid";

#[tokio::test]
async fn removal_acts_as_the_admin_and_escapes_the_member_id() {
    let server = MockServer::start().await;
    Mock::given(method("DELETE"))
        .and(path_regex(
            r"^/team/remove/macro(\||%7C)member@example\.invalid$",
        ))
        .and(header(INTERNAL_AUTH_HEADER_KEY, "internal-key"))
        .and(header(ACTING_USER_HEADER, ACTING))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    let client = AuthServiceClient::new("internal-key".to_string(), server.uri());

    client
        .team_remove_member(ACTING, "macro|member@example.invalid")
        .await
        .expect("removed");
}

#[tokio::test]
async fn a_refusal_carries_the_service_reason() {
    let server = MockServer::start().await;
    Mock::given(method("PATCH"))
        .and(path("/team"))
        .and(header(ACTING_USER_HEADER, ACTING))
        .and(body_json(serde_json::json!({
            "user_role_updates": [{ "team_user_id": "macro|owner@example.invalid", "role": "member" }]
        })))
        .respond_with(ResponseTemplate::new(400).set_body_json(
            serde_json::json!({ "message": "cannot downgrade the team owner's role" }),
        ))
        .expect(1)
        .mount(&server)
        .await;
    let client = AuthServiceClient::new("internal-key".to_string(), server.uri());

    let error = client
        .team_set_member_role(
            ACTING,
            "macro|owner@example.invalid",
            TeamMemberRole::Member,
        )
        .await
        .expect_err("refused");

    assert!(matches!(
        error,
        TeamAdminClientError::Refused { status: 400, ref message }
            if message == "cannot downgrade the team owner's role"
    ));
}

#[tokio::test]
async fn an_invite_reports_whether_it_was_new() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/team/invite"))
        .and(header(ACTING_USER_HEADER, ACTING))
        .and(body_json(
            serde_json::json!({ "invites": [{ "email": "new@example.invalid" }] }),
        ))
        .respond_with(ResponseTemplate::new(304))
        .expect(1)
        .mount(&server)
        .await;
    let client = AuthServiceClient::new("internal-key".to_string(), server.uri());

    let sent = client
        .team_invite(ACTING, "new@example.invalid")
        .await
        .expect("answered");

    assert!(!sent);
}

/// Where the service refuses invites, the caller gets its reason, not a
/// failure: the invite tools pass that reason to the model.
#[tokio::test]
async fn a_refused_invite_carries_the_service_reason() {
    let reason = "Invites are not sent from the workspace. An owner or admin invites people from the business's account page.";
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/team/invite"))
        .and(header(ACTING_USER_HEADER, ACTING))
        .respond_with(
            ResponseTemplate::new(403).set_body_json(serde_json::json!({ "message": reason })),
        )
        .expect(1)
        .mount(&server)
        .await;
    let client = AuthServiceClient::new("internal-key".to_string(), server.uri());

    let error = client
        .team_invite(ACTING, "new@example.invalid")
        .await
        .expect_err("refused");

    assert!(matches!(
        error,
        TeamAdminClientError::Refused { status: 403, ref message } if message == reason
    ));
}
