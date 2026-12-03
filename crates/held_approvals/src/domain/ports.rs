//! The store of held actions.

use std::future::Future;

use chrono::{DateTime, Utc};
use macro_user_id::user_id::MacroUserIdStr;

use super::model::{HeldAction, HeldActionId};

/// Where held actions are kept. Every change is a single conditional write,
/// so replicas never decide or run one twice.
pub trait HeldActionStore: Send + Sync + 'static {
    /// The store's own failure.
    type Err: std::error::Error + Send + Sync + 'static;

    /// Keep a newly held action, unless the same person already has an
    /// active (unexpired, not used) hold of the same call: then keep
    /// nothing and answer with that one. Holds of the call whose time ran
    /// out are marked expired first. Atomic, so two identical calls at once
    /// never make two holds.
    fn insert(
        &self,
        held: &HeldAction,
    ) -> impl Future<Output = Result<HeldAction, Self::Err>> + Send;

    /// The held action `id`, whatever its state.
    fn get(
        &self,
        id: HeldActionId,
    ) -> impl Future<Output = Result<Option<HeldAction>, Self::Err>> + Send;

    /// `user`'s newest unexpired hold with this fingerprint that is still
    /// pending, approved and unused, or declined: what a repeated call
    /// answers to.
    fn latest(
        &self,
        user: &MacroUserIdStr<'static>,
        fingerprint: &str,
        now: DateTime<Utc>,
    ) -> impl Future<Output = Result<Option<HeldAction>, Self::Err>> + Send;

    /// Approve or decline `id` for `user`, only while it is pending and
    /// unexpired; `None` when it was not.
    fn decide(
        &self,
        id: HeldActionId,
        user: &MacroUserIdStr<'static>,
        approve: bool,
        now: DateTime<Utc>,
    ) -> impl Future<Output = Result<Option<HeldAction>, Self::Err>> + Send;

    /// Mark `id` used, only while it is `user`'s, approved, unused,
    /// unexpired and has this fingerprint; true when this call did it. The
    /// one way a hold runs: of two callers, one gets true.
    fn claim(
        &self,
        id: HeldActionId,
        user: &MacroUserIdStr<'static>,
        fingerprint: &str,
        now: DateTime<Utc>,
    ) -> impl Future<Output = Result<bool, Self::Err>> + Send;
}
