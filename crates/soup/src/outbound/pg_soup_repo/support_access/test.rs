use super::*;
use crate::domain::{
    models::{AdvancedSortParams, GroupedSortRequest, SimpleSortQuery, SimpleSortRequest},
    ports::SoupRepo,
};
use crate::outbound::pg_soup_repo::{
    PgSoupRepo,
    expanded::dynamic::{ExpandedDynamicCursorArgs, expanded_dynamic_cursor_soup},
    open_tasks, touched,
};
use filter_ast::Expr;
use item_filters::ast::{
    EntityFilterAst, agent_session::AgentSessionLiteral, calendar_event::CalendarEventLiteral,
    chat::ChatLiteral, database_row::DatabaseRowLiteral, document::DocumentLiteral,
    initiative::InitiativeLiteral, project::ProjectLiteral,
};
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use macro_user_id::user_id::MacroUserIdStr;
use model_entity::EntityType;
use models_grouping::{GroupByField, GroupingConfig};
use models_pagination::{Identify, Query, SimpleSortMethod};
use models_soup::item::SoupItem;
use readonly_pool::ReadOnlyPool;
use std::collections::BTreeSet;
use std::sync::Arc;

const ALICE: &str = "macro|sfa-alice@example.com";
const BOB: &str = "macro|sfa-bob@example.com";
const LISTED_SEAT: &str = "macro|sfa-seat-a@example.com";
const UNLISTED_SEAT: &str = "macro|sfa-unlisted-a@example.com";
const OTHER_TEAM_SEAT: &str = "macro|sfa-seat-b@example.com";

const ALICE_PRIVATE: Uuid = Uuid::from_u128(0xa5000000_0000_0000_0000_0000000000d1);
const CAROL_PRIVATE: Uuid = Uuid::from_u128(0xa5000000_0000_0000_0000_0000000000d2);
const CAROL_SHARES_WITH_ALICE: Uuid = Uuid::from_u128(0xa5000000_0000_0000_0000_0000000000d4);
const ALICE_AND_CAROL_OWN: Uuid = Uuid::from_u128(0xa5000000_0000_0000_0000_0000000000d5);
const TEAM_A_OWNS: Uuid = Uuid::from_u128(0xa5000000_0000_0000_0000_0000000000d6);
const ALICE_MAIL_ATTACHMENT: Uuid = Uuid::from_u128(0xa5000000_0000_0000_0000_0000000000d7);
const ALICE_TASK: Uuid = Uuid::from_u128(0xa5000000_0000_0000_0000_0000000001d2);
const BOB_CHAT: Uuid = Uuid::from_u128(0xa5000000_0000_0000_0000_0000000000c1);
const BOB_FOLDER: Uuid = Uuid::from_u128(0xa5000000_0000_0000_0000_0000000000e1);
const BOB_FOLDER_DOCUMENT: Uuid = Uuid::from_u128(0xa5000000_0000_0000_0000_0000000001d1);
const BOB_FOLDER_CHAT: Uuid = Uuid::from_u128(0xa5000000_0000_0000_0000_0000000001c1);
const BOB_SUB_FOLDER: Uuid = Uuid::from_u128(0xa5000000_0000_0000_0000_0000000001e1);
const CAROL_FOLDER: Uuid = Uuid::from_u128(0xa5000000_0000_0000_0000_0000000001e9);
const CAROL_FOLDER_DOCUMENT: Uuid = Uuid::from_u128(0xa5000000_0000_0000_0000_0000000001d9);
const ALICE_ROW: Uuid = Uuid::from_u128(0xa5000000_0000_0000_0000_0000000000b5);
const CAROL_ROW: Uuid = Uuid::from_u128(0xa5000000_0000_0000_0000_0000000000b6);
const ALICE_SESSION: Uuid = Uuid::from_u128(0xa5000000_0000_0000_0000_000000000071);
const ALICE_CALL_SESSION: Uuid = Uuid::from_u128(0xa5000000_0000_0000_0000_000000000072);
const ALICE_DIRECT_SESSION: Uuid = Uuid::from_u128(0xa5000000_0000_0000_0000_000000000073);
const ALICE_DOCUMENT_SESSION: Uuid = Uuid::from_u128(0xa5000000_0000_0000_0000_000000000079);
const BOB_INITIATIVE: Uuid = Uuid::from_u128(0xa5000000_0000_0000_0000_000000000101);
const CAROL_INITIATIVE: Uuid = Uuid::from_u128(0xa5000000_0000_0000_0000_000000000102);

