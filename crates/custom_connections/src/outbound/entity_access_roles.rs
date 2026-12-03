//! Team standing from entity access: the person's team, and whether they
//! own or administer it.

use std::sync::Arc;

use entity_access::domain::models::TeamRole;
use entity_access::domain::ports::EntityAccessService;
use macro_user_id::user_id::MacroUserIdStr;

use crate::domain::ports::{TeamRoles, TeamStanding};

/// [`TeamRoles`] over entity access.
pub struct EntityAccessTeamRoles<Access>(pub Arc<Access>);

impl<Access> Clone for EntityAccessTeamRoles<Access> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<Access: EntityAccessService> TeamRoles for EntityAccessTeamRoles<Access> {
    async fn standing(
        &self,
        user: &MacroUserIdStr<'_>,
    ) -> Result<Option<TeamStanding>, rootcause::Report> {
        let team = self
            .0
            .get_user_team(user)
            .await
            .map_err(|error| rootcause::Report::new(error).into_dynamic())?;
        Ok(team.map(|info| TeamStanding {
            team: info.team_id,
            manages: matches!(info.role, TeamRole::Owner | TeamRole::Admin),
        }))
    }
}
