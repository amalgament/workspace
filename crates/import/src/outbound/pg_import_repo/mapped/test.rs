use std::collections::BTreeMap;

use macro_db_migrator::MACRO_DB_MIGRATIONS;
use sqlx::PgPool;

use super::*;
use crate::domain::models::mapped::{
    FieldMapping, FieldType, MappedPlan, MappedTarget, Mapping, ResourceMapping,
};

const LEASE: Duration = Duration::from_secs(300);

fn user() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from("macro|owner@example.com".to_owned()).unwrap()
}

fn run(toolkit: &str) -> MappedRun {
    MappedRun {
        id: Uuid::now_v7(),
        user_id: user().as_ref().to_owned(),
        toolkit: toolkit.to_owned(),
        status: MappedRunStatus::Proposed,
        plan: MappedPlan {
            mapping: Mapping { resources: vec![] },
            paging: BTreeMap::new(),
        },
        estimate: vec![],
        progress: vec![],
        review_id: None,
        root_folder_id: None,
        error: None,
        updated_at: Utc::now(),
    }
}

async fn copying(pool: &PgPool, repo: &PgImportRepo, run: &MappedRun, owner: Uuid) {
    repo.insert_proposed(run).await.unwrap();
    sqlx::query!(
        "UPDATE import_mapped_run SET status = 'copying', lease_owner = $2,
             lease_expires_at = NOW() + INTERVAL '5 minutes'
         WHERE id = $1",
        run.id,
        owner,
    )
    .execute(pool)
    .await
    .unwrap();
}

fn record(key: &str) -> MappedLedgerRecord {
    MappedLedgerRecord {
        foreign_id: format!("APP_LIST:{key}"),
        entity_id: format!("entity-{key}"),
        entity_type: "task".into(),
        label: key.into(),
        team_account: None,
    }
}

/// Progress and its ledger rows land together; a page saved twice keeps
/// each record once, and only the lease holder may save.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn saves_progress_and_ledger_rows_once(pool: PgPool) {
    let repo = PgImportRepo::new(pool.clone());
    let owner = Uuid::now_v7();
    let run = run("someapp");
    copying(&pool, &repo, &run, owner).await;
    let progress = vec![ResourceProgress {
        tool: "APP_LIST".into(),
        copied: 2,
        ..ResourceProgress::default()
    }];

    assert!(
        repo.save_progress(
            run.id,
            owner,
            LEASE,
            &progress,
            None,
            &[record("a"), record("b")]
        )
        .await
        .unwrap()
    );
    assert!(
        repo.save_progress(run.id, owner, LEASE, &progress, None, &[record("a")])
            .await
            .unwrap()
    );
    assert!(
        !repo
            .save_progress(
                run.id,
                Uuid::now_v7(),
                LEASE,
                &progress,
                None,
                &[record("c")]
            )
            .await
            .unwrap()
    );

    let imported = repo
        .imported(
            &user(),
            "composio:someapp",
            &[
                "APP_LIST:a".into(),
                "APP_LIST:b".into(),
                "APP_LIST:c".into(),
            ],
            None,
        )
        .await
        .unwrap();
    assert_eq!(imported.len(), 2);
    assert_eq!(
        imported["APP_LIST:a"],
        LedgerState::Imported("entity-a".into())
    );
    let stored = repo.get(&user(), run.id).await.unwrap().unwrap();
    assert_eq!(stored.progress, progress);

    // A cancelled run takes no more pages.
    assert!(repo.cancel(&user(), run.id).await.unwrap());
    assert!(
        !repo
            .save_progress(run.id, owner, LEASE, &progress, None, &[record("d")])
            .await
            .unwrap()
    );
}

