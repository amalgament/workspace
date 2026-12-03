//! User-invoked explicit memory edits, team memory, and authorized
//! professional activity reads.
use crate::domain::{
    MemoryService, models::*, ports::ComposedMemoryRepo, service::MemoryServiceImpl,
};
use ai_toolset::{
    AsyncTool, AsyncToolCollection, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations,
    ToolCallError, ToolResult,
};
use chrono::NaiveDate;
use schemars::JsonSchema;
use serde::Deserialize;
use std::sync::Arc;

#[cfg(test)]
mod test;

pub struct MemoryToolContext<R> {
    pub service: Arc<MemoryServiceImpl<R>>,
}
impl<R> Clone for MemoryToolContext<R> {
    fn clone(&self) -> Self {
        Self {
            service: self.service.clone(),
        }
    }
}

pub fn memory_toolset<R: ComposedMemoryRepo>() -> AsyncToolCollection<MemoryToolContext<R>> {
    AsyncToolCollection::new()
        .add_tool::<ReadMemory, MemoryToolContext<R>>()
        .add_tool::<UpdateMemory, MemoryToolContext<R>>()
        .add_tool::<GetUserActivity, MemoryToolContext<R>>()
        .add_tool::<ReadTeamMemory, MemoryToolContext<R>>()
        .add_tool::<UpdateTeamMemory, MemoryToolContext<R>>()
        .add_tool::<ProposeTeamMemory, MemoryToolContext<R>>()
        .add_tool::<DecideTeamMemoryProposal, MemoryToolContext<R>>()
}

#[derive(Deserialize, JsonSchema)]
#[schemars(
    title = "ReadMemory",
    description = "Read your private explicit memory and revision before a remember/forget edit. Content is one-based lines; use the returned revision for UpdateMemory. Generated activity and profiles are separate."
)]
pub struct ReadMemory {}
impl ToolAnnotated for ReadMemory {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::read_only("Read memory");
}
#[async_trait::async_trait]
impl<R: ComposedMemoryRepo> AsyncTool<MemoryToolContext<R>> for ReadMemory {
    type Output = ExplicitMemory;
    async fn call(
        &self,
        ctx: ServiceContext<MemoryToolContext<R>>,
        req: RequestContext,
    ) -> ToolResult<Self::Output> {
        ctx.service
            .explicit(&req.user_id)
            .await
            .map_err(memory_error)
    }
}

