//! The AI tool that starts a custom connection. A login is a secret only the
//! person may type, so the tool takes no secret at all: it stores the name,
//! hosts and login kind and answers the workspace path where the person
//! enters the login in their own session. What a tool returns reaches the
//! model, and over MCP an outside model.

#[cfg(test)]
mod test;

use std::sync::Arc;

use ai_toolset::{
    AsyncTool, AsyncToolCollection, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations,
    ToolCallError, ToolResult,
};
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::domain::models::{
    AuthKind, AuthSettings, ConnectionError, FieldGuide, NewConnection, ReadPath, WriteOperation,
};
use crate::domain::ports::ConnectionService;

/// What the tool needs.
pub struct CustomConnectionsToolContext<Service> {
    /// The connections service; its host stores no logins.
    pub service: Arc<Service>,
    /// The web app's origin, for a full link; `None` answers the path only.
    pub app_url: Option<String>,
}

impl<Service> Clone for CustomConnectionsToolContext<Service> {
    fn clone(&self) -> Self {
        Self {
            service: self.service.clone(),
            app_url: self.app_url.clone(),
        }
    }
}

/// Register the tool.
pub fn custom_connections_toolset<Service: ConnectionService>()
-> AsyncToolCollection<CustomConnectionsToolContext<Service>> {
    AsyncToolCollection::new()
        .add_tool::<CreateCustomConnection, CustomConnectionsToolContext<Service>>()
}

/// Start a connection to an outside API.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(
    title = "CreateCustomConnection",
    description = "Start a connection to an outside app the workspace has no built-in connection for, so code that runs on its own can call it with worker.fetch. First check ListConnections and the connectable apps: when the app can be connected with StartConnection, use that instead, because the person signs in on the app's own page. Use this only for an app with no built-in connection. Give the name, the one exact https hostname it calls (no IP addresses, no localhost), and how it logs in. For an OAuth login, `tokenUrl` is where it signs in, and it may be on another host than the one it calls, as many apps sign in on a separate host (such as `https://sso.example.com/oauth2/token` for `api.example.com`): that host is used only to sign in, never for calls, and the person is shown both hosts in full and confirms them. A `tokenUrl` has no login, port or query; never list the sign-in host in `hosts`. This tool never takes a password, code, key, client id or client secret: never ask the person to type one into this conversation. For each field the person must fill in, give `fields` in plain words a non-technical person follows: `label` in the app's own words (what its screen calls it), and `instructions` that say where to click and what to copy, such as \"In Arive, open Settings, then Integrations, copy the code labeled Client Secret, and paste it here.\" Do not use words like API key, token, endpoint, webhook or header in labels or instructions unless the app's own screen uses them. `helpUrl` may link a help page on one of the app's hosts; no other links. Give `testPath`, a harmless read-only path on the first host (such as the current user or account) that answers success when the login works, so the person can test it. Propose exactly what the code needs, and nothing more: `reads`, each a path template the code reads with GET (such as `/loans/{id}` or `/v2/parties/roles/loan-originator/brokers/{brokerId}/conditions`, one `{name}` per varying part) and a plain `description` such as \"Look up a loan's conditions\"; and `changes`, each a method (POST, PUT, PATCH or DELETE), a path template, a plain `description` such as \"Mark a loan condition cleared\", and `reachesPeople`: true when it texts, emails, calls or messages anyone (be honest: such a change is never run; texting and messaging people from a custom connection is not available). Descriptions are read by a non-technical person: no technical words (API key, token, endpoint, webhook, header, base URL, path, method names). The person confirms each read and change on the page and can untick any; the code can only call what they confirmed, and query parameters naming a person (phone, email, to) or an action (action, op, method, command, send, trigger, event) are refused. It returns a link where the person enters the login and tests it themselves. A team owner or admin can always do this; where the workspace lets every member make connections, any member can, and an owner or admin still confirms what it may read and change before anyone uses it. After they say it is saved, list the connection's id in the worker's manifest `customConnections`; where ListCustomConnections is offered, the AI can then also use it with CallCustomConnection."
)]
pub struct CreateCustomConnection {
    /// A short name, such as "Lender API".
    pub name: String,
    /// The exact hostname calls go to, such as ["api.example.com"]: exactly
    /// one. A separate OAuth sign-in host goes in `tokenUrl`, not here.
    pub hosts: Vec<String>,
    /// How it logs in: bearer, header, basic, oauth_password or
    /// oauth_client_credentials.
    pub auth_kind: AuthKind,
    /// For a `header` login: the header's name, such as "X-Api-Key".
    #[serde(default)]
    pub header_name: Option<String>,
    /// For an OAuth login: the https URL tokens come from, on the host calls
    /// go to or on a separate sign-in host, which is used only to sign in
    /// and is shown to the person. No login, port or query.
    #[serde(default)]
    pub token_url: Option<String>,
    /// For an OAuth login: the scope to ask for, when the API wants one.
    #[serde(default)]
    pub scope: Option<String>,
    /// What the code reads: path templates read with GET, each with a plain
    /// description.
    #[serde(default)]
    pub reads: Vec<ReadPath>,
    /// The changes the code makes: method, path template, plain
    /// description, and whether it reaches people.
    #[serde(default)]
    pub changes: Vec<WriteOperation>,
    /// For each field the person fills in: the app's own label, where to
    /// find it, and an optional help page on one of the hosts.
    #[serde(default)]
    pub fields: Vec<FieldGuide>,
    /// A harmless read-only path on the first host that answers success
    /// when the login works, for "Test the connection".
    #[serde(default)]
    pub test_path: Option<String>,
}

