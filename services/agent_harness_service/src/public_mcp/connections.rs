//! Connected apps over the public MCP (owner decision 2026-11-19:
//! "anything you can do inside the workspace you can do from here").
//!
//! `DescribeConnection` lists the apps the caller can use (their own and the
//! ones teammates shared with them), for one app a page of its actions (name
//! and one-line description, filtered by `query`), and for one `action` its
//! input schema. `ReadConnection` runs one action that only reads;
//! `CallConnection` runs any other. Both run as the authenticated caller and
//! nobody else:
//!
//! - The connection is the caller's own, or one shared with them under the
//!   sharing rules (`pipedream_mcp::domain::service::sharing`): a view-only
//!   share runs only actions the provider marks read-only, every share is
//!   held to its limits, and each use through a share is recorded. Another
//!   person's private connection is never reachable: it is not in either
//!   list, so it reads as not connected.
//! - `ReadConnection` runs only an action the provider marks read-only whose
//!   name does not look like a send, a delete or a payment ([`is_outward`]),
//!   and is annotated read-only. `CallConnection` is annotated destructive
//!   and open-world, so the MCP client's own tool approval is the person's
//!   confirmation, and it runs on call (owner decision 2026-11-20).
//!   An action named like a delete never runs from here: deletes always ask
//!   the person, and a stateless MCP server cannot ask mid-call (the
//!   transport refuses a client's answer to a server request).
//! - A call passes the do-not-contact gate (`crate::contact_gate`) and the
//!   outside-action meter (`ai_toolset::outside`), which charges the caller,
//!   prices the app, leaves staff unbilled and refuses a caller out of
//!   credit, before anything is sent.
//! - Tokens never leave the server: the provider holds the grants and only
//!   the action's result comes back, cut to [`MAX_RESULT_CHARS`].
//! - Every call logs one audit line (app, action, own or shared, how it
//!   ended), never its arguments or result.

#[cfg(test)]
mod test;

use std::sync::Arc;

use async_trait::async_trait;
use macro_user_id::user_id::MacroUserIdStr;
use pipedream_mcp::domain::models::{PipedreamConnection, ShareMode, UseOutcome};
use pipedream_mcp::domain::ports::{
    ActionMetadata, AppToolAnswer, ConnectedAppProxy, McpConnection, ProxyPurpose,
};
use pipedream_mcp::domain::service::sharing::{ConnectionUse, ShareGate, UseGrant, UseRefusal};
use rmcp::model::{CallToolResult, ContentBlock, Tool, ToolAnnotations};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;

use super::analytics::ToolCallOutcome;

/// Runs one connected app's action that only reads.
pub const READ_CONNECTION: &str = "ReadConnection";
/// Runs one connected app's action that sends, changes or pays.
pub const CALL_CONNECTION: &str = "CallConnection";
/// Lists connected apps, or one app's actions.
pub const DESCRIBE_CONNECTION: &str = "DescribeConnection";

/// The longest result returned whole: the cap the agent loop puts on a tool
/// result (`agent::tool_result_limit::MAX_RESULT_CHARS`), which is Claude
/// Code's own limit on an MCP tool's output.
pub const MAX_RESULT_CHARS: usize = 80_000;

/// The longest app or action name accepted.
const MAX_NAME_CHARS: usize = 200;

/// Most actions one description lists.
const MAX_ACTIONS: usize = 500;

/// Most actions one page of a listing names.
const ACTIONS_PER_PAGE: usize = 100;

/// Most characters one page of a listing spends on its actions, so a page
/// stays well under a client's tool-result limit whatever the names are.
const MAX_PAGE_CHARS: usize = 12_000;

/// Longest one-line description a listing repeats.
const MAX_SUMMARY_CHARS: usize = 100;

/// Action-name words that delete or pay; an action named with one is
/// outward whatever the provider says (owner rule: Delete/Remove names wait).
const OUTWARD_WORDS: [&str; 14] = [
    "DELETE", "REMOVE", "TRASH", "DESTROY", "PURGE", "ERASE", "PAY", "PAYMENT", "PAYOUT", "CHARGE",
    "REFUND", "TRANSFER", "PURCHASE", "PUBLISH",
];

/// Action-name words that delete; an action named with one never runs over
/// MCP, since deletes always ask the person first.
const DELETE_WORDS: [&str; 6] = ["DELETE", "REMOVE", "TRASH", "DESTROY", "PURGE", "ERASE"];

/// The account key of the caller's own connection.
pub const OWN_ACCOUNT: &str = "own";

/// How a teammate is named when their name is unknown.
const A_TEAMMATE: &str = "a teammate";

