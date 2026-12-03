use std::collections::HashMap;

use super::models::{
    CatalogEntry, CatalogPage, ConnectApp, ConnectStart, ConnectionIntent, ConnectionPurpose,
    ConnectionShare, ConnectorOverlay, DisconnectedAfterImport, IntentKind, MacroUserIdStr,
    McpServer, OneTimeConnection, PendingProviderDelete, PipedreamAccount, PipedreamConnection,
    ProviderToken, ShareUse, ShareUseCounts, SharedConnection, TeamMembership, UseOutcome,
};

/// Composio connected accounts that back connected inboxes. Mail and AI app
/// connectors share one Composio project, so an inbox's account must never
/// be accepted as an AI app connection: that would hand the mailbox to the
/// agent.
pub trait MailAccounts: Send + Sync + 'static {
    /// Whether `account_id` backs a connected inbox.
    fn is_mail_account(
        &self,
        account_id: &str,
    ) -> impl Future<Output = anyhow::Result<bool>> + Send;
}

/// The catalog apps that connect through the native MCP stack instead of
/// Pipedream.
pub trait ConnectorOverlays: Send + Sync + 'static {
    /// Every overlaid app.
    fn overlays(&self) -> impl Future<Output = anyhow::Result<Vec<ConnectorOverlay>>> + Send;

    /// The overlay for `app_slug`, if the app is overlaid.
    fn overlay(
        &self,
        app_slug: &str,
    ) -> impl Future<Output = anyhow::Result<Option<ConnectorOverlay>>> + Send;
}

/// A user's connections to overlaid apps, which live on the native MCP stack
/// rather than in Pipedream.
pub trait OverlayConnections: Send + Sync + 'static {
    /// The display name of `user`'s enabled, authorized connection to
    /// `overlay`'s MCP server, if they hold one.
    fn connected_name(
        &self,
        user: &MacroUserIdStr<'static>,
        overlay: &ConnectorOverlay,
    ) -> impl Future<Output = anyhow::Result<Option<String>>> + Send;
}

/// Why a connect flow could not start.
#[derive(Debug, thiserror::Error)]
pub enum StartConnectionError {
    /// The provider needs to know which app to connect, and none was named.
    #[error("an app slug is required to start a connection")]
    AppRequired,
    /// The provider has no connectable app under that slug.
    #[error("{0} cannot be connected")]
    UnknownApp(String),
    /// Anything else.
    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

/// Why connecting an app with a pasted token failed.
#[derive(Debug, thiserror::Error)]
pub enum TokenConnectError {
    /// The provider, or this app on it, does not connect with a token.
    #[error("{0} does not connect with an API key or token")]
    Unsupported(String),
    /// The provider needs more than the token to connect this app.
    #[error("connecting also needs: {}", .0.join(", "))]
    MissingFields(Vec<String>),
    /// The provider checked the token with the app, which refused it.
    #[error("the app did not accept that token")]
    Rejected,
    /// Anything else.
    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

/// Connecting an app whose auth is an API key or access token: the user
/// pastes it, and the provider stores it as a connected account. The token
/// is never stored or logged on our side.
pub trait TokenConnect: Send + Sync + 'static {
    /// Create a connected account for `external_user_id` to `app_slug`
    /// holding `token`; returns its account id, active and ready to
    /// complete like any other connect flow. `account` is the provider
    /// account the person named (a HighLevel Location ID), for an app whose
    /// connection needs it beside the token.
    fn connect_with_token(
        &self,
        external_user_id: &str,
        app_slug: &str,
        token: &ProviderToken,
        account: Option<&str>,
    ) -> impl Future<Output = Result<String, TokenConnectError>> + Send;
}

/// The provider account a connected grant is scoped to, for apps whose API
/// needs it named on every request and whose token does not reveal it (a
/// HighLevel location). Not a credential.
pub trait ProviderAccounts: Send + Sync + 'static {
    /// The account recorded for `user_id`'s grant `account_id` to `app_slug`.
    fn provider_account(
        &self,
        user_id: &MacroUserIdStr<'static>,
        app_slug: &str,
        account_id: &str,
    ) -> impl Future<Output = anyhow::Result<Option<String>>> + Send;

