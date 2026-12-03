//! A running execution's route to the session agent's connected apps.
//!
//! A program reaches the same apps and custom MCP servers the session's
//! agent was given, through the harness's credential-stamping egress: the
//! sandbox never sees a token. The program spends the one account its
//! execution was approved for, and only while that execution runs in the
//! turn it was started for.

use agent_session::domain::model::AgentSessionId;
use ai_toolset::actor::ToolActor;
use async_trait::async_trait;
use entity_access::domain::models::{EditAccessLevel, EntityAccessReceipt};
use macro_user_id::user_id::MacroUserIdStr;
use mcp_client::inbound::toolset::{ConnectMcpServer, ConnectMcpServerResponse};
use pipedream_mcp::domain::service::discovery::DiscoveryRequest;
use pipedream_mcp::inbound::toolset::DiscoverConnectorsResponse;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use utoipa::ToSchema;

use code_execution::domain::{changes, deletes};

use super::{CodeModeError, ExecutionId, ExecutionStatus, ExecutionStore, ExecutionTurns};

#[cfg(test)]
mod test;

/// Which store a connected app comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum ConnectedAppKind {
    /// An app connected through Macro Connect or Pipedream, keyed by its slug.
    App,
    /// A custom MCP server the owner added by URL, keyed by a digest of the URL.
    Custom,
}

/// Names one connected app: the key is its slug or its URL digest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectedAppRef {
    /// Which store the app comes from.
    pub kind: ConnectedAppKind,
    /// The app's slug, or its custom server key.
    pub key: String,
}

/// A connected app the session's agent may use.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectedApp {
    /// Which store the app comes from.
    pub kind: ConnectedAppKind,
    /// The app's slug, or its custom server key.
    pub key: String,
    /// Display name, e.g. `Slack` or the owner's name for a custom server.
    pub name: String,
}

/// One tool a connected app serves.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectedTool {
    /// The tool's name on its server.
    pub name: String,
    /// What the server says the tool does.
    pub description: Option<String>,
    /// JSON Schema for the tool's arguments.
    #[schema(value_type = Object)]
    pub input_schema: serde_json::Value,
}

/// One tool found by a search across the agent's connected apps.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectedToolMatch {
    /// The app serving the tool.
    pub app: ConnectedApp,
    /// The tool.
    pub tool: ConnectedTool,
}

/// The best matches across the agent's connected apps, and the apps whose
/// tools could not be listed, which the search did not cover.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectedToolSearch {
    /// At most [`MAX_TOOL_MATCHES`] tools, best first.
    pub matches: Vec<ConnectedToolMatch>,
    /// Apps whose tools could not be listed.
    pub unsearched: Vec<ConnectedApp>,
}

/// Most tools one search returns.
pub const MAX_TOOL_MATCHES: usize = 20;

/// Call one tool of a connected app.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CallConnectedTool {
    /// The tool's name on its server.
    pub tool: String,
    /// The tool's arguments, matching its input schema.
    #[serde(default)]
    #[schema(value_type = Object)]
    pub arguments: serde_json::Map<String, serde_json::Value>,
}

/// A connected tool's answer: MCP's `CallToolResult`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectedToolResult {
    /// The tool failed, or could not run; `content` says why.
    pub is_error: bool,
    /// MCP content blocks, e.g. `{type: "text", text}`.
    #[schema(value_type = Vec<Object>)]
    pub content: Vec<serde_json::Value>,
    /// Structured output, for tools that declare an output schema.
    #[schema(value_type = Option<Object>)]
    pub structured_content: Option<serde_json::Value>,
}

/// What a program's delete is called on the owner's card. It starts with
/// `Delete`, so `agent_egress`'s rule never lets a standing approval cover
/// it.
pub const PROGRAM_DELETE_TOOL: &str = "DeleteFromProgram";

/// What a program's changes are called on the owner's Ask first card: one
/// card for the whole program, keyed by its source in its turn
/// (`code_execution::domain::changes`).
pub const PROGRAM_CHANGE_TOOL: &str = "ChangeFromProgram";

/// A delete or change a session's program is about to send, as the
/// bootstrap saw it (`code_execution`'s `askFirst`): the SDK operation, and
/// the request.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProgramDelete {
    /// The SDK operation, `service.operation`, e.g. `storage.deleteDocument`.
    pub operation: String,
    /// The request's HTTP method.
    pub method: String,
    /// The request's path.
    pub path: String,
    /// The request's JSON body, when it has one.
    #[serde(default)]
    #[schema(value_type = Option<Object>)]
    pub body: Option<serde_json::Value>,
}