/// Told to the client when a check could not be made; nothing ran.
const UNAVAILABLE: &str =
    "Nothing was sent: your connections could not be checked right now. Try again shortly.";

/// Told to the client when the provider fails. The action may have run
/// before the failure, so it says to check rather than retry blindly.
const PROVIDER_FAILED: &str = "The app did not answer this action, so it may or may not have run. Check before trying it again.";

/// Told to the client when the meter cannot answer.
const METER_PAUSED: &str = ai_toolset::outside::PAUSED;

fn not_connected(app: &str) -> String {
    format!(
        "Nothing was sent: {app} is not connected for you. DescribeConnection lists the apps you \
         can use; StartConnection connects one."
    )
}

/// `ReadConnection`'s arguments.
#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(
    title = "ReadConnection",
    description = "Run one read-only action of a connected app (HubSpot, Gmail, Slack, Notion and others) as the signed-in person, on their own connection or one a teammate shared with them, and return the app's answer. Only actions that read: one that sends, posts, changes, deletes or pays is refused here and goes to CallConnection. Call DescribeConnection with app to list its actions (add query to filter them), then DescribeConnection with app and action for that action's input schema; pass the action's exact name and arguments matching its schema. Each action in an outside app is charged to the person's workspace credits."
)]
pub struct ReadConnectionArgs {
    /// The app's slug, as DescribeConnection lists it (for example hubspot).
    pub app: String,
    /// The action's exact name, as DescribeConnection lists it.
    pub action: String,
    /// The action's arguments, matching its input schema.
    #[serde(default)]
    pub arguments: Option<serde_json::Map<String, Value>>,
    /// Which account to use, as DescribeConnection (without app) lists it:
    /// "own", or a teammate's share. Omit for your own, else the first
    /// share.
    #[serde(default)]
    pub account: Option<String>,
}

/// `CallConnection`'s arguments.
#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(
    title = "CallConnection",
    description = "Run one action of a connected app (HubSpot, Gmail, Slack, Notion and others) that sends, posts, creates, changes or pays, as the signed-in person, on their own connection or one a teammate shared with them. It runs as soon as it is called, so call it only for what the person asked for; for actions that only read, use ReadConnection. Call DescribeConnection with app to list its actions (add query to filter them), then DescribeConnection with app and action for that action's input schema; pass the action's exact name and arguments matching its schema. Actions that delete are refused here: the person deletes in the app itself. A teammate's view-only share runs no action that changes anything. Each action in an outside app is charged to the person's workspace credits."
)]
pub struct CallConnectionArgs {
    /// The app's slug, as DescribeConnection lists it (for example hubspot).
    pub app: String,
    /// The action's exact name, as DescribeConnection lists it.
    pub action: String,
    /// The action's arguments, matching its input schema.
    #[serde(default)]
    pub arguments: Option<serde_json::Map<String, Value>>,
    /// Which account to use, as DescribeConnection (without app) lists it:
    /// "own", or a teammate's share. Omit for your own, else the first
    /// share.
    #[serde(default)]
    pub account: Option<String>,
}

/// `DescribeConnection`'s arguments.
#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(
    title = "DescribeConnection",
    description = "Without app: list every account the signed-in person can use from here, app by app: their own and each teammate's share, with whose it is, its mode (read_only or read_write) and its account key for ReadConnection and CallConnection. With app: list that app's actions by name with a one-line description, a page at a time (query filters them by words in the name or description; offset continues a page). With app and action: that one action's full description and input schema, for CallConnection. Runs no action."
)]
pub struct DescribeConnectionArgs {
    /// The app's slug; omit to list the apps.
    #[serde(default)]
    pub app: Option<String>,
    /// Only actions whose name or description contains these words (case
    /// insensitive; every word must appear).
    #[serde(default)]
    pub query: Option<String>,
    /// One action's exact name: returns its full description and input
    /// schema instead of the list.
    #[serde(default)]
    pub action: Option<String>,
    /// Where the list continues, as the previous page's next_offset gave it.
    #[serde(default)]
    pub offset: Option<usize>,
}

/// What `DescribeConnection` asks of one app.
#[derive(Debug, Default, Clone, Copy)]
pub struct ActionLookup<'a> {
    /// Words every listed action's name or description contains.
    pub query: Option<&'a str>,
    /// One action's exact name, for its schema.
    pub action: Option<&'a str>,
    /// How many matching actions to skip.
    pub offset: usize,
}

/// One action an app offers.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DescribedAction {
    /// Its exact name, for CallConnection.
    pub name: String,
    /// What it does, as the app describes it.
    pub description: String,
    /// The JSON Schema its arguments follow.
    pub input_schema: Value,
}

