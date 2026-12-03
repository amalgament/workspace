//! Product analytics for the agent connections (native MCP servers and
//! Pipedream apps) users connect and disconnect.
//!
//! Recorded server-side so every surface that connects an app (onboarding,
//! settings, the agent chat, mobile) is counted the same way. Sent through
//! the server capture path ([`ServerAnalytics`]), so it needs only
//! `POSTHOG_CAPTURE_API_KEY` and never turns on flagged features. The person
//! is the web app's opaque id with their team as the `team` group; the
//! connection's own label is never sent.

#[cfg(test)]
mod test;

use macro_user_id::user_id::MacroUserIdStr;
use mcp_client::domain::models::McpServerRecord;
use serde::Serialize;

use crate::server_analytics::{ServerAnalytics, Subject, exceptions::scrub, properties_map};

/// Whether a connection was made or removed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IntegrationChange {
    /// The user finished a connect flow: OAuth for a native MCP server, or
    /// Pipedream Connect for an app. Re-authorizing an app that is already
    /// connected finishes another flow and is recorded again, so count
    /// distinct (person, provider) pairs for connected apps.
    Connected,
    /// The user removed a connected app.
    Disconnected,
}

impl IntegrationChange {
    fn event_name(self) -> &'static str {
        match self {
            Self::Connected => "integration_connected",
            Self::Disconnected => "integration_disconnected",
        }
    }
}

/// One app a user connected or removed.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct IntegrationEvent {
    /// The app: a Pipedream app slug (`linear`, `stripe`, `granola`, ...) or
    /// the host of a native MCP server (`mcp.notion.com`). The same product
    /// can appear both ways; `connection_type` tells them apart.
    provider: String,
    /// How the app is connected: `pipedream` or `mcp_server`.
    connection_type: &'static str,
}

impl IntegrationEvent {
    /// An app connected through Pipedream Connect.
    pub fn pipedream(app_slug: &str) -> Self {
        Self {
            provider: scrub(app_slug),
            connection_type: "pipedream",
        }
    }

    /// A native MCP server the user removed, or `None` when it never
    /// finished OAuth. A server counts as connected when OAuth completes, so
    /// only an authenticated one counts as disconnected.
    pub fn removed_mcp_server(record: &McpServerRecord) -> Option<Self> {
        record
            .credentials
            .as_ref()
            .map(|_| Self::mcp_server(&record.url))
    }

    /// A native MCP server, identified by its host only: paths and queries
    /// of user-added server URLs can carry tokens.
    pub fn mcp_server(server_url: &str) -> Self {
        let provider = url::Url::parse(server_url)
            .ok()
            .and_then(|url| url.host_str().map(scrub))
            .unwrap_or_else(|| "unknown".to_owned());
        Self {
            provider,
            connection_type: "mcp_server",
        }
    }
}

/// Records integration changes to PostHog, or nothing when server capture is
/// off.
#[derive(Clone)]
pub struct IntegrationAnalytics {
    analytics: ServerAnalytics,
}

impl IntegrationAnalytics {
    /// Integration events through the process's server capture.
    pub fn new(analytics: ServerAnalytics) -> Self {
        if !analytics.is_enabled() {
            tracing::info!("POSTHOG_CAPTURE_API_KEY unset; integration analytics disabled");
        }
        Self { analytics }
    }

    /// Queues `change` without waiting, so analytics never delays or fails
    /// the connect or disconnect request.
    pub fn record(
        &self,
        user_id: MacroUserIdStr<'static>,
        change: IntegrationChange,
        event: IntegrationEvent,
    ) {
        self.analytics.capture(
            Subject::User(user_id),
            change.event_name(),
            properties_map(&event),
        );
    }
}