/// One copy per app at a time.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_second_copy_of_the_same_app_is_busy(pool: PgPool) {
    let repo = PgImportRepo::new(pool.clone());
    let first = run("someapp");
    copying(&pool, &repo, &first, Uuid::now_v7()).await;
    let second = run("someapp");
    repo.insert_proposed(&second).await.unwrap();
    // The review row belongs to the harness; tie it without one by hand.
    sqlx::query!("ALTER TABLE import_mapped_run DROP CONSTRAINT import_mapped_run_review_id_fkey")
        .execute(&pool)
        .await
        .unwrap();
    let review = Uuid::now_v7();
    assert!(
        repo.attach_review(&user(), second.id, review)
            .await
            .unwrap()
    );
    assert!(
        !repo
            .attach_review(&user(), second.id, Uuid::now_v7())
            .await
            .unwrap()
    );

    let started = repo
        .start_copy(&user(), second.id, review, Uuid::now_v7(), LEASE)
        .await
        .unwrap();
    assert_eq!(started, StartCopy::Busy);
    let wrong_review = repo
        .start_copy(&user(), second.id, Uuid::now_v7(), Uuid::now_v7(), LEASE)
        .await
        .unwrap();
    assert_eq!(wrong_review, StartCopy::NotProposed);
}

/// A lapsed lease is adopted; past the adoption limit the run fails.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn adopts_lapsed_copies_until_the_limit(pool: PgPool) {
    let repo = PgImportRepo::new(pool.clone());
    let run = run("someapp");
    copying(&pool, &repo, &run, Uuid::now_v7()).await;
    let lapse = || async {
        sqlx::query!(
            "UPDATE import_mapped_run SET lease_expires_at = NOW() - INTERVAL '1 second' WHERE id = $1",
            run.id
        )
        .execute(&pool)
        .await
        .unwrap();
    };

    assert!(
        repo.adopt_stalled(Uuid::now_v7(), LEASE, None, 10)
            .await
            .unwrap()
            .is_empty()
    );
    for _ in 0..MAX_ADOPTIONS {
        lapse().await;
        let adopted = repo
            .adopt_stalled(Uuid::now_v7(), LEASE, Some(&user()), 10)
            .await
            .unwrap();
        assert_eq!(adopted.len(), 1);
    }
    lapse().await;
    assert!(
        repo.adopt_stalled(Uuid::now_v7(), LEASE, None, 10)
            .await
            .unwrap()
            .is_empty()
    );
    let failed = repo.get(&user(), run.id).await.unwrap().unwrap();
    assert_eq!(failed.status, MappedRunStatus::Failed);
}

/// The approved plan cannot be changed once proposed; progress can.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn the_plan_cannot_change_after_proposal(pool: PgPool) {
    let repo = PgImportRepo::new(pool.clone());
    let run = run("someapp");
    repo.insert_proposed(&run).await.unwrap();

    let changed = sqlx::query!(
        "UPDATE import_mapped_run SET plan = '{}'::jsonb WHERE id = $1",
        run.id
    )
    .execute(&pool)
    .await;
    let progressed = sqlx::query!(
        "UPDATE import_mapped_run SET progress = '[]'::jsonb, plan = plan WHERE id = $1",
        run.id
    )
    .execute(&pool)
    .await;

    assert!(changed.is_err());
    assert!(progressed.is_ok());
    let stored = repo.get(&user(), run.id).await.unwrap().unwrap();
    assert_eq!(stored.plan, run.plan);
}

/// The ledger takes `composio:<toolkit>` sources with the mapped kind, and
/// nothing else under that prefix.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn the_ledger_checks_mapped_sources(pool: PgPool) {
    let insert = |source: &'static str, kind: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query!(
                "INSERT INTO import_entity (user_id, source, kind, foreign_id, status, initiator, entity_id)
                 VALUES ('macro|owner@example.com', $1, $2, 'x', 'imported', 'mapping', 'e')",
                source,
                kind,
            )
            .execute(&pool)
            .await
        }
    };
    assert!(
        insert("composio:airtable_oauth", "mapped_record")
            .await
            .is_ok()
    );
    // The GoHighLevel CRM source, widened on its own branch, keeps working.
    assert!(insert("gohighlevel", "crm_deal").await.is_ok());
    assert!(insert("composio:Bad Slug", "mapped_record").await.is_err());
    assert!(insert("composio:airtable", "task").await.is_err());
    assert!(insert("notion", "mapped_record").await.is_err());
}

