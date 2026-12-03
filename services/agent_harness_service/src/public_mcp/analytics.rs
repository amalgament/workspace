//! Server-side product analytics for MCP traffic.
//!
//! Events use PostHog's MCP analytics schema (`$mcp_initialize`,
//! `$mcp_tools_list`, `$mcp_tool_call`, `$mcp_*` properties), so PostHog's MCP
//! dashboards and its client ("harness") bucketing read them without custom
//! insights. Tool arguments and results are never recorded: only the tool
//! name, outcome, and timing. Events go through the harness's shared
//! [`ServerAnalytics`], which identifies the person the way the web app does
//! and adds their team.

#[cfg(test)]
mod test;

use std::time::Duration;

use ai_toolset::ToolCaller;
use macro_user_id::user_id::MacroUserIdStr;
use mcp_auth_proxy::inbound::middleware::McpAuthMethod;
use serde::Serialize;
use serde_json::{Map, Value};

use crate::public_mcp::agent_actions;
use crate::server_analytics::{ServerAnalytics, Subject};

/// Name the server advertises in `initialize`, recorded on every event.
pub const SERVER_NAME: &str = "macro-tools";

/// Longest header value recorded. User agents are the longest signal clients
/// send; anything past this is noise.
const MAX_HEADER_LEN: usize = 256;

/// Fixed distinct id for requests that never authenticated.
const ANONYMOUS_ID: &str = "mcp:anonymous";

/// What an MCP HTTP request says about the client that sent it.
///
/// The server runs stateless, so a tool call carries no `clientInfo`; these
/// headers, and the name the OAuth client registered under, are what
/// identify the client on every call.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
pub struct McpClientSignals {
    #[serde(
        rename = "$mcp_client_user_agent",
        skip_serializing_if = "Option::is_none"
    )]
    user_agent: Option<String>,
    /// Anthropic's surfaces (Claude.ai, Claude Code, Cowork) name themselves
    /// here; PostHog's harness bucketing reads it first.
    #[serde(rename = "$mcp_vendor_client", skip_serializing_if = "Option::is_none")]
    vendor_client: Option<String>,
    #[serde(
        rename = "$mcp_protocol_version",
        skip_serializing_if = "Option::is_none"
    )]
    protocol_version: Option<String>,
    #[serde(rename = "$mcp_auth_method", skip_serializing_if = "Option::is_none")]
    auth_method: Option<&'static str>,
    /// Who the credential says is calling: `agent`, `oauth_client` or
    /// `api_key`.
    #[serde(rename = "mcp_caller", skip_serializing_if = "Option::is_none")]
    caller: Option<&'static str>,
    /// The name the OAuth client registered under. Sent as
    /// `$mcp_client_name` on calls that carry no `clientInfo`.
    #[serde(skip)]
    registered_client_name: Option<String>,
}

impl McpClientSignals {
    /// Reads the client signals from the HTTP request behind an MCP message.
    pub fn from_request_parts(parts: Option<&http::request::Parts>) -> Self {
        let Some(parts) = parts else {
            return Self::default();
        };
        let header = |name: &str| {
            parts
                .headers
                .get(name)
                .and_then(|value| value.to_str().ok())
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(|value| value.chars().take(MAX_HEADER_LEN).collect())
        };
        let caller = parts.extensions.get::<ToolCaller>();
        Self {
            user_agent: header("user-agent"),
            vendor_client: header("x-anthropic-client"),
            protocol_version: header("mcp-protocol-version"),
            auth_method: parts
                .extensions
                .get::<McpAuthMethod>()
                .map(|method| method.as_str()),
            caller: caller.map(|caller| match caller {
                ToolCaller::Agent(_) => "agent",
                ToolCaller::McpClient { .. } => "oauth_client",
                ToolCaller::ApiKey => "api_key",
            }),
            registered_client_name: match caller {
                Some(ToolCaller::McpClient { name: Some(name) }) => {
                    Some(name.chars().take(MAX_HEADER_LEN).collect())
                }
                _ => None,
            },
        }
    }
}

/// How a tool call ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ToolCallOutcome {
    /// The tool ran and returned a result.
    Success,
    /// The request named no registered tool, or its arguments were missing or
    /// did not match the tool's schema.
    InvalidRequest,
    /// The tool ran and reported an error to the model.
    ToolError,
    /// Agent actions refused the call before it ran; the text is one of
    /// `agent_actions`' fixed refusals.
    Refused(&'static str),
}

impl ToolCallOutcome {
    /// PostHog's `$mcp_error_type` bucket. Tool errors carry no reliable
    /// cause, so they leave the bucket unset rather than guess one.
    fn error_type(self) -> Option<&'static str> {
        match self {
            Self::Success | Self::ToolError => None,
            Self::InvalidRequest => Some("validation"),
            Self::Refused(_) => Some("refused"),
        }
    }

    /// Our own fixed error class, set on every failed call.
    fn error_class(self) -> Option<&'static str> {
        match self {
            Self::Success => None,
            Self::InvalidRequest => Some("invalid_request"),
            Self::ToolError => Some("tool_error"),
            Self::Refused(_) => Some("refused"),
        }
    }

    fn refusal_reason(self) -> Option<&'static str> {
        match self {
            Self::Refused(text) => Some(refusal_reason(text)),
            _ => None,
        }
    }
}

