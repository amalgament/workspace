//! Stopping agent37 instances: the idle reaper, and stops in bulk.
//!
//! A stop ends a running stretch, so each successful one settles the stretch
//! that paid for it (`billing` module).

use std::sync::Arc;
use std::time::Instant;

use ai_billing::domain::sandbox_time::StopReason;
use futures::{StreamExt as _, stream};

use super::billing::{end_stretch_in, probe_work, record_work_in};
use super::client::Agent37Client;
use super::manager::Agent37ManagerState;
use super::types::InstanceId;
use super::workspace_archive::{self, WorkspaceArchives};
use agent_session::domain::model::AgentSessionId;

const REAP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);
const STOP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const STOP_CONCURRENCY: usize = 10;
const STALE_DROP_ATTEMPTS: u8 = 3;

pub(super) async fn reap_idle_containers(client: Agent37Client, managed: Arc<Agent37ManagerState>) {
    let mut interval = tokio::time::interval(REAP_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            biased;
            () = managed.shutdown.cancelled() => return,
            _ = interval.tick() => {
                let stale = managed.containers.reap_stale(Instant::now(), managed.idle_timeout(), |id| {
                    managed
                        .containers
                        .session_of(id)
                        .is_some_and(|session| managed.pending.is_pending(session))
                });
                stop_reaped(&client, &managed, stale).await;
            }
        }
    }
}

pub(super) async fn stop_reaped(
    client: &Agent37Client,
    managed: &Agent37ManagerState,
    instances: Vec<InstanceId>,
) {
    stream::iter(instances)
        .for_each_concurrent(STOP_CONCURRENCY, |instance| async move {
            if managed.deletes_when_idle() {
                delete_idle(client, managed, &instance).await;
                return;
            }
            if save_and_delete(client, managed, &instance).await {
                return;
            }
            // Whether the work is saved back is read while it still runs,
            // for the stopped-disk sweep.
            let saved = probe_work(managed, client, &instance).await;
            let stopped = stop_instance(client, &instance, "ACP idle timeout").await;
            if stopped {
                let stretch = managed.mark_stopped(&instance);
                record_work_in(managed, stretch.as_ref(), saved).await;
                end_stretch_in(managed, stretch, StopReason::Idle).await;
            }
            managed.containers.finish_stop(&instance, stopped);
        })
        .await;
}

/// An idle runner is deleted, not stopped: a stopped instance keeps billing
/// its disk (owner rule, 2026-12-02: a sandbox bills only while someone is
/// using it). The chat goes on without it; its next attach finds no runner
/// and runs in process, rebuilt from the session's frame log. A failed
/// delete falls back to a stop, and the stopped-disk sweep deletes it later.
async fn delete_idle(client: &Agent37Client, managed: &Agent37ManagerState, instance: &InstanceId) {
    let session = managed.containers.session_of(instance);
    // From the last check to the delete, nothing may resume this session.
    let lock = session.map(|session| managed.session_lock(session));
    let held = match &lock {
        Some(lock) => Some(lock.lock().await),
        None => None,
    };
    // A command admitted after the reaper picked this runner keeps it.
    if session.is_some_and(|session| managed.pending.is_pending(session)) {
        tracing::info!(instance_id = %instance, "idle runner kept: a command arrived");
        managed.containers.finish_stop(instance, false);
        return;
    }
    let deleted = match tokio::time::timeout(STOP_TIMEOUT, client.delete(instance)).await {
        Ok(Ok(())) => {
            tracing::info!(instance_id = %instance, "idle runner deleted");
            true
        }
        Ok(Err(error)) => {
            tracing::error!(error = ?error, instance_id = %instance, "idle runner delete failed");
            confirmed_gone(client, instance).await
        }
        Err(_) => {
            tracing::error!(instance_id = %instance, "idle runner delete timed out");
            confirmed_gone(client, instance).await
        }
    };
    let ended = deleted || stop_instance(client, instance, "ACP idle timeout").await;
    if ended {
        let stretch = managed.mark_stopped(instance);
        end_stretch_in(managed, stretch, StopReason::Idle).await;
        if deleted && let Some(session) = session {
            managed.directory.remove_if(&session, |_, record| record.id == *instance);
        }
    }
    if deleted {
        // Gone for good: forget it entirely, as a teardown does.
        managed.containers.remove(instance);
        drop(held);
        if let (Some(session), Some(lock)) = (session, &lock) {
            managed.release_session_lock(session, lock);
        }
    } else {
        managed.containers.finish_stop(instance, ended);
    }
}

