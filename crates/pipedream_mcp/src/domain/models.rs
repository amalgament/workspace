pub use macro_user_id::user_id::MacroUserIdStr;
pub use mcp_toolset::{McpServer, client_info, mcp_client_name};

mod sharing;
pub use sharing::{
    ConnectionShare, ListedOwnServerShare, ListedServerShares, ListedSharedServer, ShareGrantee,
    ShareMode, ShareUse, ShareUseCounts, SharedConnection, TeamMembership, UseOutcome,
};

/// An MCP connector a user has connected through Pipedream or Macro Connect.
///
/// The provider owns the OAuth grant and tokens for the connected account; we
/// store only which app the user connected and where the grant lives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PipedreamConnection {
    /// The user who connected the app.
    pub user_id: MacroUserIdStr<'static>,
    /// Pipedream app name slug, e.g. `linear` or `notion`.
    pub app_slug: String,
    /// Human-readable display name, e.g. `Linear`.
    pub server_name: String,
    /// Where the grant lives: the Pipedream connected-account ID, or for
    /// [`ConnectionProvider::Connect`] the Connect app ID.
    pub account_id: String,
    /// Whether the connector is enabled for tool use.
    pub enabled: bool,
    /// Which backend holds the grant and serves the tools.
    pub provider: ConnectionProvider,
}

/// The backend holding a connection's grant.
///
/// A record keeps the Pipedream app slug either way, so tool selection and
/// agent egress key connections the same way for both.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ConnectionProvider {
    /// The deployment's own connections provider, whichever
    /// `CONNECTIONS_PROVIDER` selects: Pipedream Connect (`account_id` is a
    /// Pipedream account, `apn_...`) or Composio (`account_id` is a Composio
    /// connected account). The column allows only `pipedream` and `connect`,
    /// so a Composio row is stored as `pipedream` too; which of the two
    /// serves it is the deployment's setting, never the row.
    #[default]
    Pipedream,
    /// Macro Connect: `account_id` is the Connect app ID.
    Connect,
}

impl ConnectionProvider {
    /// The value stored in `pipedream_mcp_connections.provider`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pipedream => "pipedream",
            Self::Connect => "connect",
        }
    }

    /// Parse a stored provider value.
    pub fn parse(value: &str) -> anyhow::Result<Self> {
        match value {
            "pipedream" => Ok(Self::Pipedream),
            "connect" => Ok(Self::Connect),
            other => anyhow::bail!("unknown connection provider {other:?}"),
        }
    }
}

/// A Macro Connect catalog app, addressed by the Pipedream slug it replaces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectApp {
    /// Connect's app ID, e.g. `airtable`.
    pub app_id: String,
    /// The Pipedream app slug it stands in for, e.g. `airtable_oauth`.
    pub app_slug: String,
    /// Human-readable name, e.g. `Airtable`.
    pub name: String,
}

/// A catalog app that connects through the native MCP stack instead of
/// Pipedream: the vendor's own MCP server, authorized with our OAuth client
/// (dynamic or metadata-document registration).
///
/// The app still appears in the catalog under its Pipedream slug, but
/// Pipedream never holds a grant for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectorOverlay {
    /// Pipedream app name slug, e.g. `sentry`.
    pub app_slug: String,
    /// The vendor's MCP server URL, e.g. `https://mcp.sentry.dev/mcp`.
    pub server_url: String,
}

/// An API key or access token a user pasted to connect an app whose auth is
/// a token. It goes to the connections provider and nowhere else: never to
/// our database, logs or traces, so `Debug` prints nothing of it.
#[derive(Clone)]
pub struct ProviderToken(String);

/// Longest token accepted, in bytes. Real API keys and tokens are far
/// shorter; anything longer is not a token and is refused before it goes
/// anywhere.
pub const MAX_PROVIDER_TOKEN_BYTES: usize = 8 * 1024;

/// Why pasted text is not a token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ProviderTokenError {
    /// Nothing was pasted.
    #[error("a token is required")]
    Empty,
    /// More than [`MAX_PROVIDER_TOKEN_BYTES`] was pasted.
    #[error("that is too long to be a token")]
    TooLong,
}

impl ProviderToken {
    /// Wrap `token`, trimmed, refusing an empty one or one over
    /// [`MAX_PROVIDER_TOKEN_BYTES`].
    pub fn new(token: &str) -> Result<Self, ProviderTokenError> {
        let token = token.trim();
        if token.is_empty() {
            return Err(ProviderTokenError::Empty);
        }
        if token.len() > MAX_PROVIDER_TOKEN_BYTES {
            return Err(ProviderTokenError::TooLong);
        }
        Ok(Self(token.to_owned()))
    }

    /// The token itself, only for the request that hands it to the provider.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for ProviderToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ProviderToken(<redacted>)")
    }
}

/// A short-lived token for opening Pipedream's hosted Connect UI.
#[derive(Clone, Debug)]
pub struct ConnectToken {
    /// The Connect token itself.
    pub token: String,
    /// RFC 3339 expiry of the token.
    pub expires_at: String,
    /// Shareable link that opens the same connect flow in a browser tab.
    pub connect_link_url: String,
}

