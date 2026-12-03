//! Changes that grant access, behind a person's approval.
//!
//! Each gated tool applies its change with [`Approval::ApprovedByPerson`]: a
//! host that reviews in the turn registers it as a user tool, so it runs only
//! after the person approves. A host without that review wraps it in
//! [`SettingsLink`], which checks the change and returns the team settings
//! page with it filled in, for the person to apply there.

use super::{TeamAdminToolContext, admin_receipt, team_admin_error};
use crate::domain::team_admin::{AccessChange, TeamAdminService};
use ai_toolset::{
    AsyncTool, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations, ToolCallError,
    ToolKind, ToolResult,
};
use async_trait::async_trait;
use entity_access::domain::ports::EntityAccessService;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A tool whose change grants access.
pub trait GatedTeamChange {
    /// The change the call asks for.
    fn access_change(&self) -> Result<AccessChange, ToolCallError>;
}

/// Response from a [`SettingsLink`] tool.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AccessChangeLinkResponse {
    /// The team settings page with the change filled in.
    pub approval_url: String,
    /// What to tell the person.
    pub summary: String,
}

/// A gated tool that changes nothing: it checks the change and links to the
/// team settings page where a person applies it.
#[derive(Deserialize)]
#[serde(transparent)]
pub struct SettingsLink<T>(pub T);

impl<T: JsonSchema> JsonSchema for SettingsLink<T> {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        T::schema_name()
    }
    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        T::json_schema(generator)
    }
}

/// The link changes nothing, so it reads as read-only to MCP clients.
impl<T: ToolAnnotated> ToolAnnotated for SettingsLink<T> {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations {
        kind: ToolKind::ReadOnly,
        idempotent: true,
        ..T::ANNOTATIONS
    };
}

/// The settings page query a change fills in. The page reads `change` and
/// `email` or `member`.
fn settings_query(change: &AccessChange) -> Vec<(&'static str, String)> {
    match change {
        AccessChange::InviteOutsideDomain { email } => {
            vec![("change", "invite".into()), ("email", email.trim().into())]
        }
        AccessChange::MakeAdmin { user_id } => vec![
            ("change", "make-admin".into()),
            ("member", user_id.to_string()),
        ],
        AccessChange::RemoveMember { user_id } => {
            vec![("change", "remove".into()), ("member", user_id.to_string())]
        }
        AccessChange::TurnOnAutoJoin => vec![("change", "auto-join-on".into())],
    }
}

/// `settings_url` with the change filled in.
pub(super) fn approval_url(
    settings_url: &str,
    change: &AccessChange,
) -> Result<String, ToolCallError> {
    let mut url = url::Url::parse(settings_url).map_err(|err| ToolCallError {
        description: "the team settings link is not available here".to_string(),
        internal_error: anyhow::Error::new(err),
    })?;
    url.query_pairs_mut().extend_pairs(settings_query(change));
    Ok(url.into())
}

#[async_trait]
impl<T, ASvc, ESvc> AsyncTool<TeamAdminToolContext<ASvc, ESvc>> for SettingsLink<T>
where
    T: GatedTeamChange + Send + Sync + 'static,
    ASvc: TeamAdminService,
    ESvc: EntityAccessService,
{
    type Output = AccessChangeLinkResponse;

    #[tracing::instrument(skip_all, fields(user_id=?request_context.user_id), err)]
    async fn call(
        &self,
        service_context: ServiceContext<TeamAdminToolContext<ASvc, ESvc>>,
        request_context: RequestContext,
    ) -> ToolResult<Self::Output> {
        let change = self.0.access_change()?;
        let receipt =
            admin_receipt(&*service_context.entity_access_service, &request_context).await?;
        service_context
            .service
            .check_access_change(&receipt, &change)
            .await
            .map_err(team_admin_error)?;
        Ok(AccessChangeLinkResponse {
            approval_url: approval_url(&service_context.settings_url, &change)?,
            summary: "Nothing was changed. This needs a person's approval: give them this link to review and apply it in team settings.".to_string(),
        })
    }
}
