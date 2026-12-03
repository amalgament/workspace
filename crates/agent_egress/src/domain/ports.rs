//! The capabilities the service needs from the outside.
//!
//! Four, and the split is deliberate. [`SessionAuthority`] answers "may this
//! request happen at all", [`McpCredentials`] and [`GithubTokens`] answer
//! "with whose credential, to where" for the two kinds of upstream, and
//! [`Forwarder`] does the one thing that is genuinely transport work. Only the
//! last touches a socket, which is what lets the decisions above it be tested
//! exhaustively without one.

use agent_runtime_protocol::domain::tool_approval::ToolApprovalStatus;

use crate::domain::approval::{StandingApproval, ToolApproval, ToolApprovalId};
use crate::domain::error::EgressError;
use crate::domain::model::{
    AgentSessionId, McpDestination, McpResolution, ModelPayer, ProxyRequest, ProxyResponse,
    RepoSlug, SessionGrant, SessionToken, UpstreamCall,
};
use macro_user_id::user_id::MacroUserIdStr;

/// Turn a sandbox's session token into what it is allowed to spend.
///
/// Implementations verify the token *and* confirm the session is still open:
/// closing a session is how a person revokes its egress, and a token that
/// outlived its session must stop working the moment the session ends rather
/// than when it expires.
pub trait SessionAuthority: Send + Sync {
    /// Verify `token`, or say why it does not entitle anyone to anything.
    fn authorize(
        &self,
        token: &SessionToken,
    ) -> impl Future<Output = Result<SessionGrant, EgressError>> + Send;

    /// The same grant, read by session id for an in-process caller that has
    /// already authorized its request against the session itself. Refuses a
    /// closed session exactly as [`Self::authorize`] does.
    fn authorize_session(
        &self,
        session: AgentSessionId,
    ) -> impl Future<Output = Result<SessionGrant, EgressError>> + Send;
}

/// Resolve an MCP destination to a live upstream call.
///
/// Implementations own token freshness: a returned [`UpstreamCall`] carries a
/// credential good now, refreshing and persisting the owner's stored grant if
/// that is what it took. The service above deliberately knows nothing about
/// OAuth.
pub trait McpCredentials: Send + Sync {
    /// The upstream and credential for `destination`, on behalf of `owner`.
    /// `agent` is the session's bound agent: Macro's own server signs it into
    /// the credential so tool writes are attributed to it; connected and
    /// custom servers ignore it.
    ///
    /// Resolution is scoped to `owner`: a slug that names somebody else's
    /// server is never somebody else's server. [`McpResolution::Connected`]
    /// when the owner holds an enabled grant; [`McpResolution::Unconnected`]
    /// when they do not but the upstream can still be addressed for them
    /// (Pipedream scopes by user and app alone); [`EgressError::UnknownServer`]
    /// only when the destination cannot be addressed at all.
    fn resolve(
        &self,
        owner: &MacroUserIdStr<'static>,
        agent: bot_id::BotId,
        session: uuid::Uuid,
        destination: &McpDestination,
    ) -> impl Future<Output = Result<McpResolution, EgressError>> + Send;
}

/// Mint a credential for git access to one repository.
///
/// Implementations own both the minting and the "may this owner touch this
/// repository at all" question, because only they can see the GitHub App's
/// installations. The returned [`UpstreamCall`] addresses the repository's git
/// base and must end in a `/` so the endpoint appends rather than replaces the
/// last segment; the service appends the endpoint, so an implementation cannot
/// widen what the sandbox reaches beyond the allowlist.
pub trait GithubTokens: Send + Sync {
    /// A credential for `repo`, valid because `owner` may reach it.
    ///
    /// Refusing with [`EgressError::RepoUnavailable`] is the answer when the
    /// App's installation for `repo` does not belong to `owner` or one of
    /// their teams. Without that check any session could be configured with any
    /// repository the App happens to be installed on and be handed write
    /// access to it.
    fn resolve(
        &self,
        owner: &MacroUserIdStr<'static>,
        repo: &RepoSlug,
    ) -> impl Future<Output = Result<UpstreamCall, EgressError>> + Send;
}

