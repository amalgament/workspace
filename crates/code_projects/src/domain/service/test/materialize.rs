//! A worker project runs: every change to its main files is built over the
//! real Git writer (a local bare remote) and handed to the runtime.

use super::*;
use crate::domain::ports::{WorkerBuild, WorkerRuntimePort};

/// A runtime that keeps what it was handed, as the host's workers would.
#[derive(Default)]
pub(crate) struct Runtime {
    builds: Mutex<Vec<WorkerBuild>>,
    worker: Mutex<Option<Uuid>>,
    /// Refuse a manifest that names anything, as an unknown field would be.
    refuse_manifests: Mutex<bool>,
    /// People besides the project's creator who may change what it runs.
    editors: Mutex<Vec<String>>,
}

#[async_trait]
impl WorkerRuntimePort for Runtime {
    async fn materialize(&self, _: &CodeProject, build: WorkerBuild) -> Result<(), String> {
        if *self.refuse_manifests.lock().unwrap() && build.manifest != serde_json::json!({}) {
            return Err("the manifest in amalgament.json is not valid".to_owned());
        }
        self.worker.lock().unwrap().get_or_insert_with(Uuid::now_v7);
        self.builds.lock().unwrap().push(build);
        Ok(())
    }
    async fn may_change(&self, project: &CodeProject, user: &str) -> Result<bool, Error> {
        Ok(user == project.created_by
            || self
                .editors
                .lock()
                .unwrap()
                .iter()
                .any(|editor| editor == user))
    }
    async fn worker_of(&self, _: Uuid) -> Result<Option<Uuid>, Error> {
        Ok(*self.worker.lock().unwrap())
    }
}

impl Runtime {
    fn count(&self) -> usize {
        self.builds.lock().unwrap().len()
    }
    fn last(&self) -> WorkerBuild {
        self.builds.lock().unwrap().last().cloned().unwrap()
    }
}

struct Fixture {
    _directory: tempfile::TempDir,
    repo: Arc<FakeRepo>,
    service: CodeProjectService,
    runtime: Arc<Runtime>,
    remote: std::path::PathBuf,
    team: Uuid,
}

async fn fixture() -> Fixture {
    let (directory, repo, service, remote) = real_git_service(None).await;
    let runtime = Arc::new(Runtime::default());
    Fixture {
        _directory: directory,
        repo,
        service: service.with_worker_runtime(runtime.clone()),
        runtime,
        remote,
        team: Uuid::new_v4(),
    }
}

fn file(path: &str, text: &str) -> FileChange {
    FileChange {
        path: path.into(),
        content: Some(text.as_bytes().to_vec()),
    }
}

const TWO_FILES: [(&str, &str); 2] = [
    (
        "src/main.js",
        "import { total } from './lib/math.js';\nexport async function main({ input }) { return total(input.numbers); }\n",
    ),
    (
        "src/lib/math.js",
        "export function total(numbers) { return numbers.reduce((a, b) => a + b, 0); }\n",
    ),
];

impl Fixture {
    async fn project(&self) -> (CodeProject, String) {
        let project = self
            .service
            .create(self.team, "user", ProjectKind::Worker, "Lead sorter")
            .await
            .unwrap();
        let head = project.head_sha.clone().unwrap();
        (project, head)
    }

    async fn write(&self, id: Uuid, by: &str, base: &str, files: &[(&str, &str)]) -> String {
        let changes: Vec<FileChange> = files.iter().map(|(path, text)| file(path, text)).collect();
        self.service
            .write_and_commit(
                self.team,
                id,
                by,
                "main",
                Some(base),
                &changes,
                "change",
                "chat",
            )
            .await
            .unwrap()
    }

    async fn reason(&self, id: Uuid) -> Option<String> {
        self.service
            .run_state(self.team, id)
            .await
            .unwrap()
            .cant_run_reason
    }
}

#[tokio::test]
async fn a_new_worker_project_runs_its_starter() {
    let fixture = fixture().await;
    let (project, head) = fixture.project().await;
    let build = fixture.runtime.last();
    assert_eq!(build.commit_sha, head);
    assert_eq!(build.author, "user");
    assert!(
        build
            .source
            .contains("async function main({ input, worker })")
    );
    assert_eq!(
        build.manifest,
        serde_json::json!({"reads": [], "writes": [], "connections": []})
    );
    let state = fixture
        .service
        .run_state(fixture.team, project.id)
        .await
        .unwrap();
    assert!(state.worker_id.is_some());
    assert_eq!(state.cant_run_reason, None);
}

