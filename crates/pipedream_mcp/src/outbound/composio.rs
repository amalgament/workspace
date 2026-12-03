//! Composio as the connections provider: the same ports the Pipedream client
//! implements, backed by Composio's v3.1 REST API.
//!
//! Composio owns grants, tokens and refresh, exactly as Pipedream does. What
//! differs is the vocabulary: apps are toolkits, a grant is a connected
//! account created through an auth config, and the consent flow is a hosted
//! link the user is redirected to rather than an embeddable UI.
//!
//! Documentation this adapter follows (all under <https://docs.composio.dev>):
//! - Authentication, `x-api-key`: `/reference/authenticating-to-composio`
//! - Toolkits: `/reference/api-reference/toolkits/getToolkits`,
//!   `/reference/api-reference/toolkits/getToolkitsBySlug`
//! - Auth configs: `/reference/api-reference/auth-configs/getAuthConfigs`,
//!   `/reference/api-reference/auth-configs/postAuthConfigs`
//! - Connected accounts: `/reference/api-reference/connected-accounts/postConnectedAccountsLink`,
//!   `/reference/api-reference/connected-accounts/getConnectedAccounts`,
//!   `/reference/api-reference/connected-accounts/deleteConnectedAccountsByNanoid`
//! - Proxy: `/reference/api-reference/tools/postToolsExecuteProxy`
//! - MCP: `/reference/api-reference/tool-router/postToolRouterSession`,
//!   `/docs/sessions-via-mcp`
//! - Tools: `/reference/api-reference/tools/getTools`

use crate::domain::models::{
    CatalogEntry, CatalogPage, ConnectStart, MacroUserIdStr, PipedreamAccount,
};
use crate::domain::ports::{ConnectorDirectory, PipedreamConnect, StartConnectionError};
use anyhow::Context;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

mod actions;
mod mail;
mod mcp;
mod proxy;
mod token;

pub use mail::ComposioMail;
/// Where hosts count proxy calls.
pub use provider_transport::{PgUsageRecorder, UsageRecorder};

#[cfg(test)]
mod test;

/// Base URL of Composio's REST API, version 3.1.
pub const DEFAULT_API_URL: &str = "https://backend.composio.dev/api/v3.1";

/// The header Composio reads a project API key from.
const API_KEY_HEADER: &str = "x-api-key";

/// The only connected-account status whose grant can be used.
const ACTIVE_STATUS: &str = "ACTIVE";

/// The auth config type that asks Composio to supply the OAuth client.
const COMPOSIO_MANAGED_AUTH: &str = "use_composio_managed_auth";

/// Auth configs per listing page, and the most pages read for one toolkit.
const AUTH_CONFIG_PAGE_LIMIT: &str = "100";
const AUTH_CONFIG_PAGES: usize = 10;

/// The auth scheme a custom config must have to win a link flow.
const OAUTH2_SCHEME: &str = "OAUTH2";

/// OAuth with dynamic client registration: the MCP server registers its own
/// client during the flow, so Composio neither manages it nor needs ours.
/// Many `*_mcp` toolkits connect only this way.
const DCR_OAUTH_SCHEME: &str = "DCR_OAUTH";

/// The auth config type that holds credentials Composio does not manage (a
/// pasted token, or a DCR client registered per flow).
const CUSTOM_AUTH: &str = "use_custom_auth";

/// Apps Macro names by their Pipedream slug (the slug the web app, imports and
/// agent egress use), where Composio's toolkit has another slug: Macro's slug
/// first, Composio's second. Every slug the adapter receives goes through
/// [`toolkit_slug`]; what it reports goes back through [`macro_slug`], so a
/// connection is stored under the slug its readers look for.
const TOOLKIT_ALIASES: [(&str, &str); 9] = [
    ("granola", "granola_mcp"),
    ("slack_v2", "slack"),
    ("airtable_oauth", "airtable"),
    ("calendly_v2", "calendly"),
    ("google_calendar", "googlecalendar"),
    ("google_drive", "googledrive"),
    ("google_sheets", "googlesheets"),
    ("microsoft_onedrive", "one_drive"),
    ("xero_accounting_api", "xero"),
];