async fn member(pool: &PgPool, label: &str, team: Uuid) -> MacroUserIdStr<'static> {
    let id = Uuid::now_v7();
    let email = format!("{label}@example.com");
    let user_id = format!("macro|{email}");
    sqlx::query!(
        "INSERT INTO macro_user (id, username, email, stripe_customer_id) VALUES ($1, $2, $3, $2)",
        id,
        label,
        email,
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO \"User\" (id, email, macro_user_id) VALUES ($1, $2, $3)",
        user_id,
        email,
        id,
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO team (id, name, owner_id) VALUES ($1, 'Mapped', $2) ON CONFLICT (id) DO NOTHING",
        team,
        user_id,
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO team_user (user_id, team_id, team_role) VALUES ($1, $2, 'member')",
        user_id,
        team,
    )
    .execute(pool)
    .await
    .unwrap();
    MacroUserIdStr::try_from(user_id).unwrap()
}

/// CRM records are the team's copies: a teammate importing the same app
/// sees them, while personal records stay the importer's own.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn crm_records_are_shared_with_the_team(pool: PgPool) {
    let repo = PgImportRepo::new(pool.clone());
    let team = Uuid::now_v7();
    let first = member(&pool, "first", team).await;
    let second = member(&pool, "second", team).await;
    let owner = Uuid::now_v7();
    let mut first_run = run("someapp");
    first_run.user_id = first.as_ref().to_owned();
    copying(&pool, &repo, &first_run, owner).await;
    let deal = MappedLedgerRecord {
        team_account: Some("ca_first".into()),
        ..record("deal")
    };
    assert!(
        repo.save_progress(
            first_run.id,
            owner,
            LEASE,
            &[],
            None,
            &[deal, record("row")]
        )
        .await
        .unwrap()
    );

    let ids = ["APP_LIST:deal".to_owned(), "APP_LIST:row".to_owned()];
    let with_team = repo
        .imported(&second, "composio:someapp", &ids, Some("ca_first"))
        .await
        .unwrap();
    let personal = repo
        .imported(&second, "composio:someapp", &ids, None)
        .await
        .unwrap();

    assert_eq!(with_team.len(), 1);
    assert_eq!(
        with_team["APP_LIST:deal"],
        LedgerState::Imported("entity-deal".into())
    );
    assert!(personal.is_empty());
}

/// A pending record is reported as pending, a save turns it into the copy,
/// and only the lease holder may mark records pending.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn pending_records_become_copies(pool: PgPool) {
    let repo = PgImportRepo::new(pool.clone());
    let owner = Uuid::now_v7();
    let run = run("someapp");
    copying(&pool, &repo, &run, owner).await;
    let pending = PendingRecord {
        foreign_id: "APP_LIST:a".into(),
        label: "a".into(),
        team_account: None,
    };
    let ids = ["APP_LIST:a".to_owned()];

    assert!(
        !repo
            .mark_pending(run.id, Uuid::now_v7(), &[pending.clone()])
            .await
            .unwrap()
    );
    assert!(repo.mark_pending(run.id, owner, &[pending]).await.unwrap());
    let marked = repo
        .imported(&user(), "composio:someapp", &ids, None)
        .await
        .unwrap();
    assert!(
        repo.save_progress(run.id, owner, LEASE, &[], None, &[record("a")])
            .await
            .unwrap()
    );
    let saved = repo
        .imported(&user(), "composio:someapp", &ids, None)
        .await
        .unwrap();

    assert_eq!(marked["APP_LIST:a"], LedgerState::Pending);
    assert_eq!(
        saved["APP_LIST:a"],
        LedgerState::Imported("entity-a".into())
    );
}

/// The daily cap counts calls per person and app, and refuses past it.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn the_daily_call_cap_counts_per_connection(pool: PgPool) {
    use crate::domain::models::calls::{CallLimits, ImportCall, Purchase};
    let repo = PgImportRepo::new(pool.clone());
    let other = MacroUserIdStr::try_from("macro|other@example.com".to_owned()).unwrap();
    let paid = |toolkit| CallLimits::for_toolkit(toolkit, Purchase::Purchased);
    let call = |who: &MacroUserIdStr<'static>, toolkit: &'static str| {
        let repo = &repo;
        let who = who.clone();
        async move {
            repo.reserve_call(&who, toolkit, 2, None, paid(toolkit))
                .await
                .unwrap()
        }
    };
    assert_eq!(call(&user(), "someapp").await, ImportCall::Allowed);
    assert_eq!(call(&user(), "someapp").await, ImportCall::Allowed);
    assert_eq!(call(&user(), "someapp").await, ImportCall::DailyCapReached);
    assert_eq!(call(&user(), "otherapp").await, ImportCall::Allowed);
    assert_eq!(call(&other, "someapp").await, ImportCall::Allowed);
}

