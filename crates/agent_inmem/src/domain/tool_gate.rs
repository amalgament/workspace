//! Whether one of Macro's own tools may run in this turn.
//!
//! The sandboxed runtimes reach Macro's tools through the egress proxy, which
//! resolves the selected actor and holds calls whose account differs from
//! the verified requester. This runtime applies that policy before each native
//! call and passes the resolved identity into dispatch. Remote MCP tools use
//! the proxy gate, after [`NativeToolGate::refuse_remote_mcp`] says the session
//! may call them at all.

use std::pin::Pin;

use agent_session::domain::model::AgentSessionId;

/// What became of the question.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NativeToolVerdict {
    /// Run without an account override: identity-free tools and ungated test hosts.
    Run,
    /// Run with this verified user's access, preserving the session's billing identity.
    RunAs(macro_user_id::user_id::MacroUserIdStr<'static>),
    /// [`Self::RunAs`], after a person approved this exact call on its card
    /// (a held call resolved as approved). The only verdict that lets a tool
    /// which acts outside the workspace at once run
    /// ([`ai_toolset::RequestContext::person_approved`]).
    RunApproved(macro_user_id::user_id::MacroUserIdStr<'static>),
    /// Do not; this is what the model is told instead.
    Refuse(String),
}

/// Resolves the account and, when needed, waits for owner approval before dispatch.
/// Object-safe so the engine holds it erased.
pub trait NativeToolGate: Send + Sync + 'static {
    /// May `session` run `tool` with `arguments` now?
    fn check<'a>(
        &'a self,
        session: AgentSessionId,
        tool: &'a str,
        arguments: &'a serde_json::Value,
    ) -> Pin<Box<dyn Future<Output = NativeToolVerdict> + Send + 'a>>;

    /// May `session` call `tool`, an MCP tool of any server but the harness's
    /// internal one (connected apps, custom servers, previews), at all? The
    /// egress proxy still resolves its account and approvals; this only
    /// refuses calls the session's scope never makes. `Some` is the refusal
    /// the model is told. Required, so a gate that wraps another decides it
    /// rather than letting every call through.
    fn refuse_remote_mcp<'a>(
        &'a self,
        session: AgentSessionId,
        tool: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<String>> + Send + 'a>>;
}

/// A call made in a turn nobody attends (a routine's run, a routine draft)
/// that needs its person's approval. Its arguments carry no actor choice:
/// it runs as `user`, the person who decides it.
#[derive(Clone, Copy, Debug)]
pub struct UnattendedCall<'a> {
    /// The session whose agent made it.
    pub session: AgentSessionId,
    /// Whose account it spends and who approves it.
    pub user: &'a macro_user_id::user_id::MacroUserIdStr<'static>,
    /// The tool called.
    pub tool: &'a str,
    /// What it was called with, without `acting_as`.
    pub arguments: &'a serde_json::Value,
}

/// What became of an unattended call put to its person.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnattendedVerdict {
    /// The person already approved this exact call: run it now, once.
    Run,
    /// Not run now; this is what the model is told.
    NotRun(String),
}

/// Holds an unattended call for its person outside the turn: the hold
/// outlives the turn, and the call runs once when they approve it. Object
/// safe, so the gate holds it erased.
pub trait UnattendedHolds: Send + Sync + 'static {
    /// Hold `call`, or answer for the same call held before.
    fn hold<'a>(
        &'a self,
        call: UnattendedCall<'a>,
    ) -> Pin<Box<dyn Future<Output = UnattendedVerdict> + Send + 'a>>;
}

/// Lets every call through: tests, and tooling with no owner to ask.
#[derive(Clone, Copy, Debug, Default)]
pub struct UngatedNativeTools;

impl NativeToolGate for UngatedNativeTools {
    fn check<'a>(
        &'a self,
        _session: AgentSessionId,
        _tool: &'a str,
        _arguments: &'a serde_json::Value,
    ) -> Pin<Box<dyn Future<Output = NativeToolVerdict> + Send + 'a>> {
        Box::pin(async { NativeToolVerdict::Run })
    }

    fn refuse_remote_mcp<'a>(
        &'a self,
        _session: AgentSessionId,
        _tool: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<String>> + Send + 'a>> {
        Box::pin(async { None })
    }
}