/// Toolkits reported under their own slug although an app name maps to them.
/// Granola's meeting sync reads Granola's REST API through a Pipedream
/// account stored as `granola`; Composio's Granola is its MCP server, which
/// that sync cannot read, so its connections stay `granola_mcp`.
const REPORTED_AS_TOOLKIT: [&str; 1] = ["granola_mcp"];

/// Composio's toolkit slug for the app Macro calls `app_slug`. Callers that
/// reach Composio themselves (mapped imports) send this, not the app slug.
pub fn toolkit_slug(app_slug: &str) -> &str {
    TOOLKIT_ALIASES
        .iter()
        .find(|(app, _)| *app == app_slug)
        .map_or(app_slug, |(_, toolkit)| toolkit)
}

/// The slug Macro stores a Composio toolkit's connection under.
pub(crate) fn macro_slug(toolkit: &str) -> String {
    let toolkit = toolkit.to_ascii_lowercase();
    if REPORTED_AS_TOOLKIT.contains(&toolkit.as_str()) {
        return toolkit;
    }
    TOOLKIT_ALIASES
        .iter()
        .find(|(_, aliased)| *aliased == toolkit)
        .map_or(toolkit.clone(), |(app, _)| (*app).to_owned())
}

/// The most accounts one listing asks for; a user holds one per app unless a
/// connect flow was abandoned.
const ACCOUNTS_PAGE_LIMIT: &str = "100";

/// Prefix of the opaque user ids sent to Composio, so they read as ours.
const USER_ID_PREFIX: &str = "macro-";

/// Configuration for [`ComposioClient`].
#[derive(Clone)]
pub struct ComposioConfig {
    /// The project API key, sent as `x-api-key`. Never logged.
    pub api_key: String,
    /// Base URL of the REST API; [`DEFAULT_API_URL`] outside tests.
    pub api_url: String,
    /// Where Composio sends the user after they authorize an app.
    pub callback_url: Option<String>,
}

impl std::fmt::Debug for ComposioConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ComposioConfig")
            .field("api_url", &self.api_url)
            .field("callback_url", &self.callback_url)
            .finish_non_exhaustive()
    }
}

/// HTTP adapter for Composio: connect flow, toolkit directory, proxy, and
/// per-user MCP sessions.
pub struct ComposioClient {
    http: reqwest::Client,
    config: ComposioConfig,
    /// The proxy call shared with mail and calendar.
    proxy: provider_transport::ComposioProxy,
    /// Tool router sessions by (Composio user id, app, account), reused so a
    /// proxied MCP conversation keeps one upstream URL.
    sessions: Mutex<HashMap<SessionKey, CachedSession>>,
    /// Whether an action is read-only, by (app, action), until the instant.
    actions: Mutex<HashMap<(String, String), (Option<bool>, Instant)>>,
}

type SessionKey = (String, String, String);

#[derive(Clone)]
struct CachedSession {
    url: url::Url,
    valid_until: Instant,
}

/// The id Composio knows `user` by: a SHA-256 digest of the Macro user id,
/// whose email part must not leave Macro. Stable across processes, so a
/// user's connected accounts stay theirs.
pub fn composio_user_id(user: &str) -> String {
    let digest = Sha256::digest(user.as_bytes());
    format!("{USER_ID_PREFIX}{}", hex::encode(digest))
}

/// What the mail user id's digest covers before the Macro user id, so it
/// never equals the AI connectors' id for the same user.
const MAIL_USER_ID_DOMAIN: &str = "mail:";

/// The id Composio knows `user`'s connected inboxes by: distinct from
/// [`composio_user_id`], so a mailbox's account is never one of the user's
/// AI app connections (whose MCP sessions and proxy calls the agent can
/// reach), and an AI app's account is never an inbox.
pub fn composio_mail_user_id(user: &str) -> String {
    let digest = Sha256::digest(format!("{MAIL_USER_ID_DOMAIN}{user}").as_bytes());
    format!("{USER_ID_PREFIX}{}", hex::encode(digest))
}

