//! Amalgament: the team changes only a person makes.

use super::*;
use macro_authorization::{
    AccountManagerCredential, AuthorizedUserApiKey, CODE_EXECUTION_HEADER, CredentialOrigin,
    USER_API_KEY_HEADER, ValidatedCredential,
};

/// `valid` is a person's session. `agent` and `routine` stand for a Macro API
/// JWT signed for an agent or a routine run, `scoped` for an agent session's
/// scoped token, and the API key `manager` for an account manager's
/// credential, all as the same user.
#[derive(Clone, Default)]
struct Credentials;

impl MacroAuthorizationService for Credentials {
    async fn authorize(&self, jwt: &str) -> Result<UserContext, Report<MacroAuthorizationError>> {
        if matches!(jwt, "valid" | "agent" | "routine" | "scoped" | "api") {
            return Ok(user_context(USER_ID));
        }
        Err(Report::new(MacroAuthorizationError::InvalidCredentials))
    }

    async fn authorize_identity(
        &self,
        jwt: &str,
    ) -> Result<ValidatedCredential, Report<MacroAuthorizationError>> {
        let mut credential = ValidatedCredential::session(self.authorize(jwt).await?);
        match jwt {
            "agent" => {
                credential.origin = CredentialOrigin::MacroApiJwt;
                credential.identity.agent_id = Some(bot_id::MACRO_AI_BOT_ID);
            }
            "routine" => {
                credential.origin = CredentialOrigin::MacroApiJwt;
                credential.identity.routine_id = Some(uuid::Uuid::nil());
            }
            "scoped" => credential.origin = CredentialOrigin::ScopedMacroApiJwt,
            "api" => credential.origin = CredentialOrigin::MacroApiJwt,
            _ => {}
        }
        Ok(credential)
    }

    async fn authorize_internal(
        &self,
        provided_key: &str,
        claims: InternalIdentityClaims,
    ) -> Result<Option<UserContext>, Report<MacroAuthorizationError>> {
        if provided_key != INTERNAL_KEY {
            return Err(Report::new(MacroAuthorizationError::InvalidCredentials));
        }
        Ok(claims.user_id.as_deref().map(user_context))
    }

    async fn authorize_user_api_key(
        &self,
        api_key: &str,
    ) -> Result<AuthorizedUserApiKey, Report<MacroAuthorizationError>> {
        if api_key == "own" {
            return Ok(AuthorizedUserApiKey {
                user_context: user_context(USER_ID),
                account_manager: None,
            });
        }
        if api_key != "manager" {
            return Err(Report::new(MacroAuthorizationError::InvalidCredentials));
        }
        Ok(AuthorizedUserApiKey {
            user_context: user_context(USER_ID),
            account_manager: Some(AccountManagerCredential {
                grant_id: uuid::Uuid::nil(),
                manager_user_id: MacroUserIdStr::parse_from_str("macro|manager@example.com")
                    .expect("valid id")
                    .into_owned(),
            }),
        })
    }
}

/// The caller owns the team, so only the kind of credential decides.
fn owner_router(service: FakeTeamService) -> Router {
    teams_router(TeamRouterState {
        service: Arc::new(service),
        entity_access_service: Arc::new(FakeEntityAccessService::with_membership(
            USER_ID,
            TeamRole::Owner,
        )),
        authorization_state: MacroAuthorizationState::new(Arc::new(Credentials)),
        agent_invites: true,
        workspace_invites: true,
        domain_join_on_create: true,
    })
}

