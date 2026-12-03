//! Agent and MCP tools for team-scoped code projects.

use std::marker::PhantomData;
use std::sync::Arc;

use ai_toolset::{
    AsyncTool, AsyncToolCollection, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations,
    ToolCallError, ToolResult,
};
use async_trait::async_trait;
use entity_access::domain::ports::EntityAccessService;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::domain::models::{CodeProjectError, ProjectKind};
use crate::domain::service::CodeProjectService;

pub trait ProjectOrigin: Send + Sync + 'static {
    const VIA: &'static str;
}

#[async_trait]
pub trait ToolTeamLookup: Send + Sync + 'static {
    async fn caller_team(
        &self,
        user: &macro_user_id::user_id::MacroUserIdStr<'_>,
    ) -> Result<Option<Uuid>, CodeProjectError>;
}

#[async_trait]
impl<T: EntityAccessService> ToolTeamLookup for T {
    async fn caller_team(
        &self,
        user: &macro_user_id::user_id::MacroUserIdStr<'_>,
    ) -> Result<Option<Uuid>, CodeProjectError> {
        self.get_user_team(user)
            .await
            .map(|team| team.map(|info| info.team_id))
            .map_err(|error| CodeProjectError::Storage(error.to_string()))
    }
}
pub struct AgentProjects;
impl ProjectOrigin for AgentProjects {
    const VIA: &'static str = "chat";
}
pub struct McpProjects;
impl ProjectOrigin for McpProjects {
    const VIA: &'static str = "mcp";
}

pub struct ProjectToolContext<A, Origin: ProjectOrigin> {
    pub service: Option<Arc<CodeProjectService>>,
    pub access: Arc<A>,
    origin: PhantomData<Origin>,
}

impl<A, Origin: ProjectOrigin> Clone for ProjectToolContext<A, Origin> {
    fn clone(&self) -> Self {
        Self {
            service: self.service.clone(),
            access: self.access.clone(),
            origin: PhantomData,
        }
    }
}

impl<A, Origin: ProjectOrigin> ProjectToolContext<A, Origin> {
    pub fn unwired(access: Arc<A>) -> Self {
        Self {
            service: None,
            access,
            origin: PhantomData,
        }
    }

    /// Hand over the host's service; `None` leaves the tools saying projects are off.
    pub fn with_service(mut self, service: Option<Arc<CodeProjectService>>) -> Self {
        self.service = service;
        self
    }

    pub fn with_origin<Other: ProjectOrigin>(&self) -> ProjectToolContext<A, Other> {
        ProjectToolContext {
            service: self.service.clone(),
            access: self.access.clone(),
            origin: PhantomData,
        }
    }
}

fn tool_error(error: CodeProjectError) -> ToolCallError {
    let description = match &error {
        CodeProjectError::Storage(_)
        | CodeProjectError::Artifacts(_)
        | CodeProjectError::Git(_) => "Project storage is unavailable".to_owned(),
        _ => error.to_string(),
    };
    ToolCallError {
        description,
        internal_error: anyhow::anyhow!(
            "code project operation failed: {}",
            match error {
                CodeProjectError::Storage(_) => "storage",
                CodeProjectError::Artifacts(_) => "artifacts",
                CodeProjectError::Git(_) => "git",
                _ => "request",
            }
        ),
    }
}

async fn scope<A: ToolTeamLookup, Origin: ProjectOrigin>(
    context: &ProjectToolContext<A, Origin>,
    request: &RequestContext,
) -> ToolResult<(Arc<CodeProjectService>, Uuid)> {
    let service = context.service.clone().ok_or_else(|| ToolCallError {
        description: "Code projects are not turned on here".to_owned(),
        internal_error: anyhow::anyhow!("code projects disabled on this host"),
    })?;
    let team = context
        .access
        .caller_team(&request.user_id)
        .await
        .map_err(tool_error)?
        .ok_or_else(|| tool_error(CodeProjectError::NotFound))?;
    Ok((service, team))
}

