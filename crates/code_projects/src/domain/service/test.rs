use super::*;
use crate::domain::ports::{PushedCommit, RemoteLineage, RepoToken};
use async_trait::async_trait;
use std::sync::Mutex;

pub(crate) mod materialize;

pub(crate) struct FakeScanner;
#[async_trait]
impl SecretScanPort for FakeScanner {
    async fn scan(&self, changes: &[FileChange], _message: &str) -> Result<(), Error> {
        if changes
            .iter()
            .filter_map(|change| change.content.as_ref())
            .any(|content| content.windows(7).any(|window| window == b"blocked"))
        {
            return Err(Error::Invalid("secret detected"));
        }
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct FakeRepo {
    project: Mutex<Option<CodeProject>>,
    commits: Mutex<Vec<CodeCommit>>,
    drafts: Mutex<Vec<CodeDraft>>,
    count_override: Mutex<Option<i64>>,
    delete_denied: Mutex<bool>,
    /// The next record of a pushed commit fails, as a lost database would.
    fail_next_record: Mutex<bool>,
    /// When set, a record waits here after telling `record_started`.
    record_gate: Mutex<Option<Arc<tokio::sync::Notify>>>,
    record_started: tokio::sync::Notify,
    recorded: tokio::sync::Notify,
    /// Why the newest main version cannot run, as the service recorded it.
    run_blocked: Mutex<Option<String>>,
}
impl FakeRepo {
    fn lose_record(&self) -> Result<(), Error> {
        if std::mem::take(&mut *self.fail_next_record.lock().unwrap()) {
            return Err(Error::Storage("record lost".into()));
        }
        Ok(())
    }
    fn open_draft(&self, id: Uuid, branch: &str) -> bool {
        self.drafts
            .lock()
            .unwrap()
            .iter()
            .any(|d| d.project_id == id && d.branch == branch && d.state == "open")
    }
}
#[async_trait]
impl CodeProjectRepo for FakeRepo {
    async fn can_delete(&self, _: Uuid, _: &str) -> Result<bool, Error> {
        Ok(!*self.delete_denied.lock().unwrap())
    }
    async fn count(&self, _team: Uuid) -> Result<i64, Error> {
        Ok(self
            .count_override
            .lock()
            .unwrap()
            .unwrap_or(i64::from(self.project.lock().unwrap().is_some())))
    }
    async fn create(&self, project: &CodeProject, initial: &CodeCommit) -> Result<(), Error> {
        *self.project.lock().unwrap() = Some(project.clone());
        self.commits.lock().unwrap().push(initial.clone());
        Ok(())
    }
    async fn list(&self, team: Uuid) -> Result<Vec<CodeProject>, Error> {
        Ok(self
            .project
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.team_id == team && p.deleted_at.is_none())
            .cloned()
            .collect())
    }
    async fn get(&self, team: Uuid, id: Uuid) -> Result<Option<CodeProject>, Error> {
        Ok(self
            .project
            .lock()
            .unwrap()
            .as_ref()
            .filter(|p| p.team_id == team && p.id == id && p.deleted_at.is_none())
            .cloned())
    }
    async fn branch_head(
        &self,
        team: Uuid,
        id: Uuid,
        branch: &str,
    ) -> Result<Option<String>, Error> {
        let project = self.get(team, id).await?;
        Ok(if branch == "main" {
            project.and_then(|p| p.head_sha)
        } else {
            let commit = self
                .commits
                .lock()
                .unwrap()
                .iter()
                .rev()
                .find(|c| c.project_id == id && c.branch == branch)
                .map(|c| c.sha.clone());
            commit.or_else(|| {
                self.drafts
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|d| d.project_id == id && d.branch == branch && d.state == "open")
                    .map(|d| d.base_sha.clone())
            })
        })
    }
    async fn record_commit(
        &self,
        team: Uuid,
        commit: &CodeCommit,
        expected: Option<&str>,
        tree_bytes: i64,
    ) -> Result<bool, Error> {
        let gate = self.record_gate.lock().unwrap().clone();
        if let Some(gate) = gate {
            self.record_started.notify_one();
            gate.notified().await;
        }
        self.lose_record()?;
        let head = self
            .branch_head(team, commit.project_id, &commit.branch)
            .await?;
        if commit.branch != "main" && !self.open_draft(commit.project_id, &commit.branch) {
            return Ok(false);
        }
        {
            let mut guard = self.project.lock().unwrap();
            let Some(project) = guard
                .as_mut()
                .filter(|p| p.team_id == team && p.id == commit.project_id)
            else {
                return Ok(false);
            };
            if head.as_deref() != expected && head.as_deref() != Some(commit.sha.as_str()) {
                return Ok(false);
            }
            if commit.branch == "main" {
                project.head_sha = Some(commit.sha.clone());
                project.size_bytes = tree_bytes;
            }
            let mut commits = self.commits.lock().unwrap();
            commits.retain(|c| !(c.sha == commit.sha && c.via == "recovered"));
            if !commits.iter().any(|c| c.sha == commit.sha) {
                commits.push(commit.clone());
            }
        }
        self.recorded.notify_one();
        Ok(true)
    }
    async fn adopt_remote(
        &self,
        team: Uuid,
        id: Uuid,
        branch: &str,
        expected: &str,
        new_head: &str,
        commits: &[CodeCommit],
        tree_bytes: i64,
    ) -> Result<bool, Error> {
        if self.branch_head(team, id, branch).await?.as_deref() != Some(expected) {
            return Ok(false);
        }
        let mut stored = self.commits.lock().unwrap();
        if branch == "main" {
            let mut guard = self.project.lock().unwrap();
            let Some(project) = guard.as_mut() else {
                return Ok(false);
            };
            project.head_sha = Some(new_head.into());
            project.size_bytes = tree_bytes;
            let merged: Vec<String> = stored
                .iter()
                .filter(|c| c.sha == new_head && c.branch != "main")
                .map(|c| c.branch.clone())
                .collect();
            for draft in self.drafts.lock().unwrap().iter_mut() {
                if merged.contains(&draft.branch) && draft.state == "open" {
                    draft.state = "merged".into();
                }
            }
        }
        for commit in commits {
            if !stored.iter().any(|c| c.sha == commit.sha) {
                stored.push(commit.clone());
            }
        }
        Ok(true)
    }
    async fn history(
        &self,
        team: Uuid,
        id: Uuid,
        reference: Option<&str>,
        limit: i64,
    ) -> Result<Vec<CodeCommit>, Error> {
        let Some(project) = self.get(team, id).await? else {
            return Ok(vec![]);
        };
        Ok(self
            .commits
            .lock()
            .unwrap()
            .iter()
            .rev()
            .filter(|commit| {
                reference.map_or_else(
                    || commit.branch == project.default_branch,
                    |reference| commit.branch == reference || commit.sha == reference,
                )
            })
            .take(limit as usize)
            .cloned()
            .collect())
    }
    async fn create_draft(&self, _team: Uuid, draft: &CodeDraft) -> Result<(), Error> {
        self.drafts.lock().unwrap().push(draft.clone());
        Ok(())
    }
    async fn list_drafts(&self, team: Uuid, id: Uuid) -> Result<Vec<CodeDraft>, Error> {
        if self.get(team, id).await?.is_none() {
            return Ok(vec![]);
        }
        Ok(self
            .drafts
            .lock()
            .unwrap()
            .iter()
            .filter(|draft| draft.project_id == id && draft.state == "open")
            .cloned()
            .collect())
    }
    async fn get_draft(
        &self,
        team: Uuid,
        id: Uuid,
        branch: &str,
    ) -> Result<Option<CodeDraft>, Error> {
        if self.get(team, id).await?.is_none() {
            return Ok(None);
        }
        Ok(self
            .drafts
            .lock()
            .unwrap()
            .iter()
            .find(|d| d.project_id == id && d.branch == branch)
            .cloned())
    }
    async fn set_draft_state(
        &self,
        _team: Uuid,
        id: Uuid,
        branch: &str,
        state: &str,
    ) -> Result<(), Error> {
        if let Some(d) = self
            .drafts
            .lock()
            .unwrap()
            .iter_mut()
            .find(|d| d.project_id == id && d.branch == branch)
        {
            d.state = state.into();
        }
        Ok(())
    }
    async fn fast_forward_draft(
        &self,
        team: Uuid,
        id: Uuid,
        branch: &str,
        expected_main: &str,
        new_head: &str,
        tree_bytes: i64,
    ) -> Result<bool, Error> {
        self.lose_record()?;
        let mut guard = self.project.lock().unwrap();
        let Some(p) = guard.as_mut().filter(|p| {
            p.team_id == team && p.id == id && p.head_sha.as_deref() == Some(expected_main)
        }) else {
            return Ok(false);
        };
        p.head_sha = Some(new_head.into());
        p.size_bytes = tree_bytes;
        for draft in self.drafts.lock().unwrap().iter_mut() {
            if draft.project_id == id && draft.branch == branch {
                draft.state = "merged".into();
            }
        }
        Ok(true)
    }
    async fn set_run_blocked(&self, _: Uuid, _: Uuid, reason: Option<&str>) -> Result<(), Error> {
        *self.run_blocked.lock().unwrap() = reason.map(str::to_owned);
        Ok(())
    }
    async fn run_blocked(&self, _: Uuid, _: Uuid) -> Result<Option<String>, Error> {
        Ok(self.run_blocked.lock().unwrap().clone())
    }
    async fn soft_delete(&self, team: Uuid, id: Uuid) -> Result<bool, Error> {
        let mut guard = self.project.lock().unwrap();
        let Some(p) = guard
            .as_mut()
            .filter(|p| p.team_id == team && p.id == id && p.deleted_at.is_none())
        else {
            return Ok(false);
        };
        p.deleted_at = Some(Utc::now());
        Ok(true)
    }
}

