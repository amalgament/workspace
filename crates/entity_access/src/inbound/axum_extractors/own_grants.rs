//! Access extractor for items whose grants are their own `entity_access` rows,
//! with nothing inherited from a project, named by an `id` path parameter:
//! dashboards, apps and workers.

use std::marker::PhantomData;
use std::sync::Arc;

use axum::{
    RequestPartsExt,
    extract::{FromRef, FromRequestParts, Path},
    http::request::Parts,
};
use macro_authorization::{
    AnyPrincipal, MacroAuthorization, MacroAuthorizationService, MacroAuthorizationState,
    OptionalMacroAuthorizationExtractor,
};
use tracing::Level;

use super::{ExtractorError, bot::generate_bot_entity_access_receipt};
use crate::domain::{
    models::{
        AccessLevel, Entity, EntityAccessAuth, EntityAccessReceipt, EntityPermission, EntityType,
        RequiredPermission,
    },
    ports::EntityAccessService,
};

#[derive(Debug, serde::Deserialize)]
struct IdParams {
    id: String,
}

/// An entity kind whose grants are its own `entity_access` rows.
pub trait OwnGrantsEntity: Send + Sync + 'static {
    /// The kind.
    const ENTITY_TYPE: EntityType;
}

/// Dashboards.
#[derive(Debug)]
pub struct DashboardEntity;

impl OwnGrantsEntity for DashboardEntity {
    const ENTITY_TYPE: EntityType = EntityType::Dashboard;
}

/// Apps.
#[derive(Debug)]
pub struct AppEntity;

impl OwnGrantsEntity for AppEntity {
    const ENTITY_TYPE: EntityType = EntityType::App;
}

/// Validates that the caller satisfies the required permission for the
/// entity of kind `K` named by an `id` path parameter.
///
/// Type parameter `T` specifies the required permission marker.
/// Type parameter `Svc` is the entity access service implementation.
/// Type parameter `Auth` is the authorization service implementation.
#[derive(Debug)]
pub struct OwnGrantsAccessLevelExtractor<T: RequiredPermission, Svc, Auth, K> {
    /// The entity access receipt for the entity.
    pub entity_access_receipt: EntityAccessReceipt<T>,
    _marker: PhantomData<(T, Svc, Auth, K)>,
}

/// Access to a dashboard.
pub type DashboardAccessLevelExtractor<T, Svc, Auth> =
    OwnGrantsAccessLevelExtractor<T, Svc, Auth, DashboardEntity>;

/// Workers.
#[derive(Debug)]
pub struct WorkerEntity;

impl OwnGrantsEntity for WorkerEntity {
    const ENTITY_TYPE: EntityType = EntityType::Worker;
}

/// Access to a worker.
pub type WorkerAccessLevelExtractor<T, Svc, Auth> =
    OwnGrantsAccessLevelExtractor<T, Svc, Auth, WorkerEntity>;

/// Code projects.
#[derive(Debug)]
pub struct CodeProjectEntity;

impl OwnGrantsEntity for CodeProjectEntity {
    const ENTITY_TYPE: EntityType = EntityType::CodeProject;
}

/// Access to a code project.
pub type CodeProjectAccessLevelExtractor<T, Svc, Auth> =
    OwnGrantsAccessLevelExtractor<T, Svc, Auth, CodeProjectEntity>;

/// Access to an app.
pub type AppAccessLevelExtractor<T, Svc, Auth> =
    OwnGrantsAccessLevelExtractor<T, Svc, Auth, AppEntity>;

impl<T, S, Svc, Auth, K> FromRequestParts<S> for OwnGrantsAccessLevelExtractor<T, Svc, Auth, K>
where
    T: RequiredPermission,
    K: OwnGrantsEntity,
    Arc<Svc>: FromRef<S>,
    Svc: EntityAccessService,
    MacroAuthorizationState<Auth>: FromRef<S>,
    Auth: MacroAuthorizationService,
    S: Send + Sync + 'static,
{
    type Rejection = ExtractorError;

    #[tracing::instrument(err(level = Level::INFO), skip(state, parts))]
    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let service = <Arc<Svc>>::from_ref(state);

        let authorization =
            OptionalMacroAuthorizationExtractor::<Auth, AnyPrincipal>::from_request_parts(
                parts, state,
            )
            .await
            .map_err(ExtractorError::from)?;

        let Path(IdParams { id: entity_id }) = parts
            .extract::<Path<IdParams>>()
            .await
            .map_err(|_| ExtractorError::BadRequest("missing id path parameter"))?;

        if let Some(MacroAuthorization::Bot(authentication)) = authorization.authorization.as_ref()
        {
            let entity_access_receipt = generate_bot_entity_access_receipt::<T>(
                service.as_ref(),
                authentication,
                &entity_id,
                K::ENTITY_TYPE,
            )
            .await?;

            return Ok(Self {
                entity_access_receipt,
                _marker: PhantomData,
            });
        }

        let is_internal_access = authorization
            .authorization
            .as_ref()
            .is_some_and(MacroAuthorization::is_internal);
        let macro_user_id = authorization
            .authorization
            .as_ref()
            .and_then(MacroAuthorization::acting_user)
            .map(|user| user.macro_user_id.clone());

        // An internal service with no acting user is trusted: it is Macro's
        // own machinery, not a person whose grants we could look up.
        if macro_user_id.is_none() && is_internal_access {
            return Ok(Self {
                entity_access_receipt: EntityAccessReceipt {
                    entity: Entity {
                        entity_id: entity_id,
                        entity_type: K::ENTITY_TYPE,
                    },
                    auth: EntityAccessAuth::Internal,
                    entity_permission: EntityPermission::AccessLevel {
                        access_level: AccessLevel::Owner,
                    },
                    _marker: PhantomData,
                },
                _marker: PhantomData,
            });
        }

        let Some(macro_user_id) = macro_user_id else {
            return Err(ExtractorError::Unauthorized);
        };

        let permission = service
            .get_entity_permission(Some(&macro_user_id), &entity_id, K::ENTITY_TYPE, None)
            .await
            .map_err(ExtractorError::from)?;

        super::note_support_access_use::<T, _>(
            service.as_ref(),
            Some(&macro_user_id),
            &entity_id,
            K::ENTITY_TYPE,
            &super::RouteUse::of(&parts.method, &parts.uri),
        )
        .await?;
        if !permission.satisfies::<T>() {
            return Err(ExtractorError::Unauthorized);
        }

        Ok(Self {
            entity_access_receipt: EntityAccessReceipt {
                entity: Entity {
                    entity_id: entity_id,
                    entity_type: K::ENTITY_TYPE,
                },
                auth: EntityAccessAuth::Authenticated(macro_user_id),
                entity_permission: permission,
                _marker: PhantomData,
            },
            _marker: PhantomData,
        })
    }
}
