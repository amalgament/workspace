//! Amalgament: what a new team starts with where nobody can sign up on
//! their own.

use super::*;

async fn create_team(domain_join_on_create: bool, body: Value) -> Vec<bool> {
    let service = FakeTeamService::default();
    let response = teams_router::<_, _, _, ()>(TeamRouterState {
        service: Arc::new(service.clone()),
        entity_access_service: Arc::new(FakeEntityAccessService::default()),
        authorization_state: MacroAuthorizationState::new(Arc::new(FakeAuthorizationService)),
        agent_invites: true,
        workspace_invites: true,
        domain_join_on_create,
    })
    .oneshot(
        Request::post("/")
            .header(header::AUTHORIZATION, "Bearer valid")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .expect("request should be valid"),
    )
    .await
    .expect("router should respond");
    assert_eq!(response.status(), StatusCode::OK);
    service.created_with_domain_join()
}

/// Where nobody can sign up on their own, a new team never starts with an
/// auto-join domain: not by default, and not when the request asks for one.
#[tokio::test]
async fn a_new_team_gets_no_auto_join_domain_where_signup_is_bridge_only() {
    for body in [
        json!({ "name": "Acme" }),
        json!({ "name": "Acme", "allow_domain_join": true }),
        json!({ "name": "Acme", "allow_domain_join": false }),
    ] {
        assert_eq!(
            create_team(false, body.clone()).await,
            vec![false],
            "{body}"
        );
    }
}

/// Upstream's behaviour where people sign up on their own: on by default,
/// and the owner's choice is kept.
#[tokio::test]
async fn a_new_team_keeps_upstreams_auto_join_default_elsewhere() {
    for (body, expected) in [
        (json!({ "name": "Acme" }), true),
        (json!({ "name": "Acme", "allow_domain_join": true }), true),
        (json!({ "name": "Acme", "allow_domain_join": false }), false),
    ] {
        assert_eq!(
            create_team(true, body.clone()).await,
            vec![expected],
            "{body}"
        );
    }
}
