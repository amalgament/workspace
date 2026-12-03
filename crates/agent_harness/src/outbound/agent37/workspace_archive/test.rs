use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use agent_session::domain::model::SandboxSize;
use chrono::Utc;
use serde_json::json;

use super::*;
use crate::domain::error::HarnessError;
use crate::domain::model::{AgentKind, SpawnContainer};
use crate::domain::pending::PendingCommands;
use crate::domain::ports::ContainerManager;
use crate::outbound::agent37::fake::{FakeAgent37, TEST_DEPLOYMENT, tagged};
use crate::outbound::agent37::manager::Agent37ContainerManager;
use crate::outbound::agent37::stops::stop_reaped;
use crate::testing::helpers::egress::test_egress;

const SESSION: AgentSessionId = AgentSessionId::TEST_A;

/// An archive store in memory, with switches to make it fail.
#[derive(Default)]
struct MemoryArchives {
    held: Mutex<HashMap<AgentSessionId, Vec<u8>>>,
    refuse_put: Mutex<bool>,
}

impl MemoryArchives {
    fn of(&self, session: AgentSessionId) -> Option<Vec<u8>> {
        self.held.lock().expect("lock").get(&session).cloned()
    }

    fn hold(&self, session: AgentSessionId, archive: Vec<u8>) {
        self.held.lock().expect("lock").insert(session, archive);
    }
}

#[async_trait::async_trait]
impl WorkspaceArchives for MemoryArchives {
    async fn put(&self, session: AgentSessionId, archive: Vec<u8>) -> Result<(), ArchiveError> {
        if *self.refuse_put.lock().expect("lock") {
            return Err(ArchiveError::Store("refused".to_owned()));
        }
        self.hold(session, archive);
        Ok(())
    }

    async fn get(&self, session: AgentSessionId) -> Result<Option<Vec<u8>>, ArchiveError> {
        Ok(self.of(session))
    }

    async fn exists(&self, session: AgentSessionId) -> Result<bool, ArchiveError> {
        Ok(self.of(session).is_some())
    }

    async fn delete(&self, session: AgentSessionId) -> Result<(), ArchiveError> {
        self.held.lock().expect("lock").remove(&session);
        Ok(())
    }
}

/// What the save and restore recipes do inside an instance, played by the
/// fake: the save packs `workspace` (or answers `pack_answer`), the restore
/// collects the uploaded base64 into `restored`.
#[derive(Default)]
struct Sandbox {
    workspace: Vec<u8>,
    pack_answer: Option<(i32, String)>,
    parts: Vec<Vec<u8>>,
    upload: String,
    restored: Option<Vec<u8>>,
    /// Whether the restore's marker file is in the instance.
    marker: bool,
}

fn play(fake: &FakeAgent37, sandbox: &Arc<Mutex<Sandbox>>) {
    let sandbox = sandbox.clone();
    fake.handle_exec(Arc::new(move |_id: &str, command: &str| {
        let mut sandbox = sandbox.lock().expect("lock");
        if command.contains("TOOBIG") {
            if let Some(answer) = sandbox.pack_answer.clone() {
                return Some(answer);
            }
            let parts: Vec<Vec<u8>> = sandbox
                .workspace
                .chunks(DOWNLOAD_PART_BYTES)
                .map(<[u8]>::to_vec)
                .collect();
            let answer = format!(
                "ARCHIVE {} {} {}\n",
                sandbox.workspace.len(),
                hex_sha256(&sandbox.workspace),
                parts.len()
            );
            sandbox.parts = parts;
            return Some((0, answer));
        }
        if let Some(index) = command.strip_prefix(&format!("base64 -w0 {SAVE_DIR}/part.")) {
            let index: usize = index.parse().ok()?;
            let part = sandbox.parts.get(index)?;
            return Some((0, base64::engine::general_purpose::STANDARD.encode(part)));
        }
        if command == upload_start_command() {
            sandbox.upload.clear();
            return Some((0, String::new()));
        }
        if let Some(rest) = command.strip_prefix("printf %s '") {
            let chunk = rest.split('\'').next().unwrap_or_default();
            sandbox.upload.push_str(chunk);
            return Some((0, String::new()));
        }
        if command.contains("MISMATCH") {
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(&sandbox.upload)
                .ok()?;
            sandbox.restored = Some(decoded);
            sandbox.marker = true;
            return Some((0, "RESTORED\n".to_owned()));
        }
        if command == restored_check_command() {
            let answer = if sandbox.marker { "RESTORED\n" } else { "PENDING\n" };
            return Some((0, answer.to_owned()));
        }
        None
    }));
}

