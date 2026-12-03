//! Team memory: facts about a team's business that every current member's
//! agents read.
//!
//! Who may do what is decided here, not in a tool or route:
//! - any current member adds a line (an explicit request) or proposes one
//!   (something an agent noticed);
//! - only an admin replaces or deletes a line, and only an admin accepts or
//!   dismisses a proposal. A proposal reaches team memory only through that
//!   acceptance; nothing an agent infers is saved on its own.
//!
//! Every new line passes the privacy judge before it is stored; deletion is
//! always allowed so an admin can remove anything.
use super::MemoryServiceImpl;
use crate::domain::{models::*, ports::*};
use macro_user_id::user_id::MacroUserIdStr;
use macro_uuid::Uuid;

#[cfg(test)]
mod test;

impl<R: ComposedMemoryRepo> MemoryServiceImpl<R> {
    /// The team's memory as `user` sees it: pending proposals only for admins.
    #[tracing::instrument(skip_all, err)]
    pub async fn team_memory(
        &self,
        user: &MacroUserIdStr<'static>,
        team: Option<Uuid>,
    ) -> Result<TeamMemory> {
        let (team, role) = self.team_role(user, team).await?;
        self.view(team, role).await
    }

    /// Apply one line edit at `revision`. Members may only insert; replacing
    /// or deleting a line needs an admin.
    #[tracing::instrument(skip_all, err)]
    pub async fn edit_team_memory(
        &self,
        user: MacroUserIdStr<'static>,
        team: Option<Uuid>,
        revision: i64,
        edit: &MemoryEdit,
    ) -> Result<TeamMemory> {
        let (team, role) = self.team_role(&user, team).await?;
        if !matches!(edit, MemoryEdit::Insert { .. }) && role < TeamMemoryRole::Admin {
            return Err(MemoryError::AdminOnly);
        }
        let current = self.repo.team_memory(team).await?;
        if current.revision != revision {
            return Err(MemoryError::Conflict);
        }
        let content = fit(edit.apply(&current.content)?)?;
        if let Some(line) = edit.content() {
            self.review_team_line(&user, line).await?;
        }
        // The log keeps the line written, or for a deletion the line removed.
        let logged = match edit {
            MemoryEdit::Delete { line } => current
                .content
                .lines()
                .nth(line.saturating_sub(1))
                .map(str::to_owned),
            _ => edit.content().map(str::to_owned),
        };
        self.repo
            .save_team_memory(
                team,
                &user,
                revision,
                &content,
                edit.team_action(),
                logged.as_deref(),
            )
            .await?;
        self.view(team, role).await
    }

    /// Queue a fact for an admin to accept. It is privacy-reviewed now, so
    /// admins only see lines that could be saved.
    #[tracing::instrument(skip_all, err)]
    pub async fn propose_team_memory(
        &self,
        user: MacroUserIdStr<'static>,
        team: Option<Uuid>,
        content: &str,
    ) -> Result<TeamMemoryProposal> {
        let (team, _) = self.team_role(&user, team).await?;
        // Validate it as the line it would become.
        MemoryEdit::Insert {
            line: 1,
            content: content.to_owned(),
        }
        .apply("")?;
        self.review_team_line(&user, content).await?;
        self.repo.propose_team_memory(team, &user, content).await
    }

    /// An admin accepts (appends the line) or dismisses a pending proposal.
    #[tracing::instrument(skip_all, fields(accept = accept), err)]
    pub async fn decide_team_memory_proposal(
        &self,
        user: MacroUserIdStr<'static>,
        proposal: Uuid,
        accept: bool,
    ) -> Result<TeamMemory> {
        let Some(proposal) = self.repo.pending_proposal(proposal).await? else {
            return Err(MemoryError::ProposalNotFound);
        };
        let role = self.teams.role(proposal.team_id, &user).await?;
        match role {
            None => return Err(MemoryError::NotTeamMember),
            Some(TeamMemoryRole::Member) => return Err(MemoryError::AdminOnly),
            Some(TeamMemoryRole::Admin) => {}
        }
        if accept {
            let current = self.repo.team_memory(proposal.team_id).await?;
            let line = current.content.lines().count() + 1;
            let content = fit(MemoryEdit::Insert {
                line,
                content: proposal.content.clone(),
            }
            .apply(&current.content)?)?;
            self.repo
                .accept_proposal(proposal.id, &user, current.revision, &content)
                .await?;
        } else {
            self.repo.dismiss_proposal(proposal.id, &user).await?;
        }
        self.view(proposal.team_id, TeamMemoryRole::Admin).await
    }

    /// The memory of each of `teams` that has any, for the prompt.
    pub(super) async fn team_sections(&self, teams: &[Uuid]) -> Result<Vec<String>> {
        let mut sections = Vec::new();
        for team in teams {
            let memory = self.repo.team_memory(*team).await?;
            if memory.content.is_empty() {
                continue;
            }
            sections.push(format!(
                "# Team memory (team {team}, revision {}; facts about this team's business, kept by its members)\n{}",
                memory.revision,
                super::numbered(&memory.content)
            ));
        }
        Ok(sections)
    }

    /// The team `user` means and their standing on it. With no team named,
    /// the user's only team.
    async fn team_role(
        &self,
        user: &MacroUserIdStr<'static>,
        team: Option<Uuid>,
    ) -> Result<(Uuid, TeamMemoryRole)> {
        let team = match team {
            Some(team) => team,
            None => {
                let teams = self.teams.members(user).await?;
                match teams.as_slice() {
                    [] => return Err(MemoryError::NotTeamMember),
                    [(team, _)] => *team,
                    _ => return Err(MemoryError::TeamRequired),
                }
            }
        };
        let role = self
            .teams
            .role(team, user)
            .await?
            .ok_or(MemoryError::NotTeamMember)?;
        Ok((team, role))
    }

    async fn view(&self, team: Uuid, role: TeamMemoryRole) -> Result<TeamMemory> {
        let memory = self.repo.team_memory(team).await?;
        let proposals = match role {
            TeamMemoryRole::Admin => self.repo.pending_proposals(team).await?,
            TeamMemoryRole::Member => Vec::new(),
        };
        Ok(TeamMemory {
            team_id: team,
            content: memory.content,
            revision: memory.revision,
            proposals,
        })
    }

    /// The privacy review of one new team line; a model call, so admitted first.
    async fn review_team_line(&self, user: &MacroUserIdStr<'static>, line: &str) -> Result<()> {
        self.admit(user).await?;
        self.judge
            .review(user.clone(), MemoryKind::Team, line)
            .await
    }
}

/// `content` when it fits the team memory cap.
fn fit(content: String) -> Result<String> {
    if content.len() > TEAM_MEMORY_BYTES {
        return Err(MemoryError::InvalidContent);
    }
    Ok(content)
}
