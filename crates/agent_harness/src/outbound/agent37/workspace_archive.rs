//! Saving an idle coding sandbox so it can be deleted, and restoring it.
//!
//! Owner rule, 2026-12-02: a sandbox bills only while someone is using it,
//! and a stopped agent37 instance keeps billing its disk. So an idle coding
//! sandbox is packed (`workspace_save.sh`: the repository with its `.git`,
//! opencode's own session, git's global config), the archive is stored
//! outside agent37 ([`WorkspaceArchives`]), and the instance is deleted. The
//! next prompt finds no instance and an archive: the harness creates a fresh
//! sandbox and unpacks the archive into it before the readiness recipe runs,
//! which then clones nothing and starts the agent on the same session.
//!
//! agent37's only way in or out of an instance is its exec call, so the
//! archive crosses in base64 pieces: [`DOWNLOAD_PART_BYTES`] of archive per
//! read (an answer agent37 cut short is an error), [`UPLOAD_CHUNK_BYTES`] of
//! archive per write, encoded a chunk at a time. Neither ever logs the data.
//!
//! An archive exists only while no instance holds the session's state: it is
//! dropped once a restored sandbox is up, when a session's instance is found
//! and resumed, and at teardown. A stale archive therefore never overwrites
//! newer work.

use std::time::Duration;

use agent_session::domain::model::AgentSessionId;
use base64::Engine as _;
use sha2::{Digest as _, Sha256};

use super::client::Agent37Client;
use super::manager::REPO_DIR;
use super::types::InstanceId;

/// Where an archive is stored between a save and its restore.
///
/// `async_trait`: the manager holds it as `Arc<dyn WorkspaceArchives>`.
#[async_trait::async_trait]
pub trait WorkspaceArchives: Send + Sync + 'static {
    /// Store `archive` as `session`'s, replacing any earlier one.
    async fn put(&self, session: AgentSessionId, archive: Vec<u8>) -> Result<(), ArchiveError>;
    /// `session`'s archive, or `None` when there is none.
    async fn get(&self, session: AgentSessionId) -> Result<Option<Vec<u8>>, ArchiveError>;
    /// Whether `session` has an archive.
    async fn exists(&self, session: AgentSessionId) -> Result<bool, ArchiveError>;
    /// Drop `session`'s archive. Dropping none is not an error.
    async fn delete(&self, session: AgentSessionId) -> Result<(), ArchiveError>;
}

/// Why an archive could not be made, moved, stored or unpacked.
#[derive(Debug, thiserror::Error)]
pub enum ArchiveError {
    /// The archive store failed.
    #[error("archive store: {0}")]
    Store(String),
    /// A command in the instance failed or answered something unexpected.
    #[error("archive command: {0}")]
    Command(String),
    /// The workspace packs to more than [`MAX_ARCHIVE_BYTES`].
    #[error("workspace archive is {0} bytes, over the cap")]
    TooBig(u64),
    /// What arrived is not what was packed.
    #[error("archive corrupted in transfer: {0}")]
    Corrupt(String),
}

const SAVE_SCRIPT: &str = include_str!("workspace_save.sh");
const RESTORE_SCRIPT: &str = include_str!("workspace_restore.sh");
const SAVE_DIR: &str = "/tmp/amg-save";
const RESTORE_DIR: &str = "/tmp/amg-restore";
/// A larger workspace is not saved; its sandbox is stopped as before.
pub(super) const MAX_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;
/// Archive bytes per read: about 350 KB of base64, under the roughly
/// 512 KB agent37 cuts an exec answer at (measured 2026-12-02).
pub(super) const DOWNLOAD_PART_BYTES: usize = 256 * 1024;
/// Archive bytes per write: 512 KiB of base64 in one exec command, under
/// agent37's 1 MB request body limit (measured 2026-12-02). A multiple of 3,
/// so each chunk encodes on its own with no padding but the last.
pub(super) const UPLOAD_CHUNK_BYTES: usize = 384 * 1024;
/// Saves and restores at once in this process: each holds an archive of up
/// to [`MAX_ARCHIVE_BYTES`] in memory.
pub(super) const ARCHIVE_SLOTS: usize = 2;
/// Left by a finished restore in the instance (on its disk, outside the
/// repository, so never packed). An instance labelled [`RESTORE_LABEL`]
/// without it was never fully restored.
pub(super) const RESTORED_MARKER: &str = "/workspace/.amalgament-restored";
/// On an instance created to take an archive.
pub(super) const RESTORE_LABEL: &str = "amalgament.restore";
const PACK_TIMEOUT: Duration = Duration::from_secs(300);
const PIECE_TIMEOUT: Duration = Duration::from_secs(60);

fn bash(script: &str) -> String {
    format!("bash -c '{}'", script.replace('\'', r"'\''"))
}

/// The repository's path inside the archive: `REPO_DIR` without its `/`.
fn repo_member() -> &'static str {
    REPO_DIR.trim_start_matches('/')
}

pub(super) fn save_command() -> String {
    bash(
        &SAVE_SCRIPT
            .replace("__REPO_DIR__", REPO_DIR)
            .replace("__REPO_MEMBER__", repo_member())
            .replace("__SAVE_DIR__", SAVE_DIR)
            .replace("__MAX_BYTES__", &MAX_ARCHIVE_BYTES.to_string())
            .replace("__PART_BYTES__", &DOWNLOAD_PART_BYTES.to_string()),
    )
}

pub(super) fn part_command(index: u32) -> String {
    format!("base64 -w0 {SAVE_DIR}/part.{index:04}")
}