/// A short reason for one of `agent_actions`' refusal texts.
fn refusal_reason(text: &str) -> &'static str {
    [
        (agent_actions::RATE_LIMITED, "rate_limited"),
        (agent_actions::BLOCKED_TEXT, "blocked_tool"),
        (agent_actions::NO_CREDIT, "no_credit"),
        (agent_actions::LIMIT_REACHED, "spending_limit"),
        (agent_actions::NOT_MEMBER, "not_member"),
        (agent_actions::PAUSED, "paused"),
        (agent_actions::NOT_CHARGED_YET, "not_charged_yet"),
        (agent_actions::STAFF_LIMIT_REACHED, "staff_limit"),
        (agent_actions::SUPPORT_NO_BUDGET, "support_no_budget"),
        (
            agent_actions::CONFIRM_DELETE_IN_WORKSPACE,
            "confirm_in_workspace",
        ),
        (super::held_deletes::HELD_FOR_APPROVAL, "held_for_approval"),
    ]
    .into_iter()
    .find_map(|(known, reason)| (known == text).then_some(reason))
    .unwrap_or("other")
}

/// Why a request to the MCP transport was refused before it authenticated.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuthFailure {
    /// No bearer token (also every client's first, discovery request).
    MissingToken,
    /// The token did not validate.
    InvalidToken,
    /// A credential this endpoint never accepts.
    Forbidden,
}

impl AuthFailure {
    fn reason(self) -> &'static str {
        match self {
            Self::MissingToken => "missing_token",
            Self::InvalidToken => "invalid_token",
            Self::Forbidden => "forbidden",
        }
    }
}

/// One MCP request worth recording.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum McpAnalyticsEvent {
    /// A client opened an MCP session.
    Initialize {
        /// `clientInfo.name`, e.g. `claude-ai`, `openai-mcp`, `cursor-vscode`.
        client_name: String,
        /// `clientInfo.version`.
        client_version: String,
        /// The protocol version the client asked for.
        protocol_version: String,
    },
    /// A client listed the tools.
    ToolsList {
        /// How many tools it was offered.
        tool_count: usize,
    },
    /// A client called a tool.
    ToolCall {
        /// The registered tool name, e.g. `ContentSearch`.
        tool_name: String,
        /// How the call ended.
        outcome: ToolCallOutcome,
        /// Wall-clock time spent handling the call.
        duration: Duration,
    },
}

impl McpAnalyticsEvent {
    fn name(&self) -> &'static str {
        match self {
            Self::Initialize { .. } => "$mcp_initialize",
            Self::ToolsList { .. } => "$mcp_tools_list",
            Self::ToolCall { .. } => "$mcp_tool_call",
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
enum EventSpecificProperties<'a> {
    Initialize {
        #[serde(rename = "$mcp_client_name")]
        client_name: &'a str,
        #[serde(rename = "$mcp_client_version")]
        client_version: &'a str,
        #[serde(rename = "$mcp_protocol_version")]
        protocol_version: &'a str,
    },
    ToolsList {
        #[serde(rename = "$mcp_client_name", skip_serializing_if = "Option::is_none")]
        client_name: Option<&'a str>,
        #[serde(rename = "$mcp_tool_count")]
        tool_count: usize,
    },
    ToolCall {
        #[serde(rename = "$mcp_client_name", skip_serializing_if = "Option::is_none")]
        client_name: Option<&'a str>,
        #[serde(rename = "$mcp_tool_name")]
        tool_name: &'a str,
        #[serde(rename = "$mcp_is_error")]
        is_error: bool,
        #[serde(rename = "$mcp_error_type", skip_serializing_if = "Option::is_none")]
        error_type: Option<&'static str>,
        #[serde(rename = "mcp_error_class", skip_serializing_if = "Option::is_none")]
        error_class: Option<&'static str>,
        #[serde(rename = "mcp_refusal_reason", skip_serializing_if = "Option::is_none")]
        refusal_reason: Option<&'static str>,
        #[serde(rename = "$mcp_duration_ms")]
        duration_ms: u64,
    },
}

#[derive(Debug, Serialize)]
struct EventProperties<'a> {
    // Flattened first so the request header's protocol version cannot
    // override the one `initialize` negotiated: serde keeps the last key.
    #[serde(flatten)]
    client: &'a McpClientSignals,
    #[serde(flatten)]
    event: EventSpecificProperties<'a>,
    #[serde(rename = "$mcp_server_name")]
    server_name: &'static str,
    #[serde(rename = "$mcp_server_version")]
    server_version: &'static str,
}