    /// Save `record` and its provider account in one transaction, so a
    /// connection is never recorded without the account its requests need;
    /// `None` clears any account recorded for the app.
    fn save_with_provider_account(
        &self,
        record: &PipedreamConnection,
        provider_account: Option<&str>,
    ) -> impl Future<Output = anyhow::Result<()>> + Send;
}

/// Cross-user lookup for background integrations that follow a connected app.
pub trait AppConnections: Send + Sync + 'static {
    /// Every user's enabled connection to `app_slug`.
    fn list_enabled_for_app(
        &self,
        app_slug: &str,
    ) -> impl Future<Output = anyhow::Result<Vec<PipedreamConnection>>> + Send;
}

/// Port for persisting Pipedream-connected apps, keyed by user and app slug.
///
/// Reads never return a connection to an overlaid app (see
/// [`ConnectorOverlays`]): once an app is overlaid, a Pipedream grant for it
/// stops reaching tools, imports, and sandboxes everywhere at once.
pub trait ConnectionStore: Send + Sync + 'static {
    /// Error type for store operations.
    type Err: Send + std::fmt::Debug;

    /// Persist a record, overwriting any existing entry for the same user and app.
    fn save(
        &self,
        record: &PipedreamConnection,
    ) -> impl Future<Output = Result<(), Self::Err>> + Send;

    /// Load a record for a user and app slug. Returns `None` if not stored.
    fn load(
        &self,
        user_id: &MacroUserIdStr<'static>,
        app_slug: &str,
    ) -> impl Future<Output = Result<Option<PipedreamConnection>, Self::Err>> + Send;

    /// Delete a record for a user and app slug.
    fn delete(
        &self,
        user_id: &MacroUserIdStr<'static>,
        app_slug: &str,
    ) -> impl Future<Output = Result<(), Self::Err>> + Send;

    /// List all stored records for a user.
    fn list(
        &self,
        user_id: &MacroUserIdStr<'static>,
    ) -> impl Future<Output = Result<Vec<PipedreamConnection>, Self::Err>> + Send;
}

/// Port for opening a live MCP connection for a connected app.
///
/// The single implementation connects to Pipedream's remote MCP server,
/// scoped to the record's user and app; Pipedream injects the account's
/// credentials server-side, so no tokens ever pass through here.
pub trait McpConnection: Send + Sync + 'static {
    /// Whether this deployment has the configuration needed to connect.
    fn is_configured(&self) -> bool;

    /// Connect to the MCP server serving `record`'s app for `record.user_id`.
    fn connect(
        &self,
        record: &PipedreamConnection,
    ) -> impl Future<Output = anyhow::Result<McpServer>> + Send;
}

/// An unconfigured deployment: `None` connects nothing, so toolsets built
/// before Pipedream is configured degrade to empty instead of erroring at
/// composition time.
impl<P: McpConnection> McpConnection for Option<std::sync::Arc<P>> {
    fn is_configured(&self) -> bool {
        self.as_ref()
            .is_some_and(|connection| connection.is_configured())
    }

    async fn connect(&self, record: &PipedreamConnection) -> anyhow::Result<McpServer> {
        match self {
            Some(connection) => connection.connect(record).await,
            None => anyhow::bail!("Pipedream is not configured"),
        }
    }
}

