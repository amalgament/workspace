//! Workers built from code projects, on a migrated database: each built
//! project version becomes an ordinary worker version, and consent and
//! approval mean exactly what they always did.

use super::*;
use crate::domain::models::{ProjectVersion, VersionOrigin, WorkerConsent};
use crate::domain::ports::ProjectWorkerService;
use entity_access::domain::models::{
    AccessLevel, EditAccessLevel, Entity, EntityAccessReceipt, EntityPermission, ViewAccessLevel,
};

const PROJECT: Uuid = Uuid::from_u128(0xc0de_0000_0000_0000_0000_0000_0000_0001);

async fn project_row(pool: &PgPool) {
    sqlx::query(
        "INSERT INTO code_projects
             (id, team_id, kind, name, artifacts_namespace, artifacts_repo, created_by)
         VALUES ($1, $2, 'worker', 'Lead sorter', 'test', 'p-test', 'macro|alice@test.com')",
    )
    .bind(PROJECT)
    .bind(TEAM_A)
    .execute(pool)
    .await
    .unwrap();
}

fn intake_manifest() -> Value {
    json!({
        "reads": [{"databaseId": INTAKE_DB, "tableIds": [INTAKE_TABLE]}],
        "writes": [{"databaseId": INTAKE_DB, "tableIds": [INTAKE_TABLE]}],
    })
}

/// Commit number `n` of the project, built into `source`, saved by `author`.
fn version(n: u8, source: &str, author: Option<&str>, manifest: Value) -> ProjectVersion {
    ProjectVersion {
        project_id: PROJECT,
        project_name: "Lead sorter".to_owned(),
        project_creator: "macro|alice@test.com".to_owned(),
        team_id: TEAM_A,
        author: author.map(|name| format!("macro|{name}@test.com")),
        note: format!("Change {n}"),
        merged: false,
        source: source.to_owned(),
        manifest,
        origin: VersionOrigin {
            commit_sha: format!("{n:040x}"),
            bundle_sha256: format!("{n:064x}"),
        },
    }
}

const ONE: &str = "export async function main() { return 1; }";
const TWO: &str = "export async function main() { return 2; }";

fn receipt<P: entity_access::domain::models::RequiredPermission>(
    name: &str,
    worker: Uuid,
    level: AccessLevel,
) -> EntityAccessReceipt<P> {
    EntityAccessReceipt::<P>::try_new_authenticated_user(
        user(name),
        Entity {
            entity_id: worker.to_string(),
            entity_type: model_entity::EntityType::Worker,
        },
        EntityPermission::AccessLevel {
            access_level: level,
        },
    )
    .unwrap()
}