/// Where the person enters the login.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateCustomConnectionResponse {
    /// The connection's id, for a worker's manifest `customConnections`.
    pub connection_id: Uuid,
    /// Opens the page where the person types the login.
    pub setup_link: String,
    /// What to tell the person.
    pub instructions: String,
}

const SETUP_INSTRUCTIONS: &str = "Give the person the link. They open it while signed in, see where what they enter is sent, confirm what it may read and change, follow the steps shown for each field, and can test the connection there; what they enter is stored encrypted and never shown again, to them or to you. Do not ask them to paste any part of it into this conversation. Once they say it is saved, the connection can be used.";

impl ToolAnnotated for CreateCustomConnection {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::additive("Create custom connection");
}

fn tool_error(error: ConnectionError) -> ToolCallError {
    let description = match &error {
        ConnectionError::Internal(_) => {
            "The connection could not be saved right now. Try again shortly.".to_owned()
        }
        other => other.to_string(),
    };
    ToolCallError {
        description,
        internal_error: anyhow::Error::new(error),
    }
}

#[async_trait]
impl<Service: ConnectionService> AsyncTool<CustomConnectionsToolContext<Service>>
    for CreateCustomConnection
{
    type Output = CreateCustomConnectionResponse;

    async fn call(
        &self,
        context: ServiceContext<CustomConnectionsToolContext<Service>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let created = context
            .service
            .create(
                &request.user_id,
                NewConnection {
                    name: self.name.clone(),
                    hosts: self.hosts.clone(),
                    auth: AuthSettings {
                        kind: self.auth_kind,
                        header_name: self.header_name.clone(),
                        token_url: self.token_url.clone(),
                        scope: self.scope.clone(),
                    },
                    read_paths: self.reads.clone(),
                    operations: self.changes.clone(),
                    field_guides: self.fields.clone(),
                    test_path: self.test_path.clone(),
                },
                None,
            )
            .await
            .map_err(tool_error)?;
        let setup_link = match &context.app_url {
            Some(origin) => format!("{}{}", origin.trim_end_matches('/'), created.secrets_path),
            None => created.secrets_path.clone(),
        };
        Ok(CreateCustomConnectionResponse {
            connection_id: created.connection.id,
            setup_link,
            instructions: SETUP_INSTRUCTIONS.to_owned(),
        })
    }
}

/// Register the tools that list and call a team's connections. Offered only
/// where custom connections are for every member (`CUSTOM_CONNECTIONS_FOR_ALL`)
/// and the process installed the calls ([`crate::domain::ai_use::install`]).
pub fn custom_connection_use_toolset() -> AsyncToolCollection<CustomConnectionUseToolContext> {
    AsyncToolCollection::new()
        .add_tool::<ListCustomConnections, CustomConnectionUseToolContext>()
        .add_tool::<CallCustomConnection, CustomConnectionUseToolContext>()
}

/// The use tools' context: nothing, as they reach the process's installed
/// connection use ([`crate::domain::ai_use::installed`]).
#[derive(Debug, Clone, Copy, Default)]
pub struct CustomConnectionUseToolContext;

