//! Query kinds and access, against a migrated database through the real Soup
//! repository. The fixture names each record for who may see it.

use std::collections::BTreeSet;

use call::domain::ports::NoOpCallRecordQueryService;
use channels::domain::list_service::ChannelListServiceImpl;
use channels::outbound::pg_channels_repo::PgChannelsRepo;
use crm::domain::service::NoOpCrmService;
use email::domain::models::{EmailErr, EnrichedEmailThreadPreview, GetEmailsRequest};
use email::domain::ports::EmailPreviewServiceReadOnly;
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
use soup::domain::ports::SoupService;
use soup::domain::service::SoupImpl;
use soup::outbound::pg_soup_repo::PgSoupRepo;
use sqlx::PgPool;
use uuid::{Uuid, uuid};

use super::*;
use crate::domain::models::{PropertyFilter, PropertyMatch, QueryFilters};

const TEAM_A: Uuid = uuid!("a0000000-0000-0000-0000-00000000000a");
const TEAM_B: Uuid = uuid!("b0000000-0000-0000-0000-00000000000b");
const STATUS: Uuid = uuid!("00000001-0000-0000-0000-000000000002");
const COMPLETED: Uuid = uuid!("00000001-0000-0000-0002-000000000004");
const IN_PROGRESS: Uuid = uuid!("00000001-0000-0000-0002-000000000002");
const DEALS_A: Uuid = uuid!("7a000000-0000-0000-0000-00000000000a");
const DEALS_B: Uuid = uuid!("7a000000-0000-0000-0000-00000000000b");
const AMOUNT_A: Uuid = uuid!("9a000000-0000-0000-0000-0000000000a1");
const STAGE_A: Uuid = uuid!("9a000000-0000-0000-0000-0000000000a2");
const WON: &str = "0a000000-0000-0000-0000-000000000002";
const LEAD: &str = "0a000000-0000-0000-0000-000000000001";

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

fn service(pool: &PgPool) -> WorkspaceQueryImpl<impl SoupService> {
    WorkspaceQueryImpl::new(SoupImpl::new(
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
    ))
}

fn viewer(user: &str, team: Uuid) -> Viewer {
    Viewer {
        user_id: MacroUserIdStr::parse_from_str(user).unwrap().into_owned(),
        team_id: Some(team),
    }
}

fn alice() -> Viewer {
    viewer("macro|alice@test.com", TEAM_A)
}

fn spec(source: RecordSource, filters: QueryFilters, query: QueryKind) -> QuerySpec {
    QuerySpec {
        source,
        filters,
        query,
    }
}

fn titles(records: &[RecordRef]) -> BTreeSet<String> {
    records.iter().map(|record| record.title.clone()).collect()
}

