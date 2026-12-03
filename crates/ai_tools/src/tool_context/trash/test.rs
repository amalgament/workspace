//! MoveToTrash and RestoreFromTrash on a migrated database for the two kinds
//! this change routes for the first time: a database, through the databases
//! service, and a pipeline, through [`ToolPipelineTrash`]. Real services and
//! the real access layer, over the two-team fixture `workspace_query` tests
//! with: Alice owns team A and Bob is a member of it; Carol owns team B.
use ::ai_toolset::{AsyncTool, RequestContext, ServiceContext};
use ::crm::domain::auth::CrmTeamReceipt;
use ::crm::domain::pipelines::{CreatePipeline, PipelineRecordType, PipelineSharing};
use ::databases::domain::models::CreateDatabase;
use ::databases::domain::ports::DatabasesService;
use ::entity_access::domain::models::{
    Entity as AccessEntity, EntityPermission, EntityType, MemberTeamRole, TeamRole,
};
use ::projects::inbound::toolset::{
    MoveToTrash, RestoreFromTrash, TrashToolContext, TrashableEntityType,
};
use sqlx::PgPool;
use uuid::Uuid;

use super::*;

const TEAM_A: &str = "a0000000-0000-0000-0000-00000000000a";

/// A kind these tests never trash.
struct Unused;

impl TrashEntity for Unused {
    type Receipt = OwnerAccessLevel;

    async fn trash_entity(
        &self,
        _: Entity<'static>,
        _: EntityAccessReceipt<Self::Receipt>,
    ) -> Result<Vec<EntityMutationEffect>, EntityMutationErrorCode> {
        unreachable!("only databases and pipelines are trashed here")
    }
}

impl RestoreEntity for Unused {
    type Receipt = OwnerAccessLevel;

    async fn restore_entity(
        &self,
        _: Entity<'static>,
        _: EntityAccessReceipt<Self::Receipt>,
    ) -> Result<Vec<EntityMutationEffect>, EntityMutationErrorCode> {
        unreachable!("only databases and pipelines are restored here")
    }
}

type Context = TrashToolContext<
    ToolEntityAccessService,
    Unused,
    Unused,
    ToolDatabasesService,
    Unused,
    ToolPipelineTrash,
    Unused,
>;

fn user(name: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from_email(&format!("{name}@test.com")).unwrap()
}

struct Workspace {
    context: Context,
    pool: PgPool,
    database: Uuid,
    pipeline: Uuid,
}

/// Alice's private database and her pipeline, shared with team A for editing.
async fn workspace(pool: PgPool) -> Workspace {
    sqlx::query("INSERT INTO team_crm_settings (team_id, crm_enabled) VALUES ($1::uuid, true)")
        .bind(TEAM_A)
        .execute(&pool)
        .await
        .expect("CRM is turned on for team A");
    let access = Arc::new(
        entity_access::domain::service::EntityAccessServiceImpl::new(
            entity_access::outbound::PgAccessRepository::new(pool.clone()),
        ),
    );
    let databases = build_databases_tool_context(
        pool.clone(),
        access.clone(),
        ToolTableEventPublisher::NoOp(Default::default()),
        MaybeToolEventBroker::NoOp(Default::default()),
    );
    let crm = build_crm_tool_context(pool.clone());
    let pipelines = Arc::new(pipeline_service(pool.clone(), &databases, &crm));

    let database = databases
        .service
        .create_database(CreateDatabase {
            name: "alice private database".to_owned(),
            owner_id: user("alice"),
            acting_bot: None,
            first_table: None,
        })
        .await
        .expect("the database is created");
    let team = CrmTeamReceipt::<MemberTeamRole>::from_team_receipt(
        EntityAccessReceipt::try_new_authenticated_user(
            user("alice"),
            AccessEntity {
                entity_id: TEAM_A.to_owned(),
                entity_type: EntityType::Team,
            },
            EntityPermission::TeamRole {
                role: TeamRole::Owner,
            },
        )
        .expect("an owner is a member"),
    )
    .expect("a team receipt");
    let pipeline = pipelines
        .create(
            team,
            CreatePipeline {
                name: "team A deals".to_owned(),
                record_type: Some(PipelineRecordType::Company),
                sharing: PipelineSharing::Team,
            },
        )
        .await
        .expect("the pipeline is created");

    Workspace {
        context: TrashToolContext {
            entity_access_service: access,
            documents: Arc::new(Unused),
            projects: Arc::new(Unused),
            databases: databases.service.clone(),
            forms: Arc::new(Unused),
            pipelines: Arc::new(ToolPipelineTrash(pipelines)),
            apps: Arc::new(Unused),
        },
        pool,
        database: database.id.into(),
        pipeline: pipeline.pipeline.id,
    }
}