#[derive(Default)]
pub(crate) struct FakeArtifacts {
    revokes: Mutex<u32>,
    remote: Mutex<Option<String>>,
    deletes: Mutex<u32>,
    mint_fail: Mutex<bool>,
    /// What reading `amalgament.json` answers, when a test sets it.
    project_file: Mutex<Option<Vec<u8>>>,
    /// The repositories read-only tokens were minted for.
    read_mints: Mutex<Vec<String>>,
}
#[async_trait]
impl ArtifactsRepoPort for FakeArtifacts {
    async fn create_repo(&self, _: &str, _: &str) -> Result<String, Error> {
        Ok(self
            .remote
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| "file:///fake".into()))
    }
    async fn repo_remote(&self, _: &str, _: &str) -> Result<String, Error> {
        Ok(self
            .remote
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| "file:///fake".into()))
    }
    async fn delete_repo(&self, _: &str, _: &str) -> Result<(), Error> {
        *self.deletes.lock().unwrap() += 1;
        Ok(())
    }
    async fn mint_token(&self, _: &str, _: &str) -> Result<RepoToken, Error> {
        if *self.mint_fail.lock().unwrap() {
            return Err(Error::Artifacts("mint failed".into()));
        }
        Ok(RepoToken {
            id: "fake-id".into(),
            secret: zeroize::Zeroizing::new("fake-secret".into()),
        })
    }
    async fn mint_read_token(&self, _: &str, repo: &str) -> Result<RepoToken, Error> {
        self.read_mints.lock().unwrap().push(repo.to_owned());
        Ok(RepoToken {
            id: "fake-read-id".into(),
            secret: zeroize::Zeroizing::new("fake-read-secret".into()),
        })
    }
    async fn revoke_token(&self, _: &str, _: &str) -> Result<(), Error> {
        *self.revokes.lock().unwrap() += 1;
        Ok(())
    }
    async fn list_tokens(&self, _: &str, _: &str) -> Result<Vec<String>, Error> {
        Ok(vec!["active-token".into()])
    }
    async fn read_file(
        &self,
        _: &str,
        _: &str,
        _: &str,
        path: &str,
    ) -> Result<Option<Vec<u8>>, Error> {
        if path == crate::domain::bundle::PROJECT_FILE
            && let Some(file) = self.project_file.lock().unwrap().clone()
        {
            return Ok(Some(file));
        }
        Ok(Some(b"file".to_vec()))
    }
    async fn tree(&self, _: &str, _: &str, hash: &str) -> Result<serde_json::Value, Error> {
        Ok(match hash {
            "root" => serde_json::json!([
                {"name": "src", "hash": "child", "type": "tree", "mode": "040000"},
                {"name": "README.md", "hash": "blob", "type": "blob", "mode": "100644"}
            ]),
            "child" => serde_json::json!([
                {"name": "main.rs", "hash": "blob", "type": "blob", "mode": "100644"}
            ]),
            _ => return Err(Error::NotFound),
        })
    }
    async fn log(&self, _: &str, _: &str, _: &str, _: u32) -> Result<serde_json::Value, Error> {
        Ok(serde_json::json!([]))
    }
    async fn commit(&self, _: &str, _: &str, _: &str) -> Result<serde_json::Value, Error> {
        Ok(serde_json::json!({"treeHash": "root"}))
    }
    async fn blob(&self, _: &str, _: &str, _: &str) -> Result<Vec<u8>, Error> {
        Ok(vec![])
    }
}

