//! Memory composition root. The domain never depends on the combined tool host.
use crate::{ToolEmailToolContext, ToolServiceContext, base_toolset};
use macro_user_id::user_id::MacroUserIdStr;
use memory::{
    domain::{ports::*, service::MemoryServiceImpl},
    outbound::{
        generator::AgentMemoryGenerator,
        jev_judge::{JevMemoryJudge, UnconfiguredJudge},
        pg_memory_repo::PgMemoryRepo,
    },
};
use std::sync::Arc;
use teams::domain::team_repo::TeamRepository;

pub type ToolMemoryContext = memory::inbound::toolset::MemoryToolContext<PgMemoryRepo>;

struct MemoryTeamRepository<R>(R);
#[async_trait::async_trait]
impl<R: TeamRepository> MemoryTeams for MemoryTeamRepository<R> {
    #[tracing::instrument(skip_all, err)]
    async fn members(&self, user: &MacroUserIdStr<'_>) -> Result<Vec<(uuid::Uuid, Vec<String>)>> {
        let teams = self
            .0
            .get_user_teams(user)
            .await
            .map_err(|e| MemoryError::Other(anyhow::anyhow!(e)))?;
        let mut result = Vec::new();
        for team in teams {
            let members = self
                .0
                .get_team_members(team.id())
                .await
                .map_err(|e| MemoryError::Other(anyhow::anyhow!(e)))?;
            result.push((
                *team.id(),
                members
                    .into_iter()
                    .map(|m| m.user_id.as_ref().to_owned())
                    .collect(),
            ));
        }
        Ok(result)
    }

    /// Admins and the owner manage team memory; members add and propose.
    #[tracing::instrument(skip_all, fields(team_id = %team), err)]
    async fn role(
        &self,
        team: uuid::Uuid,
        user: &MacroUserIdStr<'_>,
    ) -> Result<Option<memory::domain::models::TeamMemoryRole>> {
        let members = self
            .0
            .get_team_members(&team)
            .await
            .map_err(|e| MemoryError::Other(anyhow::anyhow!(e)))?;
        Ok(members
            .into_iter()
            .find(|member| member.user_id.as_ref() == user.as_ref())
            .map(|member| match member.role {
                teams::domain::model::TeamRole::Member => {
                    memory::domain::models::TeamMemoryRole::Member
                }
                teams::domain::model::TeamRole::Admin | teams::domain::model::TeamRole::Owner => {
                    memory::domain::models::TeamMemoryRole::Admin
                }
            }))
    }
}

/// Activity presence comes from the activity log, which records authored
/// documents, task changes, sent email and channel messages.
struct MemoryActivityLog<R>(R);
#[async_trait::async_trait]
impl<R: activity::SubjectActivityPresence + Send + Sync> MemoryActivity for MemoryActivityLog<R> {
    #[tracing::instrument(skip_all, fields(date = %date), err)]
    async fn acted_on(&self, user: &MacroUserIdStr<'_>, date: chrono::NaiveDate) -> Result<bool> {
        let from = date.and_time(chrono::NaiveTime::MIN).and_utc();
        self.0
            .touched_between(user.as_ref(), from, from + chrono::Duration::days(1))
            .await
            .map_err(|e| MemoryError::Db(rootcause::report!(e).into_dynamic()))
    }
}

fn memory_activity(pool: sqlx::PgPool) -> Arc<dyn MemoryActivity> {
    Arc::new(MemoryActivityLog(
        activity::outbound::pg_activity_repo::PgActivityRepo::new(pool),
    ))
}

/// The privacy judge on the process's System One decision model
/// ([`jev::outbound::SystemOneJev::shared`]: TypeSafe's Jev, else Clef Flash).
/// Without one nothing passes review, so this host saves no memory.
pub fn build_memory_judge(recorder: Arc<dyn ai_usage::UsageRecorder>) -> Arc<dyn MemoryJudge> {
    match jev::outbound::SystemOneJev::shared() {
        Ok(Some(provider)) => Arc::new(JevMemoryJudge::new(jev::domain::JevClassifier::new(
            provider, recorder,
        ))),
        Err(error) => {
            tracing::error!(error = ?error, "memory privacy review is misconfigured; no memory will be saved");
            Arc::new(UnconfiguredJudge)
        }
        Ok(None) => {
            tracing::warn!(
                "no System One decision model (TYPESAFE_API_KEY, or CLOUDFLARE_ACCOUNT_ID and \
                 CLOUDFLARE_API_TOKEN); no memory will be saved on this host"
            );
            Arc::new(UnconfiguredJudge)
        }
    }
}

/// Build the daily generator with a deliberately bounded set of read capabilities.
pub fn build_memory_service(
    pool: sqlx::PgPool,
    context: ToolServiceContext,
) -> MemoryServiceImpl<PgMemoryRepo> {
    let mut toolset = base_toolset()
        .add_subtoolset::<ToolEmailToolContext>(email::inbound::toolset::mcp_toolset());
    // No shell, nested agents, connector discovery, mutations, memory reads, or
    // lazy tool loading: research cannot edit preferences or recursively read itself.
    toolset.tools.retain(|name, _| {
        matches!(
            name.as_str(),
            "ListEntities"
                | "NameSearch"
                | "ContentSearch"
                | "ReadContent"
                | "ReadMetadata"
                | "GetThread"
                | "ReadChannelMessages"
                | "ReadChannelThread"
                | "ReadChannelMessageContext"
        )
    });
    toolset.user_tools.clear();
    let judge = build_memory_judge(context.recorder.clone());
    let admission = context.admission.clone();
    let generator = AgentMemoryGenerator {
        recorder: context.recorder.clone(),
        context,
        tools: Arc::new(toolset),
        tool_prompt: prompt::DIRECT_TOOL_USE_PROMPT.to_string(),
    };
    MemoryServiceImpl::new(
        PgMemoryRepo::new(pool.clone()),
        Arc::new(generator),
        judge,
        Arc::new(MemoryTeamRepository(
            teams::outbound::team_repo::TeamRepositoryImpl::new(pool.clone()),
        )),
        memory_activity(pool),
    )
    .with_admission(admission)
}

/// Explicit edits require only the privacy judge, not the research host.
/// `admission` admits each edit's review: without it a prepaid deployment
/// refuses every memory write.
pub fn build_memory_tool_context(
    pool: sqlx::PgPool,
    recorder: Arc<dyn ai_usage::UsageRecorder>,
    admission: Arc<dyn ai_billing::domain::admission::AiAdmissionService>,
) -> ToolMemoryContext {
    let judge = build_memory_judge(recorder.clone());
    let generator = AgentMemoryGenerator {
        context: (),
        tools: Arc::new(ai_toolset::AsyncToolCollection::<()>::new()),
        tool_prompt: String::new(),
        recorder,
    };
    ToolMemoryContext {
        service: Arc::new(
            MemoryServiceImpl::new(
                PgMemoryRepo::new(pool.clone()),
                Arc::new(generator),
                judge,
                Arc::new(MemoryTeamRepository(
                    teams::outbound::team_repo::TeamRepositoryImpl::new(pool.clone()),
                )),
                memory_activity(pool),
            )
            .with_admission(admission),
        ),
    }
}