#[tokio::test]
async fn a_write_to_main_builds_every_file_the_entry_imports() {
    let fixture = fixture().await;
    let (project, head) = fixture.project().await;
    let sha = fixture.write(project.id, "user", &head, &TWO_FILES).await;
    assert_eq!(fixture.runtime.count(), 2);
    let build = fixture.runtime.last();
    assert_eq!(build.commit_sha, sha);
    assert_eq!(build.note, "change");
    // Both files, read back from the commit, are in the one module.
    assert!(build.source.contains("function total(numbers)"));
    assert!(build.source.contains("return total(input.numbers)"));
    assert_eq!(build.bundle_sha256.len(), 64);
    assert_eq!(fixture.reason(project.id).await, None);
}

#[tokio::test]
async fn a_change_that_cannot_be_built_still_stands_and_says_why() {
    let fixture = fixture().await;
    let (project, head) = fixture.project().await;
    let good = fixture.write(project.id, "user", &head, &TWO_FILES).await;
    let built = fixture.runtime.count();
    let bad = fixture
        .write(
            project.id,
            "user",
            &good,
            &[(
                "src/main.js",
                "import _ from 'lodash';\nexport async function main() { return _; }\n",
            )],
        )
        .await;
    // The commit is main's head and in its history; nothing new runs.
    assert_eq!(remote_head(&fixture.remote, "main").await, bad);
    assert_eq!(
        fixture
            .repo
            .branch_head(fixture.team, project.id, "main")
            .await
            .unwrap(),
        Some(bad.clone())
    );
    assert_eq!(fixture.runtime.count(), built);
    assert_eq!(fixture.runtime.last().commit_sha, good);
    let reason = fixture.reason(project.id).await.unwrap();
    assert!(
        reason.contains("it imports \"lodash\", which is not a file in this project"),
        "{reason}"
    );
    // A fix clears the reason and runs.
    let fixed = fixture.write(project.id, "user", &bad, &TWO_FILES).await;
    assert_eq!(fixture.runtime.last().commit_sha, fixed);
    assert_eq!(fixture.reason(project.id).await, None);
}

#[tokio::test]
async fn a_manifest_the_runtime_refuses_leaves_the_version_before_it() {
    let fixture = fixture().await;
    let (project, head) = fixture.project().await;
    let good = fixture.write(project.id, "user", &head, &TWO_FILES).await;
    *fixture.runtime.refuse_manifests.lock().unwrap() = true;
    let bad = fixture
        .write(
            project.id,
            "user",
            &good,
            &[(
                "amalgament.json",
                r#"{"kind":"worker","entry":"src/main.js","manifest":{"secrets":["KEY"]}}"#,
            )],
        )
        .await;
    assert_ne!(bad, good);
    assert_eq!(fixture.runtime.last().commit_sha, good);
    assert_eq!(
        fixture.reason(project.id).await.as_deref(),
        Some("the manifest in amalgament.json is not valid")
    );
    // An unknown top-level field never reaches the runtime at all.
    *fixture.runtime.refuse_manifests.lock().unwrap() = false;
    let unknown = fixture
        .write(
            project.id,
            "user",
            &bad,
            &[(
                "amalgament.json",
                r#"{"kind":"worker","entry":"src/main.js","manifest":{},"env":{}}"#,
            )],
        )
        .await;
    assert_ne!(unknown, bad);
    assert_eq!(fixture.runtime.last().commit_sha, good);
    let reason = fixture.reason(project.id).await.unwrap();
    assert!(reason.contains("unknown field `env`"), "{reason}");
}

#[tokio::test]
async fn a_restore_builds_the_restored_files() {
    let fixture = fixture().await;
    let (project, head) = fixture.project().await;
    let first = fixture.write(project.id, "user", &head, &TWO_FILES).await;
    let second = fixture
        .write(
            project.id,
            "user",
            &first,
            &[(
                "src/lib/math.js",
                "export function total() { return -1; }\n",
            )],
        )
        .await;
    assert!(fixture.runtime.last().source.contains("return -1"));
    let restored = fixture
        .service
        .restore(
            fixture.team,
            project.id,
            "user",
            &first,
            &second,
            "Bring back the sum",
        )
        .await
        .unwrap();
    let build = fixture.runtime.last();
    assert_eq!(build.commit_sha, restored);
    assert_eq!(build.note, "Bring back the sum");
    assert!(build.source.contains("numbers.reduce"));
    assert!(!build.source.contains("return -1"));
}