/// Read access to one code project's repository.
///
/// The implementation answers "is this project in `owner`'s team, and not
/// deleted" and mints a short-lived, read-only credential for that one
/// repository. Object-safe so the composition root can hand over an adapter
/// built from crates this one does not depend on.
#[async_trait::async_trait]
pub trait CodeProjectGit: Send + Sync {
    /// A read-only credential for `project`, addressed at its git base (a URL
    /// ending in `/`, so the service appends the endpoint).
    ///
    /// Refuses with [`EgressError::CodeProjectUnavailable`] when the project
    /// is not in `owner`'s team, is deleted, or code projects are off.
    async fn read_access(
        &self,
        owner: &MacroUserIdStr<'static>,
        project: uuid::Uuid,
    ) -> Result<UpstreamCall, EgressError>;
}

/// Execute a request and stream the answer back.
///
/// The only port that speaks to the network, and deliberately the dumbest:
/// by the time a request reaches here it is already addressed at its
/// upstream and stamped with the right credential, so an implementation has
/// no decision left to make. It sends what it is given and passes the status
/// and body back without interpreting either.
pub trait Forwarder: Send + Sync {
    /// Send `request` wherever its URI points, streaming both directions.
    fn forward(
        &self,
        request: ProxyRequest,
    ) -> impl Future<Output = Result<ProxyResponse, EgressError>> + Send;
}

/// Where held tool calls are recorded.
///
/// Every resolution is conditional on the row still being pending, which is
/// what makes the first resolution the only one: an owner's answer racing
/// the hold's own deadline on another replica cannot both land.
pub trait ToolApprovalStore: Send + Sync + 'static {
    /// Record a newly held call.
    fn insert(
        &self,
        approval: &ToolApproval,
    ) -> impl Future<Output = Result<(), EgressError>> + Send;

    /// Resolve `id` if it is still pending, and wake whoever waits on it.
    /// `remembered` records an approval given for good. `None` when it was
    /// not pending or does not exist.
    fn resolve(
        &self,
        id: ToolApprovalId,
        status: ToolApprovalStatus,
        resolved_by: Option<&MacroUserIdStr<'static>>,
        remembered: bool,
    ) -> impl Future<Output = Result<Option<ToolApproval>, EgressError>> + Send;

    /// The approval `id`, whatever its state.
    fn get(
        &self,
        id: ToolApprovalId,
    ) -> impl Future<Output = Result<Option<ToolApproval>, EgressError>> + Send;

    /// The pending approval holding `session`'s JSON-RPC request `request_id`.
    fn pending_for_request(
        &self,
        session: AgentSessionId,
        request_id: &serde_json::Value,
    ) -> impl Future<Output = Result<Option<ToolApprovalId>, EgressError>> + Send;

    /// Use the approval of `session`'s request `request_id`, once: the most
    /// recent one approved within `within` and not used yet, marked used
    /// here so no other caller, on any replica, can use it again. `None`
    /// when there is none.
    fn claim_approved(
        &self,
        session: AgentSessionId,
        request_id: &serde_json::Value,
        within: std::time::Duration,
    ) -> impl Future<Output = Result<Option<ToolApprovalId>, EgressError>> + Send;

    /// Every approval `session` has pending.
    fn pending_for_session(
        &self,
        session: AgentSessionId,
    ) -> impl Future<Output = Result<Vec<ToolApprovalId>, EgressError>> + Send;

    /// Record an approval given for good. Recording the same one twice is
    /// not an error.
    fn remember(
        &self,
        standing: &StandingApproval,
    ) -> impl Future<Output = Result<(), EgressError>> + Send;

    /// Whether a standing approval lets `user` call `tool` on `server_slug`
    /// in `session` without asking.
    fn is_standing(
        &self,
        session: AgentSessionId,
        user: &MacroUserIdStr<'static>,
        server_slug: &str,
        tool: &str,
    ) -> impl Future<Output = Result<bool, EgressError>> + Send;

    /// Every pending approval `standing` covers.
    fn pending_covered_by(
        &self,
        standing: &StandingApproval,
    ) -> impl Future<Output = Result<Vec<ToolApprovalId>, EgressError>> + Send;
}