/// The provider behind the connections, as a seam for tests.
#[async_trait]
pub trait ConnectionBackend: Send + Sync {
    /// The actions `connection`'s app offers.
    async fn actions(
        &self,
        connection: &PipedreamConnection,
    ) -> anyhow::Result<Vec<DescribedAction>>;
    /// Whether the provider marks `action` read-only; `None` when it does
    /// not say, which counts as a write.
    async fn read_only(&self, app: &str, action: &str) -> Option<bool>;
    /// Run `action` on `connection`'s account.
    async fn execute(
        &self,
        connection: &PipedreamConnection,
        action: &str,
        arguments: &Value,
        purpose: ProxyPurpose,
    ) -> anyhow::Result<AppToolAnswer>;
}

/// [`ConnectionBackend`] over the deployment's connections provider.
pub struct ProviderBackend<P>(pub Arc<P>);

#[async_trait]
impl<P> ConnectionBackend for ProviderBackend<P>
where
    P: McpConnection + ConnectedAppProxy + ActionMetadata,
{
    async fn actions(
        &self,
        connection: &PipedreamConnection,
    ) -> anyhow::Result<Vec<DescribedAction>> {
        let listed = tokio::time::timeout(std::time::Duration::from_secs(30), async {
            let client = self.0.connect(connection).await?;
            let tools = client.list_all_tools().await;
            let _ = client.cancel().await;
            anyhow::Ok(tools?)
        })
        .await
        .map_err(|_| anyhow::anyhow!("listing the app's actions timed out"))??;
        Ok(listed
            .into_iter()
            .take(MAX_ACTIONS)
            .map(|tool| DescribedAction {
                name: tool.name.into_owned(),
                description: tool
                    .description
                    .map(|description| description.into_owned())
                    .unwrap_or_default(),
                input_schema: Value::Object((*tool.input_schema).clone()),
            })
            .collect())
    }

    async fn read_only(&self, app: &str, action: &str) -> Option<bool> {
        self.0
            .read_only(app, action)
            .await
            .inspect_err(|error| tracing::warn!(error = ?error, "action metadata unavailable"))
            .ok()
            .flatten()
    }

    async fn execute(
        &self,
        connection: &PipedreamConnection,
        action: &str,
        arguments: &Value,
        purpose: ProxyPurpose,
    ) -> anyhow::Result<AppToolAnswer> {
        self.0
            .execute_tool(connection, action, arguments, purpose)
            .await
    }
}

/// The gates installed process-wide in production (do-not-contact and the
/// outside-action meter), as a seam for tests.
#[async_trait]
pub trait ConnectionGates: Send + Sync {
    /// Do-not-contact for `tool` (`<app>:<action>`).
    async fn check_send(
        &self,
        user: &MacroUserIdStr<'static>,
        tool: &str,
        arguments: &Value,
    ) -> Result<(), String>;
    /// Admit `tool` for `user` on the outside-action meter.
    async fn admit(
        &self,
        user: &MacroUserIdStr<'static>,
        tool: &str,
    ) -> Result<ai_toolset::outside::OutsideGate, ()>;
    /// Settle a charge the meter made.
    async fn finish(
        &self,
        user: &MacroUserIdStr<'static>,
        charge: ai_toolset::outside::OutsideCharge,
        succeeded: bool,
    );
}

