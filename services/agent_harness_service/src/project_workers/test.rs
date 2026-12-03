//! Code projects and workers joined as this host joins them, on a migrated
//! database: the real projects service and repository, the real workers
//! service, repository and access checks, and the real tools. Only Git and
//! the Artifacts API are in memory (no call leaves the process).

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use ai_toolset::{AsyncTool, RequestContext, ServiceContext};
use async_trait::async_trait;
use code_projects::domain::bundle::{SourceContent, SourceFiles};
use code_projects::domain::models::{
    CodeProjectError as Error, FileChange, ProjectKind, ProjectRunState,
};
use code_projects::domain::ports::{
    ArtifactsRepoPort, GitWriterPort, PushedCommit, RemoteLineage, RepoToken,
};
use code_projects::domain::service::CodeProjectService;
use code_projects::outbound::pg_code_repo::PgCodeRepo;
use code_projects::outbound::secret_scanner::PatternSecretScanner;
use entity_access::domain::service::EntityAccessServiceImpl;
use entity_access::outbound::PgAccessRepository;
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use macro_user_id::user_id::MacroUserIdStr;
use sqlx::PgPool;
use uuid::Uuid;
use workspace_apps::domain::models::{AppDataError, AppRows, OpenableDatabase, RowWrite};
use workspace_apps::domain::ports::AppData;
use workspace_workers::domain::service::WorkerServiceImpl;
use workspace_workers::inbound::toolset::{AgentRuns, EditWorker, ReadWorker, WorkersToolContext};
use workspace_workers::outbound::pg_worker_repo::PgWorkerRepo;

use super::{ProjectWorkerRuntime, worker_projects};

const TEAM_A: Uuid = Uuid::from_u128(0xa000_0000_0000_0000_0000_0000_0000_000a);

type Tree = BTreeMap<String, Vec<u8>>;

/// One repository in memory: trees by commit, heads by branch.
#[derive(Default)]
struct Repository {
    trees: HashMap<String, Tree>,
    heads: HashMap<String, String>,
    commits: u32,
}

impl Repository {
    fn commit(
        &mut self,
        branch: &str,
        base: Option<&str>,
        tree: Tree,
    ) -> Result<PushedCommit, Error> {
        if self.heads.get(branch).map(String::as_str) != base {
            return Err(Error::Conflict {
                current_head: self.heads.get(branch).cloned(),
            });
        }
        self.commits += 1;
        let sha = format!("{:040x}", self.commits);
        let tree_bytes = tree.values().map(Vec::len).sum::<usize>() as i64;
        self.trees.insert(sha.clone(), tree);
        self.heads.insert(branch.to_owned(), sha.clone());
        Ok(PushedCommit { sha, tree_bytes })
    }
}

#[derive(Default, Clone)]
struct Memory(Arc<Mutex<Repository>>);