/// Port for the connections provider's managed auth (Pipedream Connect, or
/// Composio connected accounts on deployments that select it).
///
/// The provider owns the whole account lifecycle: the consent flow,
/// credential storage, and token refresh. The domain only ever sees how to
/// start a flow and account metadata.
pub trait PipedreamConnect: Send + Sync + 'static {
    /// The id the provider knows `user` by, passed as `external_user_id`
    /// everywhere else on this port and compared against
    /// [`PipedreamAccount::external_user_id`]. Pipedream uses our user id;
    /// a provider that must not receive emails derives an opaque one.
    fn external_user_id(&self, user: &MacroUserIdStr<'static>) -> String;

    /// Start a connect flow for `external_user_id`.
    ///
    /// `app_slug` names the app when the client knows it. A provider whose
    /// flow is a per-app redirect requires it; Pipedream's hosted Connect UI
    /// takes the app later and ignores it here.
    fn start_connection(
        &self,
        external_user_id: &str,
        app_slug: Option<&str>,
    ) -> impl Future<Output = Result<ConnectStart, StartConnectionError>> + Send;

    /// Fetch a connected account's metadata. Returns `None` if Pipedream
    /// doesn't know the account ID.
    fn get_account(
        &self,
        account_id: &str,
    ) -> impl Future<Output = anyhow::Result<Option<PipedreamAccount>>> + Send;

    /// List the accounts connected for `external_user_id` (our user ID) to
    /// `app_slug`, in no particular order.
    fn list_accounts(
        &self,
        external_user_id: &str,
        app_slug: &str,
    ) -> impl Future<Output = anyhow::Result<Vec<PipedreamAccount>>> + Send;

    /// Delete a connected account from Pipedream (revoking our copy of the
    /// grant).
    fn delete_account(&self, account_id: &str) -> impl Future<Output = anyhow::Result<()>> + Send;

    /// Whether a connect flow for `app_slug` could start at all, asked
    /// before a tool hands out a connect link, so a person is never sent to
    /// a page that can only fail. Reads only; creates nothing. `Ok(true)`
    /// when the provider cannot tell up front (Pipedream's hosted UI picks
    /// the app later).
    fn can_connect(&self, app_slug: &str) -> impl Future<Output = anyhow::Result<bool>> + Send {
        let _ = app_slug;
        async { Ok(true) }
    }
}

/// Port for Macro Connect's connect flow: Connect owns the consent flow,
/// the grant, and refresh, like Pipedream Connect, but Macro owns the OAuth
/// apps. Apps are addressed by the Pipedream slug they replace.
pub trait MacroConnect: Send + Sync + 'static {
    /// Whether every connector call for `user_id` goes through Connect, with
    /// no Pipedream at all: Connect is configured and the `macro-connect`
    /// rollout is on for them. Otherwise everything stays on Pipedream.
    fn connect_only(&self, user_id: &MacroUserIdStr<'static>) -> impl Future<Output = bool> + Send;

    /// The Connect app standing in for `app_slug`, or `None` when Connect
    /// does not serve it (or is not configured).
    fn app_for_slug(
        &self,
        app_slug: &str,
    ) -> impl Future<Output = anyhow::Result<Option<ConnectApp>>> + Send;

    /// Start a browser connect session for `user_id` and return the URL to
    /// open. Connect redirects back to Macro when consent finishes.
    fn create_connect_session(
        &self,
        user_id: &MacroUserIdStr<'static>,
        app: &ConnectApp,
    ) -> impl Future<Output = anyhow::Result<String>> + Send;

    /// Whether `user_id` holds a usable connection to `app_id`.
    fn is_connected(
        &self,
        user_id: &MacroUserIdStr<'static>,
        app_id: &str,
    ) -> impl Future<Output = anyhow::Result<bool>> + Send;

    /// Delete `user_id`'s connection to `app_id` from Connect.
    fn delete_connection(
        &self,
        user_id: &MacroUserIdStr<'static>,
        app_id: &str,
    ) -> impl Future<Output = anyhow::Result<()>> + Send;
}