/// The four person-only changes: method, path, body, and the service call a
/// request that got through makes.
const PERSON_ONLY: [(&str, &str, &str, &str); 4] = [
    (
        "PUT",
        "/support-access",
        r#"{"allowed":false}"#,
        "set_team_support_full_access",
    ),
    ("PATCH", "/", r#"{"name":"Renamed"}"#, "patch_team"),
    (
        "DELETE",
        "/remove/macro%7Cmember@example.com",
        "",
        "remove_user_from_team",
    ),
    ("DELETE", "/", "", "delete_team"),
];

fn change(method: &str, path: &str, body: &'static str) -> axum::http::request::Builder {
    let request = Request::builder().method(method).uri(path);
    if body.is_empty() {
        request
    } else {
        request.header(header::CONTENT_TYPE, "application/json")
    }
}

/// Turning support access off, changing the team, removing a member and
/// deleting the team are refused to every kind of program, even one acting
/// for the team's owner, and nothing reaches the service.
#[tokio::test]
async fn a_program_cannot_make_a_person_only_team_change() {
    type Credential = fn(axum::http::request::Builder) -> axum::http::request::Builder;
    let programs: [(&str, Credential); 5] = [
        ("an agent run", |r| {
            r.header(header::AUTHORIZATION, "Bearer agent")
        }),
        ("an owner-identity routine run", |r| {
            r.header(header::AUTHORIZATION, "Bearer routine")
        }),
        ("the code-mode runtime", |r| {
            r.header(header::AUTHORIZATION, "Bearer valid")
                .header(CODE_EXECUTION_HEADER, "1")
        }),
        ("an agent session's scoped token", |r| {
            r.header(header::AUTHORIZATION, "Bearer scoped")
        }),
        ("an account manager's key", |r| {
            r.header(USER_API_KEY_HEADER, "manager")
        }),
    ];
    for (method, path, body, _) in PERSON_ONLY {
        for (program, credential) in programs {
            let service = FakeTeamService::default();

            let response = owner_router(service.clone())
                .oneshot(
                    credential(change(method, path, body))
                        .body(Body::from(body))
                        .expect("request should be valid"),
                )
                .await
                .expect("router should respond");

            assert_eq!(
                response.status(),
                StatusCode::FORBIDDEN,
                "{method} {path} by {program}"
            );
            assert!(
                service.person_only_calls().is_empty(),
                "{method} {path} by {program}"
            );
        }
    }
}

/// The owner's own session makes each of the four changes, and so does an
/// internal service acting for the owner, as before.
#[tokio::test]
async fn a_person_makes_each_person_only_team_change() {
    type Credential = fn(axum::http::request::Builder) -> axum::http::request::Builder;
    let people: [(&str, Credential); 2] = [
        ("the owner's session", |r| {
            r.header(header::AUTHORIZATION, "Bearer valid")
        }),
        ("an internal service for the owner", |r| {
            r.header(INTERNAL_API_KEY_HEADER, INTERNAL_KEY)
                .header(INTERNAL_MACRO_USER_ID_HEADER, USER_ID)
        }),
    ];
    for (method, path, body, call) in PERSON_ONLY {
        for (person, credential) in people {
            let service = FakeTeamService::default();

            let response = owner_router(service.clone())
                .oneshot(
                    credential(change(method, path, body))
                        .body(Body::from(body))
                        .expect("request should be valid"),
                )
                .await
                .expect("router should respond");

            assert_eq!(
                response.status(),
                StatusCode::OK,
                "{method} {path} by {person}"
            );
            assert_eq!(
                service.person_only_calls(),
                vec![call],
                "{method} {path} by {person}"
            );
        }
    }
}

/// A program still reads the team: only the four changes are person-only.
#[tokio::test]
async fn a_program_still_reads_team_invites() {
    let service = FakeTeamService::default();

    let response = owner_router(service.clone())
        .oneshot(
            Request::get("/invites")
                .header(header::AUTHORIZATION, "Bearer agent")
                .body(Body::empty())
                .expect("request should be valid"),
        )
        .await
        .expect("router should respond");

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(service.team_receipt_calls().len(), 1);
}

/// An invitation emails people outside the workspace, so every kind of
/// program is refused with a plain message; the owner's own session is not
/// stopped by that check.
#[tokio::test]
async fn a_program_cannot_send_a_team_invitation() {
    type Credential = fn(axum::http::request::Builder) -> axum::http::request::Builder;
    let programs: [(&str, Credential); 6] = [
        ("the person's own API key", |r| {
            r.header(USER_API_KEY_HEADER, "own")
        }),
        ("an API token naming no program", |r| {
            r.header(header::AUTHORIZATION, "Bearer api")
        }),
        ("an agent run", |r| {
            r.header(header::AUTHORIZATION, "Bearer agent")
        }),
        ("a routine run", |r| {
            r.header(header::AUTHORIZATION, "Bearer routine")
        }),
        ("the code-mode runtime", |r| {
            r.header(header::AUTHORIZATION, "Bearer valid")
                .header(CODE_EXECUTION_HEADER, "1")
        }),
        ("an account manager's key", |r| {
            r.header(USER_API_KEY_HEADER, "manager")
        }),
    ];
    let body = r#"{"invites":[{"email":"guest@example.org"}]}"#;
    let message = |response: axum::response::Response| async move {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap_or_default()["message"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    };
    for (program, credential) in programs {
        let response = owner_router(FakeTeamService::default())
            .oneshot(
                credential(change("POST", "/invite", body))
                    .body(Body::from(body))
                    .expect("request should be valid"),
            )
            .await
            .expect("router should respond");
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{program}");
        assert_eq!(
            message(response).await,
            macro_authorization::PROGRAM_OUTWARD_REFUSAL,
            "{program}"
        );
    }
    let response = owner_router(FakeTeamService::default())
        .oneshot(
            change("POST", "/invite", body)
                .header(header::AUTHORIZATION, "Bearer valid")
                .body(Body::from(body))
                .expect("request should be valid"),
        )
        .await
        .expect("router should respond");
    assert_ne!(
        message(response).await,
        macro_authorization::PROGRAM_OUTWARD_REFUSAL
    );
}