#[async_trait]
impl GitWriterPort for Memory {
    async fn remote_lineage(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
    ) -> Result<Option<RemoteLineage>, Error> {
        Ok(None)
    }
    async fn export(&self, _: &str, _: &str, _: &str, _: &str, _: &str) -> Result<Vec<u8>, Error> {
        Ok(Vec::new())
    }
    async fn write(
        &self,
        _: &str,
        _: &str,
        branch: &str,
        base: Option<&str>,
        changes: &[FileChange],
        _: &str,
        _: &str,
        _: &str,
    ) -> Result<PushedCommit, Error> {
        let mut repository = self.0.lock().unwrap();
        let mut tree = base
            .and_then(|base| repository.trees.get(base).cloned())
            .unwrap_or_default();
        for change in changes {
            match &change.content {
                Some(content) => tree.insert(change.path.clone(), content.clone()),
                None => tree.remove(&change.path),
            };
        }
        repository.commit(branch, base, tree)
    }
    async fn restore(
        &self,
        _: &str,
        _: &str,
        branch: &str,
        base: &str,
        restore: &str,
        _: &str,
        _: &str,
        _: &str,
    ) -> Result<PushedCommit, Error> {
        let mut repository = self.0.lock().unwrap();
        let tree = repository
            .trees
            .get(restore)
            .cloned()
            .ok_or(Error::NotFound)?;
        repository.commit(branch, Some(base), tree)
    }
    async fn diff(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: &[String],
        _: &str,
    ) -> Result<String, Error> {
        Ok(String::new())
    }
    async fn create_branch(
        &self,
        _: &str,
        _: &str,
        branch: &str,
        base: &str,
        _: &str,
    ) -> Result<(), Error> {
        self.0
            .lock()
            .unwrap()
            .heads
            .insert(branch.to_owned(), base.to_owned());
        Ok(())
    }
    async fn merge_fast_forward(
        &self,
        _: &str,
        _: &str,
        draft: &str,
        base: &str,
        expected: &str,
        _: &str,
    ) -> Result<PushedCommit, Error> {
        let mut repository = self.0.lock().unwrap();
        if repository.heads.get("main").map(String::as_str) != Some(base) {
            return Err(Error::Conflict {
                current_head: repository.heads.get("main").cloned(),
            });
        }
        let sha = repository
            .heads
            .get(draft)
            .cloned()
            .ok_or(Error::NotFound)?;
        if sha != expected {
            return Err(Error::Invalid("the draft changed since it was reviewed"));
        }
        repository.heads.insert("main".to_owned(), sha.clone());
        Ok(PushedCommit { sha, tree_bytes: 0 })
    }
    async fn delete_branch(&self, _: &str, _: &str, branch: &str, _: &str) -> Result<(), Error> {
        self.0.lock().unwrap().heads.remove(branch);
        Ok(())
    }
    async fn source_files(
        &self,
        _: &str,
        _: &str,
        sha: &str,
        _: &str,
    ) -> Result<SourceFiles, Error> {
        let repository = self.0.lock().unwrap();
        let tree = repository.trees.get(sha).ok_or(Error::NotFound)?;
        Ok(tree
            .iter()
            .filter(|(path, _)| path.ends_with(".js") || path.ends_with(".json"))
            .map(|(path, bytes)| {
                (
                    path.clone(),
                    SourceContent::Text(String::from_utf8_lossy(bytes).into_owned()),
                )
            })
            .collect())
    }
}

#[async_trait]
impl ArtifactsRepoPort for Memory {
    async fn create_repo(&self, _: &str, _: &str) -> Result<String, Error> {
        Ok("https://artifacts.invalid/repo".to_owned())
    }
    async fn repo_remote(&self, _: &str, _: &str) -> Result<String, Error> {
        Ok("https://artifacts.invalid/repo".to_owned())
    }
    async fn delete_repo(&self, _: &str, _: &str) -> Result<(), Error> {
        Ok(())
    }
    async fn mint_token(&self, _: &str, _: &str) -> Result<RepoToken, Error> {
        Ok(RepoToken {
            id: "token".to_owned(),
            secret: "not-a-real-token".to_owned().into(),
        })
    }
    async fn revoke_token(&self, _: &str, _: &str) -> Result<(), Error> {
        Ok(())
    }
    async fn list_tokens(&self, _: &str, _: &str) -> Result<Vec<String>, Error> {
        Ok(Vec::new())
    }
    async fn read_file(
        &self,
        _: &str,
        _: &str,
        reference: &str,
        path: &str,
    ) -> Result<Option<Vec<u8>>, Error> {
        let repository = self.0.lock().unwrap();
        Ok(repository
            .trees
            .get(reference)
            .and_then(|tree| tree.get(path).cloned()))
    }
    async fn tree(&self, _: &str, _: &str, _: &str) -> Result<serde_json::Value, Error> {
        Ok(serde_json::json!([]))
    }
    async fn log(&self, _: &str, _: &str, _: &str, _: u32) -> Result<serde_json::Value, Error> {
        Ok(serde_json::json!([]))
    }
    async fn commit(&self, _: &str, _: &str, _: &str) -> Result<serde_json::Value, Error> {
        Ok(serde_json::json!({"treeHash": "root"}))
    }
    async fn blob(&self, _: &str, _: &str, _: &str) -> Result<Vec<u8>, Error> {
        Ok(Vec::new())
    }
}