#[tokio::test]
async fn a_draft_builds_nothing_until_it_is_used_and_then_as_the_person_using_it() {
    let fixture = fixture().await;
    fixture
        .runtime
        .editors
        .lock()
        .unwrap()
        .push("editor".into());
    let (project, head) = fixture.project().await;
    let draft = fixture
        .service
        .create_draft(fixture.team, project.id, "teammate")
        .await
        .unwrap();
    let changes: Vec<FileChange> = TWO_FILES
        .iter()
        .map(|(path, text)| file(path, text))
        .collect();
    // Any teammate writes to a draft; it is not what runs.
    fixture
        .service
        .write_and_commit(
            fixture.team,
            project.id,
            "teammate",
            &draft.branch,
            Some(&head),
            &changes,
            "draft change",
            "chat",
        )
        .await
        .unwrap();
    assert_eq!(fixture.runtime.count(), 1);
    let draft_head = head_of(&fixture.service, fixture.team, project.id, &draft.branch).await;
    // Using it is a change to what runs: not for the teammate.
    assert!(matches!(
        fixture
            .service
            .merge_draft(
                fixture.team,
                project.id,
                "teammate",
                &draft.branch,
                &draft_head
            )
            .await,
        Err(Error::Forbidden)
    ));
    assert_eq!(fixture.runtime.count(), 1);
    assert_eq!(remote_head(&fixture.remote, "main").await, head);
    let merged = fixture
        .service
        .merge_draft(
            fixture.team,
            project.id,
            "editor",
            &draft.branch,
            &draft_head,
        )
        .await
        .unwrap();
    let build = fixture.runtime.last();
    assert_eq!(build.commit_sha, merged);
    assert_eq!(merged, draft_head);
    // The version belongs to the person who chose to use the draft, and is
    // marked as something they used rather than wrote.
    assert_eq!(build.author, "editor");
    assert!(build.merged);
    assert!(build.source.contains("function total(numbers)"));
}

#[tokio::test]
async fn a_draft_that_moved_after_it_was_looked_at_is_not_used() {
    let fixture = fixture().await;
    let (project, head) = fixture.project().await;
    let draft = fixture
        .service
        .create_draft(fixture.team, project.id, "teammate")
        .await
        .unwrap();
    let write = |base: String, text: &'static str| {
        let service = fixture.service.clone();
        let branch = draft.branch.clone();
        let team = fixture.team;
        async move {
            service
                .write_and_commit(
                    team,
                    project.id,
                    "teammate",
                    &branch,
                    Some(&base),
                    &[file("src/main.js", text)],
                    "draft change",
                    "chat",
                )
                .await
                .unwrap()
        }
    };
    let reviewed = write(
        head.clone(),
        "export async function main() { return 'reviewed'; }\n",
    )
    .await;
    // The creator looks at the draft; then the teammate pushes once more.
    let swapped = write(
        reviewed.clone(),
        "export async function main() { return 'swapped in'; }\n",
    )
    .await;
    let refused = fixture
        .service
        .merge_draft(fixture.team, project.id, "user", &draft.branch, &reviewed)
        .await;
    assert!(
        matches!(&refused, Err(Error::Conflict { current_head: Some(now) }) if *now == swapped),
        "{refused:?}"
    );
    // Main did not move and nothing new runs.
    assert_eq!(remote_head(&fixture.remote, "main").await, head);
    assert_eq!(fixture.runtime.count(), 1);

    // The same holds when only the remote moved (a push whose record was
    // lost): the stored head still matches, the remote's does not.
    *fixture.repo.fail_next_record.lock().unwrap() = true;
    let lost = fixture
        .service
        .write_and_commit(
            fixture.team,
            project.id,
            "teammate",
            &draft.branch,
            Some(&swapped),
            &[file(
                "src/main.js",
                "export async function main() { return 'unrecorded'; }\n",
            )],
            "draft change",
            "chat",
        )
        .await;
    assert!(lost.is_err());
    assert_ne!(remote_head(&fixture.remote, &draft.branch).await, swapped);
    let refused = fixture
        .service
        .merge_draft(fixture.team, project.id, "user", &draft.branch, &swapped)
        .await;
    assert!(
        matches!(
            refused,
            Err(Error::Invalid("the draft changed since it was reviewed"))
        ),
        "{refused:?}"
    );
    assert_eq!(remote_head(&fixture.remote, "main").await, head);
    assert_eq!(fixture.runtime.count(), 1);
}