/// Teammates' display names, so a listing names whose account a share runs
/// on without showing their email. Object-safe (`async_trait`): held as
/// `Arc<dyn PeopleNames>` and faked in tests.
#[async_trait]
pub trait PeopleNames: Send + Sync {
    /// Display names of `people`, by their user id; anyone unknown is left
    /// out.
    async fn names(&self, people: &[MacroUserIdStr<'static>]) -> HashMap<String, String>;
}

/// [`PeopleNames`] from the users' profiles.
pub struct ProfileNames(pub sqlx::PgPool);

#[async_trait]
impl PeopleNames for ProfileNames {
    async fn names(&self, people: &[MacroUserIdStr<'static>]) -> HashMap<String, String> {
        if people.is_empty() {
            return HashMap::new();
        }
        let ids: Vec<String> = people
            .iter()
            .map(|person| person.as_ref().to_owned())
            .collect();
        match macro_db_client::user::get_user_name::get_user_names(&self.0, &ids).await {
            Ok(rows) => rows
                .into_iter()
                .filter_map(|row| {
                    let name = [row.first_name, row.last_name]
                        .into_iter()
                        .flatten()
                        .map(|part| part.trim().to_owned())
                        .filter(|part| !part.is_empty())
                        .collect::<Vec<_>>()
                        .join(" ");
                    (!name.is_empty()).then_some((row.id, name))
                })
                .collect(),
            Err(error) => {
                tracing::warn!(error = ?error, "could not read teammates' names");
                HashMap::new()
            }
        }
    }
}

/// The process's own gates: the CRM do-not-contact gate chat's connectors
/// and session egress pass, and the outside-action meter they share.
pub struct ProcessGates;

#[async_trait]
impl ConnectionGates for ProcessGates {
    async fn check_send(
        &self,
        user: &MacroUserIdStr<'static>,
        tool: &str,
        arguments: &Value,
    ) -> Result<(), String> {
        crate::contact_gate::check(user, tool, arguments).await
    }

    async fn admit(
        &self,
        user: &MacroUserIdStr<'static>,
        tool: &str,
    ) -> Result<ai_toolset::outside::OutsideGate, ()> {
        // With outside actions off (no meter installed) nothing is metered,
        // here or anywhere else.
        match ai_toolset::outside::meter() {
            // A person is driving an MCP client: attended.
            Some(meter) => {
                // The gate is not handed the call's arguments, so it cannot
                // be known to be self-only: it needs a past purchase.
                meter
                    .admit(
                        user,
                        tool,
                        ai_toolset::outside::CallOrigin::Person,
                        ai_toolset::outside::Reach::Others,
                    )
                    .await
            }
            None => Ok(ai_toolset::outside::OutsideGate::Run { charge: None }),
        }
    }

    async fn finish(
        &self,
        user: &MacroUserIdStr<'static>,
        charge: ai_toolset::outside::OutsideCharge,
        succeeded: bool,
    ) {
        if let Some(meter) = ai_toolset::outside::meter() {
            meter.finish(user, charge, succeeded).await;
        }
    }
}

/// Support roles where the platform cannot be asked: every answer is an
/// error, so sharing refuses (fails closed) and only own connections work.
pub struct UnknownSupportRoles;

#[async_trait]
impl pipedream_mcp::domain::ports::SupportRoles for UnknownSupportRoles {
    async fn is_support(&self, _user: &MacroUserIdStr<'static>) -> anyhow::Result<bool> {
        anyhow::bail!("support roles cannot be checked without the authentication service")
    }
}

/// Whether the provider's say plus the action's name make a call outward:
/// anything not marked read-only, or named like a send, a delete or a
/// payment.
pub fn is_outward(app: &str, action: &str, read_only: Option<bool>) -> bool {
    read_only != Some(true)
        || crm::domain::dnd::outside::looks_like_send(&format!("{app}:{action}"))
        || action
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| {
                OUTWARD_WORDS
                    .iter()
                    .any(|mark| word.eq_ignore_ascii_case(mark))
            })
}

/// Whether `action`'s name says it deletes something.
pub fn names_a_delete(action: &str) -> bool {
    action
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| {
            DELETE_WORDS
                .iter()
                .any(|mark| word.eq_ignore_ascii_case(mark))
        })
}

/// One run tool's call.
#[derive(Clone, Copy)]
struct Call<'a> {
    through: Through,
    app: &'a str,
    action: &'a str,
    account: Option<&'a str>,
    arguments: &'a Value,
}

/// How a listing names a share's mode.
fn mode_name(mode: ShareMode) -> &'static str {
    match mode {
        ShareMode::ReadOnly => "read_only",
        ShareMode::ReadWrite => "read_write",
        // Never listed to a person: these reach routine runs only.
        ShareMode::RoutineDrafts => "routine_drafts",
    }
}

/// Which tool a call came through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Through {
    /// `ReadConnection`: reads only.
    Read,
    /// `CallConnection`: anything but a delete.
    Act,
}

/// What the provider counts the call as.
fn purpose(tool: &str, read_only: Option<bool>) -> ProxyPurpose {
    if crm::domain::dnd::outside::looks_like_send(tool) {
        ProxyPurpose::Send
    } else if read_only == Some(true) {
        ProxyPurpose::Metadata
    } else {
        ProxyPurpose::Write
    }
}

/// Which connection a call reaches, before anything is reserved.
enum Access {
    Own(PipedreamConnection),
    Shared {
        connection: PipedreamConnection,
        mode: ShareMode,
    },
}

impl Access {
    fn connection(&self) -> &PipedreamConnection {
        match self {
            Self::Own(connection) | Self::Shared { connection, .. } => connection,
        }
    }

    fn via(&self) -> &'static str {
        match self {
            Self::Own(_) => "own",
            Self::Shared { .. } => "shared",
        }
    }
}

/// How one call ended, for its audit line and analytics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ended {
    Ran,
    Failed,
    Refused,
}

impl Ended {
    fn as_str(self) -> &'static str {
        match self {
            Self::Ran => "ran",
            Self::Failed => "failed",
            Self::Refused => "refused",
        }
    }
}

