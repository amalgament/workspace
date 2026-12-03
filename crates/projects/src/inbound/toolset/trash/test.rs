//! The trash tools over fake capabilities and a fake access layer: each
//! kind reaches its own capability, and only on the owner's receipt.

use std::sync::{Arc, Mutex};

use ai_toolset::schema::generate_validated_input_schema;
use ai_toolset::{AsyncTool, RequestContext, ServiceContext};
use entity_access::domain::models::{
    AccessError, AccessLevel, BotAccessScope, BotId, CallChannelInfo, Entity as AccessEntity,
    EntityAccessReceipt, EntityPermission, EntityType as AccessEntityType, OwnerAccessLevel,
    RequiredPermission, TeamRole, UserTeamInfo,
};
use entity_access::domain::ports::EntityAccessService;
use entity_mutation::{EntityMutationEffect, EntityMutationErrorCode, RestoreEntity, TrashEntity};
use macro_user_id::cowlike::CowLike;
use macro_user_id::lowercased::Lowercase;
use macro_user_id::user_id::{MacroUserId, MacroUserIdStr};
use model_entity::Entity;
use uuid::Uuid;

use super::*;

const OWNER: &str = "macro|owner@team-a.test";
const TEAMMATE: &str = "macro|teammate@team-a.test";
const OUTSIDER: &str = "macro|outsider@team-b.test";

const KINDS: [TrashableEntityType; 6] = [
    TrashableEntityType::Document,
    TrashableEntityType::Project,
    TrashableEntityType::Database,
    TrashableEntityType::Form,
    TrashableEntityType::Pipeline,
    TrashableEntityType::App,
];

fn user(id: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str(id)
        .expect("valid user id")
        .into_owned()
}

/// One item per kind, each owned by `OWNER` and shared for viewing with the
/// owner's team. Anyone else, and any id of another kind, gets nothing.
#[derive(Clone)]
struct FakeAccess {
    items: Vec<(AccessEntityType, String)>,
}

impl FakeAccess {
    fn level(
        &self,
        user_id: &str,
        entity_id: &str,
        entity_type: AccessEntityType,
    ) -> Option<AccessLevel> {
        self.items
            .iter()
            .any(|(kind, id)| *kind == entity_type && id == entity_id)
            .then_some(())?;
        match user_id {
            OWNER => Some(AccessLevel::Owner),
            TEAMMATE => Some(AccessLevel::View),
            _ => None,
        }
    }
}

impl EntityAccessService for FakeAccess {
    async fn generate_entity_access_receipt<T: RequiredPermission>(
        &self,
        user_id: &MacroUserId<Lowercase<'_>>,
        _user_org_id: Option<i64>,
        entity_id: &str,
        entity_type: AccessEntityType,
    ) -> Result<EntityAccessReceipt<T>, AccessError> {
        let access_level = self
            .level(user_id.as_ref(), entity_id, entity_type)
            .ok_or(AccessError::Unauthorized)?;
        let permission = EntityPermission::AccessLevel { access_level };
        if !permission.satisfies::<T>() {
            return Err(AccessError::Unauthorized);
        }
        EntityAccessReceipt::try_new_authenticated_user(
            user(user_id.as_ref()),
            AccessEntity {
                entity_id: entity_id.to_string(),
                entity_type,
            },
            permission,
        )
    }

    async fn generate_bot_entity_access_receipt<T: RequiredPermission>(
        &self,
        _bot_id: BotId,
        _scope: BotAccessScope,
        _entity_id: &str,
        _entity_type: AccessEntityType,
    ) -> Result<EntityAccessReceipt<T>, AccessError> {
        unimplemented!("the trash tools act as the user")
    }

    async fn get_access_level(
        &self,
        _user_id: Option<&MacroUserId<Lowercase<'_>>>,
        _entity_id: &str,
        _entity_type: AccessEntityType,
    ) -> Result<Option<AccessLevel>, AccessError> {
        unimplemented!("the trash tools only mint receipts")
    }

    async fn check_access(
        &self,
        _user_id: Option<&MacroUserId<Lowercase<'_>>>,
        _entity_id: &str,
        _entity_type: AccessEntityType,
        _required_level: AccessLevel,
    ) -> Result<AccessLevel, AccessError> {
        unimplemented!("the trash tools only mint receipts")
    }

    async fn check_public_access(
        &self,
        _entity_id: &str,
        _entity_type: AccessEntityType,
        _required_level: AccessLevel,
    ) -> Result<AccessLevel, AccessError> {
        unimplemented!("the trash tools only mint receipts")
    }