/// Whether a program may send its delete or change now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum ProgramDeleteAnswer {
    /// The owner approved this exact delete in this turn, or the request
    /// neither deletes nor changes anything. Covers this request only.
    Approved,
    /// This program's changes may go: the owner approved this program in
    /// this turn, or is not asked (Ask first off, or a turn whose program
    /// was already approved as a whole). Covers the rest of this run's
    /// changes, never its deletes.
    ProgramApproved,
    /// Not sent: `message` is what the program is told (waiting for the
    /// owner's card, declined, or the turn ended).
    NotApproved {
        /// Says why, and what to do next.
        message: String,
    },
}

/// What a program hears when nothing here can ask the owner.
const CANNOT_ASK: &str =
    "This delete needs the owner's approval, which can't be asked for here; nothing was deleted.";

/// What a program hears when nothing here can ask the owner about a change.
const CANNOT_CHANGE: &str =
    "This change needs the owner's approval, which can't be asked for here; nothing was changed.";

/// The accounts a session's turn can act as.
#[derive(Clone, Debug)]
pub struct SessionAccounts {
    /// The session owner.
    pub owner: MacroUserIdStr<'static>,
    /// The person behind the running turn; `None` for a system turn.
    pub requester: Option<MacroUserIdStr<'static>>,
}

/// A running execution's admitted use: the account its calls spend.
#[derive(Clone, Debug)]
pub struct ConnectedAppUse {
    /// The execution's session.
    pub session: AgentSessionId,
    /// The account choice the execution was approved for.
    pub acting_as: ToolActor,
    /// That choice resolved against the current turn.
    pub user: MacroUserIdStr<'static>,
    /// When the execution is stopped at the latest; a call waiting for the
    /// owner's approval gives up before then. `None` on an older record.
    pub deadline: Option<chrono::DateTime<chrono::Utc>>,
}

/// The session agent's connected apps, reached through the harness egress.
#[async_trait]
pub trait ConnectedAppTools: Send + Sync + 'static {
    /// The accounts the session's current turn can act as.
    async fn accounts(&self, session: AgentSessionId) -> Result<SessionAccounts, CodeModeError>;
    /// The apps the session's agent was given, without contacting any of them.
    async fn apps(&self, usage: &ConnectedAppUse) -> Result<Vec<ConnectedApp>, CodeModeError>;
    /// The tools `app` serves.
    async fn tools(
        &self,
        usage: &ConnectedAppUse,
        app: &ConnectedAppRef,
    ) -> Result<Vec<ConnectedTool>, CodeModeError>;
    /// Call one of `app`'s tools as the execution's account. In a turn
    /// somebody other than the owner prompted, a call spending the owner's
    /// access waits for the owner to approve it.
    async fn call(
        &self,
        usage: &ConnectedAppUse,
        app: &ConnectedAppRef,
        call: CallConnectedTool,
    ) -> Result<ConnectedToolResult, CodeModeError>;
    /// Search the connectable app catalog, or inspect one app's tools and
    /// connection status: what the `DiscoverConnectors` tool does.
    async fn discover(
        &self,
        usage: &ConnectedAppUse,
        request: DiscoveryRequest,
    ) -> Result<DiscoverConnectorsResponse, CodeModeError>;
    /// Add a custom MCP server to the account's connections: what the
    /// `ConnectMcpServer` tool does.
    async fn add_server(
        &self,
        usage: &ConnectedAppUse,
        server: ConnectMcpServer,
    ) -> Result<ConnectMcpServerResponse, CodeModeError>;
    /// Ask the session owner about `delete`, which deletes: a card for that
    /// exact call, answered at once. Refuses unless an adapter can ask.
    async fn ask_to_delete(
        &self,
        _usage: &ConnectedAppUse,
        _delete: &ProgramDelete,
        _arguments: serde_json::Value,
    ) -> Result<ProgramDeleteAnswer, CodeModeError> {
        Ok(ProgramDeleteAnswer::NotApproved {
            message: CANNOT_ASK.to_owned(),
        })
    }
    /// Ask the session owner, when their Ask first applies, about the
    /// program whose `change` this is: one card for the program
    /// (`arguments` name it), answered at once. `ProgramApproved` when the
    /// owner is not asked. A `QueryDatabase`-style request whose SQL only
    /// reads is `Approved` for itself. Refuses unless an adapter can ask.
    async fn ask_to_change(
        &self,
        _usage: &ConnectedAppUse,
        _change: &ProgramDelete,
        _arguments: serde_json::Value,
    ) -> Result<ProgramDeleteAnswer, CodeModeError> {
        Ok(ProgramDeleteAnswer::NotApproved {
            message: CANNOT_CHANGE.to_owned(),
        })
    }
}