/// Connected apps for public MCP clients.
pub struct McpConnections {
    sharing: Arc<dyn ShareGate>,
    backend: Arc<dyn ConnectionBackend>,
    gates: Arc<dyn ConnectionGates>,
    names: Arc<dyn PeopleNames>,
}

impl McpConnections {
    pub fn new(
        sharing: Arc<dyn ShareGate>,
        backend: Arc<dyn ConnectionBackend>,
        gates: Arc<dyn ConnectionGates>,
        names: Arc<dyn PeopleNames>,
    ) -> Self {
        Self {
            sharing,
            backend,
            gates,
            names,
        }
    }

    /// Whether `name` is one of these tools.
    pub fn serves(name: &str) -> bool {
        name == READ_CONNECTION || name == CALL_CONNECTION || name == DESCRIBE_CONNECTION
    }

    /// The tools' definitions for `tools/list`.
    pub fn definitions() -> Vec<Tool> {
        vec![
            definition::<ReadConnectionArgs>(
                READ_CONNECTION,
                ToolAnnotations::with_title("Read from a connected app")
                    .read_only(true)
                    .destructive(false)
                    .idempotent(true)
                    .open_world(true),
            ),
            definition::<CallConnectionArgs>(
                CALL_CONNECTION,
                ToolAnnotations::with_title("Run a connected app's action")
                    .read_only(false)
                    .destructive(true)
                    .idempotent(false)
                    .open_world(true),
            ),
            definition::<DescribeConnectionArgs>(
                DESCRIBE_CONNECTION,
                ToolAnnotations::with_title("Describe connected apps")
                    .read_only(true)
                    .destructive(false)
                    .idempotent(true)
                    .open_world(true),
            ),
        ]
    }

    /// Run one of these tools for `caller`.
    pub async fn call_tool(
        &self,
        caller: &MacroUserIdStr<'static>,
        name: &str,
        arguments: Value,
    ) -> (ToolCallOutcome, Result<CallToolResult, rmcp::ErrorData>) {
        if name == DESCRIBE_CONNECTION {
            let args: DescribeConnectionArgs = match serde_json::from_value(arguments) {
                Ok(args) => args,
                Err(error) => return invalid(error),
            };
            let lookup = ActionLookup {
                query: args.query.as_deref(),
                action: args.action.as_deref(),
                offset: args.offset.unwrap_or_default(),
            };
            return match self.describe(caller, args.app.as_deref(), lookup).await {
                Ok(value) => (ToolCallOutcome::Success, Ok(capped(value))),
                Err(text) => tool_error(text),
            };
        }
        let (tool, args) = if name == READ_CONNECTION {
            match serde_json::from_value::<ReadConnectionArgs>(arguments) {
                Ok(args) => (
                    Through::Read,
                    (args.app, args.action, args.arguments, args.account),
                ),
                Err(error) => return invalid(error),
            }
        } else {
            match serde_json::from_value::<CallConnectionArgs>(arguments) {
                Ok(args) => (
                    Through::Act,
                    (args.app, args.action, args.arguments, args.account),
                ),
                Err(error) => return invalid(error),
            }
        };
        let (app, action, arguments, account) = args;
        let arguments = Value::Object(arguments.unwrap_or_default());
        let call = Call {
            through: tool,
            app: &app,
            action: &action,
            account: account.as_deref(),
            arguments: &arguments,
        };
        match self.call(caller, call).await {
            Ok(value) => (ToolCallOutcome::Success, Ok(capped(value))),
            Err(text) => tool_error(text),
        }
    }

    /// The apps `caller` can use, or one app's actions.
    async fn describe(
        &self,
        caller: &MacroUserIdStr<'static>,
        app: Option<&str>,
        lookup: ActionLookup<'_>,
    ) -> Result<Value, String> {
        let Some(app) = app else {
            return self.apps(caller).await;
        };
        check_name(app)?;
        if let Some(action) = lookup.action {
            check_name(action)?;
        }
        let access = self.access(caller, app, None).await?;
        let actions = self
            .backend
            .actions(access.connection())
            .await
            .map_err(|error| {
                tracing::warn!(error = ?error, app, "could not list a connected app's actions");
                "The app's actions could not be listed right now. Try again shortly.".to_owned()
            })?;
        let mut described = json!({
            "app": app,
            "name": access.connection().server_name,
            "via": access.via(),
            "view_only": matches!(access, Access::Shared { mode: ShareMode::ReadOnly, .. }),
        });
        let found = match lookup.action {
            Some(name) => action_schema(&actions, name)?,
            None => action_page(&actions, lookup.query, lookup.offset),
        };
        if let (Value::Object(described), Value::Object(found)) = (&mut described, found) {
            described.extend(found);
        }
        Ok(described)
    }