/// A workspace bigger than one download part, so it crosses in pieces.
fn workspace() -> Vec<u8> {
    (0..DOWNLOAD_PART_BYTES * 2 + 17)
        .map(|index| u8::try_from(index % 251).unwrap_or_default())
        .collect()
}

fn coding_manager(fake: &FakeAgent37, archives: &Arc<MemoryArchives>) -> Agent37ContainerManager {
    Agent37ContainerManager::new(&fake.settings(), PendingCommands::new())
        .expect("the manager should build")
        .with_archives(archives.clone())
}

fn seed_running(fake: &FakeAgent37) -> InstanceId {
    let mut fields = tagged(
        Some(SESSION.to_string().as_str()),
        Some(TEST_DEPLOYMENT),
        Utc::now().timestamp() - 3600,
    );
    fields["status"] = json!("running");
    fields["template"] = json!("amalgament-agent@3");
    InstanceId::parse(&fake.seed(fields)).expect("a fake id parses")
}

fn spawn_command() -> SpawnContainer {
    SpawnContainer {
        session_id: SESSION,
        kind: AgentKind::SandboxedCoder,
        size: SandboxSize::Small,
        egress: test_egress(),
    }
}

fn exec_commands(fake: &FakeAgent37) -> Vec<String> {
    fake.requests()
        .into_iter()
        .filter(|request| request.path.ends_with("/exec"))
        .map(|request| request.body["command"].as_str().unwrap_or_default().to_owned())
        .collect()
}

#[test]
fn the_pack_answer_is_read_from_its_last_line() {
    let sha = "a".repeat(64);
    assert_eq!(
        parse_packed(&format!("noise\nARCHIVE 10 {sha} 2\n")),
        Some(Packed::Archive {
            bytes: 10,
            sha,
            parts: 2
        })
    );
    assert_eq!(parse_packed("TOOBIG 99\n"), Some(Packed::TooBig(99)));
    assert_eq!(parse_packed("ARCHIVE 10 nothex 2"), None);
    assert_eq!(parse_packed("tar: error"), None);
    assert_eq!(parse_packed(""), None);
}

#[test]
fn the_recipes_name_the_repository_and_their_folders() {
    let save = save_command();
    assert!(save.starts_with("bash -c '"));
    assert!(save.contains("repo='\\''/workspace/repo'\\''"));
    assert!(save.contains("s|^|workspace/repo/|"));
    assert!(save.contains("root/.local/share/opencode"));
    assert!(!save.contains("__"), "every placeholder is filled");
    let restore = restore_command(5, &"b".repeat(64));
    assert!(restore.contains(&"b".repeat(64)));
    assert!(!restore.contains("__"), "every placeholder is filled");
    assert!(upload_chunk_command("QUJD").ends_with("'QUJD' >> /tmp/amg-restore/archive.b64"));
}

/// Owner rule 2026-12-02: an idle coding sandbox is saved, then deleted,
/// not stopped; its workspace waits in the archive store.
#[tokio::test]
async fn an_idle_coding_sandbox_is_saved_then_deleted() {
    let fake = FakeAgent37::start().await;
    let archives = Arc::new(MemoryArchives::default());
    let manager = coding_manager(&fake, &archives);
    let sandbox = Arc::new(Mutex::new(Sandbox {
        workspace: workspace(),
        ..Sandbox::default()
    }));
    play(&fake, &sandbox);
    let instance = seed_running(&fake);
    manager.managed.containers.register(instance.clone(), SESSION);

    stop_reaped(&manager.client, &manager.managed, vec![instance.clone()]).await;

    assert_eq!(fake.count("DELETE", &format!("/v1/instances/{instance}")), 1);
    assert_eq!(fake.count("POST", &format!("/v1/instances/{instance}/stop")), 0);
    assert_eq!(archives.of(SESSION), Some(workspace()));
    assert_eq!(manager.managed.containers.session_of(&instance), None);
    assert_eq!(manager.managed.session_lock_count(), 0);
}

