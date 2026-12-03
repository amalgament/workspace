use std::sync::Arc;

use ai_toolset::{AsyncTool, RequestContext, ServiceContext};
use serde_json::json;

use super::*;
use crate::domain::ports::NoSealer;
use crate::domain::service::ConnectionServiceImpl;
use crate::test_support::{MemoryRepo, Roles, user};

type Service = ConnectionServiceImpl<MemoryRepo, Roles>;

fn context(repo: &MemoryRepo) -> ServiceContext<CustomConnectionsToolContext<Service>> {
    ServiceContext(CustomConnectionsToolContext {
        service: Arc::new(ConnectionServiceImpl::new(
            repo.clone(),
            Roles,
            Arc::new(NoSealer),
        )),
        app_url: Some("https://app.example.com/".to_owned()),
    })
}

fn tool() -> CreateCustomConnection {
    serde_json::from_value(json!({
        "name": "Lender API",
        "hosts": ["api.example.com"],
        "authKind": "oauth_password",
        "tokenUrl": "https://api.example.com/oauth/token",
    }))
    .unwrap()
}

#[tokio::test]
async fn it_starts_a_connection_and_links_to_where_the_login_is_typed() {
    let repo = MemoryRepo::default();

    let answer = tool()
        .call(context(&repo), RequestContext::new(user("alice")))
        .await
        .unwrap();

    assert_eq!(
        answer.setup_link,
        format!(
            "https://app.example.com/app/connect/custom/{}",
            answer.connection_id
        )
    );
    let stored = repo.rows.lock().unwrap()[&answer.connection_id].clone();
    assert!(
        stored.sealed.is_none(),
        "no login until the person types it"
    );
}

#[test]
fn it_takes_no_secret_at_all() {
    for field in [
        "password",
        "token",
        "clientSecret",
        "clientId",
        "username",
        "secrets",
        "headerValue",
    ] {
        let mut input = json!({
            "name": "Lender API",
            "hosts": ["api.example.com"],
            "authKind": "bearer",
        });
        input[field] = json!("x");
        assert!(
            serde_json::from_value::<CreateCustomConnection>(input).is_err(),
            "{field} must be refused"
        );
    }
}

#[tokio::test]
async fn a_member_who_does_not_manage_the_team_is_refused() {
    let repo = MemoryRepo::default();
    let refused = tool()
        .call(context(&repo), RequestContext::new(user("bob")))
        .await;
    assert!(refused.is_err());
    assert!(repo.rows.lock().unwrap().is_empty());
}