impl ComposioClient {
    /// Build a client from config. Fails only if the HTTP client can't be
    /// constructed.
    pub fn new(config: ComposioConfig) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .context("building Composio HTTP client")?;
        let proxy =
            provider_transport::ComposioProxy::new(provider_transport::ComposioProxyConfig {
                api_key: config.api_key.clone(),
                api_url: config.api_url.clone(),
            })
            .context("building Composio proxy client")?;
        Ok(Self {
            http,
            config,
            proxy,
            sessions: Mutex::new(HashMap::new()),
            actions: Mutex::new(HashMap::new()),
        })
    }

    /// Count every proxy call with `recorder`.
    pub fn with_usage(
        mut self,
        recorder: std::sync::Arc<dyn provider_transport::UsageRecorder>,
    ) -> Self {
        self.proxy = self.proxy.with_usage(recorder);
        self
    }

    /// The proxy client for reading the user's apps on their behalf (tool
    /// executions for imports), counting every call with `usage`.
    pub fn counted_proxy(
        &self,
        usage: std::sync::Arc<dyn provider_transport::UsageRecorder>,
    ) -> provider_transport::ComposioProxy {
        self.proxy.clone().with_usage(usage)
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.config.api_url.trim_end_matches('/'))
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.http
            .request(method, self.url(path))
            .header(API_KEY_HEADER, &self.config.api_key)
    }

    /// Every auth config of `app_slug`, all pages: a config past the first
    /// page still counts, so a custom one is never silently ignored.
    async fn auth_configs(&self, app_slug: &str) -> anyhow::Result<Vec<AuthConfigItem>> {
        let mut configs = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..AUTH_CONFIG_PAGES {
            let mut request = self.request(reqwest::Method::GET, "/auth_configs").query(&[
                ("toolkit_slug", app_slug),
                ("limit", AUTH_CONFIG_PAGE_LIMIT),
            ]);
            if let Some(cursor) = &cursor {
                request = request.query(&[("cursor", cursor.as_str())]);
            }
            let response = request
                .send()
                .await
                .context("listing Composio auth configs")?;
            let page: Page<AuthConfigItem> = json(response).await?;
            configs.extend(page.items);
            match page.next_cursor.filter(|next| !next.is_empty()) {
                Some(next) if cursor.as_deref() != Some(next.as_str()) => cursor = Some(next),
                _ => return Ok(configs),
            }
        }
        anyhow::bail!(
            "Composio auth configs for {app_slug} span more than {AUTH_CONFIG_PAGES} pages"
        )
    }

    /// The enabled auth config to connect `app_slug` through, creating a
    /// Composio-managed one when the project has none.
    ///
    /// A custom OAuth config (our own OAuth app, entered in Composio's
    /// dashboard) wins over a Composio-managed one, so adding one moves new
    /// connections onto it and disabling it moves them back. Token configs
    /// (API key, bearer) are never a link flow and are skipped.
    #[tracing::instrument(skip(self), err)]
    async fn auth_config_id(&self, app_slug: &str) -> Result<String, StartConnectionError> {
        let configs = self.auth_configs(app_slug).await?;
        if let Some(config) = link_auth_config(app_slug, configs) {
            return Ok(config.id);
        }

        let response = self
            .request(reqwest::Method::POST, "/auth_configs")
            .json(&serde_json::json!({
                "toolkit": { "slug": app_slug },
                "auth_config": { "type": COMPOSIO_MANAGED_AUTH },
            }))
            .send()
            .await
            .context("creating Composio auth config")?;
        if matches!(
            response.status(),
            reqwest::StatusCode::BAD_REQUEST | reqwest::StatusCode::NOT_FOUND
        ) {
            // No such toolkit, or none Composio can manage auth for: an MCP
            // toolkit that registers its own client still connects.
            tracing::warn!(status = %response.status(), "Composio refused a managed auth config");
            if self.toolkit_connects_with_dcr(app_slug).await? {
                return self.create_dcr_auth_config(app_slug).await;
            }
            return Err(StartConnectionError::UnknownApp(app_slug.to_owned()));
        }
        let created: CreatedAuthConfig = json(response).await?;
        Ok(created.auth_config.id)
    }

    /// Whether `app_slug` is a toolkit that connects by dynamic client
    /// registration.
    async fn toolkit_connects_with_dcr(&self, app_slug: &str) -> anyhow::Result<bool> {
        let response = self
            .request(reqwest::Method::GET, &format!("/toolkits/{app_slug}"))
            .send()
            .await
            .context("retrieving Composio toolkit")?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(false);
        }
        let toolkit: ToolkitItem = json(response).await?;
        Ok(toolkit.slug.eq_ignore_ascii_case(app_slug) && toolkit.has_dcr_scheme())
    }

    /// Create the custom auth config a DCR toolkit connects through. It holds
    /// no credentials: the client is registered during each connect flow.
    async fn create_dcr_auth_config(&self, app_slug: &str) -> Result<String, StartConnectionError> {
        let response = self
            .request(reqwest::Method::POST, "/auth_configs")
            .json(&serde_json::json!({
                "toolkit": { "slug": app_slug },
                "auth_config": {
                    "type": CUSTOM_AUTH,
                    "authScheme": DCR_OAUTH_SCHEME,
                    "credentials": {},
                },
            }))
            .send()
            .await
            .context("creating Composio DCR auth config")?;
        if matches!(
            response.status(),
            reqwest::StatusCode::BAD_REQUEST | reqwest::StatusCode::NOT_FOUND
        ) {
            tracing::warn!(status = %response.status(), "Composio refused a DCR auth config");
            return Err(StartConnectionError::UnknownApp(app_slug.to_owned()));
        }
        let created: CreatedAuthConfig = json(response).await?;
        Ok(created.auth_config.id)
    }

    /// Accounts matching `query`, active ones only.
    async fn active_accounts(
        &self,
        query: &[(&str, &str)],
    ) -> anyhow::Result<Vec<PipedreamAccount>> {
        let response = self
            .request(reqwest::Method::GET, "/connected_accounts")
            .query(query)
            .query(&[("statuses", ACTIVE_STATUS), ("limit", ACCOUNTS_PAGE_LIMIT)])
            .send()
            .await
            .context("listing Composio connected accounts")?;
        let accounts: Page<AccountItem> = json(response).await?;
        Ok(accounts
            .items
            .into_iter()
            // The filter is asked for; this holds even if it is ignored.
            .filter(|account| account.status == ACTIVE_STATUS)
            .map(Into::into)
            .collect())
    }
}