    /// Every account `caller` can use, app by app: their own and each
    /// usable teammate's share.
    async fn apps(&self, caller: &MacroUserIdStr<'static>) -> Result<Value, String> {
        let usable = self.sharing.usable(caller).await.map_err(|error| {
            tracing::warn!(error = ?error, "could not read a caller's usable connections");
            UNAVAILABLE.to_owned()
        })?;
        let owners: Vec<MacroUserIdStr<'static>> = usable
            .shared
            .iter()
            .map(|shared| shared.connection.user_id.clone())
            .collect();
        let names = self.names.names(&owners).await;
        let mut apps: Vec<(String, String, Vec<Value>)> = Vec::new();
        let mut account_of = |slug: &str, name: &str, account: Value| match apps
            .iter_mut()
            .find(|(seen, _, _)| seen == slug)
        {
            Some((_, _, accounts)) => accounts.push(account),
            None => apps.push((slug.to_owned(), name.to_owned(), vec![account])),
        };
        for own in &usable.own {
            account_of(
                &own.app_slug,
                &own.server_name,
                json!({ "account": OWN_ACCOUNT, "owner": "you", "mode": "read_write" }),
            );
        }
        for shared in &usable.shared {
            account_of(
                &shared.connection.app_slug,
                &shared.connection.server_name,
                json!({
                    "account": shared.share_id.to_string(),
                    "owner": names
                        .get(shared.connection.user_id.as_ref())
                        .map_or(A_TEAMMATE, String::as_str),
                    "mode": mode_name(shared.mode),
                }),
            );
        }
        let apps: Vec<Value> = apps
            .into_iter()
            .map(|(app, name, accounts)| json!({ "app": app, "name": name, "accounts": accounts }))
            .collect();
        Ok(json!({
            "note": "Every account you can use, app by app: your own and each teammate's share (read_only runs only reads). Pass an app's slug as app to see its actions, and an account's key as account to ReadConnection or CallConnection to use that one; without account, your own is used, else the first share.",
            "apps": apps,
        }))
    }

    /// The account `caller` named for `app` (`account`), or without one
    /// their own live connection, else the first one shared with them;
    /// nothing is reserved or recorded.
    async fn access(
        &self,
        caller: &MacroUserIdStr<'static>,
        app: &str,
        account: Option<&str>,
    ) -> Result<Access, String> {
        if let Some(key) = account
            && key != OWN_ACCOUNT
        {
            let usable = self.sharing.usable(caller).await.map_err(|error| {
                tracing::warn!(error = ?error, "could not read a caller's usable connections");
                UNAVAILABLE.to_owned()
            })?;
            return usable
                .shared
                .into_iter()
                .find(|shared| {
                    shared.connection.app_slug == app && shared.share_id.to_string() == key
                })
                .map(|shared| Access::Shared {
                    connection: shared.connection,
                    mode: shared.mode,
                })
                .ok_or_else(|| {
                    format!(
                        "Nothing was sent: no account {key} of {app} is yours to use. \
                         DescribeConnection without app lists the accounts you can use."
                    )
                });
        }
        // The owner's branch of the sharing rule: loads only the caller's own
        // enabled connection and has no side effects.
        match self
            .sharing
            .authorize(ConnectionUse {
                principal: caller,
                owner: caller,
                app_slug: app,
                action: "",
            })
            .await
        {
            Ok(UseGrant::Own(connection)) => return Ok(Access::Own(connection)),
            Ok(UseGrant::Shared { .. }) | Err(UseRefusal::NotConnected) => {}
            Err(UseRefusal::Unavailable(error)) => {
                tracing::warn!(error = ?error, "could not read a caller's connection");
                return Err(UNAVAILABLE.to_owned());
            }
            Err(refusal) => return Err(refusal.to_string()),
        }
        if account == Some(OWN_ACCOUNT) {
            return Err(not_connected(app));
        }
        let shared = self.sharing.shared_with(caller).await.map_err(|error| {
            tracing::warn!(error = ?error, "could not read connections shared with a caller");
            UNAVAILABLE.to_owned()
        })?;
        shared
            .into_iter()
            .find(|shared| shared.connection.app_slug == app)
            .map(|shared| Access::Shared {
                connection: shared.connection,
                mode: shared.mode,
            })
            .ok_or_else(|| not_connected(app))
    }