/// A mapped call meets every import limit: the free allowance of an
/// organization that never bought credits, and a copy's run ceiling, at
/// the toolkit's price.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_mapped_call_meets_the_free_allowance_and_the_run_ceiling(pool: PgPool) {
    use crate::domain::models::calls::{CallLimits, ImportCall};
    let repo = PgImportRepo::new(pool.clone());
    let limits = |free: Option<u64>, run_ceiling: u64| CallLimits {
        price: 10,
        run_ceiling,
        outside_runs_per_day: 1_000,
        org_per_day: 1_000,
        free,
        purchased: false,
    };
    // Free allowance: 20 micros buys two calls at 10.
    for _ in 0..2 {
        assert_eq!(
            repo.reserve_call(&user(), "quickbooks", 100, None, limits(Some(20), 1_000))
                .await
                .unwrap(),
            ImportCall::Allowed
        );
    }
    assert_eq!(
        repo.reserve_call(&user(), "quickbooks", 100, None, limits(Some(20), 1_000))
            .await
            .unwrap(),
        ImportCall::FreeAllowanceUsed
    );
    // Run ceiling: a copy's run stops at its ceiling.
    let run = run("someapp");
    repo.insert_proposed(&run).await.unwrap();
    for _ in 0..3 {
        assert_eq!(
            repo.reserve_call(&user(), "someapp", 100, Some(run.id), limits(None, 30))
                .await
                .unwrap(),
            ImportCall::Allowed
        );
    }
    assert_eq!(
        repo.reserve_call(&user(), "someapp", 100, Some(run.id), limits(None, 30))
            .await
            .unwrap(),
        ImportCall::CeilingReached
    );
}

/// A teammate's CRM record is skipped only by someone importing the same
/// account; another account of the same app, with the same provider id, is
/// not. The importer's own copy is skipped whatever account they import
/// from, since a reconnect issues a new account id.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn team_copies_are_matched_per_account(pool: PgPool) {
    let repo = PgImportRepo::new(pool.clone());
    let team = Uuid::now_v7();
    let first = member(&pool, "first", team).await;
    let second = member(&pool, "second", team).await;
    let owner = Uuid::now_v7();
    let mut first_run = run("someapp");
    first_run.user_id = first.as_ref().to_owned();
    copying(&pool, &repo, &first_run, owner).await;
    let deal = MappedLedgerRecord {
        foreign_id: "APP_LIST:42".into(),
        team_account: Some("ca_first".into()),
        ..record("deal")
    };
    assert!(
        repo.save_progress(first_run.id, owner, LEASE, &[], None, &[deal])
            .await
            .unwrap()
    );
    let ids = ["APP_LIST:42".to_owned()];

    let teammate_same = repo
        .imported(&second, "composio:someapp", &ids, Some("ca_first"))
        .await
        .unwrap();
    let teammate_other = repo
        .imported(&second, "composio:someapp", &ids, Some("ca_second"))
        .await
        .unwrap();
    let own_reconnected = repo
        .imported(&first, "composio:someapp", &ids, Some("ca_reconnected"))
        .await
        .unwrap();

    assert_eq!(teammate_same.len(), 1);
    assert!(teammate_other.is_empty());
    assert_eq!(own_reconnected.len(), 1);
}

/// A team copy is recorded under the one team its importer is on; a person
/// cannot be on a second team, so the choice is never arbitrary.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn team_copies_take_the_importers_one_team(pool: PgPool) {
    let repo = PgImportRepo::new(pool.clone());
    let team = Uuid::now_v7();
    let first = member(&pool, "first", team).await;
    let other_team = Uuid::now_v7();
    member(&pool, "other", other_team).await;
    let second_membership = sqlx::query!(
        "INSERT INTO team_user (user_id, team_id, team_role) VALUES ($1, $2, 'member')",
        first.as_ref(),
        other_team,
    )
    .execute(&pool)
    .await;
    assert!(second_membership.is_err());

    let owner = Uuid::now_v7();
    let mut first_run = run("someapp");
    first_run.user_id = first.as_ref().to_owned();
    copying(&pool, &repo, &first_run, owner).await;
    let deal = MappedLedgerRecord {
        team_account: Some("ca_first".into()),
        ..record("deal")
    };
    assert!(
        repo.save_progress(first_run.id, owner, LEASE, &[], None, &[deal])
            .await
            .unwrap()
    );

    let recorded = sqlx::query_scalar!(
        "SELECT team_id FROM import_entity WHERE user_id = $1 AND foreign_id = 'APP_LIST:deal'",
        first.as_ref(),
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(recorded, Some(team));
}

