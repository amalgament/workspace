//! Tools hidden from one person: not offered to their model sessions nor
//! listed to their MCP clients (a feature that is off for them). Calling a
//! hidden tool is still refused by the tool itself; this only keeps it out
//! of the lists.
//!
//! The process installs its rule once ([`install`]); without one nothing
//! is hidden.

#[cfg(test)]
mod test;

use std::sync::{Arc, OnceLock};

use macro_user_id::user_id::MacroUserIdStr;

use crate::outside::MeterFuture;

/// Which tools a person may not see.
pub trait HiddenTools: Send + Sync {
    /// The names of the tools hidden from `user` now. Every model session
    /// and MCP listing awaits this, so it must answer at once from what is
    /// already known (a ready future), never wait on a network call.
    fn hidden<'a>(
        &'a self,
        user: &'a MacroUserIdStr<'static>,
    ) -> MeterFuture<'a, Vec<&'static str>>;
}

static HIDDEN: OnceLock<Arc<dyn HiddenTools>> = OnceLock::new();

/// Install the process's rule. Only the first install takes effect; later
/// ones return false.
pub fn install(rule: Arc<dyn HiddenTools>) -> bool {
    HIDDEN.set(rule).is_ok()
}

/// The tools hidden from `user` under the installed rule (none without one).
pub async fn hidden_for(user: &MacroUserIdStr<'static>) -> Vec<&'static str> {
    match HIDDEN.get() {
        Some(rule) => rule.hidden(user).await,
        None => Vec::new(),
    }
}

/// `items` without the hidden ones (by `name`), keeping order.
pub fn retain_visible<T>(items: &mut Vec<T>, hidden: &[&str], name: impl Fn(&T) -> &str) {
    if hidden.is_empty() {
        return;
    }
    items.retain(|item| !hidden.contains(&name(item)));
}