    /// Run `call` for `caller`, or refuse it.
    async fn call(
        &self,
        caller: &MacroUserIdStr<'static>,
        call: Call<'_>,
    ) -> Result<Value, String> {
        let (ended, via, answer) = self.call_inner(caller, call).await;
        let Call {
            through: tool,
            app,
            action,
            ..
        } = call;
        // One line per call, never its arguments, result or the caller's
        // email (the request's trace carries who called).
        tracing::info!(
            target: "amalgament::mcp_connection_call",
            app,
            action,
            via,
            tool = ?tool,
            outcome = ended.as_str(),
            "connected-app call over MCP"
        );
        answer
    }

    async fn call_inner(
        &self,
        caller: &MacroUserIdStr<'static>,
        call: Call<'_>,
    ) -> (Ended, &'static str, Result<Value, String>) {
        let Call {
            through,
            app,
            action,
            account,
            arguments,
        } = call;
        if let Err(text) = check_name(app).and_then(|()| check_name(action)) {
            return (Ended::Refused, "none", Err(text));
        }
        let access = match self.access(caller, app, account).await {
            Ok(access) => access,
            Err(text) => return (Ended::Refused, "none", Err(text)),
        };
        let via = access.via();
        let tool = format!("{app}:{action}");
        let read_only = self.backend.read_only(app, action).await;
        let outward = is_outward(app, action, read_only);
        if outward && through == Through::Read {
            return (
                Ended::Refused,
                via,
                Err(format!(
                    "Nothing was sent: {action} on {app} is not a read (it sends, changes, \
                     deletes or pays, or the app does not mark it read-only). Use \
                     CallConnection for it."
                )),
            );
        }
        if names_a_delete(action) {
            return (
                Ended::Refused,
                via,
                Err(format!(
                    "Nothing was sent: {action} deletes something in {app}, and deletes always \
                     ask the person first, which cannot be done from here. They can delete it \
                     in {} itself.",
                    access.connection().server_name
                )),
            );
        }
        if outward
            && matches!(
                access,
                Access::Shared {
                    mode: ShareMode::ReadOnly,
                    ..
                }
            )
        {
            return (
                Ended::Refused,
                via,
                Err(UseRefusal::ReadOnly(action.to_owned()).to_string()),
            );
        }
        // Messages to people pass do-not-contact before anything is reserved
        // or charged.
        if let Err(text) = self.gates.check_send(caller, &tool, arguments).await {
            return (Ended::Refused, via, Err(text));
        }
        // A shared call is authorized fresh and recorded pending before it
        // is sent; the owner's own call is not limited.
        let (connection, use_id) = match access {
            Access::Own(connection) => (connection, None),
            Access::Shared { connection, .. } => {
                match self
                    .sharing
                    .authorize(ConnectionUse {
                        principal: caller,
                        owner: &connection.user_id,
                        app_slug: app,
                        action,
                    })
                    .await
                {
                    Ok(UseGrant::Shared { shared, use_id, .. }) => {
                        (shared.connection, Some(use_id))
                    }
                    Ok(UseGrant::Own(_)) => {
                        return (Ended::Refused, via, Err(not_connected(app)));
                    }
                    Err(UseRefusal::Unavailable(error)) => {
                        tracing::warn!(error = ?error, "could not authorize a shared call");
                        return (Ended::Refused, via, Err(UNAVAILABLE.to_owned()));
                    }
                    Err(refusal) => return (Ended::Refused, via, Err(refusal.to_string())),
                }
            }
        };
        let charge = match self.gates.admit(caller, &tool).await {
            Ok(ai_toolset::outside::OutsideGate::Run { charge }) => charge,
            Ok(ai_toolset::outside::OutsideGate::Refuse(text)) => {
                self.finish_use(use_id, UseOutcome::Refused).await;
                return (Ended::Refused, via, Err(text));
            }
            Err(()) => {
                self.finish_use(use_id, UseOutcome::Refused).await;
                return (Ended::Refused, via, Err(METER_PAUSED.to_owned()));
            }
        };
        let answer = self
            .backend
            .execute(&connection, action, arguments, purpose(&tool, read_only))
            .await;
        let succeeded = matches!(&answer, Ok(answer) if answer.successful);
        if let Some(charge) = charge {
            self.gates.finish(caller, charge, succeeded).await;
        }
        self.finish_use(
            use_id,
            if succeeded {
                UseOutcome::Ok
            } else {
                UseOutcome::Error
            },
        )
        .await;
        match answer {
            Ok(answer) if answer.successful => (
                Ended::Ran,
                via,
                Ok(json!({ "app": app, "action": action, "data": answer.data })),
            ),
            Ok(answer) => (
                Ended::Failed,
                via,
                Err(answer
                    .error
                    .unwrap_or_else(|| format!("{action} on {app} reported a failure."))),
            ),
            Err(error) => {
                tracing::warn!(error = ?error, app, action, "a connected-app call over MCP failed");
                (Ended::Failed, via, Err(PROVIDER_FAILED.to_owned()))
            }
        }
    }