#[derive(Default)]
pub(crate) struct FakeGit {
    writes: Mutex<u32>,
}
/// The head a person would have looked at before using a draft.
pub(crate) async fn head_of(
    service: &CodeProjectService,
    team: Uuid,
    id: Uuid,
    branch: &str,
) -> String {
    service
        .branch_head(team, id, branch)
        .await
        .ok()
        .flatten()
        .unwrap_or_default()
}
fn pushed(sha: impl Into<String>) -> PushedCommit {
    PushedCommit {
        sha: sha.into(),
        tree_bytes: 0,
    }
}
#[async_trait]
impl GitWriterPort for FakeGit {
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
        Ok(b"export".to_vec())
    }
    async fn write(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: &[FileChange],
        _: &str,
        _: &str,
        _: &str,
    ) -> Result<PushedCommit, Error> {
        *self.writes.lock().unwrap() += 1;
        Ok(pushed(format!("sha{}", self.writes.lock().unwrap())))
    }
    async fn restore(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
    ) -> Result<PushedCommit, Error> {
        Ok(pushed("restore-sha"))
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
        Ok("diff".into())
    }
    async fn create_branch(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
    ) -> Result<(), Error> {
        Ok(())
    }
    async fn merge_fast_forward(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
    ) -> Result<PushedCommit, Error> {
        Ok(pushed("merged"))
    }
    async fn delete_branch(&self, _: &str, _: &str, _: &str, _: &str) -> Result<(), Error> {
        Ok(())
    }
}