    async fn get_entity_permission(
        &self,
        _user_id: Option<&MacroUserId<Lowercase<'_>>>,
        _entity_id: &str,
        _entity_type: AccessEntityType,
        _user_org_id: Option<i64>,
    ) -> Result<EntityPermission, AccessError> {
        unimplemented!("the trash tools only mint receipts")
    }

    async fn get_crm_entity_permission_with_team(
        &self,
        _user_id: Option<&MacroUserId<Lowercase<'_>>>,
        _entity_id: &str,
        _entity_type: AccessEntityType,
    ) -> Result<(EntityPermission, Uuid, TeamRole), AccessError> {
        unimplemented!("the trash tools only mint receipts")
    }

    async fn get_users_by_entity(
        &self,
        _entity_id: &str,
        _entity_type: AccessEntityType,
    ) -> Result<Vec<MacroUserIdStr<'static>>, AccessError> {
        unimplemented!("the trash tools only mint receipts")
    }

    async fn get_call_channel(
        &self,
        _call_id: &Uuid,
    ) -> Result<Option<CallChannelInfo>, AccessError> {
        unimplemented!("the trash tools only mint receipts")
    }

    async fn get_call_channel_by_channel_id(
        &self,
        _channel_id: &Uuid,
    ) -> Result<Option<CallChannelInfo>, AccessError> {
        unimplemented!("the trash tools only mint receipts")
    }

    async fn get_user_team(
        &self,
        _user_id: &MacroUserId<Lowercase<'_>>,
    ) -> Result<Option<UserTeamInfo>, AccessError> {
        unimplemented!("the trash tools only mint receipts")
    }
}

/// One kind's capability: records what it was asked to do.
struct FakeKind {
    name: &'static str,
    calls: Arc<Mutex<Vec<String>>>,
}

impl FakeKind {
    fn record(
        &self,
        action: &str,
        entity: &Entity<'static>,
        receipt: &EntityAccessReceipt<OwnerAccessLevel>,
    ) {
        assert_eq!(
            receipt.entity().entity_id,
            entity.entity_id.as_ref(),
            "the receipt is for the item acted on"
        );
        self.calls
            .lock()
            .expect("calls lock")
            .push(format!("{action} {} {}", self.name, entity.entity_id));
    }
}

impl TrashEntity for FakeKind {
    type Receipt = OwnerAccessLevel;

    async fn trash_entity(
        &self,
        entity: Entity<'static>,
        receipt: EntityAccessReceipt<Self::Receipt>,
    ) -> Result<Vec<EntityMutationEffect>, EntityMutationErrorCode> {
        self.record("trash", &entity, &receipt);
        Ok(vec![EntityMutationEffect::deleted(entity)])
    }
}

impl RestoreEntity for FakeKind {
    type Receipt = OwnerAccessLevel;

    async fn restore_entity(
        &self,
        entity: Entity<'static>,
        receipt: EntityAccessReceipt<Self::Receipt>,
    ) -> Result<Vec<EntityMutationEffect>, EntityMutationErrorCode> {
        self.record("restore", &entity, &receipt);
        Ok(vec![EntityMutationEffect::updated(entity)])
    }
}

type Context =
    TrashToolContext<FakeAccess, FakeKind, FakeKind, FakeKind, FakeKind, FakeKind, FakeKind>;

struct Workspace {
    context: Context,
    calls: Arc<Mutex<Vec<String>>>,
    ids: Vec<(TrashableEntityType, Uuid)>,
}

impl Workspace {
    fn new() -> Self {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let ids: Vec<(TrashableEntityType, Uuid)> =
            KINDS.iter().map(|kind| (*kind, Uuid::now_v7())).collect();
        let kind = |name| {
            Arc::new(FakeKind {
                name,
                calls: calls.clone(),
            })
        };
        let context = TrashToolContext {
            entity_access_service: Arc::new(FakeAccess {
                items: ids
                    .iter()
                    .map(|(kind, id)| (kind.entity_type(), id.to_string()))
                    .collect(),
            }),
            documents: kind("documents"),
            projects: kind("projects"),
            databases: kind("databases"),
            forms: kind("forms"),
            pipelines: kind("pipelines"),
            apps: kind("apps"),
        };
        Self {
            context,
            calls,
            ids,
        }
    }

    fn id(&self, kind: TrashableEntityType) -> Uuid {
        self.ids
            .iter()
            .find(|(candidate, _)| *candidate == kind)
            .map(|(_, id)| *id)
            .expect("every kind has an item")
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("calls lock").clone()
    }