/// Wakes a hold when its approval may have been resolved, wherever that
/// happened.
pub trait ToolApprovalSignals: Send + Sync + 'static {
    /// A waiter on one approval.
    type Subscription: ToolApprovalSubscription;

    /// Start listening for `id`. Registered by the time this returns, so a
    /// resolution after it is never missed.
    fn subscribe(&self, id: ToolApprovalId) -> Self::Subscription;
}

/// A waiter on one approval.
pub trait ToolApprovalSubscription: Send + 'static {
    /// Resolves when the approval may have changed. Wakes can be spurious,
    /// and a waiter re-reads the store either way.
    fn changed(&mut self) -> impl Future<Output = ()> + Send;
}

/// Tells people about held calls: the session's viewers see each state in
/// its log, and the owner is notified when one starts waiting on them.
/// Best-effort; a failure is the adapter's to log.
pub trait ToolApprovalAnnouncer: Send + Sync + 'static {
    /// A call started waiting on `owner`.
    fn requested(
        &self,
        approval: &ToolApproval,
        owner: &MacroUserIdStr<'static>,
    ) -> impl Future<Output = ()> + Send;

    /// A held call was resolved.
    fn resolved(&self, approval: &ToolApproval) -> impl Future<Output = ()> + Send;
}

/// An independently authenticated MCP exchange. Implementations must never reuse
/// an upstream session opened with another account's credentials.
// Object-safe because the composition root supplies an Arc<dyn ActorMcpTransport>.
#[async_trait::async_trait]
pub trait ActorMcpTransport: Send + Sync {
    /// List tools or call a tool, returning the MCP result payload.
    async fn exchange(
        &self,
        session: AgentSessionId,
        actor: MacroUserIdStr<'static>,
        upstream: UpstreamCall,
        request: serde_json::Value,
    ) -> Result<serde_json::Value, EgressError>;
}

/// What the outside-action meter answers for one connected-app tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutsideAdmit {
    /// Send it. `action` is the charge to finish when it ends; `None` when it
    /// was free or is not metered.
    Run {
        /// The charge to finish, if any.
        action: Option<uuid::Uuid>,
    },
    /// Do not send it; answer the agent with this text.
    Refuse(String),
}

/// Who is behind one outside call, as the server knows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutsideOrigin {
    /// An agent session: its own record decides.
    Session(crate::domain::model::AgentSessionId),
    /// A person is driving it (a chat turn, a connected agent they run).
    Person,
    /// No person and no session: background work.
    Unattended,
    /// Background work in one routine run, by the run's id: unattended, and
    /// held to the per-run limit.
    UnattendedRun(uuid::Uuid),
}