#[tokio::test]
async fn team_scope_stale_guard_caps_and_restore_history() {
    let team = Uuid::new_v4();
    let other = Uuid::new_v4();
    let repo = Arc::new(FakeRepo::default());
    let artifacts = Arc::new(FakeArtifacts::default());
    let git = Arc::new(FakeGit::default());
    let service = CodeProjectService::new(
        repo.clone(),
        artifacts.clone(),
        git.clone(),
        Arc::new(FakeScanner),
        "dev".into(),
    );
    let project = service
        .create(team, "user", ProjectKind::Worker, "worker")
        .await
        .unwrap();
    let initial = project.head_sha.clone().unwrap();
    assert!(project.repo.starts_with("p-"));
    assert!(matches!(
        service
            .list_files_under(team, project.id, None, Some("../private"))
            .await,
        Err(Error::Invalid("path"))
    ));
    assert!(matches!(
        service.get(other, project.id).await,
        Err(Error::NotFound)
    ));
    assert_eq!(
        service
            .export(team, project.id, Some(&"a".repeat(40)), "zip")
            .await
            .unwrap(),
        b"export"
    );
    assert!(matches!(
        service
            .export(other, project.id, Some(&"a".repeat(40)), "zip")
            .await,
        Err(Error::NotFound)
    ));
    assert_eq!(service.list(other).await.unwrap().len(), 0);
    assert!(matches!(
        service
            .read_file(other, project.id, None, "README.md")
            .await,
        Err(Error::NotFound)
    ));
    let before = *artifacts.revokes.lock().unwrap();
    assert!(matches!(
        service
            .write_and_commit(
                team,
                project.id,
                "user",
                "main",
                Some(&initial),
                &[FileChange {
                    path: "README.md".into(),
                    content: Some(b"blocked".to_vec())
                }],
                "blocked",
                "chat",
            )
            .await,
        Err(Error::Invalid("secret detected"))
    ));
    assert_eq!(*artifacts.revokes.lock().unwrap(), before);
    let change = FileChange {
        path: "README.md".into(),
        content: Some(b"hello".to_vec()),
    };
    let first = service
        .write_and_commit(
            team,
            project.id,
            "user",
            "main",
            Some(&initial),
            &[change.clone()],
            "first",
            "chat",
        )
        .await
        .unwrap();
    assert!(
        matches!(service.write_and_commit(team, project.id, "user", "main", Some(&initial), &[change.clone()], "stale", "chat").await, Err(Error::Conflict { current_head: Some(head) }) if head == first)
    );
    assert!(matches!(
        service
            .write_and_commit(
                team,
                project.id,
                "user",
                "main",
                Some(&first),
                &[FileChange {
                    path: "big".into(),
                    content: Some(vec![0; MAX_FILE_BYTES + 1])
                }],
                "big",
                "chat"
            )
            .await,
        Err(Error::Limit("file size"))
    ));
    assert_eq!(*git.writes.lock().unwrap(), 2);
    let restored = service
        .restore(team, project.id, "user", &first, &first, "restore")
        .await
        .unwrap();
    assert_eq!(restored, "restore-sha");
    assert_eq!(
        service
            .history(team, project.id, None, 10)
            .await
            .unwrap()
            .len(),
        3
    );
    assert_eq!(*artifacts.revokes.lock().unwrap(), 4);
    *repo.delete_denied.lock().unwrap() = true;
    assert!(matches!(
        service.soft_delete(team, project.id, "user").await,
        Err(Error::Forbidden)
    ));
    *repo.delete_denied.lock().unwrap() = false;
    service.soft_delete(team, project.id, "user").await.unwrap();
    // Create, two writes and the export each revoked their token; delete adds one.
    assert_eq!(*artifacts.revokes.lock().unwrap(), 5);
    assert!(matches!(
        service.history(team, project.id, None, 10).await,
        Err(Error::NotFound)
    ));
}