/// Port for browsing the directory of connectable apps. Lookups are for a
/// user because the directory is theirs: Connect's catalog for a user on
/// Connect (see [`MacroConnect::connect_only`]), Pipedream's otherwise.
pub trait ConnectorDirectory: Send + Sync + 'static {
    /// Search the directory.
    ///
    /// `search` filters apps by name; `None` browses everything. `cursor` is
    /// the opaque pagination cursor from a previous page. Implementations
    /// return entries most-popular-first, and only apps that can actually be
    /// connected and used (i.e. apps with an auth flow and at least one
    /// action to expose as a tool) and that the catalog doesn't hide.
    fn search(
        &self,
        user_id: &MacroUserIdStr<'static>,
        search: Option<&str>,
        cursor: Option<&str>,
        limit: u32,
    ) -> impl Future<Output = anyhow::Result<CatalogPage>> + Send;

    /// Look up one app by its name slug.
    ///
    /// `Ok(None)` when Pipedream has no connectable app under that exact slug:
    /// unknown, an app with no auth flow (nothing to connect), or one the
    /// catalog hides. A lookup that cannot be completed is an error, not a
    /// miss.
    fn retrieve(
        &self,
        user_id: &MacroUserIdStr<'static>,
        app_slug: &str,
    ) -> impl Future<Output = anyhow::Result<Option<CatalogEntry>>> + Send;
}

/// Read an app's advertised capabilities without invoking any of its tools.
pub trait ConnectorCapabilities: Send + Sync + 'static {
    /// List tools, including for apps this user has not connected yet.
    fn tools(
        &self,
        user_id: &MacroUserIdStr<'static>,
        app_slug: &str,
    ) -> impl Future<Output = anyhow::Result<Vec<super::service::discovery::ConnectorTool>>> + Send;
}

/// A connected app's answer, relayed through the proxy whatever its status.
/// Never log the body: some apps return secrets (webhook registration).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProxyResponse {
    /// The HTTP status.
    pub status: http::StatusCode,
    /// The app's response headers.
    pub headers: http::HeaderMap,
    /// The response body.
    pub body: String,
}

impl ProxyResponse {
    /// How long the app asked callers to wait, from a `Retry-After` header
    /// in seconds.
    pub fn retry_after(&self) -> Option<std::time::Duration> {
        self.headers
            .get(http::header::RETRY_AFTER)?
            .to_str()
            .ok()?
            .trim()
            .parse()
            .ok()
            .map(std::time::Duration::from_secs)
    }
}

pub use provider_transport::ProxyPurpose;

/// Port for calling a connected app's own API with the account's
/// credentials, which Pipedream injects server-side.
pub trait ConnectedAppProxy: Send + Sync + 'static {
    /// Send a request to the connected app's API on behalf of `connection`'s
    /// account.
    ///
    /// `url` is absolute (e.g. `https://api.notion.com/v1/search`).
    /// `headers` are upstream headers, never `Authorization`. A non-2xx
    /// answer from the app is a response, not an error, so callers can read
    /// its status and back off. `purpose` is what the call is counted as
    /// where calls are counted (Composio); `None` tells it from the path.
    fn proxy(
        &self,
        connection: &PipedreamConnection,
        method: http::Method,
        url: &str,
        headers: &http::HeaderMap,
        body: Option<&serde_json::Value>,
        purpose: Option<ProxyPurpose>,
    ) -> impl Future<Output = anyhow::Result<ProxyResponse>> + Send;

    /// Run one of the connected app's own tools (a Composio tool slug such
    /// as `HIGHLEVEL_MCP_CONTACTS_GET_CONTACTS`) for `connection`'s account,
    /// for apps whose API the proxy cannot reach. A tool that ran and
    /// failed is an `Ok` answer with `successful` false; only the provider's
    /// own refusals are errors. Providers without app tools refuse.
    fn execute_tool(
        &self,
        connection: &PipedreamConnection,
        tool: &str,
        arguments: &serde_json::Value,
        purpose: ProxyPurpose,
    ) -> impl Future<Output = anyhow::Result<AppToolAnswer>> + Send {
        let _ = (connection, arguments, purpose);
        let tool = tool.to_owned();
        async move { anyhow::bail!("this connection provider cannot run the app tool {tool}") }
    }
}

/// What a connected app's tool answered ([`ConnectedAppProxy::execute_tool`]).
#[derive(Debug, Clone, PartialEq)]
pub struct AppToolAnswer {
    /// Whether the tool reports success.
    pub successful: bool,
    /// What it returned.
    pub data: serde_json::Value,
    /// Its error message, when it failed. Never logged: it can echo request
    /// content.
    pub error: Option<String>,
}