/// Admits a running execution's connected-app requests.
#[derive(Clone)]
pub struct ConnectedAppService {
    store: Arc<dyn ExecutionStore>,
    turns: Arc<dyn ExecutionTurns>,
    tools: Arc<dyn ConnectedAppTools>,
}

impl ConnectedAppService {
    /// Bind the execution records, shared turn state and the egress adapter.
    pub fn new(
        store: Arc<dyn ExecutionStore>,
        turns: Arc<dyn ExecutionTurns>,
        tools: Arc<dyn ConnectedAppTools>,
    ) -> Self {
        Self {
            store,
            turns,
            tools,
        }
    }

    /// Admit only a running execution of the session's current turn, so a
    /// finished program, a replayed one or another turn cannot spend it, and
    /// only a caller holding the account that execution was approved to act
    /// as: its credential names that account, and nobody else's may spend it.
    async fn admit(
        &self,
        access: &EntityAccessReceipt<EditAccessLevel>,
        caller: &MacroUserIdStr<'static>,
        execution: ExecutionId,
    ) -> Result<ConnectedAppUse, CodeModeError> {
        self.admit_with_source(access, caller, execution)
            .await
            .map(|(usage, _)| usage)
    }

    /// [`Self::admit`], with the admitted execution's program source.
    async fn admit_with_source(
        &self,
        access: &EntityAccessReceipt<EditAccessLevel>,
        caller: &MacroUserIdStr<'static>,
        execution: ExecutionId,
    ) -> Result<(ConnectedAppUse, String), CodeModeError> {
        let session =
            super::reviews::session_id(access.entity().entity_type, &access.entity().entity_id)?;
        if access.acting_user_id() != Some(caller) {
            return Err(CodeModeError::Forbidden);
        }
        let record = self.store.get(session, execution).await?;
        let active = self.turns.active(session).await?;
        let (Some(acting_as), Some(turn)) = (record.acting_as, record.turn_id) else {
            return Err(CodeModeError::Forbidden);
        };
        if record.status != ExecutionStatus::Running || active != Some(turn) {
            return Err(CodeModeError::Forbidden);
        }

        let accounts = self.tools.accounts(session).await?;
        let user = acting_as
            .resolve(&accounts.owner, accounts.requester.as_ref())
            .map_err(|_| CodeModeError::Forbidden)?;
        if user != caller {
            return Err(CodeModeError::Forbidden);
        }
        Ok((
            ConnectedAppUse {
                session,
                acting_as,
                user: caller.clone(),
                deadline: record.deadline,
            },
            record.source,
        ))
    }

    /// The apps the session's agent was given.
    pub async fn apps(
        &self,
        access: &EntityAccessReceipt<EditAccessLevel>,
        caller: &MacroUserIdStr<'static>,
        execution: ExecutionId,
    ) -> Result<Vec<ConnectedApp>, CodeModeError> {
        let usage = self.admit(access, caller, execution).await?;
        self.tools.apps(&usage).await
    }

    /// The tools one of those apps serves.
    pub async fn tools(
        &self,
        access: &EntityAccessReceipt<EditAccessLevel>,
        caller: &MacroUserIdStr<'static>,
        execution: ExecutionId,
        app: ConnectedAppRef,
    ) -> Result<Vec<ConnectedTool>, CodeModeError> {
        let usage = self.admit(access, caller, execution).await?;
        self.tools.tools(&usage, &app).await
    }

    /// Call one of an app's tools.
    pub async fn call(
        &self,
        access: &EntityAccessReceipt<EditAccessLevel>,
        caller: &MacroUserIdStr<'static>,
        execution: ExecutionId,
        app: ConnectedAppRef,
        call: CallConnectedTool,
    ) -> Result<ConnectedToolResult, CodeModeError> {
        let usage = self.admit(access, caller, execution).await?;
        self.tools.call(&usage, &app, call).await
    }

    /// Search or inspect connectable apps.
    pub async fn discover(
        &self,
        access: &EntityAccessReceipt<EditAccessLevel>,
        caller: &MacroUserIdStr<'static>,
        execution: ExecutionId,
        request: DiscoveryRequest,
    ) -> Result<DiscoverConnectorsResponse, CodeModeError> {
        let usage = self.admit(access, caller, execution).await?;
        self.tools.discover(&usage, request).await
    }

    /// Add a custom MCP server to the account's connections.
    pub async fn add_server(
        &self,
        access: &EntityAccessReceipt<EditAccessLevel>,
        caller: &MacroUserIdStr<'static>,
        execution: ExecutionId,
        server: ConnectMcpServer,
    ) -> Result<ConnectMcpServerResponse, CodeModeError> {
        let usage = self.admit(access, caller, execution).await?;
        self.tools.add_server(&usage, server).await
    }

