//! Adding custom MCP servers to a user's connections.
//!
//! The settings dialog and the `ConnectMcpServer` AI tool both add servers
//! through here, so a server added either way is the same row.

use crate::domain::models::{MacroUserIdStr, McpServerRecord, is_public};
use crate::domain::ports::McpServerStore;
use public_http::PublicHttp;
use std::net::IpAddr;
use std::sync::Arc;
use url::{Host, Url};

#[cfg(test)]
mod test;

/// Why a server could not be added.
#[derive(Debug, thiserror::Error)]
pub enum AddServerError {
    /// The URL is not an absolute `http` or `https` URL. The message never
    /// repeats the URL: some servers carry a key in it, and errors are
    /// logged.
    #[error("the server address is not an http(s) URL")]
    InvalidUrl(String),
    /// An agent named a destination it may not add: not `https`, or not on
    /// the public internet.
    #[error("the server address is not a public https URL")]
    NonPublicDestination(String),
    /// The server name is empty.
    #[error("the server name is empty")]
    EmptyName,
    /// The store failed.
    #[error(transparent)]
    Store(anyhow::Error),
}

/// Who is adding a server, which decides the destinations allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddedBy {
    /// The user, by URL in settings.
    User,
    /// An agent acting for the user. The backend later connects to the URL,
    /// so an agent may only add public `https` destinations: a prompt must
    /// not be able to aim Macro at loopback, private or link-local hosts.
    Agent,
}

/// A server added by [`ServerDirectory::add`].
#[derive(Debug)]
pub enum AddedServer {
    /// The user had no server at this URL; it is stored now, without
    /// credentials.
    New(McpServerRecord),
    /// The user already had this URL, so the stored row is left untouched.
    Existing(McpServerRecord),
}

impl AddedServer {
    /// The stored row.
    pub fn record(&self) -> &McpServerRecord {
        match self {
            Self::New(record) | Self::Existing(record) => record,
        }
    }
}

/// A user's custom MCP servers.
pub struct ServerDirectory<Store> {
    store: Arc<Store>,
    http: PublicHttp,
}

impl<Store> Clone for ServerDirectory<Store> {
    fn clone(&self) -> Self {
        Self {
            store: self.store.clone(),
            http: self.http,
        }
    }
}

impl<Store> ServerDirectory<Store>
where
    Store: McpServerStore,
    anyhow::Error: From<Store::Err>,
{
    /// A directory over `store`.
    pub fn new(store: Arc<Store>) -> Self {
        Self {
            store,
            http: PublicHttp::for_environment(),
        }
    }

    /// The same directory with another address policy (tests against local
    /// servers).
    pub fn with_http(mut self, http: PublicHttp) -> Self {
        self.http = http;
        self
    }

    /// Add `url` to `user_id`'s servers under `server_name`, without
    /// credentials; the user signs in afterwards through OAuth. A server the
    /// user adds is on at once. One an agent adds stays off until the user
    /// turns it on, which they do on the page the agent hands them (it shows
    /// the exact URL): an agent may add an outside system only with the
    /// person's own click.
    ///
    /// A URL the user already has is returned as stored. Saving over it
    /// would wipe the grant it holds.
    // The URL is never recorded: some servers (Zapier's older per-person
    // addresses among them) carry a key in it.
    #[tracing::instrument(skip(self, url), fields(%user_id, ?added_by), err)]
    pub async fn add(
        &self,
        user_id: MacroUserIdStr<'static>,
        url: &str,
        server_name: &str,
        added_by: AddedBy,
    ) -> Result<AddedServer, AddServerError> {
        let url = url.trim();
        let server_name = server_name.trim();
        let parsed = match Url::parse(url) {
            Ok(parsed) if matches!(parsed.scheme(), "http" | "https") => parsed,
            _ => return Err(AddServerError::InvalidUrl(url.to_owned())),
        };
        if added_by == AddedBy::Agent && !is_public_https(&parsed) {
            return Err(AddServerError::NonPublicDestination(url.to_owned()));
        }
        // Outside local, whoever adds it: https to a host that resolves only
        // to public addresses. Every later request checks again as it
        // connects (the clients are built with the same policy).
        if self.http == PublicHttp::PublicOnly
            && (parsed.scheme() != "https" || public_http::check_url(&parsed).await.is_err())
        {
            return Err(AddServerError::NonPublicDestination(url.to_owned()));
        }
        if server_name.is_empty() {
            return Err(AddServerError::EmptyName);
        }

        if let Some(existing) = self
            .store
            .load(&user_id, url)
            .await
            .map_err(|error| AddServerError::Store(error.into()))?
        {
            return Ok(AddedServer::Existing(existing));
        }

        let record = McpServerRecord {
            user_id,
            url: url.to_owned(),
            server_name: server_name.to_owned(),
            credentials: None,
            enabled: added_by == AddedBy::User,
        };
        self.store
            .save(&record)
            .await
            .map_err(|error| AddServerError::Store(error.into()))?;
        Ok(AddedServer::New(record))
    }
}

/// Whether `url` is `https` to a host on the public internet.
///
/// Hostnames are judged by name only: `localhost` and `.localhost`,
/// `.local` and `.internal` names are refused, while a public-looking name
/// is not resolved here.
fn is_public_https(url: &Url) -> bool {
    if url.scheme() != "https" {
        return false;
    }
    match url.host() {
        Some(Host::Domain(domain)) => {
            let domain = domain.trim_end_matches('.').to_ascii_lowercase();
            !(domain == "localhost"
                || domain.ends_with(".localhost")
                || domain.ends_with(".local")
                || domain.ends_with(".internal"))
        }
        Some(Host::Ipv4(address)) => is_public(IpAddr::V4(address)),
        Some(Host::Ipv6(address)) => is_public(IpAddr::V6(address)),
        None => false,
    }
}