/// An idle coding sandbox is saved, then deleted, not stopped (owner rule,
/// 2026-12-02: a sandbox bills only while someone is using it). Its
/// workspace goes to the archive store (`workspace_archive`); the next prompt
/// finds no instance and rebuilds it from there.
///
/// Answers whether the instance was dealt with. `false` (no archive store,
/// no session, a workspace too big or a save that failed) leaves the caller
/// to stop it as before, so the stopped-disk sweep still has it.
async fn save_and_delete(
    client: &Agent37Client,
    managed: &Agent37ManagerState,
    instance: &InstanceId,
) -> bool {
    let Some(archives) = managed.archives.get() else {
        return false;
    };
    let Some(session) = managed.containers.session_of(instance) else {
        return false;
    };
    // From the save to the delete, nothing may resume this session.
    let lock = managed.session_lock(session);
    let held = lock.lock().await;
    if managed.pending.is_pending(session) {
        tracing::info!(instance_id = %instance, "idle sandbox kept: a command arrived");
        managed.containers.finish_stop(instance, false);
        return true;
    }
    let Ok(slot) = managed.archive_slots.acquire().await else {
        return false;
    };
    let archive = match workspace_archive::save(client, instance).await {
        Ok(archive) => archive,
        Err(error) => {
            tracing::warn!(error = ?error, instance_id = %instance, %session, "idle sandbox not saved; stopping it instead");
            return false;
        }
    };
    let bytes = archive.len();
    if let Err(error) = archives.put(session, archive).await {
        tracing::warn!(error = ?error, instance_id = %instance, %session, "idle sandbox archive not stored; stopping it instead");
        return false;
    }
    drop(slot);
    // A command admitted during the save keeps the instance, which still
    // holds everything; the archive would only go stale.
    if managed.pending.is_pending(session) {
        tracing::info!(instance_id = %instance, "idle sandbox kept: a command arrived during its save");
        drop_stale_archive(archives.as_ref(), session).await;
        managed.containers.finish_stop(instance, false);
        return true;
    }
    let deleted = match tokio::time::timeout(STOP_TIMEOUT, client.delete(instance)).await {
        Ok(Ok(())) => true,
        Ok(Err(error)) => {
            tracing::error!(error = ?error, instance_id = %instance, "saved idle sandbox delete failed");
            confirmed_gone(client, instance).await
        }
        Err(_) => {
            tracing::error!(instance_id = %instance, "saved idle sandbox delete timed out");
            confirmed_gone(client, instance).await
        }
    };
    if deleted {
        tracing::info!(instance_id = %instance, %session, bytes, "idle sandbox saved and deleted");
        let stretch = managed.mark_stopped(instance);
        end_stretch_in(managed, stretch, StopReason::Idle).await;
        managed.directory.remove_if(&session, |_, record| record.id == *instance);
        managed.containers.remove(instance);
        drop(held);
        managed.release_session_lock(session, &lock);
        return true;
    }
    // Still there: stopped instead. Its work is in the archive, so it is
    // recorded saved and the stopped-disk sweep may delete it; a resume
    // before then finds the instance and drops the archive.
    let stopped = stop_instance(client, instance, "ACP idle timeout").await;
    if stopped {
        let stretch = managed.mark_stopped(instance);
        record_work_in(managed, stretch.as_ref(), Some(true)).await;
        end_stretch_in(managed, stretch, StopReason::Idle).await;
    }
    managed.containers.finish_stop(instance, stopped);
    true
}

/// Drop an archive the instance has already moved past, retrying: left in
/// place, it would be restored over newer work if the instance were later
/// deleted without a save.
async fn drop_stale_archive(archives: &dyn WorkspaceArchives, session: AgentSessionId) {
    for attempt in 1..=STALE_DROP_ATTEMPTS {
        match archives.delete(session).await {
            Ok(()) => return,
            Err(error) if attempt == STALE_DROP_ATTEMPTS => {
                tracing::error!(error = ?error, %session, "a stale workspace archive could not be dropped");
            }
            Err(_) => {}
        }
    }
}

/// After a delete whose answer was an error or never came: whether agent37
/// no longer has the instance, so it bills nothing and must be settled as
/// gone rather than kept running.
async fn confirmed_gone(client: &Agent37Client, instance: &InstanceId) -> bool {
    match tokio::time::timeout(STOP_TIMEOUT, client.get(instance)).await {
        Ok(Ok(None)) => {
            tracing::info!(instance_id = %instance, "idle runner is gone after all");
            true
        }
        _ => false,
    }
}

pub(super) async fn stop_instance(
    client: &Agent37Client,
    id: &InstanceId,
    reason: &'static str,
) -> bool {
    match tokio::time::timeout(STOP_TIMEOUT, client.stop(id)).await {
        Ok(Ok(())) => {
            tracing::info!(instance_id = %id, reason, "instance stopped");
            true
        }
        Ok(Err(error)) => {
            tracing::error!(error = ?error, instance_id = %id, reason, "instance stop failed");
            false
        }
        Err(_) => {
            tracing::error!(instance_id = %id, reason, "instance stop timed out");
            false
        }
    }
}

pub(super) async fn stop_managed(
    client: &Agent37Client,
    instances: Vec<InstanceId>,
    reason: &'static str,
) -> Vec<InstanceId> {
    stream::iter(instances)
        .map(|instance| async move {
            if stop_instance(client, &instance, reason).await {
                None
            } else {
                Some(instance)
            }
        })
        .buffer_unordered(STOP_CONCURRENCY)
        .filter_map(async move |instance| instance)
        .collect()
        .await
}