/// How the client continues a connect flow the backend started.
#[derive(Clone, Debug)]
pub enum ConnectStart {
    /// Open Pipedream's hosted Connect UI with this token; it reports the
    /// connected account back to the client.
    HostedUi(ConnectToken),
    /// Send the user to `redirect_url` to authorize the app. The provider
    /// creates `account_id` up front; it becomes usable (and completable)
    /// once the user finishes there.
    Redirect {
        /// Where the user authorizes the app.
        redirect_url: String,
        /// The pending connected account the flow will activate.
        account_id: String,
    },
}

/// A connected account as reported by Pipedream.
#[derive(Clone, Debug)]
pub struct PipedreamAccount {
    /// Pipedream's connected-account ID (`apn_...`).
    pub id: String,
    /// The external user ID the account was connected for (our user ID).
    pub external_user_id: Option<String>,
    /// The app the account belongs to (name slug, e.g. `linear`).
    pub app_slug: String,
    /// Human-readable app name, e.g. `Linear`.
    pub app_name: String,
    /// Whether Pipedream considers the account's credentials healthy.
    pub healthy: bool,
    /// When Pipedream created the account, if it reported it.
    pub created_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// One connectable app advertised in the catalog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogEntry {
    /// Pipedream app name slug, e.g. `linear` — what gets connected.
    pub app_slug: String,
    /// Human-readable name to display, e.g. `Linear`.
    pub display_name: String,
    /// One-line description of what connecting the app enables.
    pub description: Option<String>,
    /// URL of the app's icon, when the directory provides one.
    pub icon_url: Option<String>,
    /// Categories assigned by the Pipedream app directory.
    pub categories: Vec<String>,
    /// True when the app connects with an API key or token the person
    /// pastes rather than a hosted sign-in.
    pub connects_with_token: bool,
}

/// One page of catalog results.
#[derive(Clone, Debug, Default)]
pub struct CatalogPage {
    /// The entries on this page, in display order.
    pub entries: Vec<CatalogEntry>,
    /// Opaque cursor for fetching the next page. `None` on the last page.
    pub next_cursor: Option<String>,
}

/// Errors from Pipedream MCP tool dispatch.
pub use mcp_toolset::Error;

/// Why an app is connected: kept on purpose, or connected once to import.
///
/// A one-time connection is disconnected when the import it was made for is
/// done, so a connection made to move data in does not linger as standing
/// access (and does not keep costing provider calls).
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
    utoipa::ToSchema,
    strum::EnumString,
    strum::IntoStaticStr,
    strum::Display,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum ConnectionPurpose {
    /// Stays connected: a synced mailbox or calendar, or an app the agent
    /// uses.
    Keep,
    /// Connected to import, then disconnected once the import is done.
    OneTimeImport,
}

/// What a tool asked a person to finish in their own session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, strum::EnumString, strum::IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum IntentKind {
    /// Connect an app: a link the person opens in the workspace.
    Connect,
    /// Disconnect an app: a code a second call names to confirm.
    Disconnect,
}

/// A connection made once to import, as it stood when listed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OneTimeConnection {
    /// Whose connection it is.
    pub user_id: MacroUserIdStr<'static>,
    /// The app's slug.
    pub app_slug: String,
    /// The provider account holding the grant.
    pub account_id: String,
    /// When the connection last changed (connected, reconnected, or its
    /// purpose set); an import before this used another grant.
    pub connected_at: chrono::DateTime<chrono::Utc>,
}

/// A connection made once to import that was disconnected after its import
/// finished cleanly, while the person has not connected the app again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisconnectedAfterImport {
    /// The app's slug.
    pub app_slug: String,
    /// The app's display name.
    pub server_name: String,
    /// When it was disconnected.
    pub disconnected_at: chrono::DateTime<chrono::Utc>,
}

/// A one-time connection's provider account still to delete: its row is
/// gone, the provider has not yet confirmed the account is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingProviderDelete {
    /// Whose connection it was.
    pub user_id: MacroUserIdStr<'static>,
    /// The app's slug.
    pub app_slug: String,
    /// The provider account to delete.
    pub account_id: String,
    /// Deletions tried so far.
    pub attempts: u16,
}

/// A connect or disconnect a tool asked for, finished by a person.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionIntent {
    /// Its id; for a disconnect, also the confirmation code.
    pub id: uuid::Uuid,
    /// The person it is for: only they can finish it.
    pub user_id: MacroUserIdStr<'static>,
    /// The app.
    pub app_slug: String,
    /// Connect or disconnect.
    pub kind: IntentKind,
    /// For a connect, the purpose asked for (the person may change it).
    pub purpose: Option<ConnectionPurpose>,
    /// When it was made.
    pub created_at: chrono::DateTime<chrono::Utc>,
    /// After this it finishes nothing.
    pub expires_at: chrono::DateTime<chrono::Utc>,
    /// When the person confirmed a connect's purpose on the page.
    pub confirmed_at: Option<chrono::DateTime<chrono::Utc>>,
    /// When it was used; it is used at most once.
    pub used_at: Option<chrono::DateTime<chrono::Utc>>,
}

impl ConnectionIntent {
    /// Whether it can still be finished at `now`: not expired, not used.
    pub fn is_open(&self, now: chrono::DateTime<chrono::Utc>) -> bool {
        self.used_at.is_none() && now < self.expires_at
    }
}