#[tokio::test]
async fn reads_drafts_merge_and_drop_are_team_scoped() {
    let team = Uuid::new_v4();
    let other = Uuid::new_v4();
    let repo = Arc::new(FakeRepo::default());
    let service = CodeProjectService::new(
        repo.clone(),
        Arc::new(FakeArtifacts::default()),
        Arc::new(FakeGit::default()),
        Arc::new(FakeScanner),
        "dev".into(),
    );
    let project = service
        .create(team, "user", ProjectKind::Site, "site")
        .await
        .unwrap();
    let initial = project.head_sha.clone().unwrap();
    let first = service
        .write_and_commit(
            team,
            project.id,
            "user",
            "main",
            Some(&initial),
            &[FileChange {
                path: "README.md".into(),
                content: Some(b"first".to_vec()),
            }],
            "first",
            "chat",
        )
        .await
        .unwrap();
    assert_eq!(
        service
            .read_file(team, project.id, None, "README.md")
            .await
            .unwrap(),
        Some(b"file".to_vec())
    );
    assert_eq!(
        service.list_files(team, project.id, None).await.unwrap(),
        serde_json::json!([
            {"name": "src", "hash": "child", "type": "tree", "mode": "040000", "path": "src"},
            {"name": "README.md", "hash": "blob", "type": "blob", "mode": "100644", "path": "README.md"}
        ])
    );
    assert_eq!(
        service
            .list_files_under(team, project.id, None, Some("src"))
            .await
            .unwrap(),
        serde_json::json!([
            {"name": "main.rs", "hash": "blob", "type": "blob", "mode": "100644", "path": "src/main.rs"}
        ])
    );
    assert_eq!(
        service
            .diff(team, project.id, &first, &first)
            .await
            .unwrap(),
        "diff"
    );
    let draft = service
        .create_draft(team, project.id, "user")
        .await
        .unwrap();
    assert_eq!(
        service.list_drafts(team, project.id).await.unwrap().len(),
        1
    );
    assert!(matches!(
        service.list_drafts(other, project.id).await,
        Err(Error::NotFound)
    ));
    assert!(matches!(
        service.drop_draft(other, project.id, &draft.branch).await,
        Err(Error::NotFound)
    ));
    let draft_sha = service
        .write_and_commit(
            team,
            project.id,
            "user",
            &draft.branch,
            Some(&first),
            &[FileChange {
                path: "README.md".into(),
                content: Some(b"draft".to_vec()),
            }],
            "draft",
            "chat",
        )
        .await
        .unwrap();
    assert!(!draft_sha.is_empty());
    assert!(
        service
            .history(team, project.id, None, 10)
            .await
            .unwrap()
            .iter()
            .all(|commit| commit.branch == "main")
    );
    assert_eq!(
        service
            .history(team, project.id, Some(&draft.branch), 10)
            .await
            .unwrap()
            .iter()
            .map(|commit| commit.sha.as_str())
            .collect::<Vec<_>>(),
        vec![draft_sha.as_str()]
    );
    assert_eq!(
        service
            .history(team, project.id, Some(&draft_sha), 10)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        service
            .merge_draft(
                team,
                project.id,
                "user",
                &draft.branch,
                &head_of(&service, team, project.id, &draft.branch).await
            )
            .await
            .unwrap(),
        "merged"
    );
    assert_eq!(
        repo.branch_head(team, project.id, "main")
            .await
            .unwrap()
            .as_deref(),
        Some("merged")
    );
    assert!(
        service
            .list_drafts(team, project.id)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        service.drop_draft(team, project.id, &draft.branch).await,
        Err(Error::NotFound)
    ));
    // Merging it again says it was already merged, not that the project is
    // missing. Another team, and a draft that never existed, still read as
    // not found.
    let again = service
        .merge_draft(team, project.id, "user", &draft.branch, &draft_sha)
        .await
        .unwrap_err();
    assert!(matches!(again, Error::DraftMerged), "{again:?}");
    assert_eq!(again.to_string(), "this draft was already merged");
    for (asking, branch) in [
        (other, draft.branch.as_str()),
        (team, "draft/never-opened"),
    ] {
        let missing = service
            .merge_draft(asking, project.id, "user", branch, &draft_sha)
            .await
            .unwrap_err();
        assert!(matches!(missing, Error::NotFound), "{missing:?}");
        assert_eq!(missing.to_string(), "project not found");
    }
    // A merged draft takes no more writes, and neither does a branch that
    // was never opened as a draft.
    for branch in [draft.branch.as_str(), "draft/never-opened"] {
        assert!(matches!(
            service
                .write_and_commit(
                    team,
                    project.id,
                    "user",
                    branch,
                    Some(&draft_sha),
                    &[FileChange {
                        path: "README.md".into(),
                        content: Some(b"late".to_vec()),
                    }],
                    "late",
                    "chat",
                )
                .await,
            Err(Error::NotFound)
        ));
    }
    let second = service
        .create_draft(team, project.id, "user")
        .await
        .unwrap();
    service
        .drop_draft(team, project.id, &second.branch)
        .await
        .unwrap();
    assert!(matches!(
        service
            .merge_draft(
                team,
                project.id,
                "user",
                &second.branch,
                &head_of(&service, team, project.id, &second.branch).await
            )
            .await,
        Err(Error::NotFound)
    ));
}

#[tokio::test]
async fn team_commit_and_repo_caps_refuse_writes() {
    let team = Uuid::new_v4();
    let repo = Arc::new(FakeRepo::default());
    let service = CodeProjectService::new(
        repo.clone(),
        Arc::new(FakeArtifacts::default()),
        Arc::new(FakeGit::default()),
        Arc::new(FakeScanner),
        "dev".into(),
    );
    *repo.count_override.lock().unwrap() = Some(MAX_TEAM_PROJECTS);
    assert!(matches!(
        service
            .create(team, "user", ProjectKind::Worker, "worker")
            .await,
        Err(Error::Limit("projects per team"))
    ));
    *repo.count_override.lock().unwrap() = None;
    let project = service
        .create(team, "user", ProjectKind::Worker, "worker")
        .await
        .unwrap();
    let head = project.head_sha.unwrap();
    let changes = [
        FileChange {
            path: "a".into(),
            content: Some(vec![0; MAX_FILE_BYTES]),
        },
        FileChange {
            path: "b".into(),
            content: Some(vec![0; MAX_FILE_BYTES]),
        },
    ];
    assert!(matches!(
        service
            .write_and_commit(
                team,
                project.id,
                "user",
                "main",
                Some(&head),
                &changes,
                "large",
                "chat"
            )
            .await,
        Err(Error::Limit("commit size"))
    ));
}

#[tokio::test]
async fn real_git_writer_uses_minted_token_and_revokes_it() {
    use crate::outbound::git_writer::GitWriter;
    use tokio::process::Command;
    let directory = tempfile::tempdir().unwrap();
    let remote = directory.path().join("remote.git");
    assert!(
        Command::new("git")
            .args(["init", "--bare"])
            .arg(&remote)
            .output()
            .await
            .unwrap()
            .status
            .success()
    );
    let artifacts = Arc::new(FakeArtifacts::default());
    *artifacts.remote.lock().unwrap() = Some(format!("file://{}", remote.display()));
    let repo = Arc::new(FakeRepo::default());
    let service = CodeProjectService::new(
        repo,
        artifacts.clone(),
        Arc::new(GitWriter::new(directory.path().join("cache")).allowing_local_remotes()),
        Arc::new(FakeScanner),
        "dev".into(),
    );
    let team = Uuid::new_v4();
    let project = service
        .create(team, "user", ProjectKind::Worker, "worker")
        .await
        .unwrap();
    let first = project.head_sha.unwrap();
    let second = service
        .write_and_commit(
            team,
            project.id,
            "user",
            "main",
            Some(&first),
            &[FileChange {
                path: "README.md".into(),
                content: Some(b"changed".to_vec()),
            }],
            "change",
            "chat",
        )
        .await
        .unwrap();
    assert_ne!(first, second);
    assert_eq!(*artifacts.revokes.lock().unwrap(), 2);
}

