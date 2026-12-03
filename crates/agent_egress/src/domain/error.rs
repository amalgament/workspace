//! Failures a proxied call can end in.

use crate::domain::model::{CustomMcpServerKey, McpServerSlug, RepoSlug};

/// Everything that can stop a sandbox's request from reaching its upstream.
///
/// The variants are separated by what the caller should *do*, not by where
/// they arose: a sandbox that gets [`EgressError::UnknownServer`] should stop
/// dialling that slug, whereas one that gets [`EgressError::Upstream`] should
/// retry. Collapsing them would leave the agent guessing, and an agent that
/// guesses retries until its turn times out.
#[derive(Debug, thiserror::Error)]
pub enum EgressError {
    /// The request is not entitled to egress: no token, a token we do not
    /// know, or an owner the proxy does not admit.
    ///
    /// The reason is a `&'static str` on purpose: it names which gate
    /// refused, in our own fixed words, and can never quote anything the
    /// request carried - the response body rule (nothing request-derived
    /// reaches the model) holds by construction.
    #[error("not authorized: {0}")]
    Unauthenticated(&'static str),

    /// The token verified, but its session is closed or gone. Ending a
    /// session revokes its egress without waiting for the token to expire.
    #[error("session is no longer open")]
    SessionClosed,

    /// The request's path did not name anything this service serves - a slug
    /// that is not a slug, a repository path that is not one, a git endpoint
    /// outside the allowlist. Kept separate from
    /// [`EgressError::UnknownServer`] so the domain never has to invent a
    /// name for something that failed to parse.
    #[error("nothing is served at that path: {0}")]
    Unroutable(String),

    /// Nothing can be addressed under this slug for the owner - not even
    /// unconnected. With Pipedream every valid slug is addressable, so this
    /// is reserved for a resolver that genuinely has nowhere to send the
    /// call. An app the owner has not connected is not an error: its
    /// `tools/call` is answered with a result saying so, and everything else
    /// is forwarded for them.
    #[error("no MCP server named {0}")]
    UnknownServer(McpServerSlug),

    /// The key names none of the owner's enabled custom servers. Unlike a
    /// Pipedream slug there is nothing to address without a row: the URL
    /// *is* the row, so a key that matches none - or matches one the owner
    /// turned off - has nowhere to go.
    #[error("no custom MCP server with key {0}")]
    UnknownCustomServer(CustomMcpServerKey),

    /// A request body the proxy had to read was bigger than it will read.
    /// Only reachable on the path that answers `tools/call` for an
    /// unconnected app; every other request streams through unread.
    #[error("request body exceeds what the proxy will read")]
    RequestTooLarge,

    /// We cannot mint a credential for the session's repository: our GitHub
    /// App is not installed on it, or the installation belongs to somebody
    /// with no connection to the session's owner. Not a refusal of anything
    /// the sandbox asked for - it never names a repository - but of the
    /// session's own configuration.
    #[error("no usable GitHub App installation for {0}")]
    RepoUnavailable(RepoSlug),

    /// The session's code project cannot be read for its owner: it is not
    /// in their team, it was deleted, or code projects are off here.
    #[error("the session's code project is not available")]
    CodeProjectUnavailable,

    /// A push to a code project. A code project takes changes only through
    /// its own tools, which scan for secrets, check the size limit and record
    /// who changed what; git push would skip all three.
    #[error("code projects do not take git pushes")]
    CodeProjectPush,

    /// A git request would spend the session owner's GitHub installation in
    /// a turn the owner did not prompt and did not approve, or before the
    /// session's first turn. The reason is our own fixed words.
    #[error("git access not approved: {0}")]
    GitNotApproved(&'static str),

    /// The destination a credential was about to be stamped for is not
    /// https. Refused rather than downgraded: an MCP server's URL is typed in
    /// by a person, and stamping the owner's OAuth token onto a cleartext
    /// request would put that credential on the wire for anyone on the path to
    /// take.
    #[error("refusing to send a credential to {0} in cleartext")]
    InsecureUpstream(url::Url),

    /// A verb these routes have no use for. Refused rather than forwarded,
    /// so adding a route that needs one has to say so.
    #[error("method {0} is not allowed here")]
    MethodNotAllowed(http::Method),

    /// The upstream could not be reached, or answered in a way that broke
    /// the exchange. A non-2xx *status* is not this - statuses pass through
    /// to the caller untouched, because MCP and git both use them
    /// semantically.
    #[error("upstream request failed: {0}")]
    Upstream(rootcause::Report),

    /// A model request is not an Anthropic Messages request this proxy
    /// can meter: not JSON, no model, or something metering cannot bound or
    /// price (images, files, fast mode, a prompt over the prepaid ceiling).
    /// The reason is fixed text of ours. Nothing was sent.
    #[error("model request refused: {0}")]
    ModelRequestRefused(&'static str),

    /// A model request whose prompt is over the prepaid ceiling. Answered
    /// as a context overflow (413, Anthropic's "prompt is too long"), which
    /// the sandbox's agent (opencode, Claude Code) answers by compacting its
    /// conversation and retrying, so the session goes on instead of dying.
    /// Nothing was sent.
    #[error("model prompt over the prepaid ceiling")]
    ModelPromptTooLong,

    /// The model a sandbox asked for is not one the workspace offers.
    /// Nothing was sent.
    #[error("model {0} is not offered")]
    ModelNotOffered(String),

    /// The session is not billable (background work its opener made
    /// non-billable), so its model calls are refused rather than charged to
    /// the owner. Nothing was sent and no run was opened.
    #[error("model calls are refused for a non-billable session")]
    ModelNotBillable,

    /// The session owner's organization has no credit for the call. Nothing
    /// was sent.
    #[error("no prepaid AI credit for the session owner")]
    ModelUnfunded,

    /// Our side broke: storage, decryption, configuration.
    #[error("egress failed: {0}")]
    Internal(rootcause::Report),
}