impl PipedreamConnect for ComposioClient {
    fn external_user_id(&self, user: &MacroUserIdStr<'static>) -> String {
        composio_user_id(user.as_ref())
    }

    #[tracing::instrument(skip(self, external_user_id), err)]
    async fn start_connection(
        &self,
        external_user_id: &str,
        app_slug: Option<&str>,
    ) -> Result<ConnectStart, StartConnectionError> {
        let app_slug = app_slug.ok_or(StartConnectionError::AppRequired)?;
        if !is_toolkit_slug(app_slug) {
            return Err(StartConnectionError::UnknownApp(app_slug.to_owned()));
        }
        let auth_config_id = self.auth_config_id(toolkit_slug(app_slug)).await?;

        let mut body = serde_json::json!({
            "auth_config_id": auth_config_id,
            "user_id": external_user_id,
        });
        if let Some(callback_url) = &self.config.callback_url {
            body["callback_url"] = serde_json::json!(callback_url);
        }
        let response = self
            .request(reqwest::Method::POST, "/connected_accounts/link")
            .json(&body)
            .send()
            .await
            .context("creating Composio connect link")?;
        let link: LinkResponse = json(response).await?;
        Ok(ConnectStart::Redirect {
            redirect_url: link.redirect_url,
            account_id: link.connected_account_id,
        })
    }

    /// Only an active account is reported: one still waiting on the user is
    /// not yet a connection, so completing it answers "not found" until the
    /// user finishes. The lookup is a filtered listing because the
    /// single-account read no longer returns `user_id`.
    #[tracing::instrument(skip(self), err)]
    async fn get_account(&self, account_id: &str) -> anyhow::Result<Option<PipedreamAccount>> {
        Ok(self
            .active_accounts(&[("connected_account_ids", account_id)])
            .await?
            .into_iter()
            .find(|account| account.id == account_id))
    }

