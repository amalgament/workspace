//! The dashboard tools on a migrated database: real access checks, the real
//! repository, and widget queries through the real Soup repository, over
//! the two-team fixture `workspace_query` tests with. Alice and Bob share
//! team A; Carol is on team B. Alice owns the "Team A deals" table.

use std::sync::Arc;

use ai_toolset::{AsyncTool, RequestContext, ServiceContext};
use call::domain::ports::NoOpCallRecordQueryService;
use channels::domain::list_service::ChannelListServiceImpl;
use channels::outbound::pg_channels_repo::PgChannelsRepo;
use crm::domain::service::NoOpCrmService;
use email::domain::models::{EmailErr, EnrichedEmailThreadPreview, GetEmailsRequest};
use email::domain::ports::EmailPreviewServiceReadOnly;
use entity_access::domain::service::EntityAccessServiceImpl;
use entity_access::outbound::PgAccessRepository;
use foreign_entity::domain::service::ForeignEntityServiceImpl;
use foreign_entity::outbound::pg_foreign_entity_repo::PgForeignEntityRepo;
use frecency::domain::services::FrecencyQueryServiceImpl;
use frecency::outbound::postgres::FrecencyPgStorage;
use github_pull_requests::domain::service::GithubPullRequestServiceImpl;
use github_pull_requests::outbound::pg_github_pull_request_repo::PgGithubPullRequestRepo;
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use macro_user_id::cowlike::CowLike;
use macro_user_id::user_id::MacroUserIdStr;
use models_pagination::{PaginateOn, PaginatedCursor, SimpleSortMethod};
use serde_json::json;
use soup::domain::service::SoupImpl;
use soup::outbound::pg_soup_repo::PgSoupRepo;
use sqlx::PgPool;
use uuid::Uuid;
use workspace_query::WorkspaceQueryImpl;

use super::*;
use crate::domain::service::DashboardServiceImpl;
use crate::outbound::pg_dashboard_repo::PgDashboardRepo;

const DEALS_A: &str = "7a000000-0000-0000-0000-00000000000a";
const STAGE_A: &str = "9a000000-0000-0000-0000-0000000000a2";

struct NoEmail;

impl EmailPreviewServiceReadOnly for NoEmail {
    async fn get_email_thread_previews(
        &self,
        _req: GetEmailsRequest,
    ) -> Result<PaginatedCursor<EnrichedEmailThreadPreview, Uuid, SimpleSortMethod, ()>, EmailErr>
    {
        Ok(Option::<EnrichedEmailThreadPreview>::None
            .into_iter()
            .paginate_on(0, SimpleSortMethod::CreatedAt)
            .into_page())
    }
}

type Access = EntityAccessServiceImpl<PgAccessRepository>;

fn context(pool: &PgPool) -> ServiceContext<DashboardToolContext<impl DashboardService, Access>> {
    let soup = SoupImpl::new(
        PgSoupRepo::new(readonly_pool::ReadOnlyPool(pool.clone())),
        FrecencyQueryServiceImpl::new(FrecencyPgStorage::new(pool.clone())),
        NoEmail,
        ChannelListServiceImpl::new(
            PgChannelsRepo::new(pool.clone()),
            PgChannelsRepo::new(pool.clone()),
            FrecencyPgStorage::new(pool.clone()),
        ),
        NoOpCallRecordQueryService,
        NoOpCrmService,
        GithubPullRequestServiceImpl::new(
            ForeignEntityServiceImpl::new(PgForeignEntityRepo::new(pool.clone())),
            PgGithubPullRequestRepo::new(pool.clone()),
        ),
    );
    let access = Arc::new(EntityAccessServiceImpl::new(PgAccessRepository::new(
        pool.clone(),
    )));
    let service = Arc::new(DashboardServiceImpl::new(
        PgDashboardRepo::new(pool.clone()),
        access.clone(),
        Arc::new(WorkspaceQueryImpl::new(soup)),
    ));
    ServiceContext(DashboardToolContext::new(service, access))
}

fn user(name: &str) -> RequestContext {
    RequestContext::new(
        MacroUserIdStr::parse_from_str(&format!("macro|{name}@test.com"))
            .unwrap()
            .into_owned(),
    )
}

