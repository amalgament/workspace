//! SearchContacts tool: list or search the team's CRM contacts.

use ai_toolset::{AsyncTool, RequestContext, ServiceContext, ToolResult};
use ai_toolset::{ToolAnnotated, ToolAnnotations};
use async_trait::async_trait;
use entity_access::domain::ports::EntityAccessService;
use properties::PropertiesService;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::domain::service::{CrmService, MAX_CONTACT_SEARCH_LIMIT};

use super::{CrmToolContext, ToolContact, caller_team_receipt, crm_error};

/// Contacts returned when the call gives no limit.
const DEFAULT_LIMIT: u16 = 50;

/// List or search contacts.
#[derive(Debug, Deserialize, JsonSchema, Clone)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "SearchContacts",
    description = "List or search the contacts in the user's team CRM, most recently interacted first. With a query, returns contacts whose name or email contains it; without one, lists the most recent contacts. Returns each contact's id, name, email and company id."
)]
pub struct SearchContacts {
    /// Text to match.
    #[schemars(
        description = "Text the contact's name or email must contain, in any letter case. Omit to list the most recent contacts."
    )]
    #[serde(default)]
    pub query: Option<String>,
    /// How many to return.
    #[schemars(description = "How many contacts to return, 1 to 500; 50 when left out.")]
    #[serde(default)]
    pub limit: Option<u16>,
}

impl ToolAnnotated for SearchContacts {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::read_only("Search CRM contacts");
}

/// The contacts a search returns.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SearchContactsResponse {
    /// Matching contacts, most recently interacted first.
    pub contacts: Vec<ToolContact>,
    /// True when the list filled the limit, so more contacts may match.
    pub more_may_match: bool,
}

#[async_trait]
impl<CSvc, ESvc, PSvc> AsyncTool<CrmToolContext<CSvc, ESvc, PSvc>> for SearchContacts
where
    CSvc: CrmService,
    ESvc: EntityAccessService,
    PSvc: PropertiesService,
{
    type Output = SearchContactsResponse;

    #[tracing::instrument(skip_all, fields(user_id=?request_context.user_id), err)]
    async fn call(
        &self,
        service_context: ServiceContext<CrmToolContext<CSvc, ESvc, PSvc>>,
        request_context: RequestContext,
    ) -> ToolResult<Self::Output> {
        // The same check and call as `GET /crm/contacts`: the caller's own
        // team, with hidden contacts only for its admins and owner.
        let (team, _) =
            caller_team_receipt(&*service_context.entity_access_service, &request_context).await?;
        let limit = self
            .limit
            .unwrap_or(DEFAULT_LIMIT)
            .clamp(1, MAX_CONTACT_SEARCH_LIMIT);
        let contacts: Vec<ToolContact> = service_context
            .service
            .search_contacts(&team, self.query.as_deref().unwrap_or_default(), limit)
            .await
            .map_err(crm_error)?
            .into_iter()
            .map(ToolContact::from)
            .collect();
        Ok(SearchContactsResponse {
            more_may_match: contacts.len() >= usize::from(limit),
            contacts,
        })
    }
}