/// Told on a host that makes no calls through custom connections.
const NOT_HERE: &str = "Custom connections cannot be used here.";

fn not_here() -> ToolCallError {
    ToolCallError {
        description: NOT_HERE.to_owned(),
        internal_error: anyhow::anyhow!("custom connection use not wired"),
    }
}

/// List the team's custom connections the AI can use.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(
    title = "ListCustomConnections",
    description = "List the team's custom connections: outside apps the team connected with its own login (an app with no built-in connection, such as a lender's or a loan system's API). Everyone on the team can use each one listed, under the login stored on it. Each shows its id, name and host, what it may read (`reads`: path templates read with GET) and what it may change (`changes`: method, path template and what it does). Call it before CallCustomConnection. A connection appears once a person entered its login and an owner or admin confirmed what it may do; ListConnections shows connected apps instead."
)]
pub struct ListCustomConnections {}

/// The team's usable connections.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListCustomConnectionsResponse {
    /// The connections.
    pub connections: Vec<crate::domain::ai_use::UsableConnection>,
}

impl ToolAnnotated for ListCustomConnections {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::read_only("List custom connections");
}

#[async_trait]
impl AsyncTool<CustomConnectionUseToolContext> for ListCustomConnections {
    type Output = ListCustomConnectionsResponse;

    async fn call(
        &self,
        _context: ServiceContext<CustomConnectionUseToolContext>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let uses = crate::domain::ai_use::installed().ok_or_else(not_here)?;
        let connections = uses.usable(&request.user_id).await.map_err(tool_error)?;
        Ok(ListCustomConnectionsResponse { connections })
    }
}

/// Make one call through a team's custom connection.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(
    title = "CallCustomConnection",
    description = "Make one call through one of the team's custom connections (see ListCustomConnections), under the login stored on it. Only what the connection lists runs: a GET (or HEAD) to one of its `reads`, or one of its `changes` with exactly its method and path template, with each `{name}` filled with one value. Give the path only (such as `/loans/123/conditions`), never a full URL. A change runs only after the person approves it on a card; a read runs at once. A change that names a person to reach (an email address, a phone number) or sends a message is not available here. The answer is the status and the body (JSON when the app answers JSON), cut when very long."
)]
pub struct CallCustomConnection {
    /// The connection's id, from ListCustomConnections.
    pub connection_id: Uuid,
    /// GET when omitted; POST, PUT, PATCH or DELETE only for a listed change.
    #[serde(default)]
    pub method: Option<crate::domain::models::FetchMethod>,
    /// The path on the connection's host, starting with `/`.
    pub path: String,
    /// Query parameters, as name to text, number or boolean.
    #[serde(default)]
    pub query: Option<serde_json::Map<String, serde_json::Value>>,
    /// For a change: the JSON body to send.
    #[serde(default)]
    pub body: Option<serde_json::Value>,
}

impl ToolAnnotated for CallCustomConnection {
    // It reaches an outside app and may change or remove data there, so
    // every call is an outside action (`ai_toolset::outside`).
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::destructive("Call custom connection").with_open_world();
}

fn use_error(error: crate::domain::ai_use::UseError) -> ToolCallError {
    use crate::domain::ai_use::UseError;
    let description = match &error {
        UseError::Connection(ConnectionError::Internal(_)) => {
            "The connection could not be reached right now. Try again shortly.".to_owned()
        }
        UseError::Fetch(crate::domain::models::FetchError::Internal) => {
            "The call could not be made right now. Try again shortly.".to_owned()
        }
        other => other.to_string(),
    };
    ToolCallError {
        description,
        internal_error: anyhow::Error::new(error),
    }
}

#[async_trait]
impl AsyncTool<CustomConnectionUseToolContext> for CallCustomConnection {
    type Output = crate::domain::ai_use::CallAnswer;

    async fn call(
        &self,
        _context: ServiceContext<CustomConnectionUseToolContext>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let uses = crate::domain::ai_use::installed().ok_or_else(not_here)?;
        uses.call(
            &request.user_id,
            crate::domain::models::FetchRequest {
                connection: self.connection_id,
                method: self.method,
                path: self.path.clone(),
                host: None,
                query: self.query.clone(),
                headers: None,
                body: self.body.clone(),
            },
        )
        .await
        .map_err(use_error)
    }
}