/// Everything of team A's the rule gives its listed seat in the document,
/// chat and folder list. Not a member's AI chat, not the mail attachment, and
/// nothing an owner outside the team holds.
const TEAM_A_LIST: [Uuid; 6] = [
    ALICE_PRIVATE,
    TEAM_A_OWNS,
    ALICE_TASK,
    BOB_FOLDER_DOCUMENT,
    BOB_FOLDER,
    BOB_SUB_FOLDER,
];

fn user(id: &'static str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str(id).unwrap()
}

/// The repository as the service wires it: seats may list what their team owns.
fn repo(pool: &PgPool) -> PgSoupRepo {
    PgSoupRepo::new(ReadOnlyPool(pool.clone())).with_support_full_access(pool.clone())
}

/// The repository before support full access existed.
fn repo_without_support(pool: &PgPool) -> PgSoupRepo {
    PgSoupRepo::new(ReadOnlyPool(pool.clone()))
}

fn ids(items: &[SoupItem<()>]) -> BTreeSet<Uuid> {
    items.iter().map(|item| item.id()).collect()
}

fn set<const N: usize>(ids: [Uuid; N]) -> BTreeSet<Uuid> {
    ids.into_iter().collect()
}

fn whole_list(viewer: &'static str) -> SimpleSortRequest<'static> {
    SimpleSortRequest {
        limit: 100,
        cursor: SimpleSortQuery::NoFilter(Query::Sort(SimpleSortMethod::UpdatedAt, ())),
        user_id: user(viewer),
    }
}

fn filtered(viewer: &'static str, filter: EntityFilterAst) -> SimpleSortRequest<'static> {
    SimpleSortRequest {
        limit: 100,
        cursor: SimpleSortQuery::ItemsFilter(Query::Sort(SimpleSortMethod::UpdatedAt, filter)),
        user_id: user(viewer),
    }
}

/// What the browser sends for a folder's contents.
fn contents_of(folder: Uuid) -> EntityFilterAst {
    EntityFilterAst {
        document_filter: Some(Arc::new(Expr::val(DocumentLiteral::ProjectId(folder)))),
        chat_filter: Some(Arc::new(Expr::val(ChatLiteral::ProjectId(folder)))),
        project_filter: Some(Arc::new(Expr::val(ProjectLiteral::ProjectId(folder)))),
        calendar_event_filter: Some(Arc::new(Expr::val(CalendarEventLiteral::Id(Uuid::nil())))),
        ..EntityFilterAst::default()
    }
}

/// Rules out documents, chats, folders and events, so one opted-in kind remains.
fn no_items() -> EntityFilterAst {
    EntityFilterAst {
        document_filter: Some(Arc::new(Expr::val(DocumentLiteral::Id(Uuid::nil())))),
        chat_filter: Some(Arc::new(Expr::val(ChatLiteral::Importance(false)))),
        project_filter: Some(Arc::new(Expr::val(ProjectLiteral::Importance(false)))),
        calendar_event_filter: Some(Arc::new(Expr::val(CalendarEventLiteral::Id(Uuid::nil())))),
        ..EntityFilterAst::default()
    }
}

async fn audited_kinds(pool: &PgPool, viewer: &str) -> anyhow::Result<Vec<String>> {
    Ok(sqlx::query_scalar!(
        "SELECT entity_type FROM amalgament_support_access_audit
         WHERE macro_user_id = $1 AND action = 'list' ORDER BY entity_type",
        viewer,
    )
    .fetch_all(pool)
    .await?)
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(
        path = "../../../../../entity_access/fixtures",
        scripts("support_full_access")
    ),
    fixtures(path = "../../../../fixtures", scripts("support_full_access_lists"))
)]
async fn a_listed_seat_sees_the_contents_of_a_private_folder_of_its_team(
    pool: PgPool,
) -> anyhow::Result<()> {
    let repo = repo(&pool);
    // Everything in it but Bob's AI chat, which only Bob lists.
    let contents = set([BOB_FOLDER_DOCUMENT, BOB_SUB_FOLDER]);

    let seat = repo
        .expanded_generic_cursor_soup(filtered(LISTED_SEAT, contents_of(BOB_FOLDER)))
        .await?;
    assert_eq!(ids(&seat), contents);
    let owner = repo
        .expanded_generic_cursor_soup(filtered(BOB, contents_of(BOB_FOLDER)))
        .await?;
    assert_eq!(
        ids(&owner),
        set([BOB_FOLDER_DOCUMENT, BOB_FOLDER_CHAT, BOB_SUB_FOLDER])
    );

    // An ordinary member, a seat that is not listed staff and another team's
    // listed seat see none of it; nor does the seat see into the other team.
    for viewer in [ALICE, UNLISTED_SEAT, OTHER_TEAM_SEAT] {
        let items = repo
            .expanded_generic_cursor_soup(filtered(viewer, contents_of(BOB_FOLDER)))
            .await?;
        assert_eq!(ids(&items), set([]), "{viewer}");
    }
    let other_team = repo
        .expanded_generic_cursor_soup(filtered(LISTED_SEAT, contents_of(CAROL_FOLDER)))
        .await?;
    assert_eq!(ids(&other_team), set([]));

    assert_eq!(
        audited_kinds(&pool, LISTED_SEAT).await?,
        ["document", "project"]
    );
    for viewer in [ALICE, BOB, UNLISTED_SEAT] {
        assert!(audited_kinds(&pool, viewer).await?.is_empty(), "{viewer}");
    }
    Ok(())
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(
        path = "../../../../../entity_access/fixtures",
        scripts("support_full_access")
    ),
    fixtures(path = "../../../../fixtures", scripts("support_full_access_lists"))
)]
async fn a_listed_seat_sees_its_teams_private_items_in_the_main_list(
    pool: PgPool,
) -> anyhow::Result<()> {
    let repo = repo(&pool);
    let before = repo_without_support(&pool);

    let expanded = repo
        .expanded_generic_cursor_soup(whole_list(LISTED_SEAT))
        .await?;
    assert_eq!(ids(&expanded), set(TEAM_A_LIST));
    let unexpanded = repo
        .unexpanded_generic_cursor_soup(whole_list(LISTED_SEAT))
        .await?;
    assert_eq!(ids(&unexpanded), set(TEAM_A_LIST));

    // Without the rule the seat sees only what the team was granted.
    let ordinary = before
        .expanded_generic_cursor_soup(whole_list(LISTED_SEAT))
        .await?;
    assert_eq!(ids(&ordinary), set([TEAM_A_OWNS]));

    // Everyone else lists exactly what they listed before.
    for viewer in [ALICE, BOB, UNLISTED_SEAT] {
        assert_eq!(
            ids(&repo
                .expanded_generic_cursor_soup(whole_list(viewer))
                .await?),
            ids(&before
                .expanded_generic_cursor_soup(whole_list(viewer))
                .await?),
            "{viewer} expanded"
        );
        assert_eq!(
            ids(&repo
                .unexpanded_generic_cursor_soup(whole_list(viewer))
                .await?),
            ids(&before
                .unexpanded_generic_cursor_soup(whole_list(viewer))
                .await?),
            "{viewer} unexpanded"
        );
    }
    let alice = repo.expanded_generic_cursor_soup(whole_list(ALICE)).await?;
    assert_eq!(
        ids(&alice),
        set([
            ALICE_PRIVATE,
            CAROL_SHARES_WITH_ALICE,
            ALICE_AND_CAROL_OWN,
            TEAM_A_OWNS,
            ALICE_MAIL_ATTACHMENT,
            ALICE_TASK,
        ])
    );
    let unlisted = repo
        .expanded_generic_cursor_soup(whole_list(UNLISTED_SEAT))
        .await?;
    assert_eq!(ids(&unlisted), set([TEAM_A_OWNS]));
    Ok(())
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(
        path = "../../../../../entity_access/fixtures",
        scripts("support_full_access")
    ),
    fixtures(path = "../../../../fixtures", scripts("support_full_access_lists"))
)]
async fn a_listed_seat_loads_its_teams_items_by_id(pool: PgPool) -> anyhow::Result<()> {
    let repo = repo(&pool);
    let before = repo_without_support(&pool);
    let entities = [
        EntityType::Document.with_entity_string(ALICE_PRIVATE.to_string()),
        EntityType::Document.with_entity_string(CAROL_PRIVATE.to_string()),
        EntityType::Document.with_entity_string(ALICE_MAIL_ATTACHMENT.to_string()),
        EntityType::Document.with_entity_string(CAROL_FOLDER_DOCUMENT.to_string()),
        EntityType::Chat.with_entity_string(BOB_CHAT.to_string()),
        EntityType::Project.with_entity_string(BOB_FOLDER.to_string()),
        EntityType::Project.with_entity_string(CAROL_FOLDER.to_string()),
        EntityType::AgentSession.with_entity_string(ALICE_SESSION.to_string()),
        EntityType::AgentSession.with_entity_string(ALICE_CALL_SESSION.to_string()),
        EntityType::AgentSession.with_entity_string(ALICE_DIRECT_SESSION.to_string()),
        EntityType::Initiative.with_entity_string(BOB_INITIATIVE.to_string()),
        EntityType::Initiative.with_entity_string(CAROL_INITIATIVE.to_string()),
        EntityType::DatabaseRow.with_entity_string(ALICE_ROW.to_string()),
        EntityType::DatabaseRow.with_entity_string(CAROL_ROW.to_string()),
    ];
    let request = |viewer: &'static str| AdvancedSortParams {
        entities: &entities,
        user_id: user(viewer),
    };

    // Never a member's AI chat or agent session, even named by id.
    let unexpanded = repo.unexpanded_soup_by_ids(request(LISTED_SEAT)).await?;
    assert_eq!(
        ids(&unexpanded),
        set([ALICE_PRIVATE, BOB_FOLDER, BOB_INITIATIVE, ALICE_ROW])
    );
    // The expanded query never returns folders.
    let expanded = repo.expanded_soup_by_ids(request(LISTED_SEAT)).await?;
    assert_eq!(
        ids(&expanded),
        set([ALICE_PRIVATE, BOB_INITIATIVE, ALICE_ROW])
    );

    assert_eq!(
        ids(&before.unexpanded_soup_by_ids(request(LISTED_SEAT)).await?),
        set([])
    );
    for viewer in [ALICE, BOB, UNLISTED_SEAT] {
        assert_eq!(
            ids(&repo.unexpanded_soup_by_ids(request(viewer)).await?),
            ids(&before.unexpanded_soup_by_ids(request(viewer)).await?),
            "{viewer} unexpanded"
        );
        assert_eq!(
            ids(&repo.expanded_soup_by_ids(request(viewer)).await?),
            ids(&before.expanded_soup_by_ids(request(viewer)).await?),
            "{viewer} expanded"
        );
    }
    assert_eq!(
        ids(&repo.unexpanded_soup_by_ids(request(UNLISTED_SEAT)).await?),
        set([])
    );
    // The other team's listed seat loads its own team's items and none of these.
    assert_eq!(
        ids(&repo
            .unexpanded_soup_by_ids(request(OTHER_TEAM_SEAT))
            .await?),
        set([
            CAROL_PRIVATE,
            CAROL_FOLDER_DOCUMENT,
            CAROL_FOLDER,
            CAROL_INITIATIVE,
            CAROL_ROW,
        ])
    );
    assert_eq!(
        audited_kinds(&pool, LISTED_SEAT).await?,
        ["database", "document", "initiative", "project"]
    );
    Ok(())
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(
        path = "../../../../../entity_access/fixtures",
        scripts("support_full_access")
    ),
    fixtures(path = "../../../../fixtures", scripts("support_full_access_lists"))
)]
async fn a_listed_seat_lists_its_teams_rows_and_initiatives_but_no_sessions(
    pool: PgPool,
) -> anyhow::Result<()> {
    let repo = repo(&pool);
    let sessions = || EntityFilterAst {
        agent_session_filter: Some(Arc::new(Expr::val(AgentSessionLiteral::Include))),
        ..no_items()
    };
    let rows = || EntityFilterAst {
        database_row_filter: Some(Arc::new(Expr::val(DatabaseRowLiteral::Include))),
        ..no_items()
    };
    let initiatives = || EntityFilterAst {
        initiative_filter: Some(Arc::new(Expr::val(InitiativeLiteral::Include))),
        ..no_items()
    };

    // An agent session is its person's private AI chat: the seat lists none
    // of Alice's, not even the one started on her document.
    let seat_sessions = repo
        .expanded_generic_cursor_soup(filtered(LISTED_SEAT, sessions()))
        .await?;
    assert_eq!(ids(&seat_sessions), set([]));
    let owner_sessions = repo
        .expanded_generic_cursor_soup(filtered(ALICE, sessions()))
        .await?;
    // Their owner still lists them all.
    assert!(ids(&owner_sessions).is_superset(&set([
        ALICE_SESSION,
        ALICE_CALL_SESSION,
        ALICE_DIRECT_SESSION,
        ALICE_DOCUMENT_SESSION
    ])));

    let seat_rows = repo
        .expanded_generic_cursor_soup(filtered(LISTED_SEAT, rows()))
        .await?;
    assert_eq!(ids(&seat_rows), set([ALICE_ROW]));

    let seat_initiatives = repo
        .expanded_generic_cursor_soup(filtered(LISTED_SEAT, initiatives()))
        .await?;
    assert_eq!(ids(&seat_initiatives), set([BOB_INITIATIVE]));

    // A seat that is not listed staff gets none of it, and the other team's
    // listed seat only its own team's.
    for filter in [sessions(), rows(), initiatives()] {
        let items = repo
            .expanded_generic_cursor_soup(filtered(UNLISTED_SEAT, filter))
            .await?;
        assert_eq!(ids(&items), set([]));
    }
    let other_team_rows = repo
        .expanded_generic_cursor_soup(filtered(OTHER_TEAM_SEAT, rows()))
        .await?;
    assert_eq!(ids(&other_team_rows), set([CAROL_ROW]));
    let other_team_initiatives = repo
        .expanded_generic_cursor_soup(filtered(OTHER_TEAM_SEAT, initiatives()))
        .await?;
    assert_eq!(ids(&other_team_initiatives), set([CAROL_INITIATIVE]));
    let other_team_sessions = repo
        .expanded_generic_cursor_soup(filtered(OTHER_TEAM_SEAT, sessions()))
        .await?;
    assert_eq!(ids(&other_team_sessions), set([]));
    Ok(())
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(
        path = "../../../../../entity_access/fixtures",
        scripts("support_full_access")
    ),
    fixtures(path = "../../../../fixtures", scripts("support_full_access_lists"))
)]
async fn a_listed_seat_sees_its_teams_items_grouped_touched_and_assigned(
    pool: PgPool,
) -> anyhow::Result<()> {
    let repo = repo(&pool);
    let grouped = |viewer: &'static str| GroupedSortRequest {
        limit: 100,
        cursor: Query::Sort(
            SimpleSortMethod::UpdatedAt.into(),
            EntityFilterAst::default(),
        ),
        user_id: user(viewer),
        grouping: GroupingConfig {
            field: GroupByField::EntityType,
            group_key: None,
            per_group_limit: None,
        },
    };
    let seat_grouped: BTreeSet<Uuid> = repo
        .expanded_grouped_cursor_soup(grouped(LISTED_SEAT))
        .await?
        .map(|grouped| grouped.item.id())
        .collect();
    assert_eq!(seat_grouped, set(TEAM_A_LIST));
    let unlisted_grouped: BTreeSet<Uuid> = repo
        .expanded_grouped_cursor_soup(grouped(UNLISTED_SEAT))
        .await?
        .map(|grouped| grouped.item.id())
        .collect();
    assert_eq!(unlisted_grouped, set([TEAM_A_OWNS]));

    // The seat edited one document of each team; only its own team's lists.
    let seat = Reader::support_seat(&pool, &pool);
    let touched_request = || crate::domain::models::TouchedSoupRequest {
        user_id: user(LISTED_SEAT),
        limit: 50,
        after: None,
        filter: None,
        link_ids: &[],
    };
    let touched_as_seat = touched::touched_soup_page(seat, touched_request()).await?;
    assert_eq!(
        touched_as_seat
            .iter()
            .map(|touched| touched.entity.entity_id.to_string())
            .collect::<Vec<_>>(),
        [ALICE_PRIVATE.to_string()]
    );
    let touched_ordinarily = touched::touched_soup_page(&pool, touched_request()).await?;
    assert!(touched_ordinarily.is_empty());

    let tasks_as_seat = open_tasks::open_tasks(seat, user(LISTED_SEAT), 10).await?;
    assert_eq!(
        tasks_as_seat
            .iter()
            .map(|task| task.name.as_str())
            .collect::<Vec<_>>(),
        ["Alice task for the seat"]
    );
    let tasks_ordinarily = open_tasks::open_tasks(&pool, user(LISTED_SEAT), 10).await?;
    assert!(tasks_ordinarily.is_empty());
    Ok(())
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(
        path = "../../../../../entity_access/fixtures",
        scripts("support_full_access")
    ),
    fixtures(path = "../../../../fixtures", scripts("support_full_access_lists"))
)]
async fn only_a_listed_seat_ever_runs_a_widened_query(pool: PgPool) -> anyhow::Result<()> {
    let repo = repo(&pool);
    let sql = "\n    WITH user_source_ids AS (SELECT $1) SELECT 'document' FROM user_source_ids";

    // Ordinary viewers, and a seat the platform has not confirmed, get no
    // other text than the query's own, whatever kinds it lists.
    for viewer in [ALICE, BOB, UNLISTED_SEAT] {
        let reader = repo.reader(&user(viewer)).await?;
        assert_eq!(
            reader.widened(viewer, sql, &[kind::DOCUMENT]).await?,
            None,
            "{viewer}"
        );
    }
    // Nor does anyone when the repository was not given a pool to record on.
    let before = repo_without_support(&pool);
    let reader = before.reader(&user(LISTED_SEAT)).await?;
    assert_eq!(
        reader.widened(LISTED_SEAT, sql, &[kind::DOCUMENT]).await?,
        None
    );

    // The seat's text is the query's own behind the rule's grants.
    let reader = repo.reader(&user(LISTED_SEAT)).await?;
    let widened = reader
        .widened(LISTED_SEAT, sql, &[kind::DOCUMENT])
        .await?
        .expect("a listed seat's query is widened");
    assert!(widened.starts_with("WITH support_full_access_grants AS MATERIALIZED ("));
    assert!(widened.contains("support_full_access_entities($1, listed.kind)"));
    assert!(
        widened
            .ends_with("), user_source_ids AS (SELECT $1) SELECT 'document' FROM user_source_ids")
    );
    assert_eq!(reader.widened(LISTED_SEAT, sql, &[]).await?, None);
    assert!(
        reader
            .widened(LISTED_SEAT, "SELECT 1", &[kind::DOCUMENT])
            .await
            .is_err()
    );
    Ok(())
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(
        path = "../../../../../entity_access/fixtures",
        scripts("support_full_access")
    ),
    fixtures(path = "../../../../fixtures", scripts("support_full_access_lists"))
)]
async fn a_team_that_turned_support_access_off_lists_ordinarily(
    pool: PgPool,
) -> anyhow::Result<()> {
    sqlx::query!(
        "UPDATE team SET support_full_access = FALSE
         WHERE id = 'a5000000-0000-0000-0000-00000000000a'"
    )
    .execute(&pool)
    .await?;
    // Even a reader that still believes the viewer is a seat.
    let seat = Reader::support_seat(&pool, &pool);
    assert_eq!(
        seat.widened(
            LISTED_SEAT,
            "WITH user_source_ids AS (SELECT $1) SELECT 1",
            &[kind::DOCUMENT]
        )
        .await?,
        None
    );
    let items = expanded_dynamic_cursor_soup(
        seat,
        ExpandedDynamicCursorArgs {
            user_id: user(LISTED_SEAT),
            limit: 100,
            cursor: Query::Sort(
                SimpleSortMethod::UpdatedAt.into(),
                EntityFilterAst::default(),
            ),
            exclude_frecency: false,
        },
    )
    .await?;
    assert_eq!(ids(&items), set([TEAM_A_OWNS]));
    assert!(audited_kinds(&pool, LISTED_SEAT).await?.is_empty());
    Ok(())
}
