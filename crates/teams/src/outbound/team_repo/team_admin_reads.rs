//! [`TeamAdminReads`] over MacroDB.

use macro_user_id::user_id::MacroUserIdStr;

use super::TeamRepositoryImpl;
use crate::domain::{
    model::{TeamError, TeamWithMembers},
    team_admin::TeamAdminReads,
    team_repo::TeamRepository,
};

#[cfg(test)]
mod test;

impl TeamAdminReads for TeamRepositoryImpl {
    async fn team_with_members(&self, team_id: &uuid::Uuid) -> Result<TeamWithMembers, TeamError> {
        self.get_team_by_id(team_id).await
    }

    async fn user_team_ids(
        &self,
        user_id: &MacroUserIdStr<'_>,
    ) -> Result<Vec<uuid::Uuid>, TeamError> {
        Ok(self
            .get_user_teams(user_id)
            .await?
            .iter()
            .map(|team| *team.id())
            .collect())
    }

    async fn is_staff_support_seat(&self, user_id: &MacroUserIdStr<'_>) -> Result<bool, TeamError> {
        self.has_staff_support_seat(user_id).await
    }
}
