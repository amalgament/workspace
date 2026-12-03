use super::*;

#[tokio::test]
async fn lease_refuses_a_moved_branch_and_remote_contains_no_token() {
    let directory = tempfile::tempdir().unwrap();
    let remote = directory.path().join("remote.git");
    let output = Command::new("git")
        .args(["init", "--bare"])
        .arg(&remote)
        .output()
        .await
        .unwrap();
    assert!(output.status.success());
    let remote_url = format!("file://{}", remote.display());
    let secret = "fake-repo-secret";
    assert!(!remote_url.contains(secret));
    let writer = GitWriter::new(directory.path().join("cache")).allowing_local_remotes();
    let first = writer
        .write(
            &remote_url,
            "p-test",
            "main",
            None,
            &[FileChange {
                path: "README.md".into(),
                content: Some(b"first".to_vec()),
            }],
            "first",
            "test",
            secret,
        )
        .await
        .unwrap()
        .sha;
    let second = writer
        .write(
            &remote_url,
            "p-test",
            "main",
            Some(&first),
            &[FileChange {
                path: "README.md".into(),
                content: Some(b"second".to_vec()),
            }],
            "second",
            "test",
            secret,
        )
        .await
        .unwrap();
    // The size is the tree's, not the bytes ever written.
    assert_eq!(second.tree_bytes, 6);
    let second = second.sha;
    // What the remote holds beyond a known commit, for recovery.
    let lineage = writer
        .remote_lineage(&remote_url, "p-test", "main", &first, secret)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(lineage.head, second);
    assert_eq!(lineage.tree_bytes, 6);
    assert_eq!(
        lineage.commits,
        vec![RemoteCommit {
            sha: second.clone(),
            parent_sha: Some(first.clone()),
            message: "second".into(),
        }]
    );
    let current = writer
        .remote_lineage(&remote_url, "p-test", "main", &second, secret)
        .await
        .unwrap()
        .unwrap();
    assert!(current.commits.is_empty());
    // A commit the remote head does not descend from, and a missing branch.
    for (branch, known) in [("main", "a".repeat(40)), ("draft/none", first.clone())] {
        assert_eq!(
            writer
                .remote_lineage(&remote_url, "p-test", branch, &known, secret)
                .await
                .unwrap(),
            None
        );
    }
    let zip = writer
        .export(&remote_url, "p-test", &second, "zip", secret)
        .await
        .unwrap();
    assert!(zip.starts_with(b"PK"));
    let bundle = writer
        .export(&remote_url, "p-test", &second, "bundle", secret)
        .await
        .unwrap();
    assert!(bundle.starts_with(b"# v"));
    writer
        .create_branch(&remote_url, "p-test", "draft/one", &second, secret)
        .await
        .unwrap();
    writer
        .fetch_all(&remote_url, "p-test", secret)
        .await
        .unwrap();
    writer
        .delete_branch(&remote_url, "p-test", "draft/one", secret)
        .await
        .unwrap();
    let pruned_bundle = writer
        .export(&remote_url, "p-test", &second, "bundle", secret)
        .await
        .unwrap();
    let bundle_path = directory.path().join("export.bundle");
    tokio::fs::write(&bundle_path, pruned_bundle).await.unwrap();
    let refs = Command::new("git")
        .args(["bundle", "list-heads"])
        .arg(&bundle_path)
        .output()
        .await
        .unwrap();
    assert!(refs.status.success());
    assert!(
        !String::from_utf8(refs.stdout)
            .unwrap()
            .contains("draft/one")
    );
    let stale = writer
        .write(
            &remote_url,
            "p-test",
            "main",
            Some(&first),
            &[FileChange {
                path: "README.md".into(),
                content: Some(b"stale".to_vec()),
            }],
            "stale",
            "test",
            secret,
        )
        .await;
    assert!(matches!(stale, Err(Error::Conflict { current_head: Some(head) }) if head == second));
    let head = Command::new("git")
        .arg(format!("--git-dir={}", remote.display()))
        .args(["rev-parse", "refs/heads/main"])
        .output()
        .await
        .unwrap();
    assert_eq!(String::from_utf8(head.stdout).unwrap().trim(), second);
}

#[tokio::test]
async fn a_hung_remote_is_killed_at_the_bound_without_naming_the_token() {
    use tokio::io::AsyncReadExt;
    // Accepts the connection and never answers, so git-remote-https waits.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let directory = tempfile::tempdir().unwrap();
    let timeouts = GitTimeouts {
        command: std::time::Duration::from_millis(500),
        export: std::time::Duration::from_millis(500),
    };
    let writer = GitWriter::with_timeouts(directory.path().join("cache"), timeouts);
    let secret = "fake-repo-secret";
    let remote = format!("https://{address}/p-hung.git");
    let started = std::time::Instant::now();
    let (fetched, accepted) = tokio::join!(
        writer.fetch_all(&remote, "p-hung", secret),
        listener.accept()
    );
    let elapsed = started.elapsed();
    let error = fetched.unwrap_err();
    assert!(
        matches!(&error, Error::Git(message) if message == "git fetch timed out"),
        "{error:?}"
    );
    assert!(!error.to_string().contains(secret));
    assert!(!error.to_string().contains(&address.to_string()));
    assert!(
        elapsed >= timeouts.command && elapsed < std::time::Duration::from_secs(10),
        "{elapsed:?}"
    );
    // The helper that held the connection is gone too: the socket closes.
    let (mut stream, _) = accepted.unwrap();
    let mut buffer = [0u8; 4096];
    let closed = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match stream.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
    })
    .await;
    assert!(closed.is_ok(), "remote helper still holds the connection");
}

#[test]
fn production_git_bounds() {
    let timeouts = GitTimeouts::default();
    assert_eq!(timeouts.command, std::time::Duration::from_secs(60));
    assert_eq!(timeouts.export, std::time::Duration::from_secs(180));
}

#[tokio::test]
async fn production_writer_refuses_local_and_plain_http_remotes() {
    let directory = tempfile::tempdir().unwrap();
    let writer = GitWriter::new(directory.path().join("cache"));
    for remote in [
        format!("file://{}", directory.path().join("remote.git").display()),
        "http://example.invalid/p-test.git".to_owned(),
        "ssh://example.invalid/p-test.git".to_owned(),
    ] {
        let refused = writer
            .fetch_all(&remote, "p-test", "fake-repo-secret")
            .await;
        assert!(
            matches!(&refused, Err(Error::Git(message)) if message == "invalid remote URL"),
            "{remote}: {refused:?}"
        );
    }
    // Nothing was created for a refused remote.
    assert!(!directory.path().join("cache").exists());
}
