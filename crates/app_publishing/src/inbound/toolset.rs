//! AI tools over the same [`PublishingService`] port and owner receipts as
//! the HTTP routes. Publishing puts an app in front of people outside the
//! workspace, so [`PublishApp`] is a user tool: the host asks the person and
//! it runs only on their approval. Reading and taking a publication down
//! run directly.

#[cfg(test)]
mod test;

use std::collections::BTreeSet;
use std::sync::Arc;

use ai_toolset::{
    AsyncTool, AsyncToolCollection, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations,
    ToolCallError, ToolResult,
};
use async_trait::async_trait;
use entity_access::domain::models::{AccessError, EntityAccessReceipt, OwnerAccessLevel};
use entity_access::domain::ports::EntityAccessService;
use macro_user_id::user_id::MacroUserIdStr;
use model_entity::EntityType;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::domain::models::{
    PublicationView, PublishApp as PublishRequest, PublishingError, VersionAuthor,
};
use crate::domain::policy::{Audience, InsertGrant};
use crate::domain::ports::PublishingService;
use crate::domain::visitor_reach::{GapUse, UnavailableCall, VisitorGaps};

/// Service context for the publishing tools.
pub struct PublishingToolContext<Service, EntityAccess> {
    /// The publishing service.
    pub service: Arc<Service>,
    /// Mints the owner receipts the tools are gated on.
    pub entity_access_service: Arc<EntityAccess>,
}

impl<Service, EntityAccess> Clone for PublishingToolContext<Service, EntityAccess> {
    fn clone(&self) -> Self {
        Self {
            service: self.service.clone(),
            entity_access_service: self.entity_access_service.clone(),
        }
    }
}

impl<Service: PublishingService, EntityAccess: EntityAccessService>
    PublishingToolContext<Service, EntityAccess>
{
    /// A context over the publishing service and entity access.
    pub fn new(service: Arc<Service>, entity_access_service: Arc<EntityAccess>) -> Self {
        Self {
            service,
            entity_access_service,
        }
    }

    async fn owner_receipt(
        &self,
        user_id: &MacroUserIdStr<'static>,
        app_id: Uuid,
    ) -> Result<EntityAccessReceipt<OwnerAccessLevel>, ToolCallError> {
        self.entity_access_service
            .generate_entity_access_receipt::<OwnerAccessLevel>(
                user_id,
                None,
                &app_id.to_string(),
                EntityType::App,
            )
            .await
            .map_err(|error| {
                let description = match &error {
                    AccessError::NotFound(_) => format!("No app with id {app_id} exists."),
                    AccessError::Unauthorized | AccessError::UnauthorizedWithMessage(_) => {
                        "Only the app's owner can publish it or take it down.".to_owned()
                    }
                    AccessError::BadRequest(message) => message.to_string(),
                    AccessError::Unavailable(_) | AccessError::Internal(_) => {
                        format!("Access to app {app_id} could not be checked. Retry the call.")
                    }
                };
                ToolCallError {
                    description,
                    internal_error: error.into(),
                }
            })
    }
}

fn tool_error(error: PublishingError) -> ToolCallError {
    ToolCallError {
        description: error.to_string(),
        internal_error: anyhow::Error::new(error),
    }
}

/// A publication as the tools return it.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolPublication {
    /// Whether the app is published.
    pub published: bool,
    /// The link visitors open, when published: the domain's root when it
    /// is the business's site.
    pub url: Option<String>,
    /// Whether it is the business's site, served at the root of its domain
    /// with each page of the manifest's `pages` at its own path.
    pub site: bool,
    /// Whether search engines may index it, with each page's title and
    /// description from the manifest's `pages`.
    pub indexed: bool,
    /// The app version visitors see; a later edit is not live until the
    /// owner publishes again.
    pub version: Option<i32>,
    /// "public" (anyone with the link), or "invite" for an app published
    /// to listed addresses before apps went public only. New publications
    /// are always public.
    pub audience: Option<String>,
    /// Named queries visitors can see.
    pub queries: Vec<String>,
    /// Tables visitors can add rows to, as {databaseId, tableId, columns}.
    pub inserts: Vec<serde_json::Value>,
    /// Addresses that may sign in, for an invite app published before apps
    /// went public only; empty for a public app.
    pub invites: Vec<String>,
    /// Each `workspace` call and named action the published code makes that
    /// visitors can't use, with the handlers and functions it is in, such as
    /// "workspace.readRows, in function loadEntries". Must be empty for a
    /// page meant for visitors: fix the app with EditApp (or the inserts)
    /// and publish again.
    pub visitors_cannot_use: Vec<String>,
    /// Named queries the code runs that are not in `queries`, so visitors
    /// don't see them.
    pub queries_not_chosen: Vec<String>,
    /// What visitors will miss and how to give it to them, in plain words
    /// to pass on to the person; absent when they miss nothing.
    pub visitor_note: Option<String>,
    /// Who other than the owner changed versions since the last publish,
    /// one line per version such as "Version 2 was changed by Ada
    /// Lovelace."; after a publish, the versions it put live, and on a read,
    /// those publishing again would put live. Tell the person; it never
    /// stops a publish.
    pub changed_by: Vec<String>,
}