    #[tracing::instrument(skip(self, external_user_id), err)]
    async fn list_accounts(
        &self,
        external_user_id: &str,
        app_slug: &str,
    ) -> anyhow::Result<Vec<PipedreamAccount>> {
        // Either name of the app finds its accounts, which are reported under
        // the name asked for, so a row stored under either still lines up;
        // except a toolkit always reported as itself (Granola's MCP server).
        let toolkit = toolkit_slug(app_slug);
        let reported = if REPORTED_AS_TOOLKIT.contains(&toolkit) {
            toolkit
        } else {
            app_slug
        };
        Ok(self
            .active_accounts(&[("user_ids", external_user_id), ("toolkit_slugs", toolkit)])
            .await?
            .into_iter()
            .filter(|account| {
                account.external_user_id.as_deref() == Some(external_user_id)
                    && toolkit_slug(&account.app_slug) == toolkit
            })
            .map(|account| PipedreamAccount {
                app_slug: reported.to_owned(),
                ..account
            })
            .collect())
    }

    #[tracing::instrument(skip(self), err)]
    async fn delete_account(&self, account_id: &str) -> anyhow::Result<()> {
        let response = self
            .request(
                reqwest::Method::DELETE,
                &format!("/connected_accounts/{account_id}"),
            )
            .send()
            .await
            .context("deleting Composio connected account")?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            // Already gone remotely: nothing left to revoke.
            return Ok(());
        }
        error_for_status(response).await?;
        Ok(())
    }

    /// Connectable when the project already holds an enabled auth config
    /// for the toolkit (ours, managed, or a pasted-token one), or when the
    /// toolkit is one the catalog offers: Composio manages its sign-in, or a
    /// person pastes a token. Zapier, for one, is neither: creating a
    /// managed config for it is refused. Only reads; the managed config is
    /// still created on the connect page, as before.
    #[tracing::instrument(skip(self), err)]
    async fn can_connect(&self, app_slug: &str) -> anyhow::Result<bool> {
        if !is_toolkit_slug(app_slug) {
            return Ok(false);
        }
        let app_slug = toolkit_slug(app_slug);
        let configs = self.auth_configs(app_slug).await?;
        if configs
            .iter()
            .any(|config| config.status.as_deref() != Some("DISABLED"))
        {
            return Ok(true);
        }
        let response = self
            .request(reqwest::Method::GET, &format!("/toolkits/{app_slug}"))
            .send()
            .await
            .context("retrieving Composio toolkit")?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(false);
        }
        let toolkit: ToolkitItem = json(response).await?;
        Ok(toolkit.slug.eq_ignore_ascii_case(app_slug) && offered_entry(toolkit).is_some())
    }
}

impl ConnectorDirectory for ComposioClient {
    #[tracing::instrument(skip(self, _user_id), err)]
    async fn search(
        &self,
        // Composio's toolkit directory is the same for everyone.
        _user_id: &MacroUserIdStr<'static>,
        search: Option<&str>,
        cursor: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<CatalogPage> {
        let mut query: Vec<(&str, String)> = vec![
            ("limit", limit.to_string()),
            // Composio's popularity ordering.
            ("sort_by", "usage".to_owned()),
        ];
        if let Some(search) = search {
            query.push(("search", search.to_owned()));
        }
        if let Some(cursor) = cursor {
            query.push(("cursor", cursor.to_owned()));
        }
        let response = self
            .request(reqwest::Method::GET, "/toolkits")
            .query(&query)
            .send()
            .await
            .context("querying Composio toolkits")?;
        let page: Page<ToolkitItem> = json(response).await?;
        Ok(CatalogPage {
            entries: page.items.into_iter().filter_map(offered_entry).collect(),
            next_cursor: page.next_cursor.filter(|cursor| !cursor.is_empty()),
        })
    }

    #[tracing::instrument(skip(self, _user_id), err, fields(app = %app_slug))]
    async fn retrieve(
        &self,
        _user_id: &MacroUserIdStr<'static>,
        app_slug: &str,
    ) -> anyhow::Result<Option<CatalogEntry>> {
        if !is_toolkit_slug(app_slug) {
            return Ok(None);
        }
        let app_slug = toolkit_slug(app_slug);
        let response = self
            .request(reqwest::Method::GET, &format!("/toolkits/{app_slug}"))
            .send()
            .await
            .context("retrieving Composio toolkit")?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let toolkit: ToolkitItem = json(response).await?;
        if toolkit.slug.to_ascii_lowercase() != app_slug {
            return Ok(None);
        }
        Ok(offered_entry(toolkit))
    }
}

/// The charset a toolkit slug may use; anything else is not placed in a path.
fn is_toolkit_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '_')
}

