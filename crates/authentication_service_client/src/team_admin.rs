//! Team administration as a team admin: the `/team` routes the team settings
//! page uses, called with the internal key and the acting user, so the
//! service checks that user's team role the same way.

use crate::AuthServiceClient;
use crate::error::AuthServiceClientError;

#[cfg(test)]
mod test;

/// Header naming the user an internal request acts for.
const ACTING_USER_HEADER: &str = "x-internal-macro-user-id";

/// Why a team change did not happen.
#[derive(Debug, thiserror::Error)]
pub enum TeamAdminClientError {
    /// The service refused the change (a 4xx); the message says why.
    #[error("{message}")]
    Refused {
        /// The response status.
        status: u16,
        /// The service's reason.
        message: String,
    },
    /// The request failed or the service errored.
    #[error(transparent)]
    Failed(#[from] AuthServiceClientError),
}

#[derive(serde::Deserialize)]
struct ErrorBody {
    message: String,
}

async fn refusal_or_failure(res: reqwest::Response) -> TeamAdminClientError {
    let status = res.status();
    if status.is_client_error() {
        let message = match res.json::<ErrorBody>().await {
            Ok(body) => body.message,
            Err(_) => status
                .canonical_reason()
                .unwrap_or("request refused")
                .to_string(),
        };
        return TeamAdminClientError::Refused {
            status: status.as_u16(),
            message,
        };
    }
    TeamAdminClientError::Failed(AuthServiceClientError::InternalServerError {
        details: res.text().await.unwrap_or_default(),
    })
}

/// A role `PATCH /team` can give.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TeamMemberRole {
    /// Team admin.
    Admin,
    /// Regular member.
    Member,
}

#[derive(serde::Serialize)]
struct InviteEntry<'a> {
    email: &'a str,
}

#[derive(serde::Serialize)]
struct InviteBody<'a> {
    invites: [InviteEntry<'a>; 1],
}

#[derive(serde::Serialize)]
struct RoleUpdate<'a> {
    team_user_id: &'a str,
    role: TeamMemberRole,
}

#[derive(serde::Serialize, Default)]
struct PatchBody<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_role_updates: Option<[RoleUpdate<'a>; 1]>,
}

fn send_error(e: reqwest::Error) -> TeamAdminClientError {
    TeamAdminClientError::Failed(AuthServiceClientError::RequestBuildError {
        details: e.to_string(),
    })
}

impl AuthServiceClient {
    /// `POST /team/invite` for one address. True when a new invite was
    /// sent, false when the address already had one.
    #[tracing::instrument(skip(self, acting_user_id, email), err)]
    pub async fn team_invite(
        &self,
        acting_user_id: &str,
        email: &str,
    ) -> Result<bool, TeamAdminClientError> {
        let res = self
            .client
            .post(format!("{}/team/invite", self.url))
            .header(ACTING_USER_HEADER, acting_user_id)
            .json(&InviteBody {
                invites: [InviteEntry { email }],
            })
            .send()
            .await
            .map_err(send_error)?;
        match res.status() {
            reqwest::StatusCode::CREATED => Ok(true),
            reqwest::StatusCode::NOT_MODIFIED => Ok(false),
            _ => Err(refusal_or_failure(res).await),
        }
    }

    /// `PATCH /team` renaming the team.
    #[tracing::instrument(skip(self, acting_user_id, name), err)]
    pub async fn team_rename(
        &self,
        acting_user_id: &str,
        name: &str,
    ) -> Result<(), TeamAdminClientError> {
        self.team_patch(
            acting_user_id,
            &PatchBody {
                name: Some(name),
                ..PatchBody::default()
            },
        )
        .await
    }

    /// `PATCH /team` giving one member a role.
    #[tracing::instrument(skip(self, acting_user_id, user_id), err)]
    pub async fn team_set_member_role(
        &self,
        acting_user_id: &str,
        user_id: &str,
        role: TeamMemberRole,
    ) -> Result<(), TeamAdminClientError> {
        self.team_patch(
            acting_user_id,
            &PatchBody {
                user_role_updates: Some([RoleUpdate {
                    team_user_id: user_id,
                    role,
                }]),
                ..PatchBody::default()
            },
        )
        .await
    }

    async fn team_patch(
        &self,
        acting_user_id: &str,
        body: &PatchBody<'_>,
    ) -> Result<(), TeamAdminClientError> {
        let res = self
            .client
            .patch(format!("{}/team", self.url))
            .header(ACTING_USER_HEADER, acting_user_id)
            .json(body)
            .send()
            .await
            .map_err(send_error)?;
        if res.status().is_success() {
            return Ok(());
        }
        Err(refusal_or_failure(res).await)
    }

    /// `DELETE /team/remove/{user_id}`.
    #[tracing::instrument(skip(self, acting_user_id, user_id), err)]
    pub async fn team_remove_member(
        &self,
        acting_user_id: &str,
        user_id: &str,
    ) -> Result<(), TeamAdminClientError> {
        let mut url = reqwest::Url::parse(&format!("{}/team/remove/", self.url)).map_err(|e| {
            TeamAdminClientError::Failed(AuthServiceClientError::RequestBuildError {
                details: e.to_string(),
            })
        })?;
        // The id holds `|` and `@`; push it as one escaped path segment.
        url.path_segments_mut()
            .map_err(|()| {
                TeamAdminClientError::Failed(AuthServiceClientError::RequestBuildError {
                    details: "base url cannot take a path".to_string(),
                })
            })?
            .pop_if_empty()
            .push(user_id);
        let res = self
            .client
            .delete(url)
            .header(ACTING_USER_HEADER, acting_user_id)
            .send()
            .await
            .map_err(send_error)?;
        if res.status().is_success() {
            return Ok(());
        }
        Err(refusal_or_failure(res).await)
    }

    /// `POST /team/auto-join-domain/toggle`. Returns the auto-join domain
    /// after the toggle.
    #[tracing::instrument(skip(self, acting_user_id), err)]
    pub async fn team_toggle_auto_join_domain(
        &self,
        acting_user_id: &str,
    ) -> Result<Option<String>, TeamAdminClientError> {
        #[derive(serde::Deserialize)]
        struct Toggled {
            auto_join_domain: Option<String>,
        }
        let res = self
            .client
            .post(format!("{}/team/auto-join-domain/toggle", self.url))
            .header(ACTING_USER_HEADER, acting_user_id)
            .send()
            .await
            .map_err(send_error)?;
        if !res.status().is_success() {
            return Err(refusal_or_failure(res).await);
        }
        let toggled: Toggled = res.json().await.map_err(send_error)?;
        Ok(toggled.auto_join_domain)
    }
}