/// Whether a person chose Ask first: the in-workspace AI waits for their
/// card before a call that changes things in a turn they prompted
/// themselves (`approval/ask_first.rs`). A person who never chose is not
/// asked.
// Object-safe because the composition root supplies an Arc<dyn OwnerAskFirst>.
#[async_trait::async_trait]
pub trait OwnerAskFirst: Send + Sync {
    /// Whether `owner` asked to be asked. An error is treated as yes.
    async fn asks_first(&self, owner: &MacroUserIdStr<'static>) -> Result<bool, EgressError>;
}

/// Do-not-contact for a session's connected-app tool calls: a call that
/// would reach someone who may not be contacted is refused before it is
/// sent, with the text the agent is told. Fails closed.
// Object-safe because the composition root supplies an Arc<dyn SendCheck>.
#[async_trait::async_trait]
pub trait SendCheck: Send + Sync {
    /// `Ok` when `tool` (`<app slug>:<tool>`) with `arguments` may run for
    /// `user`.
    async fn check(
        &self,
        user: &MacroUserIdStr<'static>,
        tool: &str,
        arguments: &serde_json::Value,
    ) -> Result<(), String>;
}

/// The outside-action meter (owner decision 2026-11-10): a tool call a
/// session makes to an app connected through our Composio or Pipedream
/// account is admitted before it is sent and finished after.
// Object-safe because the composition root supplies an Arc<dyn OutsideActions>.
#[async_trait::async_trait]
pub trait OutsideActions: Send + Sync {
    /// Admit one call for `user` from `origin`. For a session, the meter
    /// reads the session's own record for its run and for whether the work
    /// is unattended. `reach` says whether the call touches only the
    /// person's own data (`ai_toolset::outside::reach`). An error means the
    /// meter could not answer.
    async fn admit(
        &self,
        user: &MacroUserIdStr<'static>,
        tool: &str,
        origin: OutsideOrigin,
        reach: ai_toolset::outside::Reach,
    ) -> Result<OutsideAdmit, EgressError>;
    /// Report how an admitted, charged call ended: charged when it succeeded.
    async fn finish(&self, user: &MacroUserIdStr<'static>, action: uuid::Uuid, succeeded: bool);
}

/// Model calls a sandboxed coding agent makes, metered and charged like a
/// chat turn's.
///
/// The service hands over only the request body and the payer it resolved
/// from the session: no header the caller sent reaches an implementation, so
/// none can reach the model gateway. Implementations open a funded run for
/// the payer, refuse before sending when it has no credit, and settle from
/// the gateway's reported usage, also when the caller goes away.
///
/// Object-safe (`#[async_trait]`) so the composition root can hand the
/// service an `Arc<dyn MeteredModels>` built from crates it does not depend
/// on.
#[async_trait::async_trait]
pub trait MeteredModels: Send + Sync {
    /// Whether `model`, as an Anthropic Messages request names it, may be
    /// called. Checked before anything is sent or reserved.
    fn offers(&self, model: &str) -> bool;

    /// Send `body`, an Anthropic Messages request, charged to `payer`.
    async fn forward(
        &self,
        payer: &ModelPayer,
        body: bytes::Bytes,
    ) -> Result<ProxyResponse, EgressError>;
}

/// One proposed call to a shared custom server.
#[derive(Debug, Clone, Copy)]
pub struct SharedCallRequest<'a> {
    /// The session making it.
    pub session: crate::domain::model::AgentSessionId,
    /// The person whose share is used: the actor the call selected.
    pub principal: &'a MacroUserIdStr<'static>,
    /// The shared server.
    pub key: &'a crate::domain::model::SharedMcpServerKey,
    /// The server's tool.
    pub tool: &'a str,
    /// Whether the server marks the tool read-only.
    pub read_only: bool,
    /// Whether `principal` is the person who prompted the running turn.
    pub present: bool,
}

/// A shared call that may be sent.
#[derive(Debug)]
pub struct SharedCall {
    /// The server, with its owner's credential stamped.
    pub upstream: UpstreamCall,
    /// The use recorded as pending, to finish with the outcome.
    pub use_id: uuid::Uuid,
}

/// Custom MCP servers teammates shared, as the proxy reaches them. The
/// rules are `mcp_client`'s (`authorize_server_use`); this port only asks.
// Object-safe because the composition root supplies an Arc<dyn SharedServers>.
#[async_trait::async_trait]
pub trait SharedServers: Send + Sync {
    /// The upstream for listing the tools of the server `key` names, when a
    /// live share of it reaches `user` and they did not hide it.
    async fn listing(
        &self,
        user: &MacroUserIdStr<'static>,
        key: &crate::domain::model::SharedMcpServerKey,
    ) -> Result<Option<UpstreamCall>, EgressError>;

    /// Decide one call, fresh. `Ok(Err(text))` is a refusal, in words for
    /// the agent; an allowed call is already recorded as pending.
    async fn authorize(
        &self,
        call: SharedCallRequest<'_>,
    ) -> Result<Result<SharedCall, String>, EgressError>;

    /// Report how an authorized call ended.
    async fn finish(&self, use_id: uuid::Uuid, succeeded: bool);
}

/// Whether a session's running turn has a person behind it, from the
/// server's own record.
// Object-safe because the composition root supplies an Arc<dyn SessionAttendance>.
#[async_trait::async_trait]
pub trait SessionAttendance: Send + Sync {
    /// True for a routine's session or a turn no person prompted; an
    /// unreadable record counts as unattended.
    async fn unattended(&self, session: crate::domain::model::AgentSessionId) -> bool;
}