/// "Version 2 was changed by Ada Lovelace.", or "by a teammate" for someone
/// with no name.
fn changed_by_line(author: &VersionAuthor) -> String {
    let who = author.name.as_deref().unwrap_or("a teammate");
    format!("Version {} was changed by {who}.", author.version)
}

/// One use as the tool lists it: the call and where it is, such as
/// "workspace.readRows, in function loadEntries and the submit handler on
/// form".
fn use_line(used: &GapUse) -> String {
    if used.sites.is_empty() {
        return used.call.clone();
    }
    format!("{}, in {}", used.call, used.sites.join(" and "))
}

/// The calls and actions visitors can't use, with where each is used.
fn cannot_use(gaps: &VisitorGaps) -> Vec<String> {
    gaps.uses
        .iter()
        .filter(|used| !used.call.starts_with("workspace.runQuery("))
        .map(use_line)
        .collect()
}

/// The owner's plain-words note on what visitors will miss, or `None`.
fn visitor_note(gaps: &VisitorGaps) -> Option<String> {
    if gaps.is_empty() {
        return None;
    }

    let mut note = String::new();
    let uses = cannot_use(gaps);
    if !uses.is_empty() {
        note.push_str(&format!(
            "Visitors can't use {}: in the published app those calls reject with code \
             'not_available', so the buttons and lists that use them do nothing or show the \
             app's own error. ",
            uses.join("; ")
        ));
        if gaps.calls.contains(&UnavailableCall::ReadRows) {
            note.push_str(
                "To show visitors rows, change the app (EditApp) to read them with a named \
                 query, then publish again with that query in `queries`. After addRow, the app \
                 should confirm the add itself instead of reloading with readRows. ",
            );
        }
    }
    for gap in &gaps.actions_not_available {
        note.push_str(&format!(
            "Action {:?} doesn't run for visitors: {}. Allow visitors to fill every column it \
             writes in `inserts`, or change it (EditApp) to an addRow action with no viewer \
             value. ",
            gap.name,
            gap.refusal.words()
        ));
    }
    if !gaps.queries_not_chosen.is_empty() {
        note.push_str(&format!(
            "The app runs these named queries that visitors were not given: {}. Publish again \
             with them in `queries` if visitors should see them.",
            gaps.queries_not_chosen.join(", ")
        ));
    }
    Some(note.trim_end().to_owned())
}

fn audience_word(audience: Audience) -> String {
    match audience {
        Audience::Public => "public".to_owned(),
        Audience::Invite => "invite".to_owned(),
    }
}

impl From<Option<PublicationView>> for ToolPublication {
    fn from(view: Option<PublicationView>) -> Self {
        match view {
            None => Self {
                published: false,
                url: None,
                site: false,
                indexed: false,
                version: None,
                audience: None,
                queries: Vec::new(),
                inserts: Vec::new(),
                invites: Vec::new(),
                visitors_cannot_use: Vec::new(),
                queries_not_chosen: Vec::new(),
                visitor_note: None,
                changed_by: Vec::new(),
            },
            Some(view) => Self {
                published: true,
                url: Some(view.url),
                site: view.home,
                indexed: view.indexed,
                version: Some(view.version),
                audience: Some(audience_word(view.audience)),
                queries: view.queries.into_iter().collect(),
                inserts: view
                    .inserts
                    .iter()
                    .filter_map(|grant| serde_json::to_value(grant).ok())
                    .collect(),
                invites: view.invites.into_iter().collect(),
                visitor_note: visitor_note(&view.visitor_gaps),
                visitors_cannot_use: cannot_use(&view.visitor_gaps),
                queries_not_chosen: view.visitor_gaps.queries_not_chosen,
                changed_by: view.changed_by.iter().map(changed_by_line).collect(),
            },
        }
    }
}

