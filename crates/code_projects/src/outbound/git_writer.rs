//! Git plumbing over a per-repository bare cache.

use crate::domain::bundle::{
    MAX_BUNDLE_BYTES, MAX_IMPORT_DEPTH, PROJECT_FILE, SourceContent, SourceFiles, needs,
};
use crate::domain::models::{CodeProjectError as Error, FileChange, MAX_REPO_BYTES};
use crate::domain::ports::{GitWriterPort, PushedCommit, RemoteCommit, RemoteLineage};

#[cfg(test)]
mod test;
use async_trait::async_trait;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::{io::AsyncWriteExt, process::Command};

/// Longest any git command may run before it and its helpers are killed.
pub const GIT_TIMEOUT: Duration = Duration::from_secs(60);
/// Longer bound for `archive` and `bundle`, which build a whole export.
pub const EXPORT_TIMEOUT: Duration = Duration::from_secs(180);

/// Most source text one build reads from a tree. Files past it are treated
/// as too large; a build that fits is far below it.
const MAX_SOURCE_READ_BYTES: usize = 4 * 1024 * 1024;

/// Most source files one build reads; one build joins at most 200.
const MAX_SOURCE_FILES: usize = 400;

/// Most commits one recovery adopts; a longer gap is left for an operator.
const MAX_RECOVERED_COMMITS: usize = 200;

/// Bare repository cache root. Each operation uses a fresh index and HOME.
pub struct GitWriter {
    cache_root: PathBuf,
    timeouts: GitTimeouts,
    /// Largest tree a commit may hold; checked before every push.
    max_tree_bytes: i64,
    /// Accept `file://` remotes. Never set outside this crate's tests: a
    /// production remote is always HTTPS.
    local_remotes: bool,
}

/// Per-command bounds, so tests can shrink them.
#[derive(Debug, Clone, Copy)]
pub(crate) struct GitTimeouts {
    pub(crate) command: Duration,
    pub(crate) export: Duration,
}

impl Default for GitTimeouts {
    fn default() -> Self {
        Self {
            command: GIT_TIMEOUT,
            export: EXPORT_TIMEOUT,
        }
    }
}

/// Kill a timed-out git and every helper it started (`git-remote-https`
/// runs in the same process group, which git leads).
fn kill_group(pid: Option<u32>) {
    let pid = pid
        .and_then(|pid| i32::try_from(pid).ok())
        .and_then(rustix::process::Pid::from_raw);
    if let Some(pid) = pid {
        let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
    }
}

fn valid_sha(sha: &str) -> bool {
    sha.len() == 40 && sha.bytes().all(|byte| byte.is_ascii_hexdigit())
}

impl GitWriter {
    /// Production callers supply a persistent cache directory.
    pub fn new(cache_root: PathBuf) -> Self {
        Self::with_timeouts(cache_root, GitTimeouts::default())
    }

    pub(crate) fn with_timeouts(cache_root: PathBuf, timeouts: GitTimeouts) -> Self {
        Self {
            cache_root,
            timeouts,
            max_tree_bytes: MAX_REPO_BYTES,
            local_remotes: false,
        }
    }

    /// Accept a bare repository on disk as the remote.
    #[cfg(test)]
    pub(crate) fn allowing_local_remotes(mut self) -> Self {
        self.local_remotes = true;
        self
    }

    /// A smaller tree limit, so a test can reach it.
    #[cfg(test)]
    pub(crate) fn with_max_tree_bytes(mut self, max_tree_bytes: i64) -> Self {
        self.max_tree_bytes = max_tree_bytes;
        self
    }

    async fn command(
        &self,
        repo: &str,
        remote: &str,
        token: &str,
        args: &[&str],
        stdin: Option<&[u8]>,
        index: Option<&Path>,
    ) -> Result<String, Error> {
        let output = self
            .command_bytes(repo, remote, token, args, stdin, index)
            .await?;
        String::from_utf8(output)
            .map(|s| s.trim().to_owned())
            .map_err(|e| Error::Git(e.to_string()))
    }