/// Why an intent could not be recorded.
#[derive(Debug, thiserror::Error)]
pub enum IntentError {
    /// The person asked for too many connects and disconnects recently.
    #[error("too many connection requests; try again in a while")]
    RateLimited,
    /// Anything else.
    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

/// Connects and disconnects a tool asked for, finished by the person, and
/// each connection's purpose.
pub trait ConnectionIntents: Send + Sync + 'static {
    /// Record `intent`, refused once its person made `max_per_hour` in the
    /// last hour.
    fn create(
        &self,
        intent: &ConnectionIntent,
        max_per_hour: i64,
    ) -> impl Future<Output = Result<(), IntentError>> + Send;

    /// `user`'s intent `id`, whatever its state; `None` for anyone else's.
    fn intent(
        &self,
        id: uuid::Uuid,
        user: &MacroUserIdStr<'static>,
    ) -> impl Future<Output = anyhow::Result<Option<ConnectionIntent>>> + Send;

    /// Set an open connect intent's purpose to the one the person chose and
    /// mark it confirmed; `None` when `user` has no such open connect.
    fn confirm(
        &self,
        id: uuid::Uuid,
        user: &MacroUserIdStr<'static>,
        purpose: ConnectionPurpose,
        now: chrono::DateTime<chrono::Utc>,
    ) -> impl Future<Output = anyhow::Result<Option<ConnectionIntent>>> + Send;

    /// Use `user`'s open intent `id` of `kind` for `app_slug` once; a
    /// connect must have been confirmed. `None` when there is no such
    /// intent, or it expired, or it was used.
    fn consume(
        &self,
        id: uuid::Uuid,
        user: &MacroUserIdStr<'static>,
        kind: IntentKind,
        app_slug: &str,
        now: chrono::DateTime<chrono::Utc>,
    ) -> impl Future<Output = anyhow::Result<Option<ConnectionIntent>>> + Send;