    async fn trash(
        &self,
        caller: &str,
        kind: TrashableEntityType,
        id: Uuid,
    ) -> Result<String, String> {
        MoveToTrash {
            entity_type: kind,
            entity_id: id,
        }
        .call(
            ServiceContext(self.context.clone()),
            RequestContext::new(user(caller)),
        )
        .await
        .map(|response| response.message)
        .map_err(|error| error.description)
    }

    async fn restore(
        &self,
        caller: &str,
        kind: TrashableEntityType,
        id: Uuid,
    ) -> Result<String, String> {
        RestoreFromTrash {
            entity_type: kind,
            entity_id: id,
        }
        .call(
            ServiceContext(self.context.clone()),
            RequestContext::new(user(caller)),
        )
        .await
        .map(|response| response.message)
        .map_err(|error| error.description)
    }
}

fn service_name(kind: TrashableEntityType) -> &'static str {
    match kind {
        TrashableEntityType::Document => "documents",
        TrashableEntityType::Project => "projects",
        TrashableEntityType::Database => "databases",
        TrashableEntityType::Form => "forms",
        TrashableEntityType::Pipeline => "pipelines",
        TrashableEntityType::App => "apps",
    }
}

#[test]
fn the_trash_tools_have_valid_schemas_that_name_every_kind() {
    for (name, schema) in [
        (
            "MoveToTrash",
            generate_validated_input_schema::<MoveToTrash>().expect("valid schema"),
        ),
        (
            "RestoreFromTrash",
            generate_validated_input_schema::<RestoreFromTrash>().expect("valid schema"),
        ),
    ] {
        assert_eq!(schema.name, name);
        assert!(
            schema.description.len() < 400,
            "{name} description is {} characters",
            schema.description.len()
        );
    }
    for raw in ["document", "project", "database", "form", "pipeline"] {
        serde_json::from_value::<MoveToTrash>(serde_json::json!({
            "entityType": raw,
            "entityId": "d50676e2-0a12-4c62-bc07-4b1cb6d8e9bc",
        }))
        .unwrap_or_else(|error| panic!("{raw}: {error}"));
    }
}

#[tokio::test]
async fn the_owner_trashes_and_restores_each_kind_through_its_own_capability() {
    let workspace = Workspace::new();
    for kind in KINDS {
        let id = workspace.id(kind);
        workspace
            .trash(OWNER, kind, id)
            .await
            .expect("owner trashes");
        workspace
            .restore(OWNER, kind, id)
            .await
            .expect("owner restores");
    }
    let expected: Vec<String> = KINDS
        .iter()
        .flat_map(|kind| {
            let id = workspace.id(*kind);
            let service = service_name(*kind);
            [
                format!("trash {service} {id}"),
                format!("restore {service} {id}"),
            ]
        })
        .collect();
    assert_eq!(workspace.calls(), expected);
}

#[tokio::test]
async fn a_teammate_who_can_only_view_is_refused_and_nothing_changes() {
    let workspace = Workspace::new();
    for kind in KINDS {
        let id = workspace.id(kind);
        let trash = workspace.trash(TEAMMATE, kind, id).await.unwrap_err();
        assert!(trash.contains("Only the owner"), "{trash}");
        let restore = workspace.restore(TEAMMATE, kind, id).await.unwrap_err();
        assert!(restore.contains("Only the owner"), "{restore}");
    }
    assert_eq!(workspace.calls(), Vec::<String>::new());
}

#[tokio::test]
async fn a_caller_from_another_team_is_refused_and_nothing_changes() {
    let workspace = Workspace::new();
    for kind in KINDS {
        let id = workspace.id(kind);
        workspace.trash(OUTSIDER, kind, id).await.unwrap_err();
        workspace.restore(OUTSIDER, kind, id).await.unwrap_err();
    }
    assert_eq!(workspace.calls(), Vec::<String>::new());
}

/// The reported failure: an owner passed a database's id as a document and
/// read "you do not have the access this action requires on the document".
#[tokio::test]
async fn an_id_given_as_the_wrong_kind_is_refused_with_a_way_forward() {
    let workspace = Workspace::new();
    let database = workspace.id(TrashableEntityType::Database);
    let refusal = workspace
        .trash(OWNER, TrashableEntityType::Document, database)
        .await
        .unwrap_err();
    assert!(
        refusal.contains("pass that kind as entityType"),
        "{refusal}"
    );
    assert_eq!(workspace.calls(), Vec::<String>::new());

    workspace
        .trash(OWNER, TrashableEntityType::Database, database)
        .await
        .expect("the owner trashes the database as a database");
    assert_eq!(
        workspace.calls(),
        vec![format!("trash databases {database}")]
    );
}