fn stage_widget() -> serde_json::Value {
    json!({
        "title": "Deals by stage",
        "display": "bar",
        "query": {
            "source": {"kind": "database_rows", "tableId": DEALS_A},
            "query": {"kind": "group_count", "propertyId": STAGE_A},
        },
    })
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn create_answers_each_widget_as_the_user(pool: PgPool) {
    let context = context(&pool);
    let tool: CreateDashboard = serde_json::from_value(json!({
        "name": "Pipeline",
        "sharing": "team",
        "widgets": [stage_widget()],
    }))
    .unwrap();

    let created = tool.call(context.clone(), user("alice")).await.unwrap();

    assert_eq!(created.name, "Pipeline");
    let outcome = serde_json::to_value(&created.widgets[0].outcome).unwrap();
    assert_eq!(outcome["status"], "ready", "{outcome}");
    let groups = outcome["result"]["value"]["groups"].as_array().unwrap();
    // Two deals are Won and one is Lead in Alice's table.
    assert_eq!(groups[0]["count"], 2);
    assert_eq!(groups[1]["count"], 1);
    assert!(created.mention.contains("\"blockName\":\"dashboard\""));

    // Bob, on Alice's team, reads the same answer through his own access.
    let read = ReadDashboard {
        dashboard_id: created.id,
        widget_id: None,
        all_records: false,
    }
    .call(context, user("bob"))
    .await
    .unwrap();
    assert_eq!(read.widgets.len(), 1);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn a_refused_widget_leaves_no_dashboard(pool: PgPool) {
    let context = context(&pool);
    let tool: CreateDashboard = serde_json::from_value(json!({
        "name": "Broken",
        "widgets": [{
            "title": "Too many",
            "display": "list",
            "query": {"source": {"kind": "tasks"}, "query": {"kind": "list", "limit": 200}},
        }],
    }))
    .unwrap();

    let error = tool.call(context.clone(), user("alice")).await.unwrap_err();

    assert!(
        error.description.contains("1 to 50"),
        "{}",
        error.description
    );
    let listed = ListDashboards {}
        .call(context, user("alice"))
        .await
        .unwrap();
    assert!(listed.dashboards.is_empty());
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn another_team_cannot_change_a_dashboard(pool: PgPool) {
    let context = context(&pool);
    let created = CreateDashboard {
        name: "Pipeline".to_owned(),
        sharing: Some(DashboardSharing::Team),
        widgets: Vec::new(),
    }
    .call(context.clone(), user("alice"))
    .await
    .unwrap();

    let update = UpdateDashboard {
        dashboard_id: created.id,
        name: Some("Taken".to_owned()),
        sharing: None,
        widgets: None,
    };
    assert!(update.call(context.clone(), user("carol")).await.is_err());
    // Bob can view it but not edit it.
    assert!(update.call(context.clone(), user("bob")).await.is_err());
    let renamed = UpdateDashboard {
        name: Some("Deals".to_owned()),
        ..update
    }
    .call(context, user("alice"))
    .await
    .unwrap();
    assert_eq!(renamed.name, "Deals");
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn only_the_owner_deletes_a_dashboard(pool: PgPool) {
    let context = context(&pool);
    let created = CreateDashboard {
        name: "Pipeline".to_owned(),
        sharing: Some(DashboardSharing::Team),
        widgets: Vec::new(),
    }
    .call(context.clone(), user("alice"))
    .await
    .unwrap();
    let delete = DeleteDashboard {
        dashboard_id: created.id,
    };

    // Bob can view it through the team but cannot delete it.
    assert!(delete.call(context.clone(), user("bob")).await.is_err());
    delete.call(context.clone(), user("alice")).await.unwrap();

    let listed = ListDashboards {}
        .call(context, user("alice"))
        .await
        .unwrap();
    assert!(listed.dashboards.is_empty());
}

fn record(n: u128) -> RecordRef {
    RecordRef {
        entity_type: EntityType::Document,
        id: Uuid::from_u128(n),
        title: format!("Record {n}"),
        database_id: None,
    }
}

fn grouped_result() -> QueryResult {
    QueryResult {
        value: QueryValue::Groups {
            groups: vec![
                GroupCount {
                    key: Some("won".to_owned()),
                    count: 30,
                    records: (0..20).map(record).collect(),
                },
                GroupCount {
                    key: None,
                    count: 2,
                    records: (100..102).map(record).collect(),
                },
            ],
        },
        as_of: chrono::Utc::now(),
        records: (0..50).map(record).collect(),
        total_records: 32,
        complete: true,
        dependencies: workspace_query::QueryDependencies {
            entity_types: vec![EntityType::Document],
            team_id: None,
            property_ids: Vec::new(),
            table_ids: Vec::new(),
        },
    }
}

/// A sample keeps every number and a few references, says how many it left
/// out, and drops the dependencies that repeat the query.
#[test]
fn a_sample_keeps_numbers_and_few_records() {
    let answer = serde_json::to_value(ToolAnswer::new(grouped_result(), RecordDetail::Sample))
        .unwrap();

    assert_eq!(answer["totalRecords"], 32);
    assert_eq!(answer["records"].as_array().unwrap().len(), TOOL_RECORDS_PER_RESULT);
    assert_eq!(answer["moreRecords"], 27);
    assert!(answer.get("dependencies").is_none(), "{answer}");
    let groups = answer["value"]["groups"].as_array().unwrap();
    assert_eq!(groups[0]["count"], 30);
    assert_eq!(groups[0]["records"].as_array().unwrap().len(), TOOL_RECORDS_PER_GROUP);
    assert_eq!(groups[0]["moreRecords"], 27);
    // A group that fits shows no count of more.
    assert_eq!(groups[1]["records"].as_array().unwrap().len(), 2);
    assert!(groups[1].get("moreRecords").is_none(), "{answer}");
}

#[test]
fn full_detail_keeps_every_kept_record() {
    let answer = serde_json::to_value(ToolAnswer::new(grouped_result(), RecordDetail::Full))
        .unwrap();

    assert_eq!(answer["records"].as_array().unwrap().len(), 50);
    assert!(answer.get("moreRecords").is_none(), "{answer}");
    let groups = answer["value"]["groups"].as_array().unwrap();
    assert_eq!(groups[0]["records"].as_array().unwrap().len(), 20);
    assert_eq!(groups[0]["moreRecords"], 10);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn read_returns_one_widget_with_all_records(pool: PgPool) {
    let context = context(&pool);
    let total = json!({
        "title": "Deals",
        "display": "number",
        "query": {
            "source": {"kind": "database_rows", "tableId": DEALS_A},
            "query": {"kind": "count"},
        },
    });
    let tool: CreateDashboard = serde_json::from_value(json!({
        "name": "Pipeline",
        "widgets": [stage_widget(), total],
    }))
    .unwrap();
    let created = tool.call(context.clone(), user("alice")).await.unwrap();
    let stage = created.widgets[0].id;

    let read = ReadDashboard {
        dashboard_id: created.id,
        widget_id: Some(stage),
        all_records: true,
    }
    .call(context.clone(), user("alice"))
    .await
    .unwrap();
    assert_eq!(read.widgets.len(), 1);
    assert_eq!(read.widgets[0].id, stage);
    let outcome = serde_json::to_value(&read.widgets[0].outcome).unwrap();
    // Two Won deals and one Lead: all listed.
    let groups = outcome["result"]["value"]["groups"].as_array().unwrap();
    assert_eq!(groups[0]["records"].as_array().unwrap().len(), 2, "{outcome}");

    let unknown = ReadDashboard {
        dashboard_id: created.id,
        widget_id: Some(Uuid::now_v7()),
        all_records: true,
    }
    .call(context.clone(), user("alice"))
    .await
    .unwrap_err();
    assert!(unknown.description.contains(&stage.to_string()), "{}", unknown.description);

    let no_widget = ReadDashboard {
        dashboard_id: created.id,
        widget_id: None,
        all_records: true,
    }
    .call(context, user("alice"))
    .await
    .unwrap_err();
    assert!(no_widget.description.contains("widgetId"), "{}", no_widget.description);
}

/// An update can drop widgets and change who can view the dashboard, so MCP
/// clients must ask before it runs, as they do for other overwrites.
#[test]
fn update_is_marked_destructive() {
    assert!(UpdateDashboard::ANNOTATIONS.kind.destructive_hint());
    assert!(!UpdateDashboard::ANNOTATIONS.kind.read_only_hint());
}