    /// Run one git command and return exactly what it printed.
    #[tracing::instrument(name = "code_projects.git", skip_all, fields(repo))]
    async fn command_bytes(
        &self,
        repo: &str,
        remote: &str,
        token: &str,
        args: &[&str],
        stdin: Option<&[u8]>,
        index: Option<&Path>,
    ) -> Result<Vec<u8>, Error> {
        if repo.is_empty()
            || !repo
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            return Err(Error::Invalid("repo"));
        }
        let parsed =
            url::Url::parse(remote).map_err(|_| Error::Git("invalid remote URL".into()))?;
        if remote.contains(token)
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || !(parsed.scheme() == "https" || (self.local_remotes && parsed.scheme() == "file"))
        {
            return Err(Error::Git("invalid remote URL".into()));
        }
        let cache = self.cache_root.join(format!("{repo}.git"));
        tokio::fs::create_dir_all(&self.cache_root)
            .await
            .map_err(|e| Error::Git(e.to_string()))?;
        let scratch = tempfile::tempdir().map_err(|e| Error::Git(e.to_string()))?;
        if !cache.join("HEAD").exists() {
            let output = Command::new("git")
                .arg("init")
                .arg("--bare")
                .arg(&cache)
                .env_clear()
                .env("PATH", std::env::var_os("PATH").unwrap_or_default())
                .env("HOME", scratch.path())
                .env("GIT_TERMINAL_PROMPT", "0")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_TEMPLATE_DIR", scratch.path())
                .kill_on_drop(true)
                .output();
            let output = tokio::time::timeout(self.timeouts.command, output)
                .await
                .map_err(|_| Error::Git("git init timed out".into()))?
                .map_err(|e| Error::Git(e.to_string()))?;
            if !output.status.success() {
                return Err(Error::Git("bare init failed".into()));
            }
        }
        let hooks = scratch.path().join("hooks");
        tokio::fs::create_dir(&hooks)
            .await
            .map_err(|e| Error::Git(e.to_string()))?;
        let helper = scratch.path().join("credential-helper.sh");
        tokio::fs::write(
            &helper,
            b"#!/bin/sh\nprintf 'username=token\\npassword=%s\\n' \"$ARTIFACTS_REPO_TOKEN\"\n",
        )
        .await
        .map_err(|e| Error::Git(e.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700))
                .await
                .map_err(|e| Error::Git(e.to_string()))?;
        }
        let mut command = Command::new("git");
        command
            .arg(format!("--git-dir={}", cache.display()))
            .args(args)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", scratch.path())
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_COUNT", "4")
            .env("GIT_CONFIG_KEY_0", "credential.helper")
            .env("GIT_CONFIG_VALUE_0", helper.as_os_str())
            .env("GIT_CONFIG_KEY_1", "core.hooksPath")
            .env("GIT_CONFIG_VALUE_1", hooks.as_os_str())
            .env("GIT_CONFIG_KEY_2", "protocol.version")
            .env("GIT_CONFIG_VALUE_2", "1")
            .env("GIT_CONFIG_KEY_3", "http.followRedirects")
            .env("GIT_CONFIG_VALUE_3", "false")
            .env("GIT_AUTHOR_NAME", "Workspace")
            .env("GIT_AUTHOR_EMAIL", "workspace@localhost")
            .env("GIT_COMMITTER_NAME", "Workspace")
            .env("GIT_COMMITTER_EMAIL", "workspace@localhost");
        if matches!(args.first().copied(), Some("fetch" | "push" | "ls-remote")) {
            command.env("ARTIFACTS_REPO_TOKEN", token);
        }
        if let Some(index) = index {
            command.env("GIT_INDEX_FILE", index);
        }
        if stdin.is_some() {
            command.stdin(std::process::Stdio::piped());
        }
        #[cfg(test)]
        assert!(
            command
                .as_std()
                .get_args()
                .all(|arg| !arg.to_string_lossy().contains(token))
        );
        let subcommand = args.first().copied().unwrap_or("command");
        let limit = if matches!(subcommand, "archive" | "bundle") {
            self.timeouts.export
        } else {
            self.timeouts.command
        };
        // Its own process group, so a timeout reaches the remote helpers too.
        let mut child = command
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| Error::Git(e.to_string()))?;
        let pid = child.id();
        let run = async move {
            if let Some(input) = stdin {
                if let Some(mut pipe) = child.stdin.take() {
                    pipe.write_all(input)
                        .await
                        .map_err(|e| Error::Git(e.to_string()))?;
                }
            }
            child
                .wait_with_output()
                .await
                .map_err(|e| Error::Git(e.to_string()))
        };
        let output = match tokio::time::timeout(limit, run).await {
            Ok(output) => output?,
            Err(_) => {
                kill_group(pid);
                // Names the subcommand only: never the remote, args or token.
                return Err(Error::Git(format!("git {subcommand} timed out")));
            }
        };
        if !output.status.success() {
            return Err(Error::Git(format!("git {subcommand} failed")));
        }
        Ok(output.stdout)
    }

    /// Read blobs by object id in one `cat-file --batch`. A blob that is
    /// not UTF-8 text comes back as [`SourceContent::NotText`].
    async fn read_blobs(
        &self,
        remote: &str,
        repo: &str,
        objects: &[String],
        token: &str,
    ) -> Result<Vec<SourceContent>, Error> {
        if objects.is_empty() {
            return Ok(Vec::new());
        }
        let mut request = objects.join("\n");
        request.push('\n');
        let output = self
            .command_bytes(
                repo,
                remote,
                token,
                &["cat-file", "--batch"],
                Some(request.as_bytes()),
                None,
            )
            .await?;
        let unexpected = || Error::Git("unexpected cat-file output".into());
        // Each answer is `<object> blob <size>\n`, the bytes, then `\n`.
        let mut rest = output.as_slice();
        let mut contents = Vec::with_capacity(objects.len());
        for object in objects {
            let line_end = rest
                .iter()
                .position(|byte| *byte == b'\n')
                .ok_or_else(unexpected)?;
            let (header, after) = rest.split_at(line_end);
            let header = std::str::from_utf8(header).map_err(|_| unexpected())?;
            let mut fields = header.split(' ');
            let (Some(found), Some("blob"), Some(size)) =
                (fields.next(), fields.next(), fields.next())
            else {
                return Err(unexpected());
            };
            let size: usize = size.parse().map_err(|_| unexpected())?;
            if found != object {
                return Err(unexpected());
            }
            // Past the header's line break, then the blob and its own.
            let body = after.get(1..1 + size).ok_or_else(unexpected)?;
            rest = after.get(1 + size + 1..).ok_or_else(unexpected)?;
            contents.push(match std::str::from_utf8(body) {
                Ok(text) => SourceContent::Text(text.to_owned()),
                Err(_) => SourceContent::NotText,
            });
        }
        Ok(contents)
    }
    async fn fetch(
        &self,
        remote: &str,
        repo: &str,
        branch: &str,
        token: &str,
    ) -> Result<(), Error> {
        self.command(
            repo,
            remote,
            token,
            &[
                "fetch",
                "--no-tags",
                remote,
                &format!("refs/heads/{branch}:refs/remotes/origin/{branch}"),
            ],
            None,
            None,
        )
        .await
        .map(|_| ())
    }
    async fn fetch_all(&self, remote: &str, repo: &str, token: &str) -> Result<(), Error> {
        self.command(
            repo,
            remote,
            token,
            &[
                "fetch",
                "--no-tags",
                "--prune",
                remote,
                "+refs/heads/*:refs/remotes/origin/*",
            ],
            None,
            None,
        )
        .await
        .map(|_| ())
    }
    async fn push(
        &self,
        remote: &str,
        repo: &str,
        branch: &str,
        base: Option<&str>,
        new: &str,
        token: &str,
    ) -> Result<(), Error> {
        let lease = format!(
            "--force-with-lease=refs/heads/{branch}:{}",
            base.unwrap_or("")
        );
        let result = self
            .command(
                repo,
                remote,
                token,
                &[
                    "push",
                    &lease,
                    remote,
                    &format!("{new}:refs/heads/{branch}"),
                ],
                None,
                None,
            )
            .await;
        if let Err(error) = result {
            let current = self
                .command(
                    repo,
                    remote,
                    token,
                    &["ls-remote", remote, &format!("refs/heads/{branch}")],
                    None,
                    None,
                )
                .await?;
            let head = current.split_whitespace().next().map(str::to_owned);
            if head.as_deref() != base {
                return Err(Error::Conflict { current_head: head });
            }
            return Err(error);
        }
        Ok(())
    }
    /// Sum of the blob sizes in a commit's tree, read from the cache.
    async fn tree_bytes(
        &self,
        remote: &str,
        repo: &str,
        sha: &str,
        token: &str,
    ) -> Result<i64, Error> {
        let listing = self
            .command(
                repo,
                remote,
                token,
                &["ls-tree", "-r", "-l", "-z", sha],
                None,
                None,
            )
            .await?;
        // Each record is `<mode> <type> <object> <size>\t<path>`; a
        // submodule's size is `-` and counts as nothing.
        let mut total = 0i64;
        for record in listing.split('\0') {
            let size = record
                .split('\t')
                .next()
                .and_then(|meta| meta.split_whitespace().nth(3))
                .and_then(|size| size.parse::<i64>().ok())
                .unwrap_or(0);
            total = total.saturating_add(size);
        }
        Ok(total)
    }
    /// The tree size of a commit about to be pushed, refused past the limit
    /// so the stored size can never exceed what the database accepts.
    async fn checked_tree_bytes(
        &self,
        remote: &str,
        repo: &str,
        sha: &str,
        token: &str,
    ) -> Result<i64, Error> {
        let bytes = self.tree_bytes(remote, repo, sha, token).await?;
        if bytes > self.max_tree_bytes {
            return Err(Error::Limit("repository size"));
        }
        Ok(bytes)
    }
    async fn make_commit(
        &self,
        remote: &str,
        repo: &str,
        base: Option<&str>,
        changes: &[FileChange],
        tree_override: Option<&str>,
        message: &str,
        _author: &str,
        token: &str,
    ) -> Result<String, Error> {
        let temp = tempfile::tempdir().map_err(|e| Error::Git(e.to_string()))?;
        let index = temp.path().join("index");
        let tree = if let Some(tree) = tree_override {
            tree.to_owned()
        } else {
            if let Some(base) = base {
                self.command(
                    repo,
                    remote,
                    token,
                    &["read-tree", &format!("{base}^{{tree}}")],
                    None,
                    Some(&index),
                )
                .await?;
            } else {
                self.command(
                    repo,
                    remote,
                    token,
                    &["read-tree", "--empty"],
                    None,
                    Some(&index),
                )
                .await?;
            }
            for change in changes {
                if let Some(content) = &change.content {
                    let blob = self
                        .command(
                            repo,
                            remote,
                            token,
                            &["hash-object", "-w", "--stdin"],
                            Some(content),
                            None,
                        )
                        .await?;
                    self.command(
                        repo,
                        remote,
                        token,
                        &[
                            "update-index",
                            "--add",
                            "--cacheinfo",
                            &format!("100644,{blob},{}", change.path),
                        ],
                        None,
                        Some(&index),
                    )
                    .await?;
                } else {
                    // Mode 0 drops the entry. `--force-remove` needs a work
                    // tree, which the bare cache does not have.
                    let removal = format!("0 {}\t{}\0", "0".repeat(40), change.path);
                    self.command(
                        repo,
                        remote,
                        token,
                        &["update-index", "-z", "--index-info"],
                        Some(removal.as_bytes()),
                        Some(&index),
                    )
                    .await?;
                }
            }
            self.command(repo, remote, token, &["write-tree"], None, Some(&index))
                .await?
        };
        let mut args = vec!["commit-tree", tree.as_str(), "-m", message];
        if let Some(base) = base {
            args.extend(["-p", base]);
        }
        self.command(repo, remote, token, &args, None, None).await
    }
}