impl Workspace {
    async fn trash(&self, caller: &str, kind: TrashableEntityType, id: Uuid) -> Result<(), String> {
        MoveToTrash {
            entity_type: kind,
            entity_id: id,
        }
        .call(
            ServiceContext(self.context.clone()),
            RequestContext::new(user(caller)),
        )
        .await
        .map(|_| ())
        .map_err(|error| error.description)
    }

    async fn restore(
        &self,
        caller: &str,
        kind: TrashableEntityType,
        id: Uuid,
    ) -> Result<(), String> {
        RestoreFromTrash {
            entity_type: kind,
            entity_id: id,
        }
        .call(
            ServiceContext(self.context.clone()),
            RequestContext::new(user(caller)),
        )
        .await
        .map(|_| ())
        .map_err(|error| error.description)
    }

    async fn database_trashed(&self) -> bool {
        sqlx::query_scalar(
            "SELECT trashed_at IS NOT NULL FROM database_entities WHERE database_id = $1",
        )
        .bind(self.database)
        .fetch_one(&self.pool)
        .await
        .expect("the database row exists")
    }

    async fn pipeline_trashed(&self) -> bool {
        sqlx::query_scalar("SELECT trashed_at IS NOT NULL FROM crm_pipeline_entities WHERE id = $1")
            .bind(self.pipeline)
            .fetch_one(&self.pool)
            .await
            .expect("the pipeline row exists")
    }
}

#[sqlx::test(
    migrations = "../macro_db_client/migrations",
    fixtures(path = "../../../../workspace_query/fixtures", scripts("workspace"))
)]
async fn the_owner_trashes_and_restores_a_database_and_nobody_else_can(pool: PgPool) {
    let workspace = workspace(pool).await;
    let kind = TrashableEntityType::Database;
    let id = workspace.database;

    // The reported failure: the owner's database, given as a document.
    let wrong_kind = workspace
        .trash("alice", TrashableEntityType::Document, id)
        .await
        .unwrap_err();
    assert!(
        wrong_kind.contains("pass that kind as entityType"),
        "{wrong_kind}"
    );
    for outsider in ["bob", "carol"] {
        workspace.trash(outsider, kind, id).await.unwrap_err();
    }
    assert!(!workspace.database_trashed().await);

    workspace
        .trash("alice", kind, id)
        .await
        .expect("the owner trashes");
    assert!(workspace.database_trashed().await);

    for outsider in ["bob", "carol"] {
        workspace.restore(outsider, kind, id).await.unwrap_err();
    }
    assert!(workspace.database_trashed().await);

    workspace
        .restore("alice", kind, id)
        .await
        .expect("the owner restores");
    assert!(!workspace.database_trashed().await);
}

#[sqlx::test(
    migrations = "../macro_db_client/migrations",
    fixtures(path = "../../../../workspace_query/fixtures", scripts("workspace"))
)]
async fn the_owner_trashes_and_restores_a_pipeline_and_nobody_else_can(pool: PgPool) {
    let workspace = workspace(pool).await;
    let kind = TrashableEntityType::Pipeline;
    let id = workspace.pipeline;

    // Bob may edit the pipeline through the team share; Carol is on another team.
    for outsider in ["bob", "carol"] {
        workspace.trash(outsider, kind, id).await.unwrap_err();
    }
    assert!(!workspace.pipeline_trashed().await);

    workspace
        .trash("alice", kind, id)
        .await
        .expect("the owner trashes");
    assert!(workspace.pipeline_trashed().await);

    for outsider in ["bob", "carol"] {
        workspace.restore(outsider, kind, id).await.unwrap_err();
    }
    assert!(workspace.pipeline_trashed().await);

    workspace
        .restore("alice", kind, id)
        .await
        .expect("the owner restores");
    assert!(!workspace.pipeline_trashed().await);
}

/// The kinds whose trash and restore run through services this change did
/// not write: a document (trash through the document service, restore
/// through [`ToolDocumentTrash`]), a project and a form.
type ItemsContext = TrashToolContext<
    ToolEntityAccessService,
    ToolDocumentTrash,
    ToolProjectService,
    ToolDatabasesService,
    ToolFormsCore,
    Unused,
    Unused,
>;

/// Bob's task in the fixture, which team A may view.
const TEAM_A_DOCUMENT: &str = "d0000000-0000-0000-0000-000000000002";

struct Items {
    context: ItemsContext,
    pool: PgPool,
    project: Uuid,
    form: Uuid,
}

async fn team_a_may_view(pool: &PgPool, entity_type: &str, id: Uuid) {
    sqlx::query(
        "INSERT INTO entity_access (entity_id, entity_type, source_id, source_type, access_level)
         VALUES ($1, $2, $3, 'team', 'view')",
    )
    .bind(id)
    .bind(entity_type)
    .bind(TEAM_A)
    .execute(pool)
    .await
    .expect("team A is granted view");
}