#[tokio::test]
async fn only_people_who_may_change_what_runs_write_to_main() {
    let fixture = fixture().await;
    let (project, head) = fixture.project().await;
    let refused = fixture
        .service
        .write_and_commit(
            fixture.team,
            project.id,
            "teammate",
            "main",
            Some(&head),
            &[file(
                "src/main.js",
                "export async function main() { return 'taken over'; }\n",
            )],
            "change",
            "chat",
        )
        .await;
    assert!(matches!(refused, Err(Error::Forbidden)));
    // Nothing was pushed, recorded or built.
    assert_eq!(remote_head(&fixture.remote, "main").await, head);
    assert_eq!(fixture.runtime.count(), 1);
    assert!(matches!(
        fixture
            .service
            .restore(
                fixture.team,
                project.id,
                "teammate",
                &head,
                &head,
                "restore"
            )
            .await,
        Err(Error::Forbidden)
    ));
    fixture
        .runtime
        .editors
        .lock()
        .unwrap()
        .push("teammate".into());
    fixture
        .write(project.id, "teammate", &head, &TWO_FILES)
        .await;
    assert_eq!(fixture.runtime.last().author, "teammate");
}

#[tokio::test]
async fn a_recovered_change_has_no_author_and_does_not_run() {
    let fixture = fixture().await;
    let (project, head) = fixture.project().await;
    *fixture.repo.fail_next_record.lock().unwrap() = true;
    let changes: Vec<FileChange> = TWO_FILES
        .iter()
        .map(|(path, text)| file(path, text))
        .collect();
    assert!(matches!(
        fixture
            .service
            .write_and_commit(
                fixture.team,
                project.id,
                "user",
                "main",
                Some(&head),
                &changes,
                "lost",
                "chat"
            )
            .await,
        Err(Error::Storage(_))
    ));
    // The push landed without its record, so nothing was built for it.
    assert_eq!(fixture.runtime.count(), 1);
    let lost = remote_head(&fixture.remote, "main").await;
    // The next write adopts it and is refused once as stale.
    let stale = fixture
        .service
        .write_and_commit(
            fixture.team,
            project.id,
            "user",
            "main",
            Some(&head),
            &changes,
            "again",
            "chat",
        )
        .await;
    assert!(
        matches!(stale, Err(Error::Conflict { current_head: Some(current) }) if current == lost)
    );
    assert_eq!(fixture.runtime.count(), 1);
    let reason = fixture.reason(project.id).await.unwrap();
    assert!(
        reason.contains("nobody is recorded as having made this change"),
        "{reason}"
    );
    // Saving again, as a known person, makes it run.
    let saved = fixture
        .write(
            project.id,
            "user",
            &lost,
            &[("README.md", "# Lead sorter\n\nSaved again.\n")],
        )
        .await;
    let build = fixture.runtime.last();
    assert_eq!(build.commit_sha, saved);
    assert_eq!(build.author, "user");
    assert!(build.source.contains("function total(numbers)"));
    assert_eq!(fixture.reason(project.id).await, None);
}

#[tokio::test]
async fn with_running_switched_off_a_worker_project_is_files_only() {
    let (_directory, repo, service, _remote) = real_git_service(None).await;
    let team = Uuid::new_v4();
    let project = service
        .create(team, "user", ProjectKind::Worker, "worker")
        .await
        .unwrap();
    let head = project.head_sha.clone().unwrap();
    // No runtime: anyone on the team writes, nothing is built or recorded.
    service
        .write_and_commit(
            team,
            project.id,
            "teammate",
            "main",
            Some(&head),
            &[file("src/main.js", "import _ from 'lodash';\n")],
            "change",
            "chat",
        )
        .await
        .unwrap();
    assert_eq!(
        service.run_state(team, project.id).await.unwrap(),
        ProjectRunState::default()
    );
    assert_eq!(*repo.run_blocked.lock().unwrap(), None);
}

