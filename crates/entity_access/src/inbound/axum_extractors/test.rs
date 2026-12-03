use std::borrow::Cow;

use axum::{
    body::to_bytes,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use macro_authorization::MacroAuthorizationRejection;

use super::ExtractorError;

async fn response_parts(response: Response) -> (StatusCode, String) {
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("authorization error response body should be readable");
    let body = String::from_utf8(body.to_vec())
        .expect("authorization error response body should be UTF-8");

    (status, body)
}

#[tokio::test]
async fn authorization_rejection_preserves_status_and_owned_message() {
    let rejection = MacroAuthorizationRejection {
        status: StatusCode::FORBIDDEN,
        message: Cow::Owned("access forbidden".to_string()),
    };

    let response = ExtractorError::from(rejection).into_response();
    let (status, body) = response_parts(response).await;

    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body, r#"{"message":"access forbidden"}"#);
}

#[tokio::test]
async fn authorization_rejection_preserves_jwt_expired_response() {
    let rejection = MacroAuthorizationRejection {
        status: StatusCode::UNAUTHORIZED,
        message: Cow::Borrowed("jwt expired"),
    };

    let response = ExtractorError::from(rejection).into_response();
    let (status, body) = response_parts(response).await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body, r#"{"message":"jwt expired"}"#);
}

mod support_audit {
    use axum::http::{Method, Uri};
    use macro_user_id::user_id::MacroUserIdStr;

    use super::super::test_support::{FakeEntityAccessService, USER_ID};
    use super::super::{ExtractorError, RouteUse, note_support_access_use};
    use crate::domain::models::{
        AccessLevel, EditAccessLevel, EntityType, OwnerAccessLevel, SupportAccessAction,
        ViewAccessLevel,
    };

    const ENTITY: &str = "0198a805-3e22-75b2-97eb-d9c6b91acc01";

    fn user() -> MacroUserIdStr<'static> {
        MacroUserIdStr::try_from(USER_ID.to_owned()).unwrap()
    }

    fn route(method: Method, path: &'static str) -> RouteUse {
        RouteUse::of(&method, &Uri::from_static(path))
    }

    /// An owner-only request is named from its method and path, and an edit
    /// is an edit; a read reports nothing more than the level lookup did.
    #[tokio::test]
    async fn a_route_reports_what_it_asked_for() {
        let service = FakeEntityAccessService::new(Some(AccessLevel::Owner));
        let user = user();
        for (method, path) in [
            (Method::DELETE, "/documents/x"),
            (Method::DELETE, "/projects/x/permanent"),
            (Method::PUT, "/databases/x/permissions"),
            (Method::PUT, "/chats/x/revert_delete"),
        ] {
            note_support_access_use::<OwnerAccessLevel, _>(
                &service,
                Some(&user),
                ENTITY,
                EntityType::Document,
                &route(method, path),
            )
            .await
            .unwrap();
        }
        note_support_access_use::<EditAccessLevel, _>(
            &service,
            Some(&user),
            ENTITY,
            EntityType::Document,
            &route(Method::PATCH, "/documents/x"),
        )
        .await
        .unwrap();
        note_support_access_use::<ViewAccessLevel, _>(
            &service,
            Some(&user),
            ENTITY,
            EntityType::Document,
            &route(Method::GET, "/documents/x"),
        )
        .await
        .unwrap();

        assert_eq!(
            service.support_uses(),
            vec![
                (
                    SupportAccessAction::Delete,
                    "DELETE /documents/x".to_owned()
                ),
                (
                    SupportAccessAction::PermanentDelete,
                    "DELETE /projects/x/permanent".to_owned()
                ),
                (
                    SupportAccessAction::Share,
                    "PUT /databases/x/permissions".to_owned()
                ),
                (
                    SupportAccessAction::OwnerChange,
                    "PUT /chats/x/revert_delete".to_owned()
                ),
                (SupportAccessAction::Edit, "PATCH /documents/x".to_owned()),
            ]
        );
    }

    /// An action that cannot be recorded does not happen: the extractor's
    /// rejection is the failure itself. A read never depends on this report.
    #[tokio::test]
    async fn a_request_that_cannot_be_recorded_is_rejected() {
        let service =
            FakeEntityAccessService::new(Some(AccessLevel::Owner)).with_failing_support_record();
        let user = user();

        let delete = note_support_access_use::<OwnerAccessLevel, _>(
            &service,
            Some(&user),
            ENTITY,
            EntityType::Document,
            &route(Method::DELETE, "/documents/x"),
        )
        .await;
        assert!(matches!(delete, Err(ExtractorError::Internal)));

        let edit = note_support_access_use::<EditAccessLevel, _>(
            &service,
            Some(&user),
            ENTITY,
            EntityType::Document,
            &route(Method::PATCH, "/documents/x"),
        )
        .await;
        assert!(matches!(edit, Err(ExtractorError::Internal)));

        note_support_access_use::<ViewAccessLevel, _>(
            &service,
            Some(&user),
            ENTITY,
            EntityType::Document,
            &route(Method::GET, "/documents/x"),
        )
        .await
        .unwrap();
    }
}
