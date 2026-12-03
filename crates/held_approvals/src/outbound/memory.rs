//! Held actions in memory, for tests and local runs.

use std::sync::{Arc, Mutex, PoisonError};

use chrono::{DateTime, Utc};
use macro_user_id::user_id::MacroUserIdStr;

use crate::domain::model::{HeldAction, HeldActionId, HeldStatus};
use crate::domain::ports::HeldActionStore;

/// Held actions in memory, with the Postgres store's conditions.
#[derive(Default)]
pub struct MemoryHeldActions(Mutex<Vec<HeldAction>>);

impl MemoryHeldActions {
    /// Every hold, oldest first.
    #[must_use]
    pub fn all(&self) -> Vec<HeldAction> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Move every hold's expiry to `at`.
    pub fn expire_all(&self, at: DateTime<Utc>) {
        for held in self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter_mut()
        {
            held.expires_at = at;
        }
    }
}

/// The memory store never fails.
#[derive(Debug, thiserror::Error)]
#[error("never")]
pub struct Never;

impl HeldActionStore for Arc<MemoryHeldActions> {
    type Err = Never;

    async fn insert(&self, held: &HeldAction) -> Result<HeldAction, Never> {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let now = held.created_at;
        let same = |h: &HeldAction| {
            h.user == held.user && h.fingerprint == held.fingerprint && active(h.status)
        };
        for stale in all.iter_mut().filter(|h| same(h) && h.expired(now)) {
            stale.status = HeldStatus::Expired;
        }
        if let Some(existing) = all.iter().find(|h| same(h)) {
            return Ok(existing.clone());
        }
        all.push(held.clone());
        Ok(held.clone())
    }

    async fn get(&self, id: HeldActionId) -> Result<Option<HeldAction>, Never> {
        Ok(self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|h| h.id == id)
            .cloned())
    }

    async fn latest(
        &self,
        user: &MacroUserIdStr<'static>,
        fingerprint: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<HeldAction>, Never> {
        Ok(self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .rev()
            .find(|h| {
                h.user == *user
                    && h.fingerprint == fingerprint
                    && !h.expired(now)
                    && active(h.status)
            })
            .cloned())
    }

    async fn decide(
        &self,
        id: HeldActionId,
        user: &MacroUserIdStr<'static>,
        approve: bool,
        now: DateTime<Utc>,
    ) -> Result<Option<HeldAction>, Never> {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(held) = all.iter_mut().find(|h| {
            h.id == id && h.user == *user && h.status == HeldStatus::Pending && !h.expired(now)
        }) else {
            return Ok(None);
        };
        held.status = if approve {
            HeldStatus::Approved
        } else {
            HeldStatus::Declined
        };
        held.decided_at = Some(now);
        Ok(Some(held.clone()))
    }

    async fn claim(
        &self,
        id: HeldActionId,
        user: &MacroUserIdStr<'static>,
        fingerprint: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, Never> {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(held) = all.iter_mut().find(|h| {
            h.id == id
                && h.user == *user
                && h.fingerprint == fingerprint
                && h.status == HeldStatus::Approved
                && !h.expired(now)
        }) else {
            return Ok(false);
        };
        held.status = HeldStatus::Used;
        held.used_at = Some(now);
        Ok(true)
    }
}

/// A hold that still counts for its call: one per person and call.
fn active(status: HeldStatus) -> bool {
    matches!(
        status,
        HeldStatus::Pending | HeldStatus::Approved | HeldStatus::Declined
    )
}
