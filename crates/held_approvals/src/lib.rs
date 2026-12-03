#![deny(missing_docs)]
//! A person's approval of one exact action an agent asked for, held until
//! they decide.
//!
//! An agent that cannot ask mid-call (a connected MCP client) gets a held
//! action instead of a refusal: the person sees it in the workspace and
//! approves or declines it there, in their own signed-in session. The agent
//! asks again with the identical call, and an approved hold runs it once.
//! A hold is bound to the person, the tool, the call's canonical arguments
//! and whatever the caller binds besides (the exact rows a delete removes);
//! it is single use and expires.
//!
//! The interface is shared: [`domain::ports::HeldActionStore`] and
//! [`domain::service::HeldActions`] know nothing of MCP or deletes, so any
//! action that needs a person's own click (outward sends included) can hold
//! through them.

pub mod domain;

pub mod outbound;
