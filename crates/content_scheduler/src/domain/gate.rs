//! Whether the content scheduler is on for a person: the owner's
//! `enable-content-scheduler` flag, the same PostHog flag the web app
//! reads. Off, every route and tool refuses, the tools are not listed, and
//! the scheduler neither asks for approval nor sends.
//!
//! The process installs its gate once ([`install`]); a process that
//! installs none has the scheduler off for everyone.

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use macro_user_id::user_id::MacroUserIdStr;

/// The flag the web app and the backend read.
pub const FLAG: &str = "enable-content-scheduler";

/// Whether the content scheduler is on for a person.
#[async_trait]
pub trait ContentGate: Send + Sync + 'static {
    /// True only when `user`'s flag reads on; an unreadable flag is off.
    async fn enabled(&self, user: &MacroUserIdStr<'static>) -> bool;

    /// Whether the tools are listed for `user`, from what is already known,
    /// without waiting on anything: tool lists are built on every chat turn
    /// and must never wait for this optional feature. A gate that reads a
    /// remote flag answers its last known value (unknown is not listed) and
    /// refreshes it in the background. Default: not listed.
    fn listed(&self, user: &MacroUserIdStr<'static>) -> bool {
        let _ = user;
        false
    }
}

static GATE: OnceLock<Arc<dyn ContentGate>> = OnceLock::new();

/// Install the process's gate. Only the first install takes effect; later
/// ones return false.
pub fn install(gate: Arc<dyn ContentGate>) -> bool {
    GATE.set(gate).is_ok()
}

/// The installed gate: off for everyone until one is installed.
pub struct InstalledGate;

#[async_trait]
impl ContentGate for InstalledGate {
    async fn enabled(&self, user: &MacroUserIdStr<'static>) -> bool {
        match GATE.get() {
            Some(gate) => gate.enabled(user).await,
            None => false,
        }
    }

    fn listed(&self, user: &MacroUserIdStr<'static>) -> bool {
        GATE.get().is_some_and(|gate| gate.listed(user))
    }
}

/// On for everyone: tests, and local stacks that opt in.
pub struct AlwaysOn;

#[async_trait]
impl ContentGate for AlwaysOn {
    async fn enabled(&self, _user: &MacroUserIdStr<'static>) -> bool {
        true
    }

    fn listed(&self, _user: &MacroUserIdStr<'static>) -> bool {
        true
    }
}

/// The tools the gate hides from a person whose flag is off.
pub const TOOLS: &[&str] = &[
    "ListSocialAccounts",
    "ListScheduledPosts",
    "CreateScheduledPost",
    "EditScheduledPost",
    "CancelScheduledPost",
    "RetryScheduledPost",
];