/// Whether and how an app is published.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "ReadPublication",
    description = "Read whether an app is published for people outside the workspace: its link, \
        the version visitors see, who may open it, and which named queries and tables it exposes, \
        with `visitorNote` (what visitors won't get) and `changedBy` (who else changed the versions \
        publishing again would put live). Owner only."
)]
pub struct ReadPublication {
    /// The app's id.
    pub app_id: Uuid,
}

impl ToolAnnotated for ReadPublication {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::read_only("Read app publication");
}

#[async_trait]
impl<Service, EntityAccess> AsyncTool<PublishingToolContext<Service, EntityAccess>>
    for ReadPublication
where
    Service: PublishingService,
    EntityAccess: EntityAccessService,
{
    type Output = ToolPublication;

    #[tracing::instrument(skip_all, fields(app_id = %self.app_id), err)]
    async fn call(
        &self,
        context: ServiceContext<PublishingToolContext<Service, EntityAccess>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let receipt = context.owner_receipt(&request.user_id, self.app_id).await?;
        context
            .service
            .publication(receipt)
            .await
            .map(ToolPublication::from)
            .map_err(tool_error)
    }
}

/// One table visitors may add rows to.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolInsert {
    /// The database, one the app's manifest declares it writes.
    pub database_id: Uuid,
    /// The table.
    pub table_id: Uuid,
    /// Column ids visitors may fill; every other column stays theirs.
    pub columns: Vec<String>,
}

/// Publish an app's current version at a link, once the person approves.
/// Unknown fields are refused so a model that still asks for an invite
/// audience gets an error instead of a public app.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(
    title = "PublishApp",
    description = "Publish an app's current version at a link for people outside the workspace, \
        or publish it again with new choices (the link stays the same). The person is asked to \
        approve it first. Owner only. Visitors can run only the named queries listed in `queries` \
        and add rows only to the tables in `inserts`, filling only the listed column ids. They can \
        never read with SQL, change or delete rows, reach contacts, companies, tasks, documents or \
        projects, or use AI; an app that uses those must drop them before it can be published. \
        A published app is open to anyone with the link; invite-only publishing is not offered, \
        so never promise it. A page meant for visitors (a website page, a contact or sign-up \
        form) writes with addRow or a row-adding action (runAction): put its table in `inserts` \
        with every column that action writes, inputs and fixed values both. The result's \
        `visitorsCannotUse` names each call and action visitors can't use and the handler or \
        function it is in, and `visitorNote` says how to fix each; for a page meant for visitors \
        both must be empty, so fix the app with EditApp (or the inserts) and publish again \
        before telling the person it works. `changedBy` names who else changed the versions it \
        puts live; tell the person in plain words. For the person's website, set `home` so it is \
        served at the root of their domain, give each page a title and description in the \
        manifest's `pages` (they become the tab title and the search result), and leave \
        `indexed` out: a site is found by search engines and anything else is not, unless the \
        person says otherwise. Publish only what the person asked to share."
)]
pub struct PublishApp {
    /// The app's id.
    pub app_id: Uuid,
    /// Named queries visitors may see.
    #[serde(default)]
    pub queries: Vec<String>,
    /// Tables visitors may add rows to.
    #[serde(default)]
    pub inserts: Vec<ToolInsert>,
    /// Make it the business's site: served at the root of its connected
    /// domain (`https://example.com/` and each page path in the manifest's
    /// `pages`), in place of the site it had. Only when the person asked for
    /// it to be their website.
    #[serde(default)]
    pub home: bool,
    /// Let search engines find it. Leave it out for the default: on for the
    /// business's site, off for anything else (an internal tool). Set it
    /// only when the person says so.
    #[serde(default)]
    pub indexed: Option<bool>,
}