/// The auth config a link flow should use among `configs`.
///
/// A custom config wins only when it is positively ours: enabled, not
/// Composio-managed, and OAuth2 or DCR OAuth (a pasted-token config is also
/// not managed, whatever its scheme is called). Two such configs resolve to the newest,
/// with a warning naming both, so list order never decides. Otherwise the
/// first enabled config that is not custom is used. A config whose
/// management is not stated counts as managed.
fn link_auth_config(app_slug: &str, configs: Vec<AuthConfigItem>) -> Option<AuthConfigItem> {
    let (custom, rest): (Vec<_>, Vec<_>) = configs
        .into_iter()
        .filter(|config| config.status.as_deref() != Some("DISABLED"))
        .partition(|config| config.is_composio_managed == Some(false));
    let mut ours: Vec<AuthConfigItem> = custom
        .into_iter()
        .filter(|config| {
            matches!(
                config.auth_scheme.as_deref(),
                Some(OAUTH2_SCHEME | DCR_OAUTH_SCHEME)
            )
        })
        .collect();
    // Newest first; the id breaks ties and stands in for a missing time.
    ours.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| b.id.cmp(&a.id))
    });
    if ours.len() > 1 {
        let ids: Vec<&str> = ours.iter().map(|config| config.id.as_str()).collect();
        tracing::warn!(
            app = app_slug,
            chosen = ids[0],
            configs = ?ids,
            "more than one custom OAuth auth config is enabled; using the newest"
        );
    }
    if let Some(config) = ours.into_iter().next() {
        return Some(config);
    }
    rest.into_iter().find(|config| {
        !config
            .auth_scheme
            .as_deref()
            .is_some_and(|scheme| token::TOKEN_SCHEMES.contains(&scheme))
    })
}

/// A toolkit the catalog offers: one with something to connect (not
/// `no_auth`) and at least one tool, that connects through auth Composio
/// manages (so connecting needs no OAuth client of ours), through OAuth with
/// dynamic client registration (an MCP server that registers its own
/// client), or with a token the person pastes (an API key or bearer token).
/// A sign-in wins when a toolkit offers one, so it is not a token form.
/// Entries carry Macro's slug for the app ([`macro_slug`]).
fn offered_entry(toolkit: ToolkitItem) -> Option<CatalogEntry> {
    if toolkit.no_auth || toolkit.meta.tools_count == Some(0) {
        return None;
    }
    let signs_in = !toolkit.composio_managed_auth_schemes.is_empty() || toolkit.has_dcr_scheme();
    let connects_with_token = !signs_in && toolkit.has_token_scheme();
    if !signs_in && !connects_with_token {
        return None;
    }
    Some(CatalogEntry {
        app_slug: macro_slug(&toolkit.slug),
        display_name: toolkit.name,
        description: toolkit
            .meta
            .description
            .filter(|description| !description.is_empty()),
        icon_url: toolkit.meta.logo.filter(|url| url.starts_with("https://")),
        categories: toolkit
            .meta
            .categories
            .into_iter()
            .filter_map(|category| category.name)
            .collect(),
        connects_with_token,
    })
}

/// The error code for any non-2xx Composio API answer.
const API_REFUSED_CODE: &str = "composio_api_refused";

