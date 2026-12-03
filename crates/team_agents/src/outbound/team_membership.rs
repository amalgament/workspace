//! Team membership through the teams domain service.

use std::sync::Arc;

use entity_access::domain::models::{AdminTeamRole, EntityAccessReceipt};
use macro_user_id::user_id::MacroUserIdStr;
use teams::domain::model::{RemoveUserFromTeamError, TeamError};
use teams::domain::team_repo::TeamService;

use crate::domain::models::TeamAgentError;
use crate::domain::ports::TeamMembership;

#[cfg(test)]
mod test;

/// What a staff support seat is told when it tries to add an agent teammate.
pub const SUPPORT_SEAT_REFUSAL: &str = "A support seat cannot add an agent teammate.";

/// The teams service's seat check as this domain's error: a seat is
/// forbidden, anything else is a failed check and refuses too.
fn seat_refusal(error: TeamError) -> TeamAgentError {
    match error {
        TeamError::StaffSupportSeat => TeamAgentError::Forbidden(SUPPORT_SEAT_REFUSAL),
        error => TeamAgentError::internal(error),
    }
}

/// Adds agents to teams with the teams service.
pub struct TeamsMembership<Teams> {
    teams: Arc<Teams>,
}

impl<Teams> TeamsMembership<Teams> {
    /// Wrap the teams service.
    pub fn new(teams: Arc<Teams>) -> Self {
        Self { teams }
    }
}

impl<Teams: TeamService> TeamMembership for TeamsMembership<Teams> {
    async fn refuse_support_seat(&self, user: &MacroUserIdStr<'_>) -> Result<(), TeamAgentError> {
        self.teams
            .refuse_staff_support_seat(user)
            .await
            .map_err(seat_refusal)
    }

    async fn add_agent(
        &self,
        receipt: EntityAccessReceipt<AdminTeamRole>,
        agent: &MacroUserIdStr<'_>,
    ) -> Result<(), TeamAgentError> {
        self.teams
            .add_team_agent(receipt, agent)
            .await
            .map(|_member| ())
            .map_err(TeamAgentError::internal)
    }

    async fn undo_add_agent(
        &self,
        receipt: EntityAccessReceipt<AdminTeamRole>,
        agent: &MacroUserIdStr<'_>,
    ) -> Result<(), TeamAgentError> {
        match self.teams.undo_team_agent_join(receipt, agent).await {
            Ok(()) | Err(RemoveUserFromTeamError::UserNotInTeam) => Ok(()),
            Err(error) => Err(TeamAgentError::internal(error)),
        }
    }

    async fn remove_agent(
        &self,
        receipt: EntityAccessReceipt<AdminTeamRole>,
        agent: &MacroUserIdStr<'_>,
    ) -> Result<(), TeamAgentError> {
        match self.teams.remove_team_agent(receipt, agent).await {
            Ok(()) | Err(RemoveUserFromTeamError::UserNotInTeam) => Ok(()),
            Err(error) => Err(TeamAgentError::internal(error)),
        }
    }
}