/// Alice's folder and Alice's form, each shared with team A for viewing,
/// beside the fixture's document.
async fn items(pool: PgPool) -> Items {
    let access = Arc::new(
        entity_access::domain::service::EntityAccessServiceImpl::new(
            entity_access::outbound::PgAccessRepository::new(pool.clone()),
        ),
    );
    // Nothing connects to Kafka unless an event is delivered, so a broker
    // address nothing listens on is safe here.
    let broker = macro_event_broker::MacroEventBrokerService::new(
        macro_event_broker::KafkaEventPublisher::new("localhost:9092")
            .expect("kafka producer config is valid"),
        TaskTracker::new(),
    );
    let properties =
        build_properties_service_with_broker(pool.clone(), access.clone(), broker.clone());
    let sync = ::sync_service_client::SyncServiceClient::new(
        "dummy_auth_key".into(),
        "http://localhost".into(),
    );
    let documents: ToolDocumentService = ::documents::domain::service::DocumentServiceImpl::new(
        ::documents::outbound::pg_document_repo::PgDocumentRepo::new(
            pool.clone(),
            OwnedEntityRegistrar::new(OwnerGrantPolicy::new(PgBotsRepo::new(pool.clone()))),
        ),
        ::documents::domain::models::CloudFrontConfig {
            distribution_url: "https://test.cloudfront.net".to_string(),
            signer_public_key_id: "test-key-id".to_string(),
            signer_private_key: "test-private-key".to_string(),
            presigned_url_expiry_seconds: 3600,
            browser_cache_expiry_seconds: 86400,
        },
        sync.clone(),
        ::documents::outbound::s3_upload_url::S3UploadUrlAdapter::new(
            macro_aws_config::s3_client().await,
            "test-bucket",
            "test-docx-bucket",
        ),
        build_task_properties_adapter(pool.clone(), properties, access.clone()),
        NoOpConnectionService,
        entity_access_management::domain::service::EntityAccessManagementServiceImpl::new(
            entity_access_management::outbound::PgRepository::new(pool.clone()),
        ),
        ForeignEntityServiceImpl::new(PgForeignEntityRepo::new(pool.clone())),
        broker.clone(),
    );
    let projects: Arc<ToolProjectService> =
        Arc::new(::projects::domain::service::ProjectServiceImpl::new(
            ::projects::outbound::PgProjectRepo::new(
                pool.clone(),
                OwnedEntityRegistrar::new(OwnerGrantPolicy::new(PgBotsRepo::new(pool.clone()))),
            ),
            ::projects::domain::ports::UnavailableProjectUploadUrlPort,
            ::projects::domain::ports::UnavailableBulkUploadRequestPort,
            ::projects::domain::ports::UnavailableShaCounterPort,
            entity_access_management::domain::service::EntityAccessManagementServiceImpl::new(
                entity_access_management::outbound::PgRepository::new(pool.clone()),
            ),
            ::projects::domain::ports::UnavailableProjectSearchIndexer,
            ::projects::domain::ports::UnavailableFiledItemsUnfiler,
            None,
            broker,
        ));
    let databases = build_databases_tool_context(
        pool.clone(),
        access.clone(),
        ToolTableEventPublisher::NoOp(Default::default()),
        MaybeToolEventBroker::NoOp(Default::default()),
    );
    let forms: Arc<ToolFormsCore> = Arc::new(::forms::wiring::build_service(
        pool.clone(),
        databases.service.clone(),
        access.clone(),
        super::super::forms::ToolFormEvents(None),
        MaybeToolEventBroker::NoOp(Default::default()),
        Arc::new(::collab_surface::outbound::pg_collab_surface_service(
            pool.clone(),
            ::lexical_client::LexicalClient::new("test".into(), "http://localhost".into()),
            sync,
            "test-jwt-secret".to_string(),
        )),
        static_file_service_client::StaticFileServiceClient::new(
            "test".to_owned(),
            "http://localhost".to_owned(),
        ),
    ));

    let project = ::projects::domain::ports::ProjectService::create_project(
        &*projects,
        &::model_owner::CreationPrincipal::User(user("alice")),
        ::model::project::request::CreateProjectRequest {
            name: "alice folder".to_owned(),
            project_parent_id: None,
        },
    )
    .await
    .expect("the folder is created");
    let project: Uuid = project.id.parse().expect("a folder id is a uuid");
    team_a_may_view(&pool, "project", project).await;

    let form = ::forms::domain::ports::FormsService::create_form(
        &*forms,
        ::databases::domain::models::Viewer {
            user_id: user("alice"),
            acting_bot: None,
        },
        ::forms::domain::ports::CreateFormCommand {
            name: "alice form".to_owned(),
            source: ::forms::domain::ports::CreateSource::NewDatabase {
                is_hidden_in_drive: false,
                anonymous: false,
            },
        },
    )
    .await
    .expect("the form is created");
    let form: Uuid = form.form.id.into();
    team_a_may_view(&pool, "form", form).await;

    Items {
        context: TrashToolContext {
            entity_access_service: access,
            documents: Arc::new(ToolDocumentTrash {
                documents: Arc::new(documents),
                pool: pool.clone(),
            }),
            projects,
            databases: databases.service.clone(),
            forms,
            pipelines: Arc::new(Unused),
            apps: Arc::new(Unused),
        },
        pool,
        project,
        form,
    }
}