#[async_trait]
impl GitWriterPort for GitWriter {
    async fn remote_lineage(
        &self,
        remote: &str,
        repo: &str,
        branch: &str,
        known: &str,
        token: &str,
    ) -> Result<Option<RemoteLineage>, Error> {
        if !valid_sha(known) {
            return Err(Error::Invalid("commit sha"));
        }
        let listed = self
            .command(
                repo,
                remote,
                token,
                &["ls-remote", remote, &format!("refs/heads/{branch}")],
                None,
                None,
            )
            .await?;
        let Some(head) = listed.split_whitespace().next().map(str::to_owned) else {
            return Ok(None);
        };
        if !valid_sha(&head) {
            return Err(Error::Git("unexpected remote head".into()));
        }
        if head == known {
            let tree_bytes = self.tree_bytes(remote, repo, &head, token).await?;
            return Ok(Some(RemoteLineage {
                head,
                commits: Vec::new(),
                tree_bytes,
            }));
        }
        self.fetch(remote, repo, branch, token).await?;
        // Exit status 1 means "not an ancestor"; any failure here leaves the
        // stored head alone.
        if self
            .command(
                repo,
                remote,
                token,
                &["merge-base", "--is-ancestor", known, &head],
                None,
                None,
            )
            .await
            .is_err()
        {
            return Ok(None);
        }
        let range = format!("{known}..{head}");
        let listed = self
            .command(
                repo,
                remote,
                token,
                &["rev-list", "--reverse", "--first-parent", &range],
                None,
                None,
            )
            .await?;
        let shas: Vec<&str> = listed.split_whitespace().collect();
        if shas.len() > MAX_RECOVERED_COMMITS {
            return Ok(None);
        }
        let mut commits = Vec::with_capacity(shas.len());
        for sha in shas {
            let parents = self
                .command(
                    repo,
                    remote,
                    token,
                    &["log", "-1", "--format=%P", sha],
                    None,
                    None,
                )
                .await?;
            let message = self
                .command(
                    repo,
                    remote,
                    token,
                    &["log", "-1", "--format=%B", sha],
                    None,
                    None,
                )
                .await?;
            commits.push(RemoteCommit {
                sha: sha.to_owned(),
                parent_sha: parents.split_whitespace().next().map(str::to_owned),
                message,
            });
        }
        let tree_bytes = self.tree_bytes(remote, repo, &head, token).await?;
        Ok(Some(RemoteLineage {
            head,
            commits,
            tree_bytes,
        }))
    }
    async fn export(
        &self,
        remote: &str,
        repo: &str,
        reference: &str,
        format: &str,
        token: &str,
    ) -> Result<Vec<u8>, Error> {
        if !valid_sha(reference) || !matches!(format, "zip" | "bundle") {
            return Err(Error::Invalid("export"));
        }
        self.fetch_all(remote, repo, token).await?;
        let scratch = tempfile::tempdir().map_err(|error| Error::Git(error.to_string()))?;
        let output = scratch.path().join(if format == "zip" {
            "project.zip"
        } else {
            "project.bundle"
        });
        let path = output.to_str().ok_or(Error::Invalid("export path"))?;
        if format == "zip" {
            self.command(
                repo,
                remote,
                token,
                &["archive", "--format=zip", "-o", path, reference],
                None,
                None,
            )
            .await?;
        } else {
            self.command(
                repo,
                remote,
                token,
                &["bundle", "create", path, "--all"],
                None,
                None,
            )
            .await?;
        }
        tokio::fs::read(output)
            .await
            .map_err(|error| Error::Git(error.to_string()))
    }
    async fn write(
        &self,
        remote: &str,
        repo: &str,
        branch: &str,
        base_sha: Option<&str>,
        changes: &[FileChange],
        message: &str,
        author: &str,
        token: &str,
    ) -> Result<PushedCommit, Error> {
        if base_sha.is_some_and(|sha| !valid_sha(sha)) {
            return Err(Error::Invalid("base sha"));
        }
        if base_sha.is_some() {
            self.fetch(remote, repo, branch, token).await?;
        }
        let sha = self
            .make_commit(
                remote, repo, base_sha, changes, None, message, author, token,
            )
            .await?;
        let tree_bytes = self.checked_tree_bytes(remote, repo, &sha, token).await?;
        self.push(remote, repo, branch, base_sha, &sha, token)
            .await?;
        Ok(PushedCommit { sha, tree_bytes })
    }
    async fn restore(
        &self,
        remote: &str,
        repo: &str,
        branch: &str,
        base_sha: &str,
        restore_sha: &str,
        message: &str,
        author: &str,
        token: &str,
    ) -> Result<PushedCommit, Error> {
        if !valid_sha(base_sha) || !valid_sha(restore_sha) {
            return Err(Error::Invalid("commit sha"));
        }
        self.fetch_all(remote, repo, token).await?;
        let tree = self
            .command(
                repo,
                remote,
                token,
                &["rev-parse", &format!("{restore_sha}^{{tree}}")],
                None,
                None,
            )
            .await?;
        let sha = self
            .make_commit(
                remote,
                repo,
                Some(base_sha),
                &[],
                Some(&tree),
                message,
                author,
                token,
            )
            .await?;
        let tree_bytes = self.checked_tree_bytes(remote, repo, &sha, token).await?;
        self.push(remote, repo, branch, Some(base_sha), &sha, token)
            .await?;
        Ok(PushedCommit { sha, tree_bytes })
    }
    async fn diff(
        &self,
        remote: &str,
        repo: &str,
        from: &str,
        to: &str,
        paths: &[String],
        token: &str,
    ) -> Result<String, Error> {
        if !valid_sha(from) || !valid_sha(to) {
            return Err(Error::Invalid("commit sha"));
        }
        self.fetch_all(remote, repo, token).await?;
        let mut args = vec!["diff", "--no-ext-diff", from, to, "--"];
        args.extend(paths.iter().map(String::as_str));
        self.command(repo, remote, token, &args, None, None).await
    }
    async fn create_branch(
        &self,
        remote: &str,
        repo: &str,
        branch: &str,
        base_sha: &str,
        token: &str,
    ) -> Result<(), Error> {
        if !valid_sha(base_sha) {
            return Err(Error::Invalid("base sha"));
        }
        self.fetch(remote, repo, "main", token).await?;
        self.push(remote, repo, branch, None, base_sha, token).await
    }
    async fn merge_fast_forward(
        &self,
        remote: &str,
        repo: &str,
        draft: &str,
        base_sha: &str,
        expected_head: &str,
        token: &str,
    ) -> Result<PushedCommit, Error> {
        if !valid_sha(base_sha) || !valid_sha(expected_head) {
            return Err(Error::Invalid("base sha"));
        }
        self.fetch(remote, repo, draft, token).await?;
        let sha = self
            .command(
                repo,
                remote,
                token,
                &["rev-parse", &format!("refs/remotes/origin/{draft}")],
                None,
                None,
            )
            .await?;
        // What lands is exactly what was looked at: a draft that moved on
        // the remote since then is refused, whoever moved it.
        if sha != expected_head {
            return Err(Error::Invalid("the draft changed since it was reviewed"));
        }
        self.command(
            repo,
            remote,
            token,
            &["merge-base", "--is-ancestor", base_sha, &sha],
            None,
            None,
        )
        .await?;
        let tree_bytes = self.checked_tree_bytes(remote, repo, &sha, token).await?;
        self.push(remote, repo, "main", Some(base_sha), &sha, token)
            .await?;
        Ok(PushedCommit { sha, tree_bytes })
    }
    async fn source_files(
        &self,
        remote: &str,
        repo: &str,
        sha: &str,
        token: &str,
    ) -> Result<SourceFiles, Error> {
        if !valid_sha(sha) {
            return Err(Error::Invalid("commit sha"));
        }
        // A commit made on another host is not in this cache yet.
        if self
            .command(repo, remote, token, &["cat-file", "-e", sha], None, None)
            .await
            .is_err()
        {
            self.fetch_all(remote, repo, token).await?;
        }
        let listing = self
            .command(
                repo,
                remote,
                token,
                &["ls-tree", "-r", "-l", "-z", sha],
                None,
                None,
            )
            .await?;
        // Every file a build could read, by path: its object and size.
        let mut tree: BTreeMap<&str, (&str, usize)> = BTreeMap::new();
        // Each record is `<mode> <type> <object> <size>\t<path>`.
        for record in listing.split('\0') {
            let Some((meta, path)) = record.split_once('\t') else {
                continue;
            };
            if !(path.ends_with(".js") || path.ends_with(".mjs") || path.ends_with(".json")) {
                continue;
            }
            let mut fields = meta.split_whitespace();
            let (Some(_mode), Some("blob"), Some(object), Some(size)) =
                (fields.next(), fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            tree.insert(path, (object, size.parse::<usize>().unwrap_or(usize::MAX)));
        }
        // Only what the entry reaches is read: the project file, then the
        // entry it names, then each round of imports, one git process per
        // round. A file the build never needs is never opened.
        let mut files = SourceFiles::new();
        let mut wanted = vec![PROJECT_FILE.to_owned()];
        let mut total = 0usize;
        for _ in 0..=MAX_IMPORT_DEPTH + 1 {
            let mut paths = Vec::new();
            let mut objects = Vec::new();
            for path in std::mem::take(&mut wanted) {
                if files.contains_key(&path) {
                    continue;
                }
                let Some((object, size)) = tree.get(path.as_str()).copied() else {
                    continue;
                };
                total = total.saturating_add(size.min(MAX_BUNDLE_BYTES));
                if size > MAX_BUNDLE_BYTES
                    || total > MAX_SOURCE_READ_BYTES
                    || files.len() + paths.len() >= MAX_SOURCE_FILES
                {
                    // Never part of a build that fits; listed so the reason
                    // says "too large", not "missing".
                    files.insert(path, SourceContent::TooLarge);
                } else if !paths.contains(&path) {
                    objects.push(object.to_owned());
                    paths.push(path);
                }
            }
            if paths.is_empty() {
                break;
            }
            let contents = self.read_blobs(remote, repo, &objects, token).await?;
            for (path, content) in paths.into_iter().zip(contents) {
                if let SourceContent::Text(text) = &content {
                    wanted.extend(needs(&path, text));
                }
                files.insert(path, content);
            }
        }
        Ok(files)
    }
    async fn delete_branch(
        &self,
        remote: &str,
        repo: &str,
        branch: &str,
        token: &str,
    ) -> Result<(), Error> {
        let result = self
            .command(
                repo,
                remote,
                token,
                &["push", remote, &format!(":refs/heads/{branch}")],
                None,
                None,
            )
            .await;
        if let Err(error) = result {
            let current = self
                .command(
                    repo,
                    remote,
                    token,
                    &["ls-remote", remote, &format!("refs/heads/{branch}")],
                    None,
                    None,
                )
                .await?;
            if current.is_empty() {
                return Ok(());
            }
            return Err(error);
        }
        Ok(())
    }
}