fn reason(result: Result<crate::domain::models::ProjectWorkerVersion, WorkerError>) -> String {
    match result {
        Err(WorkerError::Invalid(reason)) => reason,
        other => panic!("expected a refusal with a reason: {other:?}"),
    }
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../fixtures/teams.sql")
)]
async fn the_creators_first_save_makes_the_worker_and_later_saves_add_versions(pool: PgPool) {
    project_row(&pool).await;
    let setup = setup(&pool, Meter::answering(charged()), returns_input());
    assert_eq!(setup.workers.project_worker(PROJECT).await.unwrap(), None);

    let first = setup
        .workers
        .materialize(version(1, ONE, Some("alice"), intake_manifest()))
        .await
        .unwrap();
    assert_eq!(first.version, 1);
    assert_eq!(
        setup.workers.project_worker(PROJECT).await.unwrap(),
        Some(first.worker_id)
    );
    let detail = setup
        .workers
        .get(receipt::<ViewAccessLevel>(
            "alice",
            first.worker_id,
            AccessLevel::Owner,
        ))
        .await
        .unwrap();
    assert_eq!(detail.name, "Lead sorter");
    assert_eq!(detail.owner_id, "macro|alice@test.com");
    assert_eq!(detail.project_id, Some(PROJECT));
    assert_eq!(detail.source, ONE);
    // The manifest went through the same check as a worker edit's: names filled.
    assert_eq!(detail.manifest.reads[0].name, "Client intake");
    assert_eq!(
        setup.repo.version_origin(first.worker_id, 1).await.unwrap(),
        Some(VersionOrigin {
            commit_sha: format!("{:040x}", 1),
            bundle_sha256: format!("{:064x}", 1),
        })
    );
    // Its author runs it as herself, as with any version she saved.
    let run = setup
        .runs
        .run(
            first.worker_id,
            RunAs::Caller(user("alice")),
            manual(json!({"n": 1})),
        )
        .await
        .unwrap();
    assert_eq!(run.status, RunStatus::Succeeded);
    assert_eq!(setup.sandbox.programs.lock().unwrap()[0].source, ONE);

    let second = setup
        .workers
        .materialize(version(2, TWO, Some("alice"), intake_manifest()))
        .await
        .unwrap();
    assert_eq!((second.worker_id, second.version), (first.worker_id, 2));
    assert_eq!(
        setup
            .repo
            .version_origin(first.worker_id, 2)
            .await
            .unwrap()
            .unwrap()
            .commit_sha,
        format!("{:040x}", 2)
    );
    // The same code and rights from a later commit add no version.
    let same = setup
        .workers
        .materialize(version(3, TWO, Some("alice"), intake_manifest()))
        .await
        .unwrap();
    assert_eq!(same.version, 2);
    assert_eq!(
        setup
            .repo
            .list_versions(first.worker_id)
            .await
            .unwrap()
            .len(),
        2
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../fixtures/teams.sql")
)]
async fn a_refused_manifest_leaves_the_version_before_it_current(pool: PgPool) {
    project_row(&pool).await;
    let setup = setup(&pool, Meter::answering(charged()), returns_input());
    let first = setup
        .workers
        .materialize(version(1, ONE, Some("alice"), intake_manifest()))
        .await
        .unwrap();
    let worker = first.worker_id;

    let unknown = reason(
        setup
            .workers
            .materialize(version(2, TWO, Some("alice"), json!({"secrets": ["KEY"]})))
            .await,
    );
    assert!(unknown.contains("unknown field `secrets`"), "{unknown}");
    // A database of another team, the rule every worker edit is held to.
    let other_team = reason(
        setup
            .workers
            .materialize(version(
                2,
                TWO,
                Some("alice"),
                json!({"reads": [{"databaseId": OTHER_DB, "tableIds": [INTAKE_TABLE]}]}),
            ))
            .await,
    );
    assert!(
        other_team.contains("does not belong to this worker's team"),
        "{other_team}"
    );
    let held = reason(
        setup
            .workers
            .materialize(version(
                2,
                TWO,
                Some("alice"),
                json!({"connections": [{"app": "gmail", "actions": ["SEND_SMS"]}]}),
            ))
            .await,
    );
    assert!(held.contains("not available"), "{held}");
    // A custom connection that is not this team's, checked as for any worker.
    let foreign = reason(
        setup
            .workers
            .materialize(version(
                2,
                TWO,
                Some("alice"),
                json!({"customConnections": [Uuid::now_v7()]}),
            ))
            .await,
    );
    assert!(
        foreign.contains("does not exist on this worker's team"),
        "{foreign}"
    );

    let stored = setup.repo.get(worker).await.unwrap().unwrap();
    assert_eq!(stored.worker.current_version, 1);
    assert_eq!(setup.repo.list_versions(worker).await.unwrap().len(), 1);
    let run = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), manual(json!(null)))
        .await
        .unwrap();
    assert_eq!(run.status, RunStatus::Succeeded);
    assert_eq!(run.version, 1);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../fixtures/teams.sql")
)]
async fn an_approval_of_one_version_does_not_cover_a_new_commit(pool: PgPool) {
    project_row(&pool).await;
    let setup = setup(&pool, Meter::answering(charged()), returns_input());
    let worker = setup
        .workers
        .materialize(version(1, ONE, Some("alice"), intake_manifest()))
        .await
        .unwrap()
        .worker_id;
    // Building a version never approves it.
    let unapproved = setup
        .runs
        .run(worker, routine("alice"), scheduled())
        .await
        .unwrap();
    assert_eq!(unapproved.status, RunStatus::Refused);

    // Alice approves version 1 from her own session, as the consent card does.
    let approved = setup
        .workers
        .consent(
            receipt::<ViewAccessLevel>("alice", worker, AccessLevel::Owner),
            1,
            true,
        )
        .await
        .unwrap();
    assert!(approved.approved_unattended);
    let ran = setup
        .runs
        .run(worker, routine("alice"), scheduled())
        .await
        .unwrap();
    assert_eq!(ran.status, RunStatus::Succeeded);
    assert_eq!(ran.version, 1);

    // A commit that changes nothing the app runs leaves the approval standing.
    setup
        .workers
        .materialize(version(2, ONE, Some("alice"), intake_manifest()))
        .await
        .unwrap();
    let still = setup
        .runs
        .run(worker, routine("alice"), scheduled())
        .await
        .unwrap();
    assert_eq!(still.status, RunStatus::Succeeded);

    // A commit that changes the code is a new version: same rights, same
    // approver, and it does not run unattended until approved again.
    let next = setup
        .workers
        .materialize(version(3, TWO, Some("alice"), intake_manifest()))
        .await
        .unwrap();
    assert_eq!(next.version, 2);
    let programs_before = setup.sandbox.programs.lock().unwrap().len();
    let refused = setup
        .runs
        .run(worker, routine("alice"), scheduled())
        .await
        .unwrap();
    assert_eq!(refused.status, RunStatus::Refused);
    let unattended = setup
        .runs
        .run(
            worker,
            RunAs::UnattendedCaller(user("alice")),
            manual(json!(null)),
        )
        .await;
    assert!(
        matches!(unattended, Err(WorkerError::Undeclared(_))),
        "{unattended:?}"
    );
    assert_eq!(
        setup.sandbox.programs.lock().unwrap().len(),
        programs_before
    );
    let detail = setup
        .workers
        .get(receipt::<ViewAccessLevel>(
            "alice",
            worker,
            AccessLevel::Owner,
        ))
        .await
        .unwrap();
    assert!(!detail.approved_unattended);
    // Attended, the owner still runs the current version as herself.
    let attended = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), manual(json!(null)))
        .await
        .unwrap();
    assert_eq!(
        (attended.status, attended.version),
        (RunStatus::Succeeded, 2)
    );

    // An approval that names the old version, with the right rights, is
    // still not an approval of this one.
    setup
        .repo
        .set_consent(
            worker,
            &user("alice"),
            &WorkerConsent {
                rights: detail.manifest.rights(),
                approved_version: Some(1),
            },
        )
        .await
        .unwrap();
    let pinned_to_old = setup
        .runs
        .run(worker, routine("alice"), scheduled())
        .await
        .unwrap();
    assert_eq!(pinned_to_old.status, RunStatus::Refused);

    setup
        .workers
        .consent(
            receipt::<ViewAccessLevel>("alice", worker, AccessLevel::Owner),
            2,
            true,
        )
        .await
        .unwrap();
    let again = setup
        .runs
        .run(worker, routine("alice"), scheduled())
        .await
        .unwrap();
    assert_eq!((again.status, again.version), (RunStatus::Succeeded, 2));
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../fixtures/teams.sql")
)]
async fn only_the_creator_starts_it_and_only_editors_change_it(pool: PgPool) {
    project_row(&pool).await;
    let setup = setup(&pool, Meter::answering(charged()), returns_input());
    // A teammate's save does not bring the worker into being.
    let early = reason(
        setup
            .workers
            .materialize(version(1, ONE, Some("bob"), json!({})))
            .await,
    );
    assert!(early.contains("has not been made runnable yet"), "{early}");
    assert_eq!(setup.workers.project_worker(PROJECT).await.unwrap(), None);
    assert!(
        setup
            .workers
            .may_change(PROJECT, "macro|alice@test.com", "macro|alice@test.com")
            .await
            .unwrap()
    );
    assert!(
        !setup
            .workers
            .may_change(PROJECT, "macro|alice@test.com", "macro|bob@test.com")
            .await
            .unwrap()
    );

    let worker = setup
        .workers
        .materialize(version(1, ONE, Some("alice"), json!({})))
        .await
        .unwrap()
        .worker_id;
    for (author, expected) in [
        (Some("bob"), "only people who can edit this app"),
        (Some("sam"), "only people who can edit this app"),
        (Some("carol"), "not on this project's team"),
        (Some("dana"), "not on this project's team"),
        (None, "nobody is recorded as having made this change"),
    ] {
        let found = reason(
            setup
                .workers
                .materialize(version(2, TWO, author, json!({})))
                .await,
        );
        assert!(found.contains(expected), "{author:?}: {found}");
    }
    assert_eq!(
        setup
            .repo
            .get(worker)
            .await
            .unwrap()
            .unwrap()
            .worker
            .current_version,
        1
    );
    assert!(
        setup
            .workers
            .may_change(PROJECT, "macro|alice@test.com", "macro|alice@test.com")
            .await
            .unwrap()
    );
    for other in ["bob", "sam", "carol", "dana"] {
        assert!(
            !setup
                .workers
                .may_change(
                    PROJECT,
                    "macro|alice@test.com",
                    &format!("macro|{other}@test.com")
                )
                .await
                .unwrap(),
            "{other}"
        );
    }
    // Sharing with the team lets teammates open and run it, not change it.
    setup
        .workers
        .update(
            receipt::<EditAccessLevel>("alice", worker, AccessLevel::Owner),
            UpdateWorker {
                sharing: Some(WorkerSharing::Team),
                ..UpdateWorker::default()
            },
        )
        .await
        .unwrap();
    assert!(
        !setup
            .workers
            .may_change(PROJECT, "macro|alice@test.com", "macro|bob@test.com")
            .await
            .unwrap()
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../fixtures/teams.sql")
)]
async fn a_project_built_workers_code_changes_only_through_its_project(pool: PgPool) {
    project_row(&pool).await;
    let setup = setup(&pool, Meter::answering(charged()), returns_input());
    let worker = setup
        .workers
        .materialize(version(1, ONE, Some("alice"), json!({})))
        .await
        .unwrap()
        .worker_id;
    setup
        .workers
        .materialize(version(2, TWO, Some("alice"), json!({})))
        .await
        .unwrap();
    let edit = setup
        .workers
        .update(
            receipt::<EditAccessLevel>("alice", worker, AccessLevel::Owner),
            UpdateWorker {
                source: Some("export async function main() { return 'direct'; }".to_owned()),
                ..UpdateWorker::default()
            },
        )
        .await;
    assert!(
        matches!(&edit, Err(WorkerError::Invalid(reason)) if reason.contains("lives in a code project")),
        "{edit:?}"
    );
    let manifest = setup
        .workers
        .update(
            receipt::<EditAccessLevel>("alice", worker, AccessLevel::Owner),
            UpdateWorker {
                manifest: Some(reads_intake()),
                ..UpdateWorker::default()
            },
        )
        .await;
    assert!(matches!(manifest, Err(WorkerError::Invalid(_))));
    let restore = setup
        .workers
        .restore(
            receipt::<EditAccessLevel>("alice", worker, AccessLevel::Owner),
            1,
        )
        .await;
    assert!(matches!(restore, Err(WorkerError::Invalid(_))));
    assert_eq!(setup.repo.list_versions(worker).await.unwrap().len(), 2);
    // Its name is still the worker's own.
    let renamed = setup
        .workers
        .update(
            receipt::<EditAccessLevel>("alice", worker, AccessLevel::Owner),
            UpdateWorker {
                name: Some("Sorter".to_owned()),
                ..UpdateWorker::default()
            },
        )
        .await
        .unwrap();
    assert_eq!((renamed.name.as_str(), renamed.version), ("Sorter", 2));
    assert_eq!(renamed.project_id, Some(PROJECT));
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../fixtures/teams.sql")
)]
async fn a_used_draft_that_changes_what_it_reaches_is_nobodys_until_allowed(pool: PgPool) {
    project_row(&pool).await;
    let setup = setup(&pool, Meter::answering(charged()), returns_input());
    let worker = setup
        .workers
        .materialize(version(1, ONE, Some("alice"), json!({})))
        .await
        .unwrap()
        .worker_id;
    let author_of = |n: i32| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, String>(
                "SELECT created_by FROM worker_versions WHERE worker_id = $1 AND version = $2",
            )
            .bind(worker)
            .bind(n)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    // A used draft with the same rights is the owner's, as a save is.
    let mut same_rights = version(2, TWO, Some("alice"), json!({}));
    same_rights.merged = true;
    assert_eq!(
        setup
            .workers
            .materialize(same_rights)
            .await
            .unwrap()
            .version,
        2
    );
    assert_eq!(author_of(2).await, "macro|alice@test.com");
    let run = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), manual(json!(null)))
        .await
        .unwrap();
    assert_eq!(run.status, RunStatus::Succeeded);

    // A used draft that reaches something new: Alice used it, but others
    // may have written it, so even she allows the new rights first.
    let mut new_rights = version(3, ONE, Some("alice"), intake_manifest());
    new_rights.merged = true;
    assert_eq!(
        setup.workers.materialize(new_rights).await.unwrap().version,
        3
    );
    assert_eq!(author_of(3).await, "");
    let detail = setup
        .workers
        .get(receipt::<ViewAccessLevel>(
            "alice",
            worker,
            AccessLevel::Owner,
        ))
        .await
        .unwrap();
    assert!(!detail.consented);
    let programs = setup.sandbox.programs.lock().unwrap().len();
    let refused = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), manual(json!(null)))
        .await;
    assert!(
        matches!(refused, Err(WorkerError::Undeclared(_))),
        "{refused:?}"
    );
    assert_eq!(setup.sandbox.programs.lock().unwrap().len(), programs);
    setup
        .workers
        .consent(
            receipt::<ViewAccessLevel>("alice", worker, AccessLevel::Owner),
            3,
            false,
        )
        .await
        .unwrap();
    let allowed = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), manual(json!(null)))
        .await
        .unwrap();
    assert_eq!((allowed.status, allowed.version), (RunStatus::Succeeded, 3));
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../fixtures/teams.sql")
)]
async fn deleting_the_project_stops_new_runs_until_it_is_restored(pool: PgPool) {
    project_row(&pool).await;
    let setup = setup(&pool, Meter::answering(charged()), returns_input());
    let worker = setup
        .workers
        .materialize(version(1, ONE, Some("alice"), json!({})))
        .await
        .unwrap()
        .worker_id;
    setup
        .workers
        .consent(
            receipt::<ViewAccessLevel>("alice", worker, AccessLevel::Owner),
            1,
            true,
        )
        .await
        .unwrap();
    let delete = |deleted: bool| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                "UPDATE code_projects SET deleted_at = CASE WHEN $2 THEN now() END WHERE id = $1",
            )
            .bind(PROJECT)
            .bind(deleted)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    delete(true).await;
    let programs = setup.sandbox.programs.lock().unwrap().len();
    for run_as in [RunAs::Caller(user("alice")), routine("alice")] {
        let run = setup.runs.run(worker, run_as, scheduled()).await.unwrap();
        assert_eq!(run.status, RunStatus::Refused);
        assert!(
            run.error
                .unwrap()
                .contains("was deleted, so it no longer runs")
        );
    }
    assert_eq!(setup.sandbox.programs.lock().unwrap().len(), programs);
    // Restoring the project lets it run again.
    delete(false).await;
    let run = setup
        .runs
        .run(worker, routine("alice"), scheduled())
        .await
        .unwrap();
    assert_eq!(run.status, RunStatus::Succeeded);
}
