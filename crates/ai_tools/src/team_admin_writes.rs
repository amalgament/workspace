//! Team admin writes through the authentication service, which owns team
//! billing, events and invite email. The tools act as the admin there, so
//! that service checks the admin's role and owner rules the same way the
//! team settings page does.

use std::sync::Arc;

use authentication_service_client::{
    AuthServiceClient,
    team_admin::{TeamAdminClientError, TeamMemberRole},
};
use macro_user_id::user_id::MacroUserIdStr;
use teams::domain::team_admin::{AssignableTeamRole, TeamAdminError, TeamAdminWrites};

/// [`TeamAdminWrites`] over the authentication service. Without a client
/// (no internal key on this host) every write is unavailable.
#[derive(Clone)]
pub struct AuthServiceTeamWrites {
    client: Option<Arc<AuthServiceClient>>,
}

impl AuthServiceTeamWrites {
    /// Writes through `client`, when the host has one.
    pub fn new(client: Option<Arc<AuthServiceClient>>) -> Self {
        Self { client }
    }

    fn client(&self) -> Result<&AuthServiceClient, TeamAdminError> {
        self.client.as_deref().ok_or(TeamAdminError::Unavailable)
    }
}

fn write_error(err: TeamAdminClientError) -> TeamAdminError {
    match err {
        TeamAdminClientError::Refused { message, .. } => TeamAdminError::Refused(message),
        TeamAdminClientError::Failed(err) => TeamAdminError::Write(anyhow::Error::new(err)),
    }
}

impl TeamAdminWrites for AuthServiceTeamWrites {
    async fn invite(
        &self,
        acting: &MacroUserIdStr<'_>,
        email: &str,
    ) -> Result<bool, TeamAdminError> {
        self.client()?
            .team_invite(acting.as_ref(), email)
            .await
            .map_err(write_error)
    }

    async fn set_role(
        &self,
        acting: &MacroUserIdStr<'_>,
        user_id: &MacroUserIdStr<'_>,
        role: AssignableTeamRole,
    ) -> Result<(), TeamAdminError> {
        let role = match role {
            AssignableTeamRole::Admin => TeamMemberRole::Admin,
            AssignableTeamRole::Member => TeamMemberRole::Member,
        };
        self.client()?
            .team_set_member_role(acting.as_ref(), user_id.as_ref(), role)
            .await
            .map_err(write_error)
    }

    async fn remove(
        &self,
        acting: &MacroUserIdStr<'_>,
        user_id: &MacroUserIdStr<'_>,
    ) -> Result<(), TeamAdminError> {
        self.client()?
            .team_remove_member(acting.as_ref(), user_id.as_ref())
            .await
            .map_err(write_error)
    }

    async fn rename(&self, acting: &MacroUserIdStr<'_>, name: &str) -> Result<(), TeamAdminError> {
        self.client()?
            .team_rename(acting.as_ref(), name)
            .await
            .map_err(write_error)
    }

    async fn toggle_auto_join_domain(
        &self,
        acting: &MacroUserIdStr<'_>,
    ) -> Result<Option<String>, TeamAdminError> {
        self.client()?
            .team_toggle_auto_join_domain(acting.as_ref())
            .await
            .map_err(write_error)
    }
}
