//! Ask first: whether the in-workspace AI waits for a person's approval
//! before it changes anything in a turn they prompted themselves (owner
//! decision, 2026-11-20).
//!
//! Off unless the person turns it on: a person who never chose is not asked
//! (owner decision, 2026-11-21: Ask first is off for launch). Only the
//! choice lives here; which calls it covers is `agent_egress`'s
//! (`approval/ask_first.rs`), and deletes ask whatever it says.

use macro_user_id::user_id::MacroUserIdStr;

use super::error::Result;

/// What a person who never chose gets.
pub const ASK_FIRST_DEFAULT: bool = false;

/// Each person's Ask first choice.
pub trait AskFirstSettings: Send + Sync + 'static {
    /// Whether `user` asked to be asked; [`ASK_FIRST_DEFAULT`] when they
    /// never chose.
    fn asks_first(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> impl Future<Output = Result<bool>> + Send;

    /// Record `user`'s choice.
    fn set_asks_first(
        &self,
        user: &MacroUserIdStr<'static>,
        ask_first: bool,
    ) -> impl Future<Output = Result<()>> + Send;
}

impl<T: AskFirstSettings> AskFirstSettings for std::sync::Arc<T> {
    fn asks_first(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> impl Future<Output = Result<bool>> + Send {
        (**self).asks_first(user)
    }

    fn set_asks_first(
        &self,
        user: &MacroUserIdStr<'static>,
        ask_first: bool,
    ) -> impl Future<Output = Result<()>> + Send {
        (**self).set_asks_first(user, ask_first)
    }
}