#[tokio::test]
async fn failed_token_mint_cleans_up_new_repo() {
    let artifacts = Arc::new(FakeArtifacts::default());
    *artifacts.mint_fail.lock().unwrap() = true;
    let repo = Arc::new(FakeRepo::default());
    let service = CodeProjectService::new(
        repo.clone(),
        artifacts.clone(),
        Arc::new(FakeGit::default()),
        Arc::new(FakeScanner),
        "dev".into(),
    );
    assert!(matches!(
        service
            .create(Uuid::new_v4(), "user", ProjectKind::Worker, "worker")
            .await,
        Err(Error::Artifacts(_))
    ));
    assert_eq!(*artifacts.deletes.lock().unwrap(), 1);
    assert!(repo.project.lock().unwrap().is_none());
}

/// A service over the real Git writer and a local bare remote.
pub(crate) async fn real_git_service(
    max_tree_bytes: Option<i64>,
) -> (
    tempfile::TempDir,
    Arc<FakeRepo>,
    CodeProjectService,
    std::path::PathBuf,
) {
    use crate::outbound::git_writer::GitWriter;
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
    let artifacts = Arc::new(FakeArtifacts::default());
    *artifacts.remote.lock().unwrap() = Some(format!("file://{}", remote.display()));
    let repo = Arc::new(FakeRepo::default());
    let mut writer = GitWriter::new(directory.path().join("cache")).allowing_local_remotes();
    if let Some(max) = max_tree_bytes {
        writer = writer.with_max_tree_bytes(max);
    }
    let service = CodeProjectService::new(
        repo.clone(),
        artifacts,
        Arc::new(writer),
        Arc::new(FakeScanner),
        "dev".into(),
    );
    (directory, repo, service, remote)
}

