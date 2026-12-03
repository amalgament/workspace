use super::*;
use crate::outbound::artifacts_rest::ArtifactsRest;
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use std::io::{Read, Write};

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn team_filters_and_stale_head_are_enforced(pool: PgPool) {
    let repo = PgCodeRepo::new(pool);
    let team = Uuid::parse_str("a0000000-0000-0000-0000-00000000000a").unwrap();
    let other = Uuid::parse_str("b0000000-0000-0000-0000-00000000000b").unwrap();
    let project = CodeProject {
        id: Uuid::new_v4(),
        team_id: team,
        kind: ProjectKind::Worker,
        name: "Test".into(),
        namespace: "dev".into(),
        repo: format!("p-{}", Uuid::new_v4().simple()),
        default_branch: "main".into(),
        head_sha: Some("template".into()),
        size_bytes: 0,
        created_by: "macro|owner@example.com".into(),
        deleted_at: None,
    };
    let initial = CodeCommit {
        merged_into: None,
        project_id: project.id,
        sha: "template".into(),
        parent_sha: None,
        branch: "main".into(),
        message: "template".into(),
        author_user_id: Some(project.created_by.clone()),
        via: "template".into(),
        created_at: chrono::Utc::now(),
    };
    repo.create(&project, &initial).await.unwrap();
    assert!(
        repo.can_delete(team, "macro|owner@example.com")
            .await
            .unwrap()
    );
    assert!(
        !repo
            .can_delete(team, "macro|other@example.com")
            .await
            .unwrap()
    );
    assert_eq!(repo.count(team).await.unwrap(), 1);
    assert_eq!(repo.list(other).await.unwrap().len(), 0);
    assert!(repo.get(other, project.id).await.unwrap().is_none());
    let commit = CodeCommit {
        merged_into: None,
        project_id: project.id,
        sha: "first".into(),
        parent_sha: Some("template".into()),
        branch: "main".into(),
        message: "first".into(),
        author_user_id: Some(project.created_by.clone()),
        via: "chat".into(),
        created_at: chrono::Utc::now(),
    };
    assert!(
        repo.record_commit(team, &commit, Some("template"), 5)
            .await
            .unwrap()
    );
    assert_eq!(
        repo.branch_head(team, project.id, "main")
            .await
            .unwrap()
            .as_deref(),
        Some("first")
    );
    assert!(
        !repo
            .record_commit(
                team,
                &CodeCommit {
                    sha: "stale".into(),
                    ..commit.clone()
                },
                None,
                5
            )
            .await
            .unwrap()
    );
    assert_eq!(
        repo.history(team, project.id, None, 10)
            .await
            .unwrap()
            .len(),
        2
    );
    let draft = CodeDraft {
        project_id: project.id,
        branch: "draft/test".into(),
        base_sha: "first".into(),
        created_by: project.created_by.clone(),
        state: "open".into(),
    };
    repo.create_draft(team, &draft).await.unwrap();
    let draft_commit = CodeCommit {
        sha: "draft-first".into(),
        parent_sha: Some("first".into()),
        branch: draft.branch.clone(),
        ..commit.clone()
    };
    assert!(
        repo.record_commit(team, &draft_commit, Some("first"), 0)
            .await
            .unwrap()
    );
    // An open draft's commit is not marked as merged.
    assert!(
        repo.history(team, project.id, Some("draft/test"), 10)
            .await
            .unwrap()
            .iter()
            .all(|commit| commit.merged_into.is_none())
    );
    assert_eq!(
        repo.history(team, project.id, None, 10)
            .await
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        repo.history(team, project.id, Some("draft/test"), 10)
            .await
            .unwrap()
            .iter()
            .map(|commit| commit.sha.as_str())
            .collect::<Vec<_>>(),
        vec!["draft-first", "first", "template"]
    );
    assert_eq!(
        repo.history(team, project.id, Some("draft-first"), 10)
            .await
            .unwrap()
            .len(),
        3
    );
    assert!(
        repo.fast_forward_draft(team, project.id, "draft/test", "first", "draft-first", 7)
            .await
            .unwrap()
    );
    // The merge closed the draft in the same transaction and stored the size.
    assert!(repo.list_drafts(team, project.id).await.unwrap().is_empty());
    assert_eq!(
        repo.get(team, project.id)
            .await
            .unwrap()
            .unwrap()
            .size_bytes,
        7
    );
    // History marks the draft's commit as merged into main. Its branch still
    // names the draft, and main's own commits carry no mark.
    assert_eq!(
        repo.history(team, project.id, None, 10)
            .await
            .unwrap()
            .iter()
            .map(|commit| (
                commit.sha.as_str(),
                commit.branch.as_str(),
                commit.merged_into.as_deref()
            ))
            .collect::<Vec<_>>(),
        vec![
            ("draft-first", "draft/test", Some("main")),
            ("first", "main", None),
            ("template", "main", None)
        ]
    );
    // A merged draft takes no more commits.
    assert!(
        !repo
            .record_commit(
                team,
                &CodeCommit {
                    sha: "draft-late".into(),
                    parent_sha: Some("draft-first".into()),
                    ..draft_commit.clone()
                },
                Some("draft-first"),
                0
            )
            .await
            .unwrap()
    );
    assert_eq!(
        repo.history(team, project.id, None, 10)
            .await
            .unwrap()
            .iter()
            .map(|commit| commit.sha.as_str())
            .collect::<Vec<_>>(),
        vec!["draft-first", "first", "template"]
    );
    assert!(repo.soft_delete(team, project.id).await.unwrap());
    assert!(repo.get(team, project.id).await.unwrap().is_none());
    let next_project = CodeProject {
        id: Uuid::new_v4(),
        repo: format!("p-{}", Uuid::new_v4().simple()),
        ..project.clone()
    };
    repo.create(
        &next_project,
        &CodeCommit {
            project_id: next_project.id,
            ..initial.clone()
        },
    )
    .await
    .unwrap();
    assert!(repo.soft_delete(team, next_project.id).await.unwrap());
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let expected_repos = [
        project.repo.clone(),
        next_project.repo.clone(),
        project.repo.clone(),
    ];
    let server = std::thread::spawn(move || {
        for (response, expected_repo) in [
            "HTTP/1.1 500 Error\r\nContent-Length: 17\r\nConnection: close\r\n\r\n{\"success\":false}",
            "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        ]
        .into_iter()
        .zip(expected_repos)
        {
            let (mut stream, _) = listener.accept().unwrap();
            let mut data = [0u8; 4096];
            let count = stream.read(&mut data).unwrap();
            let request = String::from_utf8_lossy(&data[..count]);
            assert!(request.starts_with(&format!(
                "DELETE /accounts/test/artifacts/namespaces/dev/repos/{expected_repo} "
            )));
            stream.write_all(response.as_bytes()).unwrap();
        }
    });
    let artifacts = ArtifactsRest::with_base(
        reqwest::Url::parse(&format!(
            "http://{address}/accounts/test/artifacts/namespaces/"
        ))
        .unwrap(),
        "test-token".into(),
    )
    .unwrap();
    assert_eq!(repo.purge_due(&artifacts).await.unwrap(), 0);
    sqlx::query(
        "UPDATE code_projects SET purge_after = now() - interval '2 seconds' WHERE id = $1",
    )
    .bind(project.id)
    .execute(&repo.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE code_projects SET purge_after = now() - interval '1 second' WHERE id = $1")
        .bind(next_project.id)
        .execute(&repo.pool)
        .await
        .unwrap();
    assert_eq!(repo.purge_due_batch(&artifacts, 1).await.unwrap(), 0);
    assert_eq!(repo.purge_due_batch(&artifacts, 1).await.unwrap(), 1);
    assert_eq!(repo.purge_due_batch(&artifacts, 1).await.unwrap(), 1);
    server.join().unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM code_projects WHERE id = $1 OR id = $2")
            .bind(project.id)
            .bind(next_project.id)
            .fetch_one(&repo.pool)
            .await
            .unwrap(),
        0
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn lost_records_are_adopted_and_only_deleted_projects_purge(pool: PgPool) {
    let repo = PgCodeRepo::new(pool);
    let team = Uuid::parse_str("a0000000-0000-0000-0000-00000000000a").unwrap();
    let owner = "macro|owner@example.com";
    let project = CodeProject {
        id: Uuid::now_v7(),
        team_id: team,
        kind: ProjectKind::Site,
        name: "Test".into(),
        namespace: "dev".into(),
        repo: format!("p-{}", Uuid::now_v7().simple()),
        default_branch: "main".into(),
        head_sha: Some("template".into()),
        size_bytes: 10,
        created_by: owner.into(),
        deleted_at: None,
    };
    let commit = |sha: &str, parent: &str, branch: &str, via: &str| CodeCommit {
        merged_into: None,
        project_id: project.id,
        sha: sha.into(),
        parent_sha: Some(parent.into()),
        branch: branch.into(),
        message: sha.into(),
        author_user_id: (via != "recovered").then(|| owner.to_owned()),
        via: via.into(),
        created_at: chrono::Utc::now(),
    };
    let initial = CodeCommit {
        parent_sha: None,
        ..commit("template", "", "main", "template")
    };
    repo.create(&project, &initial).await.unwrap();
    let head = || async {
        repo.branch_head(team, project.id, "main")
            .await
            .unwrap()
            .unwrap()
    };

    // Adoption moves main only from the head it was computed against.
    let lost = commit("lost", "template", "main", "recovered");
    assert!(
        !repo
            .adopt_remote(
                team,
                project.id,
                "main",
                "other",
                "lost",
                &[lost.clone()],
                20
            )
            .await
            .unwrap()
    );
    assert_eq!(head().await, "template");
    assert!(
        repo.adopt_remote(team, project.id, "main", "template", "lost", &[lost], 20)
            .await
            .unwrap()
    );
    assert_eq!(head().await, "lost");
    let stored = repo.get(team, project.id).await.unwrap().unwrap();
    assert_eq!(stored.size_bytes, 20);
    let history = repo.history(team, project.id, None, 10).await.unwrap();
    assert_eq!(history[0].via, "recovered");
    assert_eq!(history[0].author_user_id, None);

    // The writer whose commit was adopted under it still records as itself:
    // the head is already its commit, and the recovered row gets its author.
    assert!(
        repo.record_commit(
            team,
            &commit("lost", "template", "main", "chat"),
            Some("template"),
            21
        )
        .await
        .unwrap()
    );
    let history = repo.history(team, project.id, None, 10).await.unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].via, "chat");
    assert_eq!(history[0].author_user_id.as_deref(), Some(owner));
    // Recording never rewrites a row that was not a recovery.
    assert!(
        repo.record_commit(
            team,
            &commit("lost", "template", "main", "mcp"),
            Some("template"),
            21
        )
        .await
        .unwrap()
    );
    assert_eq!(
        repo.history(team, project.id, None, 1).await.unwrap()[0].via,
        "chat"
    );
    // Only a recovered row may lack an author.
    assert!(
        repo.record_commit(
            team,
            &CodeCommit {
                author_user_id: None,
                ..commit("anonymous", "lost", "main", "chat")
            },
            Some("lost"),
            21
        )
        .await
        .is_err()
    );
    assert_eq!(head().await, "lost");

    // The stored size is the tree's size, so it can also go down, and a
    // repeated rewrite never accumulates.
    for (sha, parent) in [("second", "lost"), ("third", "second")] {
        assert!(
            repo.record_commit(team, &commit(sha, parent, "main", "chat"), Some(parent), 15)
                .await
                .unwrap()
        );
    }
    assert_eq!(
        repo.get(team, project.id)
            .await
            .unwrap()
            .unwrap()
            .size_bytes,
        15
    );

    // A draft merged on the remote whose record was lost: adopting main
    // closes the draft and keeps the draft's own audit rows.
    let draft = CodeDraft {
        project_id: project.id,
        branch: "draft/lost".into(),
        base_sha: "third".into(),
        created_by: owner.into(),
        state: "open".into(),
    };
    repo.create_draft(team, &draft).await.unwrap();
    assert!(
        repo.record_commit(
            team,
            &commit("draft-one", "third", "draft/lost", "chat"),
            Some("third"),
            0
        )
        .await
        .unwrap()
    );
    // A draft's lost commit is adopted onto the draft.
    assert!(
        repo.adopt_remote(
            team,
            project.id,
            "draft/lost",
            "draft-one",
            "draft-two",
            &[commit("draft-two", "draft-one", "draft/lost", "recovered")],
            0
        )
        .await
        .unwrap()
    );
    assert_eq!(
        repo.branch_head(team, project.id, "draft/lost")
            .await
            .unwrap()
            .as_deref(),
        Some("draft-two")
    );
    assert!(
        repo.adopt_remote(
            team,
            project.id,
            "main",
            "third",
            "draft-two",
            &[
                commit("draft-one", "third", "main", "recovered"),
                commit("draft-two", "draft-one", "main", "recovered")
            ],
            30
        )
        .await
        .unwrap()
    );
    assert_eq!(head().await, "draft-two");
    assert!(repo.list_drafts(team, project.id).await.unwrap().is_empty());
    let history = repo.history(team, project.id, None, 10).await.unwrap();
    assert_eq!(history[1].sha, "draft-one");
    assert_eq!(history[1].via, "chat");
    assert_eq!(history[1].branch, "draft/lost");

    // A live project can never be scheduled for purge, and the sweep would
    // not take it if it were.
    assert!(
        sqlx::query(
            "UPDATE code_projects SET purge_after = now() - interval '1 day' WHERE id = $1"
        )
        .bind(project.id)
        .execute(&repo.pool)
        .await
        .is_err()
    );
    sqlx::query("ALTER TABLE code_projects DROP CONSTRAINT code_projects_purge_requires_delete")
        .execute(&repo.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE code_projects SET purge_after = now() - interval '1 day' WHERE id = $1")
        .bind(project.id)
        .execute(&repo.pool)
        .await
        .unwrap();
    // No server is listening: a delete call would fail the purge count.
    let artifacts = ArtifactsRest::with_base(
        reqwest::Url::parse("http://127.0.0.1:9/accounts/test/artifacts/namespaces/").unwrap(),
        "test-token".into(),
    )
    .unwrap();
    assert_eq!(repo.purge_due(&artifacts).await.unwrap(), 0);
    assert!(repo.get(team, project.id).await.unwrap().is_some());
    assert_eq!(
        sqlx::query_scalar::<_, Option<chrono::DateTime<chrono::Utc>>>(
            "SELECT purge_attempted_at FROM code_projects WHERE id = $1"
        )
        .bind(project.id)
        .fetch_one(&repo.pool)
        .await
        .unwrap(),
        None
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/teams.sql")
)]
async fn the_reason_a_version_cannot_run_is_kept_per_team_and_cleared(pool: PgPool) {
    let repo = PgCodeRepo::new(pool);
    let team = Uuid::parse_str("a0000000-0000-0000-0000-00000000000a").unwrap();
    let other = Uuid::parse_str("b0000000-0000-0000-0000-00000000000b").unwrap();
    let project = CodeProject {
        id: Uuid::new_v4(),
        team_id: team,
        kind: ProjectKind::Worker,
        name: "Test".into(),
        namespace: "dev".into(),
        repo: format!("p-{}", Uuid::new_v4().simple()),
        default_branch: "main".into(),
        head_sha: Some("template".into()),
        size_bytes: 0,
        created_by: "macro|owner@example.com".into(),
        deleted_at: None,
    };
    let initial = CodeCommit {
        merged_into: None,
        project_id: project.id,
        sha: "template".into(),
        parent_sha: None,
        branch: "main".into(),
        message: "template".into(),
        author_user_id: Some(project.created_by.clone()),
        via: "template".into(),
        created_at: chrono::Utc::now(),
    };
    repo.create(&project, &initial).await.unwrap();
    assert_eq!(repo.run_blocked(team, project.id).await.unwrap(), None);
    // Another team's id changes nothing and reads nothing.
    repo.set_run_blocked(other, project.id, Some("not theirs"))
        .await
        .unwrap();
    assert_eq!(repo.run_blocked(team, project.id).await.unwrap(), None);
    repo.set_run_blocked(team, project.id, Some("it imports a package"))
        .await
        .unwrap();
    assert_eq!(
        repo.run_blocked(team, project.id).await.unwrap().as_deref(),
        Some("it imports a package")
    );
    assert_eq!(repo.run_blocked(other, project.id).await.unwrap(), None);
    repo.set_run_blocked(team, project.id, None).await.unwrap();
    assert_eq!(repo.run_blocked(team, project.id).await.unwrap(), None);

    // The build lock is held until its guard is dropped.
    let held = repo.lock_builds(project.id).await.unwrap();
    let waiting = tokio::time::timeout(
        std::time::Duration::from_millis(200),
        repo.lock_builds(project.id),
    )
    .await;
    assert!(waiting.is_err(), "a second build must wait for the first");
    drop(held);
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        repo.lock_builds(project.id),
    )
    .await
    .expect("the lock is free once the guard is dropped")
    .unwrap();
}