#[derive(Deserialize, JsonSchema)]
#[schemars(
    title = "UpdateMemory",
    description = "Change your private explicit memory only when you explicitly ask to remember, correct, or forget something. ReadMemory first. Never save inferred preferences automatically. Private/sensitive information is rejected. A stale revision makes no change: reread and reconcile before another edit."
)]
pub struct UpdateMemory {
    #[schemars(
        description = "The exact revision returned by ReadMemory or the last successful edit."
    )]
    pub revision: i64,
    pub edit: MemoryEdit,
}
impl ToolAnnotated for UpdateMemory {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::destructive("Update memory").with_idempotent();
}
#[async_trait::async_trait]
impl<R: ComposedMemoryRepo> AsyncTool<MemoryToolContext<R>> for UpdateMemory {
    type Output = ExplicitMemory;
    async fn call(
        &self,
        ctx: ServiceContext<MemoryToolContext<R>>,
        req: RequestContext,
    ) -> ToolResult<Self::Output> {
        ctx.service
            .update_memory(req.user_id, self.revision, &self.edit)
            .await
            .map_err(memory_error)
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "GetUserActivity",
    description = "Read privacy-reviewed professional activity for yourself or a current teammate. Reports use UTC calendar days, Monday-start weeks, and calendar months. Empty results mean no stored activity, not no work. At most 366 days per request."
)]
pub struct GetUserActivity {
    #[schemars(description = "A macro| user id, or omit for yourself.")]
    pub user_id: Option<String>,
    #[schemars(description = "Inclusive first UTC date (YYYY-MM-DD).")]
    pub start: NaiveDate,
    #[schemars(description = "Inclusive last UTC date (YYYY-MM-DD).")]
    pub end: NaiveDate,
}
impl ToolAnnotated for GetUserActivity {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::read_only("Get user activity");
}
#[async_trait::async_trait]
impl<R: ComposedMemoryRepo> AsyncTool<MemoryToolContext<R>> for GetUserActivity {
    type Output = ActivityReports;
    async fn call(
        &self,
        ctx: ServiceContext<MemoryToolContext<R>>,
        req: RequestContext,
    ) -> ToolResult<Self::Output> {
        let user = match &self.user_id {
            Some(id) => {
                macro_user_id::user_id::MacroUserIdStr::try_from(id.clone()).map_err(|e| {
                    ToolCallError {
                        description: "Invalid Macro user id".into(),
                        internal_error: e.into(),
                    }
                })?
            }
            None => req.user_id.clone(),
        };
        ctx.service
            .get_user_activity(req.user_id, user, self.start, self.end)
            .await
            .map(|reports| ActivityReports { reports })
            .map_err(memory_error)
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "ReadTeamMemory",
    description = "Read your team's memory (facts about the business every member's AI knows) and its revision before UpdateTeamMemory. Admins also get the proposals waiting for their decision."
)]
pub struct ReadTeamMemory {
    #[schemars(description = "The team's id. Omit when you are on one team.")]
    pub team_id: Option<macro_uuid::Uuid>,
}
impl ToolAnnotated for ReadTeamMemory {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::read_only("Read team memory");
}
#[async_trait::async_trait]
impl<R: ComposedMemoryRepo> AsyncTool<MemoryToolContext<R>> for ReadTeamMemory {
    type Output = TeamMemory;
    async fn call(
        &self,
        ctx: ServiceContext<MemoryToolContext<R>>,
        req: RequestContext,
    ) -> ToolResult<Self::Output> {
        ctx.service
            .team_memory(&req.user_id, self.team_id)
            .await
            .map_err(memory_error)
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "UpdateTeamMemory",
    description = "Change your team's memory only when a person explicitly asks you to remember, correct or forget something for the team. For a fact you noticed yourself, use ProposeTeamMemory instead. ReadTeamMemory first. Any member may insert a line; replacing or deleting a line needs a team admin. One fact about the business per line: never a person's details, customer personal data, message contents or credentials. A stale revision makes no change: reread and reconcile."
)]
pub struct UpdateTeamMemory {
    #[schemars(description = "The team's id. Omit when you are on one team.")]
    pub team_id: Option<macro_uuid::Uuid>,
    #[schemars(
        description = "The exact revision returned by ReadTeamMemory or the last successful edit."
    )]
    pub revision: i64,
    pub edit: MemoryEdit,
}
impl ToolAnnotated for UpdateTeamMemory {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::destructive("Update team memory").with_idempotent();
}
#[async_trait::async_trait]
impl<R: ComposedMemoryRepo> AsyncTool<MemoryToolContext<R>> for UpdateTeamMemory {
    type Output = TeamMemory;
    async fn call(
        &self,
        ctx: ServiceContext<MemoryToolContext<R>>,
        req: RequestContext,
    ) -> ToolResult<Self::Output> {
        ctx.service
            .edit_team_memory(req.user_id, self.team_id, self.revision, &self.edit)
            .await
            .map_err(memory_error)
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "ProposeTeamMemory",
    description = "Propose one lasting fact about the team's business that you learned (what it sells, its vocabulary, its systems, its rules) so every member's AI knows it. It is saved only when a team admin accepts it; tell the person it is waiting for an admin. Never a person's details, customer personal data, message contents or credentials. Check ReadTeamMemory first so you do not propose what is already there."
)]
pub struct ProposeTeamMemory {
    #[schemars(description = "The team's id. Omit when you are on one team.")]
    pub team_id: Option<macro_uuid::Uuid>,
    #[schemars(description = "The fact, as one short line.")]
    pub content: String,
}
impl ToolAnnotated for ProposeTeamMemory {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::additive("Propose team memory").with_idempotent();
}
#[async_trait::async_trait]
impl<R: ComposedMemoryRepo> AsyncTool<MemoryToolContext<R>> for ProposeTeamMemory {
    type Output = TeamMemoryProposal;
    async fn call(
        &self,
        ctx: ServiceContext<MemoryToolContext<R>>,
        req: RequestContext,
    ) -> ToolResult<Self::Output> {
        ctx.service
            .propose_team_memory(req.user_id, self.team_id, &self.content)
            .await
            .map_err(memory_error)
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "DecideTeamMemoryProposal",
    description = "Accept or dismiss a proposed team memory fact, only on a team admin's explicit word in this conversation. Accepting appends the line to team memory. Only team admins may decide."
)]
pub struct DecideTeamMemoryProposal {
    #[schemars(description = "The proposal's id from ReadTeamMemory.")]
    pub proposal_id: macro_uuid::Uuid,
    #[schemars(description = "true to accept, false to dismiss.")]
    pub accept: bool,
}
impl ToolAnnotated for DecideTeamMemoryProposal {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::destructive("Decide team memory proposal").with_idempotent();
}
#[async_trait::async_trait]
impl<R: ComposedMemoryRepo> AsyncTool<MemoryToolContext<R>> for DecideTeamMemoryProposal {
    type Output = TeamMemory;
    async fn call(
        &self,
        ctx: ServiceContext<MemoryToolContext<R>>,
        req: RequestContext,
    ) -> ToolResult<Self::Output> {
        ctx.service
            .decide_team_memory_proposal(req.user_id, self.proposal_id, self.accept)
            .await
            .map_err(memory_error)
    }
}

fn memory_error(error: crate::domain::MemoryError) -> ToolCallError {
    let description = match &error {
        crate::domain::MemoryError::Db(_)
        | crate::domain::MemoryError::Other(_)
        | crate::domain::MemoryError::AgentError(_) => {
            "Memory is temporarily unavailable".to_owned()
        }
        _ => error.to_string(),
    };
    ToolCallError {
        description,
        internal_error: error.into(),
    }
}