/// Releasing forgets only pending rows of the run's own source, and only
/// for the lease holder.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn released_pending_rows_are_forgotten(pool: PgPool) {
    let repo = PgImportRepo::new(pool.clone());
    let owner = Uuid::now_v7();
    let run = run("someapp");
    copying(&pool, &repo, &run, owner).await;
    let pending = |key: &str| PendingRecord {
        foreign_id: format!("APP_LIST:{key}"),
        label: key.into(),
        team_account: None,
    };
    assert!(
        repo.mark_pending(run.id, owner, &[pending("a"), pending("b")])
            .await
            .unwrap()
    );
    assert!(
        repo.save_progress(run.id, owner, LEASE, &[], None, &[record("b")])
            .await
            .unwrap()
    );
    let ids = ["APP_LIST:a".to_owned(), "APP_LIST:b".to_owned()];

    repo.release_pending(run.id, Uuid::now_v7(), &ids)
        .await
        .unwrap();
    let kept = repo
        .imported(&user(), "composio:someapp", &ids, None)
        .await
        .unwrap();
    repo.release_pending(run.id, owner, &ids).await.unwrap();
    let released = repo
        .imported(&user(), "composio:someapp", &ids, None)
        .await
        .unwrap();

    assert_eq!(kept.len(), 2, "only the holder releases");
    assert_eq!(released.len(), 1);
    assert_eq!(
        released["APP_LIST:b"],
        LedgerState::Imported("entity-b".into())
    );
}

/// Records left to check are released only at the person's request and
/// only while no copy of the app runs; imported records stay.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn unconfirmed_records_are_released_only_between_copies(pool: PgPool) {
    let repo = PgImportRepo::new(pool.clone());
    let owner = Uuid::now_v7();
    let run = run("someapp");
    copying(&pool, &repo, &run, owner).await;
    let pending = PendingRecord {
        foreign_id: "APP_LIST:a".into(),
        label: "a".into(),
        team_account: None,
    };
    assert!(repo.mark_pending(run.id, owner, &[pending]).await.unwrap());
    assert!(
        repo.save_progress(run.id, owner, LEASE, &[], None, &[record("b")])
            .await
            .unwrap()
    );

    let while_copying = repo.release_unconfirmed(&user(), "someapp").await.unwrap();
    repo.finish(run.id, owner, MappedRunStatus::Completed, None)
        .await
        .unwrap();
    let after = repo.release_unconfirmed(&user(), "someapp").await.unwrap();
    let ids = ["APP_LIST:a".to_owned(), "APP_LIST:b".to_owned()];
    let left = repo
        .imported(&user(), "composio:someapp", &ids, None)
        .await
        .unwrap();

    assert_eq!(while_copying, None);
    assert_eq!(after, Some(1));
    assert_eq!(left.len(), 1);
    assert_eq!(left["APP_LIST:b"], LedgerState::Imported("entity-b".into()));
}

/// A run whose mapping writes deals into the team's CRM.
fn crm_run(toolkit: &str, user: &MacroUserIdStr<'static>) -> MappedRun {
    let mut crm = run(toolkit);
    crm.user_id = user.as_ref().to_owned();
    crm.plan.mapping = Mapping {
        resources: vec![ResourceMapping {
            tool: "APP_LIST_DEALS".into(),
            label: "Deals".into(),
            target: MappedTarget::Deal,
            key: "id".into(),
            fields: vec![FieldMapping {
                source: "name".into(),
                target: "name".into(),
                field_type: FieldType::Text,
            }],
            parent: None,
            table_name: None,
        }],
    };
    crm
}