impl<'a> EventProperties<'a> {
    fn new(event: &'a McpAnalyticsEvent, client: &'a McpClientSignals) -> Self {
        let registered_client_name = client.registered_client_name.as_deref();
        let event = match event {
            McpAnalyticsEvent::Initialize {
                client_name,
                client_version,
                protocol_version,
            } => EventSpecificProperties::Initialize {
                client_name,
                client_version,
                protocol_version,
            },
            McpAnalyticsEvent::ToolsList { tool_count } => EventSpecificProperties::ToolsList {
                client_name: registered_client_name,
                tool_count: *tool_count,
            },
            McpAnalyticsEvent::ToolCall {
                tool_name,
                outcome,
                duration,
            } => EventSpecificProperties::ToolCall {
                client_name: registered_client_name,
                tool_name,
                is_error: *outcome != ToolCallOutcome::Success,
                error_type: outcome.error_type(),
                error_class: outcome.error_class(),
                refusal_reason: outcome.refusal_reason(),
                duration_ms: u64::try_from(duration.as_millis()).unwrap_or(u64::MAX),
            },
        };
        Self {
            client,
            event,
            server_name: SERVER_NAME,
            server_version: env!("CARGO_PKG_VERSION"),
        }
    }

    fn into_map(self) -> Map<String, Value> {
        match serde_json::to_value(self) {
            Ok(Value::Object(properties)) => properties,
            _ => Map::new(),
        }
    }
}

/// Records MCP product analytics through the shared [`ServerAnalytics`].
#[derive(Clone)]
pub struct McpAnalytics {
    analytics: ServerAnalytics,
}

impl McpAnalytics {
    /// Analytics that records nothing.
    #[cfg(test)]
    pub fn disabled() -> Self {
        Self::new(ServerAnalytics::disabled())
    }

    /// MCP analytics over the harness's shared capture.
    pub fn new(analytics: ServerAnalytics) -> Self {
        Self { analytics }
    }

    /// Records `event` for `user_id` in the background, so analytics never
    /// delays or fails an MCP response.
    pub fn record(
        &self,
        user_id: MacroUserIdStr<'static>,
        client: McpClientSignals,
        event: McpAnalyticsEvent,
    ) {
        if !self.analytics.is_enabled() {
            return;
        }
        let properties = EventProperties::new(&event, &client).into_map();
        self.analytics
            .capture(Subject::User(user_id), event.name(), properties);
    }

    /// Records a request refused before it authenticated. There is no person
    /// to attribute it to, so it goes under a fixed anonymous id.
    pub fn record_auth_failure(&self, failure: AuthFailure, user_agent: Option<&str>) {
        if !self.analytics.is_enabled() {
            return;
        }
        let mut properties = Map::new();
        properties.insert(
            "$mcp_auth_failure_reason".to_owned(),
            failure.reason().into(),
        );
        if let Some(user_agent) = user_agent {
            properties.insert(
                "$mcp_client_user_agent".to_owned(),
                user_agent
                    .chars()
                    .take(MAX_HEADER_LEN)
                    .collect::<String>()
                    .into(),
            );
        }
        properties.insert("$mcp_server_name".to_owned(), SERVER_NAME.into());
        self.analytics.capture(
            Subject::Anonymous(ANONYMOUS_ID),
            "$mcp_auth_failed",
            properties,
        );
    }
}

/// Observes the MCP transport's responses and records each refused,
/// unauthenticated request as `$mcp_auth_failed`. Layered around the routes
/// the bearer middleware guards; OAuth and discovery routes are skipped.
pub async fn observe_auth_failures(
    axum::extract::State(analytics): axum::extract::State<McpAnalytics>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let path = request.uri().path().to_owned();
    let user_agent = request
        .headers()
        .get(http::header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let response = next.run(request).await;
    if is_transport_path(&path)
        && let Some(failure) = auth_failure(&response)
    {
        analytics.record_auth_failure(failure, user_agent.as_deref());
    }
    response
}

/// The MCP transport, not the OAuth broker or discovery documents.
fn is_transport_path(path: &str) -> bool {
    !path.starts_with("/.well-known")
        && !path.starts_with("/oauth")
        && !["/authorize", "/token", "/register", "/revoke"]
            .iter()
            .any(|route| path.ends_with(route))
}

/// What a response says about authentication, if it refused the request.
fn auth_failure(response: &axum::response::Response) -> Option<AuthFailure> {
    match response.status() {
        http::StatusCode::UNAUTHORIZED => {
            let invalid = response
                .headers()
                .get(http::header::WWW_AUTHENTICATE)
                .and_then(|value| value.to_str().ok())
                .is_some_and(|value| value.contains("invalid_token"));
            Some(if invalid {
                AuthFailure::InvalidToken
            } else {
                AuthFailure::MissingToken
            })
        }
        http::StatusCode::FORBIDDEN => Some(AuthFailure::Forbidden),
        _ => None,
    }
}