    /// Whether a running execution's program may send `delete` now. The
    /// request is checked against the SDK catalog here, whatever the
    /// bootstrap decided: one that deletes asks the owner about that exact
    /// call; one that changes something asks, when the owner's Ask first
    /// applies, about the whole program (`PROGRAM_CHANGE_TOOL`); anything
    /// else is approved, and one the catalog doesn't know is refused.
    pub async fn ask_to_delete(
        &self,
        access: &EntityAccessReceipt<EditAccessLevel>,
        caller: &MacroUserIdStr<'static>,
        execution: ExecutionId,
        delete: ProgramDelete,
    ) -> Result<ProgramDeleteAnswer, CodeModeError> {
        let (usage, source) = self.admit_with_source(access, caller, execution).await?;
        let operation = code_execution::domain::operations()
            .get(&delete.operation)
            .filter(|operation| {
                operation.method == delete.method && path_matches(&operation.path, &delete.path)
            })
            .ok_or_else(|| CodeModeError::Invalid("unknown SDK operation".into()))?;
        let deleting = deletes::delete_rule(&delete.operation, operation)
            .is_some_and(|rule| deletes::deletes_request(rule, delete.body.as_ref()));
        if !deleting {
            if !changes::asks_first(&delete.operation, operation)
                || !changes::changes_request(&delete.operation, delete.body.as_ref())
            {
                return Ok(ProgramDeleteAnswer::Approved);
            }
            // In plain words first: the program's first change, then the
            // program itself. The card covers the program's every change.
            let mut arguments = serde_json::Map::new();
            arguments.insert("first_change".into(), operation.label.clone().into());
            arguments.insert("program".into(), source.into());
            return self
                .tools
                .ask_to_change(&usage, &delete, serde_json::Value::Object(arguments))
                .await;
        }
        let mut arguments = serde_json::Map::new();
        arguments.insert("action".into(), operation.label.clone().into());
        arguments.insert("path".into(), delete.path.clone().into());
        if let Some(sql) = delete
            .body
            .as_ref()
            .and_then(|body| body.get("sql"))
            .and_then(serde_json::Value::as_str)
        {
            arguments.insert("sql".into(), sql.into());
        }
        arguments.insert(
            "body".into(),
            delete.body.clone().unwrap_or(serde_json::Value::Null),
        );
        self.tools
            .ask_to_delete(&usage, &delete, serde_json::Value::Object(arguments))
            .await
    }

    /// Find tools across every app the agent was given by keywords matched
    /// against tool names and descriptions, ranked the way `SearchTools`
    /// ranks: by how many terms match. An app whose tools cannot be listed
    /// is reported, not fatal.
    pub async fn search_tools(
        &self,
        access: &EntityAccessReceipt<EditAccessLevel>,
        caller: &MacroUserIdStr<'static>,
        execution: ExecutionId,
        query: &str,
    ) -> Result<ConnectedToolSearch, CodeModeError> {
        let usage = self.admit(access, caller, execution).await?;
        let apps = self.tools.apps(&usage).await?;
        let listings = futures::future::join_all(apps.iter().map(|app| {
            let reference = ConnectedAppRef {
                kind: app.kind,
                key: app.key.clone(),
            };
            let usage = &usage;
            async move { self.tools.tools(usage, &reference).await }
        }))
        .await;

        let mut catalog = Vec::new();
        let mut unsearched = Vec::new();
        for (app, listing) in apps.into_iter().zip(listings) {
            match listing {
                Ok(tools) => catalog.extend(tools.into_iter().map(|tool| ConnectedToolMatch {
                    app: app.clone(),
                    tool,
                })),
                Err(error) => {
                    tracing::warn!(?error, app = %app.key, "could not list a connected app's tools");
                    unsearched.push(app);
                }
            }
        }
        let matches = ai_toolset::tool_search::rank(&catalog, query, |found| {
            (
                found.tool.name.as_str(),
                found.tool.description.as_deref().unwrap_or_default(),
            )
        })
        .into_iter()
        .take(MAX_TOOL_MATCHES)
        .cloned()
        .collect();
        Ok(ConnectedToolSearch {
            matches,
            unsearched,
        })
    }
}

/// Whether `path` ends with a path the template `/documents/{document_id}`
/// describes: the same segments, any one segment where it names a parameter.
fn path_matches(template: &str, path: &str) -> bool {
    let template: Vec<&str> = template.trim_end_matches('/').split('/').collect();
    let path: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    path.len() >= template.len()
        && template
            .iter()
            .rev()
            .zip(path.iter().rev())
            .all(|(expected, actual)| {
                if expected.starts_with('{') && expected.ends_with('}') {
                    !actual.is_empty()
                } else {
                    expected == actual
                }
            })
}
