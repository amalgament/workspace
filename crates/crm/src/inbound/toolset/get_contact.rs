//! GetContact tool: read one CRM contact by id or by email.

use ai_toolset::{AsyncTool, RequestContext, ServiceContext, ToolCallError, ToolResult};
use ai_toolset::{ToolAnnotated, ToolAnnotations};
use async_trait::async_trait;
use entity_access::domain::{models::ViewAccessLevel, ports::EntityAccessService};
use properties::PropertiesService;
use schemars::JsonSchema;
use serde::Deserialize;
use uuid::Uuid;

use crate::domain::{model::CrmError, service::CrmService};

use super::{CrmToolContext, ToolContact, caller_team_receipt, contact_receipt, crm_error};

/// Read one contact.
#[derive(Debug, Deserialize, JsonSchema, Clone)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "GetContact",
    description = "Read one contact from the user's team CRM, by its id or by its email address: name, email, company and last interaction. Pass exactly one of contactId and email. Use SearchContacts to find a contact by part of a name or email, and GetCompany for everyone at a company."
)]
pub struct GetContact {
    /// The contact's id.
    #[schemars(description = "The CRM contact id.")]
    #[serde(default)]
    pub contact_id: Option<Uuid>,
    /// The contact's email.
    #[schemars(description = "The contact's full email address, e.g. \"jane@example.com\".")]
    #[serde(default)]
    pub email: Option<String>,
}

impl ToolAnnotated for GetContact {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::read_only("Get CRM contact");
}

#[async_trait]
impl<CSvc, ESvc, PSvc> AsyncTool<CrmToolContext<CSvc, ESvc, PSvc>> for GetContact
where
    CSvc: CrmService,
    ESvc: EntityAccessService,
    PSvc: PropertiesService,
{
    type Output = ToolContact;

    #[tracing::instrument(skip_all, fields(user_id=?request_context.user_id, contact_id=?self.contact_id), err)]
    async fn call(
        &self,
        service_context: ServiceContext<CrmToolContext<CSvc, ESvc, PSvc>>,
        request_context: RequestContext,
    ) -> ToolResult<Self::Output> {
        let email = self.email.as_deref().map(str::trim).unwrap_or_default();
        let contact = match (self.contact_id, email.is_empty()) {
            // The same check and call as `GET /crm/contacts/{contact_id}`.
            (Some(contact_id), true) => {
                let receipt = contact_receipt::<ViewAccessLevel, _>(
                    &*service_context.entity_access_service,
                    &request_context,
                    contact_id,
                )
                .await?;
                service_context
                    .service
                    .get_contact_for_team(&receipt)
                    .await
                    .map_err(crm_error)?
                    .map(|detail| detail.contact)
            }
            // The same check and call as `GET /crm/contacts/by-email`.
            (None, false) => {
                let (team, _) =
                    caller_team_receipt(&*service_context.entity_access_service, &request_context)
                        .await?;
                service_context
                    .service
                    .get_contact_by_email(&team, email)
                    .await
                    .map_err(crm_error)?
            }
            _ => {
                return Err(ToolCallError {
                    description: "pass exactly one of contactId and email".to_string(),
                    internal_error: anyhow::anyhow!("GetContact needs one of contactId and email"),
                });
            }
        };
        contact
            .map(ToolContact::from)
            .ok_or_else(|| crm_error(CrmError::ContactNotFoundForTeam))
    }
}