/// The body of a successful response, or an error carrying the status.
async fn json<T: serde::de::DeserializeOwned>(response: reqwest::Response) -> anyhow::Result<T> {
    error_for_status(response)
        .await?
        .json()
        .await
        .context("decoding Composio response")
}

async fn error_for_status(response: reqwest::Response) -> anyhow::Result<reqwest::Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    // The body can echo account or request details, so only the status and a
    // fixed code reach errors and logs.
    anyhow::bail!("Composio API returned {status} ({API_REFUSED_CODE})");
}

// -- wire types ---------------------------------------------------------------

#[derive(Deserialize)]
struct Page<T> {
    items: Vec<T>,
    #[serde(default)]
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
struct AuthConfigItem {
    id: String,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    auth_scheme: Option<String>,
    /// False for a config holding our own OAuth app or a pasted token.
    #[serde(default)]
    is_composio_managed: Option<bool>,
    /// Kept as text: an unexpected format must not fail the listing.
    /// Composio's timestamps are ISO 8601, which sort as text.
    #[serde(default)]
    created_at: Option<String>,
}

#[derive(Deserialize)]
struct CreatedAuthConfig {
    auth_config: CreatedAuthConfigId,
}

#[derive(Deserialize)]
struct CreatedAuthConfigId {
    id: String,
}

#[derive(Deserialize)]
struct LinkResponse {
    redirect_url: String,
    connected_account_id: String,
}

#[derive(Deserialize)]
struct AccountItem {
    id: String,
    status: String,
    #[serde(default)]
    user_id: Option<String>,
    toolkit: AccountToolkit,
    #[serde(default)]
    created_at: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Deserialize)]
struct AccountToolkit {
    slug: String,
}

impl From<AccountItem> for PipedreamAccount {
    fn from(account: AccountItem) -> Self {
        let app_slug = macro_slug(&account.toolkit.slug);
        Self {
            id: account.id,
            external_user_id: account.user_id,
            // Composio names only the slug here; the display name the client
            // passes on completion takes precedence over it.
            app_name: app_slug.clone(),
            app_slug,
            healthy: account.status == ACTIVE_STATUS,
            created_at: account.created_at,
        }
    }
}

#[derive(Deserialize)]
struct ToolkitItem {
    slug: String,
    name: String,
    #[serde(default)]
    no_auth: bool,
    #[serde(default)]
    composio_managed_auth_schemes: Vec<String>,
    /// Every scheme the toolkit can connect with, managed or not. The
    /// listing names them here.
    #[serde(default)]
    auth_schemes: Vec<String>,
    /// The single-toolkit read names its schemes as the modes here.
    #[serde(default)]
    auth_config_details: Vec<ToolkitAuthMode>,
    #[serde(default)]
    meta: ToolkitMeta,
}

impl ToolkitItem {
    /// Every scheme the toolkit names, in its listing or its single read.
    fn schemes(&self) -> impl Iterator<Item = &str> {
        self.auth_schemes.iter().map(String::as_str).chain(
            self.auth_config_details
                .iter()
                .map(|details| details.mode.as_str()),
        )
    }

    /// Whether the toolkit connects by OAuth with dynamic client
    /// registration.
    fn has_dcr_scheme(&self) -> bool {
        self.schemes()
            .any(|scheme| scheme.eq_ignore_ascii_case(DCR_OAUTH_SCHEME))
    }

    /// Whether the toolkit can connect with a pasted API key or token.
    fn has_token_scheme(&self) -> bool {
        self.schemes().any(|scheme| {
            token::TOKEN_SCHEMES
                .iter()
                .any(|token| token.eq_ignore_ascii_case(scheme))
        })
    }
}

#[derive(Deserialize)]
struct ToolkitAuthMode {
    #[serde(default)]
    mode: String,
}

#[derive(Default, Deserialize)]
struct ToolkitMeta {
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    logo: Option<String>,
    #[serde(default)]
    categories: Vec<ToolkitCategory>,
    #[serde(default)]
    tools_count: Option<u32>,
}

#[derive(Deserialize)]
struct ToolkitCategory {
    #[serde(default)]
    name: Option<String>,
}