impl ToolAnnotated for PublishApp {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::additive("Publish app").with_idempotent();
}

impl PublishApp {
    fn request(&self) -> PublishRequest {
        PublishRequest {
            audience: Audience::Public,
            queries: self.queries.iter().cloned().collect::<BTreeSet<_>>(),
            inserts: self
                .inserts
                .iter()
                .map(|insert| InsertGrant {
                    database_id: insert.database_id,
                    table_id: insert.table_id,
                    columns: insert.columns.iter().cloned().collect(),
                })
                .collect(),
            invites: Vec::new(),
            home: self.home,
            indexed: self.indexed,
        }
    }
}

#[async_trait]
impl<Service, EntityAccess> AsyncTool<PublishingToolContext<Service, EntityAccess>> for PublishApp
where
    Service: PublishingService,
    EntityAccess: EntityAccessService,
{
    type Output = ToolPublication;

    #[tracing::instrument(skip_all, fields(app_id = %self.app_id), err)]
    async fn call(
        &self,
        context: ServiceContext<PublishingToolContext<Service, EntityAccess>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let publish = self.request();
        let receipt = context.owner_receipt(&request.user_id, self.app_id).await?;
        context
            .service
            .publish(receipt, publish)
            .await
            .map(|view| ToolPublication::from(Some(view)))
            .map_err(tool_error)
    }
}

/// Take a published app down.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "UnpublishApp",
    description = "Take a published app down: its link stops working at once and signed-in \
        visitors are signed out. The app itself is unchanged. Owner only."
)]
pub struct UnpublishApp {
    /// The app's id.
    pub app_id: Uuid,
}

impl ToolAnnotated for UnpublishApp {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::destructive("Unpublish app").with_idempotent();
}

/// The answer to taking an app down.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolUnpublished {
    /// False when the app was not published.
    pub unpublished: bool,
}

#[async_trait]
impl<Service, EntityAccess> AsyncTool<PublishingToolContext<Service, EntityAccess>> for UnpublishApp
where
    Service: PublishingService,
    EntityAccess: EntityAccessService,
{
    type Output = ToolUnpublished;

    #[tracing::instrument(skip_all, fields(app_id = %self.app_id), err)]
    async fn call(
        &self,
        context: ServiceContext<PublishingToolContext<Service, EntityAccess>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let receipt = context.owner_receipt(&request.user_id, self.app_id).await?;
        context
            .service
            .unpublish(receipt)
            .await
            .map(|unpublished| ToolUnpublished { unpublished })
            .map_err(tool_error)
    }
}

/// The tools every host gets: reading and taking down run directly.
pub fn publishing_toolset<Service: PublishingService, EntityAccess: EntityAccessService>()
-> AsyncToolCollection<PublishingToolContext<Service, EntityAccess>> {
    AsyncToolCollection::new()
        .add_tool::<ReadPublication, PublishingToolContext<Service, EntityAccess>>()
        .add_tool::<UnpublishApp, PublishingToolContext<Service, EntityAccess>>()
}

/// Publishing, as a plain tool, for the public MCP server: it holds the call
/// for the person's approval itself. A call from the workspace's own AI
/// comes through the session egress, which shows the owner's card before it
/// is sent (`agent_egress` `MACRO_OUTWARD_TOOLS`); an API key's or an
/// agent's call waits for the person's approval in the workspace; a
/// person's own MCP client asks them before it calls.
pub fn publishing_mcp_toolset<Service: PublishingService, EntityAccess: EntityAccessService>()
-> AsyncToolCollection<PublishingToolContext<Service, EntityAccess>> {
    AsyncToolCollection::new()
        .add_tool::<PublishApp, PublishingToolContext<Service, EntityAccess>>()
}

/// Publishing, as a user tool: for hosts that put the call to the person in
/// the turn and run it only on approval. Chat and channel bots leave it
/// out; the owner publishes from the app bar.
pub fn publishing_review_toolset<Service: PublishingService, EntityAccess: EntityAccessService>()
-> AsyncToolCollection<PublishingToolContext<Service, EntityAccess>> {
    AsyncToolCollection::new()
        .add_user_tool::<PublishApp, PublishingToolContext<Service, EntityAccess>>()
}