/// A save that fails, a workspace over the cap, and a store that refuses
/// all stop the sandbox as before: nothing is deleted unsaved.
#[tokio::test]
async fn an_unsaved_idle_sandbox_is_stopped_not_deleted() {
    for (pack_answer, refuse_put) in [
        (Some((1, "tar: boom".to_owned())), false),
        (Some((0, "TOOBIG 999999999999".to_owned())), false),
        (None, true),
    ] {
        let fake = FakeAgent37::start().await;
        let archives = Arc::new(MemoryArchives::default());
        *archives.refuse_put.lock().expect("lock") = refuse_put;
        let manager = coding_manager(&fake, &archives);
        let sandbox = Arc::new(Mutex::new(Sandbox {
            workspace: workspace(),
            pack_answer: pack_answer.clone(),
            ..Sandbox::default()
        }));
        play(&fake, &sandbox);
        let instance = seed_running(&fake);
        manager.managed.containers.register(instance.clone(), SESSION);

        stop_reaped(&manager.client, &manager.managed, vec![instance.clone()]).await;

        assert_eq!(
            fake.count("DELETE", &format!("/v1/instances/{instance}")),
            0,
            "{pack_answer:?} {refuse_put}"
        );
        assert_eq!(fake.count("POST", &format!("/v1/instances/{instance}/stop")), 1);
        assert_eq!(archives.of(SESSION), None);
    }
}

/// An answer agent37 cut short fails the save: the sandbox is stopped,
/// never deleted on a partial archive.
#[tokio::test]
async fn a_cut_answer_fails_the_save() {
    let fake = FakeAgent37::start().await;
    let archives = Arc::new(MemoryArchives::default());
    let manager = coding_manager(&fake, &archives);
    let sandbox = Arc::new(Mutex::new(Sandbox {
        workspace: workspace(),
        ..Sandbox::default()
    }));
    play(&fake, &sandbox);
    fake.truncate_exec();
    let instance = seed_running(&fake);
    manager.managed.containers.register(instance.clone(), SESSION);

    stop_reaped(&manager.client, &manager.managed, vec![instance.clone()]).await;

    assert_eq!(fake.count("DELETE", &format!("/v1/instances/{instance}")), 0);
    assert_eq!(fake.count("POST", &format!("/v1/instances/{instance}/stop")), 1);
    assert_eq!(archives.of(SESSION), None);
}

/// A command already admitted keeps the sandbox: nothing is packed,
/// stopped or deleted.
#[tokio::test]
async fn an_idle_sandbox_with_a_command_admitted_is_kept() {
    let fake = FakeAgent37::start().await;
    let archives = Arc::new(MemoryArchives::default());
    let manager = coding_manager(&fake, &archives);
    let sandbox = Arc::new(Mutex::new(Sandbox {
        workspace: workspace(),
        ..Sandbox::default()
    }));
    play(&fake, &sandbox);
    let instance = seed_running(&fake);
    manager.managed.containers.register(instance.clone(), SESSION);
    manager.managed.pending.admit(SESSION);

    stop_reaped(&manager.client, &manager.managed, vec![instance.clone()]).await;

    assert_eq!(fake.count("DELETE", &format!("/v1/instances/{instance}")), 0);
    assert_eq!(fake.count("POST", &format!("/v1/instances/{instance}/stop")), 0);
    assert!(exec_commands(&fake).is_empty(), "nothing was packed");
    assert_eq!(manager.managed.containers.session_of(&instance), Some(SESSION));
}

/// A session with no instance but an archive asks to be restored; with
/// neither, it is the ordinary missing-sandbox error.
#[tokio::test]
async fn resume_with_only_an_archive_asks_for_a_restore() {
    let fake = FakeAgent37::start().await;
    let archives = Arc::new(MemoryArchives::default());
    let manager = coding_manager(&fake, &archives);

    let missing = manager.resume(SESSION).await.err();
    assert!(
        matches!(missing, Some(HarnessError::Container(_))),
        "{missing:?}"
    );

    archives.hold(SESSION, workspace());
    let archived = manager.resume(SESSION).await.err();
    assert!(
        matches!(archived, Some(HarnessError::SandboxArchived(session)) if session == SESSION),
        "{archived:?}"
    );
}