/// One tool: its input struct (with schema title and description), its MCP
/// annotations, and a body that receives the verified team.
macro_rules! project_tool {
    (
        $name:ident, $annotations:ident($title:literal), $description:expr,
        { $($(#[$meta:meta])* $field:ident: $type:ty),* $(,)? },
        |$this:ident, $svc:ident, $team_id:ident, $actor_id:ident, $via:ident| $body:block
    ) => {
        #[doc = concat!("The `", stringify!($name), "` tool's input.")]
        #[derive(Debug, Clone, Deserialize, JsonSchema)]
        #[serde(rename_all = "camelCase")]
        #[schemars(title = stringify!($name), description = $description)]
        pub struct $name { $($(#[$meta])* pub $field: $type,)* }
        impl ToolAnnotated for $name {
            const ANNOTATIONS: ToolAnnotations = ToolAnnotations::$annotations($title);
        }
        #[async_trait]
        impl<A: ToolTeamLookup, Origin: ProjectOrigin> AsyncTool<ProjectToolContext<A, Origin>> for $name {
            type Output = Value;
            async fn call(&self, context: ServiceContext<ProjectToolContext<A, Origin>>, request: RequestContext) -> ToolResult<Value> {
                // The team comes only from the caller's own membership.
                let ($svc, $team_id) = scope(&context, &request).await?;
                let $actor_id = request.user_id.0.as_ref();
                let $via = Origin::VIA;
                let $this = self;
                let _ = ($actor_id, $via);
                let result: Result<Value, CodeProjectError> = async { $body }.await;
                result.map_err(tool_error)
            }
        }
    };
}

/// One file change in a [`WriteFiles`] call.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct Change {
    /// Path inside the project, such as `src/main.js`. No leading `/`, `..` or `.git`.
    pub path: String,
    /// The whole new file content. Omit only when `delete` is true.
    pub content: Option<String>,
    /// True to delete the file; then `content` and `encoding` must be absent.
    pub delete: Option<bool>,
    /// `utf8` (default) or `base64` for binary content.
    pub encoding: Option<String>,
}

const PROJECT_ID: &str = "The project id, from ListCodeProjects or CreateCodeProject.";

/// What every tool that changes a worker project's main files explains.
const WORKER_PROJECTS: &str = "A project of kind worker is an app that runs on its own: \
    amalgament.json holds {kind, entry, manifest} (entry is the file that exports \
    `main({ input, worker })`, src/main.js by default; manifest is {reads, writes, connections, customConnections, customOperations, crmContacts, pipelines} \
    exactly as CreateWorker takes it, and unknown fields are refused), and every change to main \
    is built into the single module that runs: the entry plus the files it imports. Imports must \
    be static and relative (`import { a } from './lib/a.js'`, .js, .mjs or .json, inside the \
    project); packages, URLs, import(), `export *`, `export let` and circular imports are \
    refused at build time so that what is built means what was written (these are build \
    checks; the sandbox is what confines a run), and the built module is at most 64 KiB. When a change cannot be built, it is still \
    saved, the version before it keeps running, and the result's cantRunReason says why: fix the \
    files and write again. Run it with RunWorker using the result's workerId. Each new version \
    needs a new approval in the workspace before schedules and events run it. Only the project's \
    creator, or people who can edit the app it runs as, can change main; anyone on the team can \
    write to a draft.";

/// A main change's result: the commit, and for a project that runs, the
/// worker it runs as and why the new version cannot run when it cannot.
async fn landed(
    svc: &CodeProjectService,
    team: Uuid,
    project: Uuid,
    sha: &str,
) -> Result<Value, CodeProjectError> {
    let state = svc.run_state(team, project).await?;
    let mut result = json!({"sha": sha});
    if let Some(worker_id) = state.worker_id {
        result["workerId"] = json!(worker_id);
    }
    if let Some(reason) = state.cant_run_reason {
        result["runs"] = json!(false);
        result["cantRunReason"] = json!(format!("This version can't run yet: {reason}."));
    } else if state.worker_id.is_some() {
        result["runs"] = json!(true);
    }
    Ok(result)
}

project_tool!(CreateCodeProject, additive("Create code project"),
    format!("Create a code project on the person's team: a Git repository with a starter commit. \
    kind is worker, internal_app, external_app or site. Returns the project with its id and \
    head_sha (the base_sha for the first WriteFiles). Each call makes a new project; after a \
    timeout, use ListCodeProjects instead of creating it again. This does not publish anything. \
    An app people open in the workspace is not a code project: build it with CreateApp; an \
    internal_app project only stores files and nothing publishes it. A worker project starts with amalgament.json and src/main.js and, where running is on, comes \
    back with the workerId it runs as. {WORKER_PROJECTS}"),
    {
        /// worker, internal_app, external_app or site.
        kind: String,
        /// A short name for the project.
        name: String,
        /// Starter template; only `default` exists.
        template: Option<String>
    },
    |this, svc, team_id, actor_id, via| {
    let kind = ProjectKind::parse(&this.kind).ok_or(CodeProjectError::Invalid("kind"))?;
    if this.template.as_deref().is_some_and(|template| template != "default") {
        return Err(CodeProjectError::Invalid("template"));
    }
    let project = svc.create(team_id, actor_id, kind, &this.name).await?;
    let state = svc.run_state(team_id, project.id).await?;
    let mut result = json!(project);
    if let Some(worker_id) = state.worker_id {
        result["workerId"] = json!(worker_id);
    }
    if let Some(reason) = state.cant_run_reason {
        result["cantRunReason"] = json!(format!("This version can't run yet: {reason}."));
    }
    Ok(result)
});
project_tool!(ListCodeProjects, read_only("List code projects"),
    "List the team's code projects with their ids, kinds and current head_sha.",
    {
        /// Only projects of this kind.
        kind: Option<String>
    },
    |this, svc, team_id, actor_id, via| {
    let projects = svc.list(team_id).await?;
    Ok(json!(projects.into_iter().filter(|project| this.kind.as_ref().is_none_or(|kind| project.kind.as_str() == kind)).collect::<Vec<_>>()))
});
project_tool!(ListFiles, read_only("List project files"),
    "List the files of a code project at a ref (main by default), optionally under one directory.",
    {
        #[schemars(description = PROJECT_ID)]
        project: Uuid,
        /// A branch name, a draft branch or a 40-character commit sha. Defaults to main.
        #[serde(rename = "ref")]
        reference: Option<String>,
        /// Only entries under this directory.
        path: Option<String>
    },
    |this, svc, team_id, actor_id, via| {
    let tree = svc.list_files_under(team_id, this.project, this.reference.as_deref(), this.path.as_deref()).await?;
    Ok(tree)
});
project_tool!(ReadFiles, read_only("Read project files"),
    "Read up to 20 files of a code project at a ref (main by default), 8 MiB in all. Each file \
    comes back with content and encoding: utf8 for text, base64 for binary. A missing file has \
    null content.",
    {
        #[schemars(description = PROJECT_ID)]
        project: Uuid,
        /// Paths to read, at most 20.
        paths: Vec<String>,
        /// A branch name, a draft branch or a 40-character commit sha. Defaults to main.
        #[serde(rename = "ref")]
        reference: Option<String>
    },
    |this, svc, team_id, actor_id, via| {
    if this.paths.len() > 20 { return Err(CodeProjectError::Limit("files per read")); }
    let mut files = Vec::new();
    let mut total = 0usize;
    for path in &this.paths {
        let content = svc.read_file(team_id, this.project, this.reference.as_deref(), path).await?;
        total += content.as_ref().map_or(0, Vec::len);
        if total > 8 * 1024 * 1024 { return Err(CodeProjectError::Limit("read size")); }
        let encoded = content.map(crate::inbound::encode_file);
        files.push(json!({"path": path, "content": encoded.as_ref().map(|(content, _)| content), "encoding": encoded.as_ref().map(|(_, encoding)| encoding)}));
    }
    Ok(json!(files))
});
project_tool!(WriteFiles, destructive("Write project files"),
    format!("Write files to a code project as one commit. base_sha must be the branch's current head \
    (head_sha from ListCodeProjects, or the sha the last write returned); if the branch moved, \
    nothing is written and the error names the current head, so read again and retry. Each \
    change replaces a whole file or deletes it. Content that looks like a password, API key or \
    other credential is refused: never put secrets in code. Returns the new commit sha. \
    {WORKER_PROJECTS}"),
    {
        #[schemars(description = PROJECT_ID)]
        project: Uuid,
        /// The branch head this edit is based on.
        base_sha: String,
        /// main (default) or a draft branch from CreateDraft.
        branch: Option<String>,
        /// The files to replace or delete.
        changes: Vec<Change>,
        /// The commit message.
        message: String
    },
    |this, svc, team_id, actor_id, via| {
    let changes: Vec<_> = this.changes.iter().map(|change| crate::inbound::decode_change(
        change.path.clone(), change.content.clone(), change.delete, change.encoding.as_deref()
    )).collect::<Result<_, _>>()?;
    let branch = this.branch.as_deref().unwrap_or("main");
    let sha = svc.write_and_commit(team_id, this.project, actor_id, branch, Some(&this.base_sha), &changes, &this.message, via).await?;
    if branch == "main" { landed(&svc, team_id, this.project, &sha).await } else { Ok(json!({"sha": sha})) }
});
project_tool!(ProjectHistory, read_only("Project history"),
    "A code project's commits, newest first, with who wrote each and from where.",
    {
        #[schemars(description = PROJECT_ID)]
        project: Uuid,
        /// Only commits on this branch, or the commit with this sha.
        #[serde(rename = "ref")]
        reference: Option<String>,
        /// At most this many commits (default 20).
        limit: Option<i64>
    },
    |this, svc, team_id, actor_id, via| {
    let commits = svc.history(team_id, this.project, this.reference.as_deref(), this.limit.unwrap_or(20)).await?;
    Ok(json!(commits))
});
project_tool!(DiffProject, read_only("Diff project"),
    "Unified diff between two commits of a code project, optionally limited to some paths (1 MiB cap).",
    {
        #[schemars(description = PROJECT_ID)]
        project: Uuid,
        /// The older commit sha.
        from: String,
        /// The newer commit sha.
        to: String,
        /// Only these paths, at most 100.
        paths: Option<Vec<String>>
    },
    |this, svc, team_id, actor_id, via| {
    Ok(json!({"diff": svc.diff_paths(team_id, this.project, &this.from, &this.to, this.paths.as_deref().unwrap_or(&[])).await?}))
});
project_tool!(RestoreProject, destructive("Restore project"),
    "Restore a code project's main branch to an earlier commit's files, as a new commit. History \
    is kept; nothing is force-pushed. Returns the new commit sha.",
    {
        #[schemars(description = PROJECT_ID)]
        project: Uuid,
        /// The commit whose files to bring back, from ProjectHistory.
        sha: String,
        /// The commit message.
        message: String
    },
    |this, svc, team_id, actor_id, via| {
        let project = svc.get(team_id, this.project).await?;
        let head = project.head_sha.ok_or(CodeProjectError::NotFound)?;
        let sha = svc.restore(team_id, this.project, actor_id, &this.sha, &head, &this.message).await?;
        landed(&svc, team_id, this.project, &sha).await
    }
);
project_tool!(CreateDraft, additive("Create draft"),
    "Open a draft branch of a code project from main's current head, to change it without \
    touching main. Write to it with WriteFiles (branch = the draft's branch), then MergeDraft or \
    DropDraft.",
    {
        #[schemars(description = PROJECT_ID)]
        project: Uuid,
        /// main or main's current head sha; any other base is refused.
        from: Option<String>
    },
    |this, svc, team_id, actor_id, via| {
    Ok(json!(svc.create_draft_from(team_id, this.project, actor_id, this.from.as_deref()).await?))
});
project_tool!(MergeDraft, destructive("Merge draft"),
    "Fast-forward main to a draft branch, if main has not moved since the draft opened. This \
    changes the project's code only; it does not approve or publish anything. For a project of \
    kind worker the result says whether the new version runs, as WriteFiles does, and the \
    version is saved as the caller's.",
    {
        #[schemars(description = PROJECT_ID)]
        project: Uuid,
        /// The draft's branch name, from CreateDraft.
        draft: String,
        /// The draft's current head sha: what the last WriteFiles to it returned, or its base_sha from CreateDraft if nothing was written. If the draft changed since, nothing is merged and the error names its head now: read the draft again before merging.
        head: String
    },
    |this, svc, team_id, actor_id, via| {
        let sha = svc.merge_draft(team_id, this.project, actor_id, &this.draft, &this.head).await?;
        landed(&svc, team_id, this.project, &sha).await
    }
);
project_tool!(DropDraft, destructive("Drop draft"),
    "Discard a draft branch and its commits. main is untouched.",
    {
        #[schemars(description = PROJECT_ID)]
        project: Uuid,
        /// The draft's branch name, from CreateDraft.
        draft: String
    },
    |this, svc, team_id, actor_id, via| {
        svc.drop_draft(team_id, this.project, &this.draft).await?;
        Ok(json!({"dropped": true}))
    }
);

/// Every project tool, for one origin (agent or MCP).
pub fn project_toolset<A: ToolTeamLookup, Origin: ProjectOrigin>()
-> AsyncToolCollection<ProjectToolContext<A, Origin>> {
    AsyncToolCollection::new()
        .add_tool::<CreateCodeProject, ProjectToolContext<A, Origin>>()
        .add_tool::<ListCodeProjects, ProjectToolContext<A, Origin>>()
        .add_tool::<ListFiles, ProjectToolContext<A, Origin>>()
        .add_tool::<ReadFiles, ProjectToolContext<A, Origin>>()
        .add_tool::<WriteFiles, ProjectToolContext<A, Origin>>()
        .add_tool::<ProjectHistory, ProjectToolContext<A, Origin>>()
        .add_tool::<DiffProject, ProjectToolContext<A, Origin>>()
        .add_tool::<RestoreProject, ProjectToolContext<A, Origin>>()
        .add_tool::<CreateDraft, ProjectToolContext<A, Origin>>()
        .add_tool::<MergeDraft, ProjectToolContext<A, Origin>>()
        .add_tool::<DropDraft, ProjectToolContext<A, Origin>>()
}

#[cfg(test)]
mod test;