async fn remote_head(remote: &std::path::Path, branch: &str) -> String {
    let output = tokio::process::Command::new("git")
        .arg(format!("--git-dir={}", remote.display()))
        .args(["rev-parse", &format!("refs/heads/{branch}")])
        .output()
        .await
        .unwrap();
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn readme(text: &str) -> [FileChange; 1] {
    [FileChange {
        path: "README.md".into(),
        content: Some(text.as_bytes().to_vec()),
    }]
}

#[tokio::test]
async fn a_push_whose_record_was_lost_is_adopted_after_one_conflict() {
    let (_directory, repo, service, remote) = real_git_service(None).await;
    let team = Uuid::new_v4();
    let project = service
        .create(team, "user", ProjectKind::Worker, "worker")
        .await
        .unwrap();
    let initial = project.head_sha.unwrap();
    // The push lands, the record does not.
    *repo.fail_next_record.lock().unwrap() = true;
    assert!(matches!(
        service
            .write_and_commit(
                team,
                project.id,
                "user",
                "main",
                Some(&initial),
                &readme("lost"),
                "lost record",
                "chat",
            )
            .await,
        Err(Error::Storage(_))
    ));
    let pushed = remote_head(&remote, "main").await;
    assert_ne!(pushed, initial);
    assert_eq!(
        repo.branch_head(team, project.id, "main")
            .await
            .unwrap()
            .as_deref(),
        Some(initial.as_str())
    );
    // The next write is refused once, as an ordinary stale edit naming the
    // true head, and the missing commit is on record as recovered.
    let stale = service
        .write_and_commit(
            team,
            project.id,
            "user",
            "main",
            Some(&initial),
            &readme("retry"),
            "retry",
            "chat",
        )
        .await;
    assert!(
        matches!(&stale, Err(Error::Conflict { current_head: Some(head) }) if *head == pushed),
        "{stale:?}"
    );
    let history = service.history(team, project.id, None, 10).await.unwrap();
    assert_eq!(history[0].sha, pushed);
    assert_eq!(history[0].via, "recovered");
    assert_eq!(history[0].author_user_id, None);
    assert_eq!(history[0].parent_sha.as_deref(), Some(initial.as_str()));
    assert_eq!(history[0].message, "lost record");
    // From the true head the project is writable again.
    let next = service
        .write_and_commit(
            team,
            project.id,
            "user",
            "main",
            Some(&pushed),
            &readme("retry"),
            "retry",
            "chat",
        )
        .await
        .unwrap();
    assert_eq!(remote_head(&remote, "main").await, next);
    // A lost restore heals the same way.
    *repo.fail_next_record.lock().unwrap() = true;
    assert!(
        service
            .restore(team, project.id, "user", &initial, &next, "back")
            .await
            .is_err()
    );
    let restored = remote_head(&remote, "main").await;
    // A retry in the same second builds the identical commit, which the
    // remote already has, and is simply recorded; a later one is refused as
    // stale. Either way the true head is now on record.
    let retried = service
        .restore(team, project.id, "user", &initial, &next, "back")
        .await;
    assert!(
        matches!(&retried, Ok(sha) if *sha == restored)
            || matches!(&retried, Err(Error::Conflict { current_head: Some(head) }) if *head == restored),
        "{retried:?}"
    );
    assert_eq!(
        repo.branch_head(team, project.id, "main")
            .await
            .unwrap()
            .as_deref(),
        Some(restored.as_str())
    );
    service
        .write_and_commit(
            team,
            project.id,
            "user",
            "main",
            Some(&restored),
            &readme("after restore"),
            "after restore",
            "chat",
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn a_merge_after_main_moved_names_the_head_in_plain_words() {
    let (_directory, _repo, service, _remote) = real_git_service(None).await;
    let team = Uuid::new_v4();
    let project = service
        .create(team, "user", ProjectKind::Site, "site")
        .await
        .unwrap();
    let initial = project.head_sha.unwrap();
    let draft = service
        .create_draft(team, project.id, "user")
        .await
        .unwrap();
    let moved = service
        .write_and_commit(
            team,
            project.id,
            "user",
            "main",
            Some(&initial),
            &readme("main"),
            "main",
            "chat",
        )
        .await
        .unwrap();
    let refused = service
        .merge_draft(team, project.id, "user", &draft.branch, &draft.base_sha)
        .await
        .unwrap_err();
    assert!(
        matches!(&refused, Error::MainMoved { current_head: Some(head) } if *head == moved),
        "{refused:?}"
    );
    assert_eq!(
        refused.to_string(),
        format!("main has moved since this draft was opened; current head: {moved}")
    );
}

#[test]
fn a_commit_says_it_was_merged_only_when_it_was() {
    let commit = CodeCommit {
        project_id: Uuid::nil(),
        sha: "draft-first".into(),
        parent_sha: Some("first".into()),
        branch: "draft/test".into(),
        message: "draft".into(),
        author_user_id: Some("user".into()),
        via: "chat".into(),
        created_at: chrono::Utc::now(),
        merged_into: None,
    };
    let open = serde_json::to_value(&commit).unwrap();
    assert!(open.get("merged_into").is_none(), "{open}");
    let merged = serde_json::to_value(CodeCommit {
        merged_into: Some("main".into()),
        ..commit
    })
    .unwrap();
    assert_eq!(merged["merged_into"], "main");
    assert_eq!(merged["branch"], "draft/test");
}

#[test]
fn a_moved_branch_is_said_in_words_with_its_head() {
    assert_eq!(
        Error::Conflict {
            current_head: Some("bd449ba9".into())
        }
        .to_string(),
        "the branch has moved since the sha you gave; current head: bd449ba9"
    );
    assert_eq!(
        Error::Conflict { current_head: None }.to_string(),
        "the branch has moved since the sha you gave; there is no current head"
    );
    assert_eq!(
        Error::MainMoved { current_head: None }.to_string(),
        "main has moved since this draft was opened; there is no current head"
    );
}

#[tokio::test]
async fn a_merge_whose_record_was_lost_can_be_merged_again_or_adopted() {
    let (_directory, repo, service, remote) = real_git_service(None).await;
    let team = Uuid::new_v4();
    let project = service
        .create(team, "user", ProjectKind::Site, "site")
        .await
        .unwrap();
    let initial = project.head_sha.unwrap();
    let draft = service
        .create_draft(team, project.id, "user")
        .await
        .unwrap();
    let draft_sha = service
        .write_and_commit(
            team,
            project.id,
            "user",
            &draft.branch,
            Some(&initial),
            &readme("draft"),
            "draft",
            "chat",
        )
        .await
        .unwrap();
    *repo.fail_next_record.lock().unwrap() = true;
    assert!(
        service
            .merge_draft(
                team,
                project.id,
                "user",
                &draft.branch,
                &head_of(&service, team, project.id, &draft.branch).await
            )
            .await
            .is_err()
    );
    assert_eq!(remote_head(&remote, "main").await, draft_sha);
    // A write to main from the stale head adopts the merge and closes the draft.
    let stale = service
        .write_and_commit(
            team,
            project.id,
            "user",
            "main",
            Some(&initial),
            &readme("main"),
            "main",
            "chat",
        )
        .await;
    assert!(
        matches!(&stale, Err(Error::Conflict { current_head: Some(head) }) if *head == draft_sha),
        "{stale:?}"
    );
    assert!(
        service
            .list_drafts(team, project.id)
            .await
            .unwrap()
            .is_empty()
    );
    // The draft's own row keeps its author; nothing was duplicated.
    let history = service
        .history(team, project.id, Some(&draft_sha), 10)
        .await
        .unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].author_user_id.as_deref(), Some("user"));

    // Merging again instead also heals: the push is already up to date.
    let second = service
        .create_draft(team, project.id, "user")
        .await
        .unwrap();
    let second_sha = service
        .write_and_commit(
            team,
            project.id,
            "user",
            &second.branch,
            Some(&draft_sha),
            &readme("second"),
            "second",
            "chat",
        )
        .await
        .unwrap();
    *repo.fail_next_record.lock().unwrap() = true;
    assert!(
        service
            .merge_draft(
                team,
                project.id,
                "user",
                &second.branch,
                &head_of(&service, team, project.id, &second.branch).await
            )
            .await
            .is_err()
    );
    assert_eq!(
        service
            .merge_draft(
                team,
                project.id,
                "user",
                &second.branch,
                &head_of(&service, team, project.id, &second.branch).await
            )
            .await
            .unwrap(),
        second_sha
    );
    assert_eq!(
        repo.branch_head(team, project.id, "main")
            .await
            .unwrap()
            .as_deref(),
        Some(second_sha.as_str())
    );
}

#[tokio::test]
async fn a_dropped_request_still_records_its_push() {
    let team = Uuid::new_v4();
    let repo = Arc::new(FakeRepo::default());
    let service = CodeProjectService::new(
        repo.clone(),
        Arc::new(FakeArtifacts::default()),
        Arc::new(FakeGit::default()),
        Arc::new(FakeScanner),
        "dev".into(),
    );
    let project = service
        .create(team, "user", ProjectKind::Worker, "worker")
        .await
        .unwrap();
    let initial = project.head_sha.unwrap();
    let gate = Arc::new(tokio::sync::Notify::new());
    *repo.record_gate.lock().unwrap() = Some(gate.clone());
    let changes = readme("hello");
    {
        let write = service.write_and_commit(
            team,
            project.id,
            "user",
            "main",
            Some(&initial),
            &changes,
            "first",
            "chat",
        );
        // The push is done and the record is waiting: the caller goes away.
        tokio::select! {
            _ = write => panic!("the record is still gated"),
            () = repo.record_started.notified() => {}
        }
    }
    assert_eq!(
        repo.branch_head(team, project.id, "main")
            .await
            .unwrap()
            .as_deref(),
        Some(initial.as_str())
    );
    gate.notify_one();
    // Without the detached task the record would never run.
    tokio::time::timeout(std::time::Duration::from_secs(10), repo.recorded.notified())
        .await
        .expect("the push was recorded after its caller went away");
    assert_eq!(
        repo.branch_head(team, project.id, "main")
            .await
            .unwrap()
            .as_deref(),
        Some("sha2")
    );
}

#[tokio::test]
async fn size_is_the_head_tree_and_the_cap_refuses_before_the_push() {
    let (_directory, repo, service, remote) = real_git_service(Some(4096)).await;
    let team = Uuid::new_v4();
    let project = service
        .create(team, "user", ProjectKind::Site, "site")
        .await
        .unwrap();
    let starter = project.size_bytes;
    let mut head = project.head_sha.unwrap();
    // Rewriting one file many times never adds up: far more bytes are
    // written here than the cap allows, yet the tree stays small.
    for round in 0..8u8 {
        head = service
            .write_and_commit(
                team,
                project.id,
                "user",
                "main",
                Some(&head),
                &[FileChange {
                    path: "data.bin".into(),
                    content: Some(vec![round; 1000]),
                }],
                "rewrite",
                "chat",
            )
            .await
            .unwrap();
        assert_eq!(
            service.get(team, project.id).await.unwrap().size_bytes,
            starter + 1000
        );
    }
    // A tree past the cap is refused before anything is pushed, so the
    // remote and the stored head still agree.
    let too_big = service
        .write_and_commit(
            team,
            project.id,
            "user",
            "main",
            Some(&head),
            &[FileChange {
                path: "big.bin".into(),
                content: Some(vec![1; 4096]),
            }],
            "big",
            "chat",
        )
        .await;
    assert!(
        matches!(too_big, Err(Error::Limit("repository size"))),
        "{too_big:?}"
    );
    assert_eq!(remote_head(&remote, "main").await, head);
    assert_eq!(
        repo.branch_head(team, project.id, "main")
            .await
            .unwrap()
            .as_deref(),
        Some(head.as_str())
    );
    // Deleting the file frees its bytes.
    service
        .write_and_commit(
            team,
            project.id,
            "user",
            "main",
            Some(&head),
            &[FileChange {
                path: "data.bin".into(),
                content: None,
            }],
            "delete",
            "chat",
        )
        .await
        .unwrap();
    assert_eq!(
        service.get(team, project.id).await.unwrap().size_bytes,
        starter
    );
}

/// Sandbox read access is team-scoped like every other read: another team's
/// project and a deleted project mint nothing.
#[tokio::test]
async fn git_read_access_is_team_scoped_and_read_only() {
    let team = Uuid::new_v4();
    let other = Uuid::new_v4();
    let repo = Arc::new(FakeRepo::default());
    let artifacts = Arc::new(FakeArtifacts::default());
    let service = CodeProjectService::new(
        repo.clone(),
        artifacts.clone(),
        Arc::new(FakeGit::default()),
        Arc::new(FakeScanner),
        "dev".into(),
    );
    let project = service
        .create(team, "user", ProjectKind::Worker, "worker")
        .await
        .unwrap();
    assert!(matches!(
        service.git_read_access(other, project.id).await,
        Err(Error::NotFound)
    ));
    assert!(artifacts.read_mints.lock().unwrap().is_empty());
    let (remote, token) = service.git_read_access(team, project.id).await.unwrap();
    assert_eq!(remote, "file:///fake");
    assert_eq!(token.secret.as_str(), "fake-read-secret");
    assert_eq!(
        artifacts.read_mints.lock().unwrap().as_slice(),
        [project.repo.clone()]
    );
    service.soft_delete(team, project.id, "user").await.unwrap();
    assert!(matches!(
        service.git_read_access(team, project.id).await,
        Err(Error::NotFound)
    ));
    assert_eq!(artifacts.read_mints.lock().unwrap().len(), 1);
}