/// A restore creates a fresh instance (never a pooled one), unpacks the
/// archive before the readiness recipe runs, and drops the archive once
/// the sandbox is up.
#[tokio::test]
async fn a_restore_unpacks_the_archive_before_boot_then_drops_it() {
    let fake = FakeAgent37::start().await;
    let archives = Arc::new(MemoryArchives::default());
    let manager = coding_manager(&fake, &archives);
    let sandbox = Arc::new(Mutex::new(Sandbox::default()));
    play(&fake, &sandbox);
    archives.hold(SESSION, workspace());

    let _attachment = manager.restore(spawn_command()).await.expect("restore");

    assert_eq!(sandbox.lock().expect("lock").restored, Some(workspace()));
    assert_eq!(archives.of(SESSION), None, "the archive is dropped");
    let commands = exec_commands(&fake);
    let unpacked = commands
        .iter()
        .position(|command| command.contains("MISMATCH"))
        .expect("the archive was unpacked");
    let booted = commands
        .iter()
        .position(|command| command.contains("acp-sidecar"))
        .expect("the sandbox was booted");
    assert!(unpacked < booted, "unpacked before boot: {commands:?}");
    assert_eq!(fake.count("POST", "/v1/instances"), 1);
}

/// A restore with no archive left creates nothing.
#[tokio::test]
async fn a_restore_without_an_archive_creates_nothing() {
    let fake = FakeAgent37::start().await;
    let archives = Arc::new(MemoryArchives::default());
    let manager = coding_manager(&fake, &archives);

    let error = manager.restore(spawn_command()).await.err();

    assert!(matches!(error, Some(HarnessError::Container(_))), "{error:?}");
    assert_eq!(fake.count("POST", "/v1/instances"), 0);
}

/// An instance found and resumed holds the session's state, so a stale
/// archive is dropped; a teardown with no instance drops the archive too.
#[tokio::test]
async fn resume_and_teardown_drop_a_leftover_archive() {
    let fake = FakeAgent37::start().await;
    let archives = Arc::new(MemoryArchives::default());
    let manager = coding_manager(&fake, &archives);
    drop(manager.spawn(spawn_command()).await.expect("spawn"));
    archives.hold(SESSION, workspace());

    let _attachment = manager.resume(SESSION).await.expect("resume");
    assert_eq!(archives.of(SESSION), None);

    let other = coding_manager(&FakeAgent37::start().await, &archives);
    archives.hold(SESSION, workspace());
    other.teardown(SESSION).await.expect("teardown");
    assert_eq!(archives.of(SESSION), None);
}

/// An instance created for a restore whose archive was never dropped is
/// checked on resume: without the restore's marker it is deleted and the
/// archive restored again; with it, the archive is dropped and the instance
/// used.
#[tokio::test]
async fn resume_checks_an_instance_created_for_a_restore() {
    for finished in [false, true] {
        let fake = FakeAgent37::start().await;
        let archives = Arc::new(MemoryArchives::default());
        let manager = coding_manager(&fake, &archives);
        let sandbox = Arc::new(Mutex::new(Sandbox::default()));
        play(&fake, &sandbox);
        archives.hold(SESSION, workspace());
        drop(manager.restore(spawn_command()).await.expect("restore"));
        let id = fake.ids()[0].clone();
        assert_eq!(
            fake.instances()[0]["metadata"][RESTORE_LABEL],
            json!("1"),
            "the instance carries the restore label"
        );
        // As after a crash between the create and the end of the restore,
        // or a drop that failed: the archive is still there.
        archives.hold(SESSION, workspace());
        sandbox.lock().expect("lock").marker = finished;

        let resumed = manager.resume(SESSION).await;

        if finished {
            assert!(resumed.is_ok(), "{:?}", resumed.err());
            assert_eq!(archives.of(SESSION), None, "the archive is dropped");
            assert_eq!(fake.count("DELETE", &format!("/v1/instances/{id}")), 0);
        } else {
            let error = resumed.err();
            assert!(
                matches!(error, Some(HarnessError::SandboxArchived(_))),
                "{error:?}"
            );
            assert_eq!(fake.count("DELETE", &format!("/v1/instances/{id}")), 1);
            assert_eq!(archives.of(SESSION), Some(workspace()), "the archive is kept");
        }
    }
}

/// Each upload chunk fits one exec request.
#[test]
fn an_upload_chunk_fits_one_exec_request() {
    let encoded = base64::engine::general_purpose::STANDARD.encode(vec![0_u8; UPLOAD_CHUNK_BYTES]);
    assert_eq!(UPLOAD_CHUNK_BYTES % 3, 0);
    assert!(upload_chunk_command(&encoded).len() < 1_000_000);
}
