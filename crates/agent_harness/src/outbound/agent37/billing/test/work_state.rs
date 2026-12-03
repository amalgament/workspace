//! `work_state.sh` against real git repositories in a temporary folder.

use std::path::{Path, PathBuf};
use std::process::Command;

use super::*;

/// A folder under the system temp dir, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("work-state-{}", macro_uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&path).expect("scratch folder");
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Run git in `dir` with no user or system config, failing the test on error.
fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .status()
        .expect("git runs");
    assert!(status.success(), "git {args:?}");
}

fn commit(repo: &Path, file: &str) {
    std::fs::write(repo.join(file), file).expect("write");
    git(repo, &["add", file]);
    git(repo, &["commit", "-q", "-m", file]);
}

/// The recipe's answer for `repo`, as the harness reads it.
fn work_state(repo: &Path) -> Option<bool> {
    let command = work_state_command(repo.to_str().expect("utf-8 path"));
    let output = Command::new("sh")
        .arg("-c")
        .arg(command)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        // Never find a repository above the scratch folder.
        .env("GIT_CEILING_DIRECTORIES", repo.parent().unwrap_or(repo))
        .output()
        .expect("the recipe runs");
    parse_work_state(&String::from_utf8_lossy(&output.stdout))
}

/// A repository whose `main` is pushed to a bare remote.
fn pushed(scratch: &Scratch) -> PathBuf {
    let remote = scratch.0.join("remote.git");
    let repo = scratch.0.join("repo");
    std::fs::create_dir_all(&remote).expect("remote");
    std::fs::create_dir_all(&repo).expect("repo");
    git(&remote, &["init", "-q", "--bare", "-b", "main"]);
    git(&repo, &["init", "-q", "-b", "main"]);
    commit(&repo, "first");
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            remote.to_str().expect("utf-8 path"),
        ],
    );
    git(&repo, &["push", "-q", "-u", "origin", "main"]);
    repo
}

#[test]
fn every_branch_pushed_is_saved() {
    let scratch = Scratch::new();
    let repo = pushed(&scratch);
    git(&repo, &["checkout", "-q", "-b", "feature"]);
    commit(&repo, "second");
    git(&repo, &["push", "-q", "-u", "origin", "feature"]);
    git(&repo, &["checkout", "-q", "main"]);

    assert_eq!(work_state(&repo), Some(true));
}

/// A clean `main` hides nothing: an unpushed commit on another branch is
/// unsaved work.
#[test]
fn an_unpushed_commit_on_another_branch_is_unsaved() {
    let scratch = Scratch::new();
    let repo = pushed(&scratch);
    git(&repo, &["checkout", "-q", "-b", "feature"]);
    commit(&repo, "second");
    git(&repo, &["push", "-q", "-u", "origin", "feature"]);
    commit(&repo, "third");
    git(&repo, &["checkout", "-q", "main"]);

    assert_eq!(work_state(&repo), Some(false));
}

#[test]
fn a_branch_with_no_upstream_is_unsaved() {
    let scratch = Scratch::new();
    let repo = pushed(&scratch);
    git(&repo, &["branch", "local-only"]);

    assert_eq!(work_state(&repo), Some(false));
}

#[test]
fn a_stash_entry_is_unsaved() {
    let scratch = Scratch::new();
    let repo = pushed(&scratch);
    std::fs::write(repo.join("first"), "changed").expect("write");
    git(&repo, &["stash", "-q"]);

    assert_eq!(work_state(&repo), Some(false));
}

#[test]
fn an_uncommitted_change_is_unsaved() {
    let scratch = Scratch::new();
    let repo = pushed(&scratch);
    std::fs::write(repo.join("new"), "new").expect("write");

    assert_eq!(work_state(&repo), Some(false));
}

/// An empty folder the agent ran `git init` in holds nothing to lose.
#[test]
fn a_fresh_empty_repository_is_saved() {
    let scratch = Scratch::new();
    let repo = scratch.0.join("repo");
    std::fs::create_dir_all(&repo).expect("repo");
    git(&repo, &["init", "-q", "-b", "main"]);

    assert_eq!(work_state(&repo), Some(true));
}

/// No repository at all: nothing can tell, so the sandbox is kept.
#[test]
fn a_folder_that_is_not_a_repository_is_unknown() {
    let scratch = Scratch::new();

    assert_eq!(work_state(&scratch.0), None);
}