    async fn finish_use(&self, use_id: Option<uuid::Uuid>, outcome: UseOutcome) {
        if let Some(id) = use_id {
            self.sharing.finish(id, outcome).await;
        }
    }
}

fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
        Err(
            "Nothing was sent: name an app and an action as DescribeConnection lists them."
                .to_owned(),
        )
    } else {
        Ok(())
    }
}

/// One action's full description and input schema, by exact name.
fn action_schema(actions: &[DescribedAction], name: &str) -> Result<Value, String> {
    actions
        .iter()
        .find(|action| action.name == name)
        .map(|action| json!({ "action": action }))
        .ok_or_else(|| {
            format!(
                "This app has no action named {name}. DescribeConnection with the app and a \
                 query lists the actions whose name or description matches."
            )
        })
}

/// One page of the actions matching `query`, from `offset`: names and
/// one-line descriptions only, within [`ACTIONS_PER_PAGE`] and
/// [`MAX_PAGE_CHARS`].
fn action_page(actions: &[DescribedAction], query: Option<&str>, offset: usize) -> Value {
    let words: Vec<String> = query
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_lowercase)
        .collect();
    let matching: Vec<&DescribedAction> = actions
        .iter()
        .filter(|action| {
            let text = format!("{} {}", action.name, action.description).to_lowercase();
            words.iter().all(|word| text.contains(word.as_str()))
        })
        .collect();
    let mut listed = Vec::new();
    let mut spent = 0;
    for action in matching.iter().skip(offset) {
        let entry = json!({ "name": action.name, "description": summary(&action.description) });
        let cost = entry.to_string().chars().count();
        if listed.len() == ACTIONS_PER_PAGE || (!listed.is_empty() && spent + cost > MAX_PAGE_CHARS)
        {
            break;
        }
        spent += cost;
        listed.push(entry);
    }
    let next = offset.saturating_add(listed.len());
    let mut page = json!({
        "total_actions": actions.len(),
        "matching_actions": matching.len(),
        "actions": listed,
        "note": "Pass an action's name as action to see its input schema before calling it.",
    });
    if next < matching.len()
        && let Value::Object(page) = &mut page
    {
        page.insert("next_offset".to_owned(), json!(next));
    }
    page
}

/// The first line (and sentence) of `description`, cut to
/// [`MAX_SUMMARY_CHARS`].
fn summary(description: &str) -> String {
    let line = description.trim().lines().next().unwrap_or_default().trim();
    let sentence = line
        .find(". ")
        .map_or(line, |end| line.get(..=end).unwrap_or(line));
    let mut cut: String = sentence.chars().take(MAX_SUMMARY_CHARS).collect();
    if cut.len() < sentence.len() {
        cut.push_str("...");
    }
    cut
}

fn definition<Args: JsonSchema>(name: &'static str, annotations: ToolAnnotations) -> Tool {
    let schema = serde_json::to_value(schemars::schema_for!(Args)).unwrap_or_default();
    let description = schema
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let object = match schema {
        Value::Object(object) => object,
        _ => serde_json::Map::new(),
    };
    Tool::new(name, description, Arc::new(object))
        .with_title(annotations.title.clone().unwrap_or_default())
        .annotate(annotations)
}

/// A result for `value`, as structured content when it fits, otherwise its
/// beginning as text with a note.
fn capped(value: Value) -> CallToolResult {
    let text = value.to_string();
    if text.chars().nth(MAX_RESULT_CHARS).is_none() {
        return crate::mcp_result::structured(value);
    }
    let end = text
        .char_indices()
        .nth(MAX_RESULT_CHARS)
        .map_or(text.len(), |(index, _)| index);
    let total = text.chars().count();
    CallToolResult::success(vec![ContentBlock::text(format!(
        "{}\n\n[Truncated: this result is {total} characters and only the first \
         {MAX_RESULT_CHARS} are shown. Ask the app for less, for example with a smaller page \
         or a filter.]",
        &text[..end]
    ))])
}

fn tool_error(text: String) -> (ToolCallOutcome, Result<CallToolResult, rmcp::ErrorData>) {
    (
        ToolCallOutcome::ToolError,
        Ok(CallToolResult::error(vec![ContentBlock::text(text)])),
    )
}

fn invalid(error: serde_json::Error) -> (ToolCallOutcome, Result<CallToolResult, rmcp::ErrorData>) {
    (
        ToolCallOutcome::InvalidRequest,
        Err(rmcp::ErrorData::invalid_params(error.to_string(), None)),
    )
}
