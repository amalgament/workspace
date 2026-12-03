//! Whether the current task runs inside a funded (activated) AI scope.
//!
//! The agent crate funds provider calls that go through its metered
//! transport and records them in the financial journal. A provider client
//! outside that transport (Jev, image generation) cannot be funded, and its
//! usage row would not be charged inside such a scope, so it checks this
//! marker and refuses rather than run unpaid.

use std::future::Future;

#[cfg(test)]
mod test;

tokio::task_local! {
    static FUNDED: ();
}

/// Run `future` marked as funded. Set by the agent crate's activated scope.
pub async fn within_funded_scope<F: Future>(future: F) -> F::Output {
    FUNDED.scope((), future).await
}

/// Whether this task runs inside a funded scope.
pub fn in_funded_scope() -> bool {
    FUNDED.try_with(|()| ()).is_ok()
}