pub(super) fn upload_start_command() -> String {
    format!("rm -rf {RESTORE_DIR} && mkdir -p {RESTORE_DIR} && : > {RESTORE_DIR}/archive.b64")
}

/// Base64 holds no quote, so a chunk goes in single quotes as it is.
pub(super) fn upload_chunk_command(chunk: &str) -> String {
    format!("printf %s '{chunk}' >> {RESTORE_DIR}/archive.b64")
}

/// Prints `RESTORED` when the instance finished a restore.
pub(super) fn restored_check_command() -> String {
    format!("test -f {RESTORED_MARKER} && echo RESTORED || echo PENDING")
}

pub(super) fn restore_command(bytes: usize, sha: &str) -> String {
    bash(
        &RESTORE_SCRIPT
            .replace("__RESTORE_DIR__", RESTORE_DIR)
            .replace("__REPO_DIR__", REPO_DIR)
            .replace("__RESTORED_MARKER__", RESTORED_MARKER)
            .replace("__BYTES__", &bytes.to_string())
            .replace("__SHA__", sha),
    )
}

/// What the pack step reported.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Packed {
    Archive { bytes: u64, sha: String, parts: u32 },
    TooBig(u64),
}

pub(super) fn parse_packed(output: &str) -> Option<Packed> {
    let line = output.lines().map(str::trim).rfind(|line| !line.is_empty())?;
    let mut words = line.split_whitespace();
    match words.next()? {
        "ARCHIVE" => {
            let bytes = words.next()?.parse().ok()?;
            let sha = words.next()?;
            let parts = words.next()?.parse().ok()?;
            (sha.len() == 64 && sha.bytes().all(|byte| byte.is_ascii_hexdigit()))
                .then(|| Packed::Archive {
                    bytes,
                    sha: sha.to_owned(),
                    parts,
                })
        }
        "TOOBIG" => Some(Packed::TooBig(words.next()?.parse().ok()?)),
        _ => None,
    }
}

fn hex_sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Pack the running instance's workspace and bring the archive out.
#[tracing::instrument(name = "agent37.workspace.save", skip(client), fields(instance_id = %id, bytes = tracing::field::Empty, parts = tracing::field::Empty), err)]
pub(super) async fn save(client: &Agent37Client, id: &InstanceId) -> Result<Vec<u8>, ArchiveError> {
    let output = client
        .exec(id, &save_command(), PACK_TIMEOUT)
        .await
        .map_err(|error| ArchiveError::Command(format!("pack: {error}")))?;
    let (bytes, sha, parts) = match parse_packed(&output) {
        Some(Packed::Archive { bytes, sha, parts }) => (bytes, sha, parts),
        Some(Packed::TooBig(bytes)) => return Err(ArchiveError::TooBig(bytes)),
        None => {
            return Err(ArchiveError::Command(format!(
                "pack answered {:?}",
                output.lines().last().unwrap_or_default()
            )));
        }
    };
    let span = tracing::Span::current();
    span.record("bytes", bytes);
    span.record("parts", parts);
    let mut archive = Vec::with_capacity(usize::try_from(bytes).unwrap_or_default());
    for index in 0..parts {
        let piece = client
            .exec_data(id, &part_command(index), "read archive part", PIECE_TIMEOUT)
            .await
            .map_err(|error| ArchiveError::Command(format!("read part {index}: {error}")))?;
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(piece.trim())
            .map_err(|error| ArchiveError::Corrupt(format!("part {index}: {error}")))?;
        archive.extend_from_slice(&decoded);
    }
    let _ = client
        .exec(id, &format!("rm -rf {SAVE_DIR}"), PIECE_TIMEOUT)
        .await;
    if archive.len() as u64 != bytes {
        return Err(ArchiveError::Corrupt(format!(
            "{} bytes arrived of {bytes}",
            archive.len()
        )));
    }
    let arrived = hex_sha256(&archive);
    if arrived != sha {
        return Err(ArchiveError::Corrupt(format!(
            "sha256 {arrived}, packed {sha}"
        )));
    }
    Ok(archive)
}

/// Unpack `archive` into a fresh running instance, before its readiness
/// recipe has run.
#[tracing::instrument(name = "agent37.workspace.restore", skip(client, archive), fields(instance_id = %id, bytes = archive.len()), err)]
pub(super) async fn restore(
    client: &Agent37Client,
    id: &InstanceId,
    archive: &[u8],
) -> Result<(), ArchiveError> {
    client
        .exec(id, &upload_start_command(), PIECE_TIMEOUT)
        .await
        .map_err(|error| ArchiveError::Command(format!("upload start: {error}")))?;
    // Encoded a chunk at a time, so the whole archive is never held twice.
    for (index, chunk) in archive.chunks(UPLOAD_CHUNK_BYTES).enumerate() {
        let encoded = base64::engine::general_purpose::STANDARD.encode(chunk);
        client
            .exec_data(
                id,
                &upload_chunk_command(&encoded),
                "write archive chunk",
                PIECE_TIMEOUT,
            )
            .await
            .map_err(|error| ArchiveError::Command(format!("upload chunk {index}: {error}")))?;
    }
    let output = client
        .exec(
            id,
            &restore_command(archive.len(), &hex_sha256(archive)),
            PACK_TIMEOUT,
        )
        .await
        .map_err(|error| ArchiveError::Command(format!("unpack: {error}")))?;
    match output.lines().map(str::trim).rfind(|line| !line.is_empty()) {
        Some("RESTORED") => Ok(()),
        other => Err(ArchiveError::Corrupt(format!("unpack answered {other:?}"))),
    }
}

#[cfg(test)]
mod test;