/// A teammate's record of the same account still being written is skipped,
/// as one they finished is.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_teammates_record_in_flight_is_skipped(pool: PgPool) {
    let repo = PgImportRepo::new(pool.clone());
    let team = Uuid::now_v7();
    let first = member(&pool, "first", team).await;
    let second = member(&pool, "second", team).await;
    let owner = Uuid::now_v7();
    let first_run = crm_run("someapp", &first);
    copying(&pool, &repo, &first_run, owner).await;
    let pending = PendingRecord {
        foreign_id: "APP_LIST_DEALS:7".into(),
        label: "Deal".into(),
        team_account: Some("ca_shared".into()),
    };
    assert!(
        repo.mark_pending(first_run.id, owner, &[pending])
            .await
            .unwrap()
    );

    let seen = repo
        .imported(
            &second,
            "composio:someapp",
            &["APP_LIST_DEALS:7".to_owned()],
            Some("ca_shared"),
        )
        .await
        .unwrap();

    assert_eq!(seen["APP_LIST_DEALS:7"], LedgerState::HeldByTeammate);
}

/// A team CRM import does not start while a teammate's import of the same
/// app copies; one that writes no CRM records still does.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_team_crm_copy_waits_for_a_teammates(pool: PgPool) {
    sqlx::query!("ALTER TABLE import_mapped_run DROP CONSTRAINT import_mapped_run_review_id_fkey")
        .execute(&pool)
        .await
        .unwrap();
    let repo = PgImportRepo::new(pool.clone());
    let team = Uuid::now_v7();
    let first = member(&pool, "first", team).await;
    let second = member(&pool, "second", team).await;
    copying(&pool, &repo, &crm_run("someapp", &first), Uuid::now_v7()).await;

    let start = |run: MappedRun| {
        let repo = repo.clone();
        let user = second.clone();
        async move {
            repo.insert_proposed(&run).await.unwrap();
            let review = Uuid::now_v7();
            assert!(repo.attach_review(&user, run.id, review).await.unwrap());
            repo.start_copy(&user, run.id, review, Uuid::now_v7(), LEASE)
                .await
                .unwrap()
        }
    };
    let crm = start(crm_run("someapp", &second)).await;
    let mut tables = run("someapp");
    tables.user_id = second.as_ref().to_owned();
    let other_app = start(crm_run("otherapp", &second)).await;
    let personal = start(tables).await;

    assert_eq!(crm, StartCopy::TeammateCopying);
    assert_eq!(other_app, StartCopy::Started);
    assert_eq!(personal, StartCopy::Started);
}

/// A retry of unconfirmed records waits for a copy that is starting: while
/// the start holds the app's locks (its copy marked copying and its pending
/// row written, not yet committed), the retry cannot run; once the start
/// commits, the retry sees the copy running and keeps its pending row.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_copy_starting_during_a_retry_keeps_its_pending_rows(pool: PgPool) {
    let repo = PgImportRepo::new(pool.clone());
    let run = run("someapp");
    repo.insert_proposed(&run).await.unwrap();

    // The starting copy, inside its transaction.
    let owner = user();
    let mut start = pool.begin().await.unwrap();
    lock_app(&mut start, &owner, "someapp").await.unwrap();
    sqlx::query!(
        "UPDATE import_mapped_run SET status = 'copying', lease_owner = $2,
             lease_expires_at = NOW() + INTERVAL '5 minutes'
         WHERE id = $1",
        run.id,
        Uuid::now_v7(),
    )
    .execute(&mut *start)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO import_entity (user_id, source, kind, foreign_id, status, initiator)
         VALUES ($1, 'composio:someapp', 'mapped_record', 'APP_LIST:fresh', 'importing', 'mapping')",
        owner.as_ref(),
    )
    .execute(&mut *start)
    .await
    .unwrap();

    // The retry cannot get past the locks while the start holds them.
    let blocked = tokio::time::timeout(
        Duration::from_millis(500),
        repo.release_unconfirmed(&user(), "someapp"),
    )
    .await;
    assert!(blocked.is_err(), "the retry ran while a copy was starting");

    start.commit().await.unwrap();
    let after = repo.release_unconfirmed(&user(), "someapp").await.unwrap();
    let kept = repo
        .imported(
            &user(),
            "composio:someapp",
            &["APP_LIST:fresh".to_owned()],
            None,
        )
        .await
        .unwrap();

    assert_eq!(after, None, "the copy is running");
    assert_eq!(kept["APP_LIST:fresh"], LedgerState::Pending);
}