#[tokio::test]
async fn other_kinds_of_project_never_reach_the_runtime() {
    let fixture = fixture().await;
    let project = fixture
        .service
        .create(fixture.team, "user", ProjectKind::Site, "site")
        .await
        .unwrap();
    let head = project.head_sha.clone().unwrap();
    fixture
        .service
        .write_and_commit(
            fixture.team,
            project.id,
            "teammate",
            "main",
            Some(&head),
            &[file("site/index.html", "<p>hi</p>\n")],
            "change",
            "chat",
        )
        .await
        .unwrap();
    assert_eq!(fixture.runtime.count(), 0);
    assert_eq!(
        fixture
            .service
            .run_state(fixture.team, project.id)
            .await
            .unwrap(),
        ProjectRunState::default()
    );
}

#[tokio::test]
async fn editing_the_entry_replaces_the_file_the_project_names() {
    let repo = Arc::new(FakeRepo::default());
    let runtime = Arc::new(Runtime::default());
    // The artifacts fake answers the project file a test gives it.
    let artifacts = Arc::new(FakeArtifacts::default());
    let directory = tempfile::tempdir().unwrap();
    let remote = directory.path().join("remote.git");
    assert!(
        tokio::process::Command::new("git")
            .args(["init", "--bare"])
            .arg(&remote)
            .output()
            .await
            .unwrap()
            .status
            .success()
    );
    *artifacts.remote.lock().unwrap() = Some(format!("file://{}", remote.display()));
    let service = CodeProjectService::new(
        repo.clone(),
        artifacts.clone(),
        Arc::new(
            crate::outbound::git_writer::GitWriter::new(directory.path().join("cache"))
                .allowing_local_remotes(),
        ),
        Arc::new(FakeScanner),
        "dev".into(),
    )
    .with_worker_runtime(runtime.clone());
    let team = Uuid::new_v4();
    let project = service
        .create(team, "user", ProjectKind::Worker, "worker")
        .await
        .unwrap();
    let head = project.head_sha.clone().unwrap();
    // The project names another entry.
    let named = r#"{"kind":"worker","entry":"src/start.mjs","manifest":{}}"#;
    let moved = service
        .write_and_commit(
            team,
            project.id,
            "user",
            "main",
            Some(&head),
            &[
                file("amalgament.json", named),
                file(
                    "src/start.mjs",
                    "export async function main() { return 'old'; }\n",
                ),
            ],
            "move the entry",
            "chat",
        )
        .await
        .unwrap();
    *artifacts.project_file.lock().unwrap() = Some(named.as_bytes().to_vec());
    let edited = service
        .write_worker_entry(
            team,
            project.id,
            "user",
            Some("export async function main() { return 'new'; }\n"),
            None,
            "Return new",
            "chat",
        )
        .await
        .unwrap();
    assert_ne!(edited, moved);
    let build = runtime.last();
    assert_eq!(build.commit_sha, edited);
    assert_eq!(build.note, "Return new");
    assert!(build.source.contains("return 'new'"));
    // A manifest edit rewrites the project file and keeps the entry.
    let manifest =
        serde_json::json!({"connections": [{"app": "gmail", "actions": ["GMAIL_FETCH_EMAILS"]}]});
    service
        .write_worker_entry(
            team,
            project.id,
            "user",
            None,
            Some(manifest.clone()),
            "Reach mail",
            "chat",
        )
        .await
        .unwrap();
    let build = runtime.last();
    assert_eq!(build.manifest, manifest);
    assert!(build.source.contains("return 'new'"));
}

#[tokio::test]
async fn a_path_with_a_control_character_or_a_unicode_line_break_is_refused() {
    let fixture = fixture().await;
    let (project, head) = fixture.project().await;
    for path in [
        "src/a\u{2028}b.js",
        "src/a\u{2029}b.js",
        "src/a\nb.js",
        "src/a\u{0}b.js",
    ] {
        let refused = fixture
            .service
            .write_and_commit(
                fixture.team,
                project.id,
                "user",
                "main",
                Some(&head),
                &[file(path, "export const a = 1;\n")],
                "change",
                "chat",
            )
            .await;
        assert!(
            matches!(refused, Err(Error::Invalid("path"))),
            "{path:?}: {refused:?}"
        );
    }
    assert_eq!(remote_head(&fixture.remote, "main").await, head);
}