impl Items {
    async fn trash(&self, caller: &str, kind: TrashableEntityType, id: Uuid) -> Result<(), String> {
        MoveToTrash {
            entity_type: kind,
            entity_id: id,
        }
        .call(
            ServiceContext(self.context.clone()),
            RequestContext::new(user(caller)),
        )
        .await
        .map(|_| ())
        .map_err(|error| error.description)
    }

    async fn restore(
        &self,
        caller: &str,
        kind: TrashableEntityType,
        id: Uuid,
    ) -> Result<(), String> {
        RestoreFromTrash {
            entity_type: kind,
            entity_id: id,
        }
        .call(
            ServiceContext(self.context.clone()),
            RequestContext::new(user(caller)),
        )
        .await
        .map(|_| ())
        .map_err(|error| error.description)
    }

    async fn trashed(&self, kind: TrashableEntityType, id: Uuid) -> bool {
        let query = match kind {
            TrashableEntityType::Document => {
                r#"SELECT "deletedAt" IS NOT NULL FROM "Document" WHERE id = $1::text"#
            }
            TrashableEntityType::Project => {
                r#"SELECT "deletedAt" IS NOT NULL FROM "Project" WHERE id = $1::text"#
            }
            TrashableEntityType::Form => {
                "SELECT trashed_at IS NOT NULL FROM forms WHERE id = $1::text::uuid"
            }
            TrashableEntityType::Database
            | TrashableEntityType::Pipeline
            | TrashableEntityType::App => {
                unreachable!("covered by the workspace tests above")
            }
        };
        sqlx::query_scalar(query)
            .bind(id.to_string())
            .fetch_one(&self.pool)
            .await
            .expect("the item's row exists")
    }

    /// The owner trashes and restores; a teammate who may only view and a
    /// caller from another team do neither, before or after.
    async fn only_the_owner_trashes_and_restores(
        &self,
        kind: TrashableEntityType,
        id: Uuid,
        owner: &str,
        viewer: &str,
        outsider: &str,
    ) {
        for refused in [viewer, outsider] {
            self.trash(refused, kind, id).await.unwrap_err();
        }
        assert!(
            !self.trashed(kind, id).await,
            "a refused trash changes nothing"
        );

        self.trash(owner, kind, id)
            .await
            .expect("the owner trashes");
        assert!(self.trashed(kind, id).await);

        for refused in [viewer, outsider] {
            self.restore(refused, kind, id).await.unwrap_err();
        }
        assert!(
            self.trashed(kind, id).await,
            "a refused restore changes nothing"
        );

        self.restore(owner, kind, id)
            .await
            .expect("the owner restores");
        assert!(!self.trashed(kind, id).await);
    }
}

#[sqlx::test(
    migrations = "../macro_db_client/migrations",
    fixtures(path = "../../../../workspace_query/fixtures", scripts("workspace"))
)]
async fn the_owner_trashes_and_restores_a_document_and_nobody_else_can(pool: PgPool) {
    let items = items(pool).await;
    let document: Uuid = TEAM_A_DOCUMENT.parse().unwrap();
    // Bob owns the fixture's task; Alice may view it through team A.
    items
        .only_the_owner_trashes_and_restores(
            TrashableEntityType::Document,
            document,
            "bob",
            "alice",
            "carol",
        )
        .await;
}

#[sqlx::test(
    migrations = "../macro_db_client/migrations",
    fixtures(path = "../../../../workspace_query/fixtures", scripts("workspace"))
)]
async fn the_owner_trashes_and_restores_a_project_and_nobody_else_can(pool: PgPool) {
    let items = items(pool).await;
    items
        .only_the_owner_trashes_and_restores(
            TrashableEntityType::Project,
            items.project,
            "alice",
            "bob",
            "carol",
        )
        .await;
}

#[sqlx::test(
    migrations = "../macro_db_client/migrations",
    fixtures(path = "../../../../workspace_query/fixtures", scripts("workspace"))
)]
async fn the_owner_trashes_and_restores_a_form_and_nobody_else_can(pool: PgPool) {
    let items = items(pool).await;
    items
        .only_the_owner_trashes_and_restores(
            TrashableEntityType::Form,
            items.form,
            "alice",
            "bob",
            "carol",
        )
        .await;
}