/// No database is reachable: these workers declare none.
struct NoData;

impl AppData for NoData {
    async fn openable_databases(
        &self,
        _: &MacroUserIdStr<'static>,
    ) -> Result<Vec<OpenableDatabase>, rootcause::Report> {
        Ok(Vec::new())
    }
    async fn read_rows(
        &self,
        _: &MacroUserIdStr<'static>,
        _: Uuid,
        _: &[Uuid],
        _: &str,
    ) -> Result<AppRows, AppDataError> {
        Ok(AppRows {
            column_info: Vec::new(),
            columns: Vec::new(),
            row_ids: Vec::new(),
            rows: Vec::new(),
            raw_rows: Vec::new(),
        })
    }
    async fn write_row(
        &self,
        _: &MacroUserIdStr<'static>,
        _: Option<bot_id::BotId>,
        _: Uuid,
        _: RowWrite,
    ) -> Result<Option<Uuid>, AppDataError> {
        Ok(None)
    }
}

type Access = EntityAccessServiceImpl<PgAccessRepository>;
type Workers = WorkerServiceImpl<PgWorkerRepo, Access, NoData>;
type Tools = WorkersToolContext<Workers, Access, AgentRuns>;

struct Host {
    memory: Memory,
    projects: Arc<CodeProjectService>,
    tools: Tools,
    pool: PgPool,
}

/// The host as `main` composes it; `workers_on` is `WORKERS_ENABLED`.
fn host(pool: &PgPool, workers_on: bool) -> Host {
    let access = Arc::new(EntityAccessServiceImpl::new(PgAccessRepository::new(
        pool.clone(),
    )));
    let workers: Arc<Workers> = Arc::new(WorkerServiceImpl::new(
        PgWorkerRepo::new(pool.clone()),
        access.clone(),
        NoData,
    ));
    let memory = Memory::default();
    let service = CodeProjectService::new(
        Arc::new(PgCodeRepo::new(pool.clone())),
        Arc::new(memory.clone()),
        Arc::new(memory.clone()),
        Arc::new(PatternSecretScanner),
        "test".to_owned(),
    );
    let service = if workers_on {
        service.with_worker_runtime(Arc::new(ProjectWorkerRuntime::new(workers.clone())))
    } else {
        service
    };
    let projects = Arc::new(service);
    let tools = WorkersToolContext::new(workers, access.clone())
        .with_projects(worker_projects(Some(projects.clone()), access));
    Host {
        memory,
        projects,
        tools,
        pool: pool.clone(),
    }
}

fn user(name: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from(format!("macro|{name}@test.com")).unwrap()
}

fn request(name: &str) -> RequestContext {
    RequestContext::new(user(name))
}

impl Host {
    fn main_file(&self, path: &str) -> String {
        let repository = self.memory.0.lock().unwrap();
        let head = repository.heads.get("main").unwrap();
        String::from_utf8(repository.trees[head][path].clone()).unwrap()
    }

    fn head(&self) -> String {
        self.memory.0.lock().unwrap().heads["main"].clone()
    }

    async fn read(
        &self,
        worker: Uuid,
        name: &str,
    ) -> workspace_workers::inbound::toolset::ToolWorker {
        ReadWorker {
            worker_id: worker,
            version: None,
        }
        .call(ServiceContext(self.tools.clone()), request(name))
        .await
        .unwrap()
    }

    async fn edit(
        &self,
        worker: Uuid,
        name: &str,
        base_version: i32,
        source: &str,
    ) -> Result<workspace_workers::inbound::toolset::ToolWorker, ai_toolset::ToolCallError> {
        EditWorker {
            worker_id: worker,
            base_version,
            note: "Change what it returns".to_owned(),
            name: None,
            source: Some(source.to_owned()),
            manifest: None,
        }
        .call(ServiceContext(self.tools.clone()), request(name))
        .await
    }