fn number_of(result: &QueryResult) -> f64 {
    match result.value {
        QueryValue::Number { value } => value,
        ref other => panic!("expected a number, got {other:?}"),
    }
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/workspace.sql")
)]
async fn count_reads_only_what_the_viewer_may_open(pool: PgPool) {
    let result = service(&pool)
        .run(
            &alice(),
            &spec(
                RecordSource::Tasks,
                QueryFilters::default(),
                QueryKind::Count,
            ),
        )
        .await
        .unwrap();

    assert_eq!(number_of(&result), 3.0);
    assert_eq!(
        titles(&result.records),
        BTreeSet::from([
            "alice task".to_owned(),
            "alice old task".to_owned(),
            "team A task".to_owned(),
        ])
    );
    assert_eq!(result.total_records, 3);
    assert!(result.complete);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/workspace.sql")
)]
async fn the_same_query_never_crosses_into_another_team(pool: PgPool) {
    let service = service(&pool);
    let count = spec(
        RecordSource::Tasks,
        QueryFilters::default(),
        QueryKind::Count,
    );

    let carol = service
        .run(&viewer("macro|carol@test.com", TEAM_B), &count)
        .await
        .unwrap();
    let bob = service
        .run(&viewer("macro|bob@test.com", TEAM_A), &count)
        .await
        .unwrap();

    assert_eq!(
        titles(&carol.records),
        BTreeSet::from(["carol private task".to_owned(), "team B task".to_owned()])
    );
    assert_eq!(carol.dependencies.team_id, Some(TEAM_B));
    // Bob reads the team task and his own, never Alice's private ones.
    assert_eq!(
        titles(&bob.records),
        BTreeSet::from(["team A task".to_owned(), "bob private task".to_owned()])
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/workspace.sql")
)]
async fn group_count_counts_each_status_over_accessible_tasks(pool: PgPool) {
    let result = service(&pool)
        .run(
            &alice(),
            &spec(
                RecordSource::Tasks,
                QueryFilters::default(),
                QueryKind::GroupCount {
                    property_id: STATUS,
                },
            ),
        )
        .await
        .unwrap();

    let QueryValue::Groups { groups } = result.value else {
        panic!("expected groups");
    };
    let counts: Vec<(Option<String>, u64)> = groups
        .iter()
        .map(|group| (group.key.clone(), group.count))
        .collect();
    // Carol's three Completed tasks and Bob's private one are not counted.
    assert_eq!(
        counts,
        vec![
            (Some(IN_PROGRESS.to_string()), 2),
            (Some(COMPLETED.to_string()), 1),
        ]
    );
    assert_eq!(
        titles(&groups[1].records),
        BTreeSet::from(["team A task".to_owned()])
    );
    assert_eq!(result.dependencies.property_ids, vec![STATUS]);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/workspace.sql")
)]
async fn filters_combine_property_assignee_and_date(pool: PgPool) {
    let service = service(&pool);
    let in_progress = QueryFilters {
        properties: vec![PropertyFilter {
            property_id: STATUS,
            values: vec![PropertyMatch::Option(IN_PROGRESS)],
        }],
        ..QueryFilters::default()
    };
    let mine = QueryFilters {
        assigned_to_me: true,
        ..QueryFilters::default()
    };
    let recent = QueryFilters {
        updated_within_days: Some(7),
        ..QueryFilters::default()
    };

    let by_status = service
        .run(
            &alice(),
            &spec(RecordSource::Tasks, in_progress, QueryKind::Count),
        )
        .await
        .unwrap();
    let assigned = service
        .run(&alice(), &spec(RecordSource::Tasks, mine, QueryKind::Count))
        .await
        .unwrap();
    let updated = service
        .run(
            &alice(),
            &spec(RecordSource::Tasks, recent, QueryKind::Count),
        )
        .await
        .unwrap();

    assert_eq!(
        titles(&by_status.records),
        BTreeSet::from(["alice task".to_owned(), "alice old task".to_owned()])
    );
    assert_eq!(
        titles(&assigned.records),
        BTreeSet::from(["alice task".to_owned(), "alice old task".to_owned()])
    );
    assert_eq!(
        titles(&updated.records),
        BTreeSet::from(["alice task".to_owned(), "team A task".to_owned()])
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/workspace.sql")
)]
async fn list_returns_the_newest_rows_up_to_the_limit(pool: PgPool) {
    let result = service(&pool)
        .run(
            &alice(),
            &spec(
                RecordSource::Tasks,
                QueryFilters::default(),
                QueryKind::List {
                    limit: 2,
                    sort: ListSort::RecentlyUpdated,
                },
            ),
        )
        .await
        .unwrap();

    let QueryValue::Rows { rows } = result.value else {
        panic!("expected rows");
    };
    let names: Vec<&str> = rows.iter().map(|row| row.record.title.as_str()).collect();
    assert_eq!(names, vec!["alice task", "team A task"]);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/workspace.sql")
)]
async fn documents_exclude_tasks(pool: PgPool) {
    let result = service(&pool)
        .run(
            &alice(),
            &spec(
                RecordSource::Documents,
                QueryFilters::default(),
                QueryKind::Count,
            ),
        )
        .await
        .unwrap();

    assert_eq!(
        titles(&result.records),
        BTreeSet::from(["alice notes".to_owned()])
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/workspace.sql")
)]
async fn sum_adds_a_number_column_over_rows_the_viewer_may_read(pool: PgPool) {
    let service = service(&pool);
    let sum = |table_id| {
        spec(
            RecordSource::DatabaseRows { table_id },
            QueryFilters::default(),
            QueryKind::Sum {
                property_id: AMOUNT_A,
            },
        )
    };

    let bob = service
        .run(&viewer("macro|bob@test.com", TEAM_A), &sum(DEALS_A))
        .await
        .unwrap();
    // Carol's table is not Bob's to read: nothing, not her 9999.
    let bob_reads_team_b = service
        .run(&viewer("macro|bob@test.com", TEAM_A), &sum(DEALS_B))
        .await
        .unwrap();

    let bob_counts_team_b = service
        .run(
            &viewer("macro|bob@test.com", TEAM_A),
            &spec(
                RecordSource::DatabaseRows { table_id: DEALS_B },
                QueryFilters::default(),
                QueryKind::Count,
            ),
        )
        .await
        .unwrap();

    assert_eq!(number_of(&bob), 350.5);
    assert_eq!(number_of(&bob_counts_team_b), 0.0);
    assert_eq!(bob.total_records, 2);
    assert_eq!(bob.dependencies.table_ids, vec![DEALS_A]);
    assert_eq!(number_of(&bob_reads_team_b), 0.0);
    assert!(bob_reads_team_b.records.is_empty());
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/workspace.sql")
)]
async fn group_count_bins_rows_by_stage(pool: PgPool) {
    let result = service(&pool)
        .run(
            &alice(),
            &spec(
                RecordSource::DatabaseRows { table_id: DEALS_A },
                QueryFilters::default(),
                QueryKind::GroupCount {
                    property_id: STAGE_A,
                },
            ),
        )
        .await
        .unwrap();

    let QueryValue::Groups { groups } = result.value else {
        panic!("expected groups");
    };
    let counts: Vec<(Option<String>, u64)> = groups
        .into_iter()
        .map(|group| (group.key, group.count))
        .collect();
    assert_eq!(
        counts,
        vec![(Some(WON.to_owned()), 2), (Some(LEAD.to_owned()), 1)]
    );
}

#[tokio::test]
async fn a_spec_out_of_range_is_refused_before_reading() {
    let assigned_documents = spec(
        RecordSource::Documents,
        QueryFilters {
            assigned_to_me: true,
            ..QueryFilters::default()
        },
        QueryKind::Count,
    );
    let huge_list = spec(
        RecordSource::Tasks,
        QueryFilters::default(),
        QueryKind::List {
            limit: 200,
            sort: ListSort::RecentlyUpdated,
        },
    );

    assert!(matches!(
        validate(&assigned_documents),
        Err(QueryError::Invalid(_))
    ));
    assert!(matches!(validate(&huge_list), Err(QueryError::Invalid(_))));
}