    /// Each of `user`'s connections' purposes, by app slug.
    fn purposes(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> impl Future<Output = anyhow::Result<HashMap<String, ConnectionPurpose>>> + Send;

    /// Set `user`'s connection to `app_slug` to `purpose`; nothing when they
    /// have no such connection.
    fn set_purpose(
        &self,
        user: &MacroUserIdStr<'static>,
        app_slug: &str,
        purpose: ConnectionPurpose,
    ) -> impl Future<Output = anyhow::Result<()>> + Send;

    /// Connections made once to import, oldest change first, at most
    /// `limit`.
    fn one_time_connections(
        &self,
        limit: u32,
    ) -> impl Future<Output = anyhow::Result<Vec<OneTimeConnection>>> + Send;

    /// Delete `connection`'s row only while it is still a one-time import
    /// connection on the same account, unchanged since it was listed.
    /// Returns whether it was deleted; the caller then deletes the
    /// provider account.
    fn delete_one_time(
        &self,
        connection: &OneTimeConnection,
    ) -> impl Future<Output = anyhow::Result<bool>> + Send;

    /// Provider accounts of disconnected one-time connections not yet
    /// confirmed deleted, least recently tried first, at most `limit`.
    fn pending_provider_deletes(
        &self,
        limit: u32,
    ) -> impl Future<Output = anyhow::Result<Vec<PendingProviderDelete>>> + Send;

    /// Record one provider deletion attempt for `pending` and whether it
    /// succeeded; returns the attempts made so far.
    fn record_provider_delete(
        &self,
        pending: &PendingProviderDelete,
        deleted: bool,
    ) -> impl Future<Output = anyhow::Result<u16>> + Send;

    /// Mark that we were told `pending` keeps failing; true only the first
    /// time, so the alert is sent once.
    fn mark_provider_delete_alerted(
        &self,
        pending: &PendingProviderDelete,
    ) -> impl Future<Output = anyhow::Result<bool>> + Send;

    /// `user`'s connections disconnected after their import in the last 90
    /// days, for apps they have not connected again, newest first.
    fn disconnected_after_import(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> impl Future<Output = anyhow::Result<Vec<DisconnectedAfterImport>>> + Send;
}

/// Grants on connections and their use log (see the crate's `SECURITY.md`).
/// Whether a grant may be used is decided in the domain
/// ([`crate::domain::service::sharing`]) from these reads, never here.
pub trait ConnectionShares: Send + Sync + 'static {
    /// `user`'s team, and whether they are a staff support seat on it;
    /// `None` when they have no team.
    fn membership(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> impl Future<Output = anyhow::Result<Option<TeamMembership>>> + Send;

    /// Record `share`, revoking (at its `created_at`) any live grant on the
    /// same connection to the same grantee, in one transaction.
    fn insert_share(
        &self,
        share: &ConnectionShare,
    ) -> impl Future<Output = anyhow::Result<()>> + Send;

    /// Revoke `owner`'s live grant `share_id` at `now`; false when `owner`
    /// has no such live grant.
    fn revoke_share(
        &self,
        owner: &MacroUserIdStr<'static>,
        share_id: uuid::Uuid,
        now: chrono::DateTime<chrono::Utc>,
    ) -> impl Future<Output = anyhow::Result<bool>> + Send;

    /// The live (unrevoked) grants on `owner`'s connection to `app_slug`,
    /// oldest first.
    fn live_shares_of(
        &self,
        owner: &MacroUserIdStr<'static>,
        app_slug: &str,
    ) -> impl Future<Output = anyhow::Result<Vec<ConnectionShare>>> + Send;

    /// The live grants naming `grantee`, or made to `team_id` as a whole,
    /// oldest first.
    fn live_shares_reaching(
        &self,
        grantee: &MacroUserIdStr<'static>,
        team_id: uuid::Uuid,
    ) -> impl Future<Output = anyhow::Result<Vec<ConnectionShare>>> + Send;

    /// Record one use through a share.
    fn record_use(&self, record: &ShareUse) -> impl Future<Output = anyhow::Result<()>> + Send;

    /// Set a pending use's outcome.
    fn finish_use(
        &self,
        id: uuid::Uuid,
        outcome: UseOutcome,
    ) -> impl Future<Output = anyhow::Result<()>> + Send;

    /// Calls that count toward `shared`'s limits (not refused): through
    /// its share since `minute_ago`, and through any share of its
    /// connection (owner, app, account) since `minute_ago` and since
    /// `day_start`.
    fn share_use_counts(
        &self,
        shared: &SharedConnection,
        minute_ago: chrono::DateTime<chrono::Utc>,
        day_start: chrono::DateTime<chrono::Utc>,
    ) -> impl Future<Output = anyhow::Result<ShareUseCounts>> + Send;

    /// Count `record`'s connection and share as [`Self::share_use_counts`]
    /// does and, when one more call fits
    /// ([`crate::domain::service::sharing::within_limits`], a write unless
    /// `record.read_only`), insert `record`, as one atomic step per
    /// connection: concurrent reservations never together pass a limit.
    /// True when it was inserted.
    fn reserve_use(
        &self,
        record: &ShareUse,
        minute_ago: chrono::DateTime<chrono::Utc>,
        day_start: chrono::DateTime<chrono::Utc>,
    ) -> impl Future<Output = anyhow::Result<bool>> + Send;

    /// Delete use records older than `cutoff`; returns how many.
    fn delete_uses_before(
        &self,
        cutoff: chrono::DateTime<chrono::Utc>,
    ) -> impl Future<Output = anyhow::Result<u64>> + Send;

    /// Uses of `owner`'s connection to `app_slug` by others, newest first,
    /// at most `limit`.
    fn uses_of(
        &self,
        owner: &MacroUserIdStr<'static>,
        app_slug: &str,
        limit: u32,
    ) -> impl Future<Output = anyhow::Result<Vec<ShareUse>>> + Send;

    /// `grantee`'s uses of connections shared with them, newest first, at
    /// most `limit`.
    fn uses_by(
        &self,
        grantee: &MacroUserIdStr<'static>,
        limit: u32,
    ) -> impl Future<Output = anyhow::Result<Vec<ShareUse>>> + Send;
}

/// What the connections provider says about one of an app's actions.
pub trait ActionMetadata: Send + Sync + 'static {
    /// Whether the provider marks `action` (a tool slug) of `app_slug`
    /// read-only: `Some(true)` read-only, `Some(false)` it may write, `None`
    /// the provider does not say. Callers treat `None` as a write.
    fn read_only(
        &self,
        app_slug: &str,
        action: &str,
    ) -> impl Future<Output = anyhow::Result<Option<bool>>> + Send;
}

/// No provider configured: nothing is known about any action.
impl<P: ActionMetadata> ActionMetadata for Option<std::sync::Arc<P>> {
    async fn read_only(&self, app_slug: &str, action: &str) -> anyhow::Result<Option<bool>> {
        match self {
            Some(provider) => provider.read_only(app_slug, action).await,
            None => Ok(None),
        }
    }
}

/// Whether a person's platform membership is a support role now. A
/// membership converted to support keeps its Macro user, so only the
/// platform knows. Object-safe (`async_trait`): hosts hold it as
/// `Arc<dyn SupportRoles>` without naming the client behind it.
#[async_trait::async_trait]
pub trait SupportRoles: Send + Sync {
    /// True for a support role; an error means it is unknown, and sharing
    /// refuses (fails closed).
    async fn is_support(&self, user: &MacroUserIdStr<'static>) -> anyhow::Result<bool>;
}

/// A deployment without a platform bridge: nobody is support there.
pub struct NoSupportRoles;

#[async_trait::async_trait]
impl SupportRoles for NoSupportRoles {
    async fn is_support(&self, _: &MacroUserIdStr<'static>) -> anyhow::Result<bool> {
        Ok(false)
    }
}

/// Who owns a routine, for a routine run's draft in a teammate's mailbox:
/// the call is refused unless the routine its credential signs exists and
/// belongs to the caller. Routines are another crate's; the host answers
/// from their store. Object-safe (`async_trait`): hosts hold it as
/// `Arc<dyn RoutineOwners>`.
#[async_trait::async_trait]
pub trait RoutineOwners: Send + Sync {
    /// The owner of routine `routine_id`, or `None` when there is no such
    /// routine (never made, or deleted).
    async fn owner_of(
        &self,
        routine_id: uuid::Uuid,
    ) -> anyhow::Result<Option<MacroUserIdStr<'static>>>;
}

/// Routine owners where the host cannot look routines up: every answer is
/// an error, so routine drafts are refused (fail closed).
pub struct NoRoutineOwners;

#[async_trait::async_trait]
impl RoutineOwners for NoRoutineOwners {
    async fn owner_of(
        &self,
        _: uuid::Uuid,
    ) -> anyhow::Result<Option<MacroUserIdStr<'static>>> {
        anyhow::bail!("routines cannot be looked up here")
    }
}

/// Whether the `macro-connect` rollout is on for a user: every connector
/// call for them goes through Macro Connect instead of Pipedream. Hosts read
/// the feature flag here; a failed read must answer `false`.
pub type ConnectRollout = std::sync::Arc<
    dyn Fn(MacroUserIdStr<'static>) -> std::pin::Pin<Box<dyn Future<Output = bool> + Send>>
        + Send
        + Sync,
>;

/// Custom MCP server shares, for the connections listing. The native MCP
/// stack owns them (`mcp_client`); this crate only shows them. Object-safe
/// (`async_trait`): hosts hand it over as `Arc<dyn CustomServerShares>`.
#[async_trait::async_trait]
pub trait CustomServerShares: Send + Sync {
    /// What `user` shares of their own custom servers, and the custom
    /// servers shared with them.
    async fn listed(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> anyhow::Result<crate::domain::models::ListedServerShares>;
}