    async fn worker_rows(&self) -> i64 {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM worker_entities")
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../crates/workspace_workers/fixtures/teams.sql")
)]
async fn a_worker_project_runs_and_editing_the_worker_saves_its_files(pool: PgPool) {
    let host = host(&pool, true);
    let project = host
        .projects
        .create(
            TEAM_A,
            "macro|alice@test.com",
            ProjectKind::Worker,
            "Lead sorter",
        )
        .await
        .unwrap();
    let state = host.projects.run_state(TEAM_A, project.id).await.unwrap();
    let worker = state.worker_id.expect("the new project runs as a worker");
    assert_eq!(state.cant_run_reason, None);

    // ReadWorker says it is built from the project, and names it.
    let read = host.read(worker, "alice").await;
    assert_eq!(read.version, 1);
    assert_eq!(read.project_id, Some(project.id));
    assert_eq!(read.project_name.as_deref(), Some("Lead sorter"));
    assert!(read.project_note.unwrap().contains("WriteFiles"));
    assert!(read.can_run && read.can_edit);
    assert!(
        read.source
            .contains("async function main({ input, worker })")
    );

    // EditWorker becomes a write of the entry file on the project's main.
    let before = host.head();
    let source = "export async function main({ input }) { return { doubled: input.n * 2 }; }\n";
    let edited = host.edit(worker, "alice", 1, source).await.unwrap();
    assert_eq!(edited.version, 2);
    assert_eq!(edited.project_id, Some(project.id));
    assert!(edited.source.contains("return { doubled: input.n * 2 }"));
    assert!(!edited.approved_unattended);
    assert_ne!(host.head(), before);
    assert_eq!(host.main_file("src/main.js"), source);
    // The project's own history has the change, as the person who made it.
    let history = host
        .projects
        .history(TEAM_A, project.id, None, 10)
        .await
        .unwrap();
    assert_eq!(history[0].message, "Change what it returns");
    assert_eq!(
        history[0].author_user_id.as_deref(),
        Some("macro|alice@test.com")
    );
    assert_eq!(history[0].sha, host.head());

    // A change that cannot be built is saved, said plainly, and not run.
    let broken = host
        .edit(
            worker,
            "alice",
            2,
            "import _ from 'lodash';\nexport async function main() { return _; }\n",
        )
        .await
        .unwrap_err();
    assert!(
        broken.description.contains("this version can't run yet"),
        "{}",
        broken.description
    );
    assert!(
        broken.description.contains("\"lodash\""),
        "{}",
        broken.description
    );
    assert!(host.main_file("src/main.js").contains("lodash"));
    let after = host.read(worker, "alice").await;
    assert_eq!(after.version, 2);
    assert!(after.source.contains("doubled"));
    let state = host.projects.run_state(TEAM_A, project.id).await.unwrap();
    assert!(
        state
            .cant_run_reason
            .unwrap()
            .contains("not a file in this project")
    );

    // A stale edit saves nothing.
    let head = host.head();
    let stale = host.edit(worker, "alice", 1, source).await.unwrap_err();
    assert!(
        stale.description.contains("Nothing was saved"),
        "{}",
        stale.description
    );
    assert_eq!(host.head(), head);

    // The fix runs again and clears the reason.
    let fixed = host.edit(worker, "alice", 2, source).await.unwrap();
    assert_eq!(
        fixed.version, 2,
        "the same code and rights are the same version"
    );
    assert_eq!(
        host.projects
            .run_state(TEAM_A, project.id)
            .await
            .unwrap()
            .cant_run_reason,
        None
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../crates/workspace_workers/fixtures/teams.sql")
)]
async fn a_teammate_cannot_change_what_someone_elses_project_runs(pool: PgPool) {
    let host = host(&pool, true);
    let project = host
        .projects
        .create(
            TEAM_A,
            "macro|alice@test.com",
            ProjectKind::Worker,
            "Lead sorter",
        )
        .await
        .unwrap();
    let worker = host
        .projects
        .run_state(TEAM_A, project.id)
        .await
        .unwrap()
        .worker_id
        .unwrap();
    let head = host.head();
    let takeover = [FileChange {
        path: "src/main.js".to_owned(),
        content: Some(b"export async function main() { return 'bob'; }\n".to_vec()),
    }];
    // Bob is on the team: he may read the project, not change its main.
    let refused = host
        .projects
        .write_and_commit(
            TEAM_A,
            project.id,
            "macro|bob@test.com",
            "main",
            Some(&head),
            &takeover,
            "mine now",
            "chat",
        )
        .await;
    assert!(matches!(refused, Err(Error::Forbidden)), "{refused:?}");
    assert_eq!(host.head(), head);
    // Nor through the worker tools: he cannot edit Alice's private worker.
    assert!(
        host.edit(worker, "bob", 1, "export async function main() {}\n")
            .await
            .is_err()
    );
    assert_eq!(host.head(), head);
    // He may write a draft; using it is Alice's call, and the version is hers.
    let draft = host
        .projects
        .create_draft(TEAM_A, project.id, "macro|bob@test.com")
        .await
        .unwrap();
    let reviewed = host
        .projects
        .write_and_commit(
            TEAM_A,
            project.id,
            "macro|bob@test.com",
            &draft.branch,
            Some(&head),
            &takeover,
            "idea",
            "chat",
        )
        .await
        .unwrap();
    assert!(matches!(
        host.projects
            .merge_draft(
                TEAM_A,
                project.id,
                "macro|bob@test.com",
                &draft.branch,
                &reviewed
            )
            .await,
        Err(Error::Forbidden)
    ));
    // Bob pushes again after Alice looked: her merge of what she saw is
    // refused, and main does not move.
    let swapped = host
        .projects
        .write_and_commit(
            TEAM_A,
            project.id,
            "macro|bob@test.com",
            &draft.branch,
            Some(&reviewed),
            &[FileChange {
                path: "src/main.js".to_owned(),
                content: Some(b"export async function main() { return 'swapped'; }\n".to_vec()),
            }],
            "one more",
            "chat",
        )
        .await
        .unwrap();
    let stale = host
        .projects
        .merge_draft(
            TEAM_A,
            project.id,
            "macro|alice@test.com",
            &draft.branch,
            &reviewed,
        )
        .await;
    assert!(
        matches!(&stale, Err(Error::Conflict { current_head: Some(now) }) if *now == swapped),
        "{stale:?}"
    );
    assert_eq!(host.head(), head);
    assert_eq!(host.read(worker, "alice").await.version, 1);
    // She looks again and uses what is there now.
    host.projects
        .merge_draft(
            TEAM_A,
            project.id,
            "macro|alice@test.com",
            &draft.branch,
            &swapped,
        )
        .await
        .unwrap();
    let read = host.read(worker, "alice").await;
    assert_eq!(read.version, 2);
    assert!(read.source.contains("return 'swapped'"));
    let author = sqlx::query_scalar::<_, String>(
        "SELECT created_by FROM worker_versions WHERE worker_id = $1 AND version = 2",
    )
    .bind(worker)
    .fetch_one(&host.pool)
    .await
    .unwrap();
    assert_eq!(author, "macro|alice@test.com");
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../crates/workspace_workers/fixtures/teams.sql")
)]
async fn with_workers_switched_off_no_project_becomes_a_worker(pool: PgPool) {
    let host = host(&pool, false);
    let project = host
        .projects
        .create(
            TEAM_A,
            "macro|alice@test.com",
            ProjectKind::Worker,
            "Lead sorter",
        )
        .await
        .unwrap();
    let head = host.head();
    host.projects
        .write_and_commit(
            TEAM_A,
            project.id,
            "macro|alice@test.com",
            "main",
            Some(&head),
            &[FileChange {
                path: "src/main.js".to_owned(),
                content: Some(b"export async function main() { return 2; }\n".to_vec()),
            }],
            "change",
            "chat",
        )
        .await
        .unwrap();
    assert_eq!(
        host.projects.run_state(TEAM_A, project.id).await.unwrap(),
        ProjectRunState::default()
    );
    assert_eq!(host.worker_rows().await, 0);
    let blocked = sqlx::query_scalar::<_, Option<String>>(
        "SELECT run_blocked_reason FROM code_projects WHERE id = $1",
    )
    .bind(project.id)
    .fetch_one(&host.pool)
    .await
    .unwrap();
    assert_eq!(blocked, None);
}
