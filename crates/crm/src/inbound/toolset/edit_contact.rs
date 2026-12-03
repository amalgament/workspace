//! EditContact tool: rename a CRM contact, or hide or unhide it.

use ai_toolset::{AsyncTool, RequestContext, ServiceContext, ToolCallError, ToolResult};
use ai_toolset::{ToolAnnotated, ToolAnnotations};
use async_trait::async_trait;
use entity_access::domain::{
    models::{EditAccessLevel, ViewAccessLevel},
    ports::EntityAccessService,
};
use properties::PropertiesService;
use schemars::JsonSchema;
use serde::Deserialize;
use uuid::Uuid;

use crate::domain::{
    model::CrmError,
    service::{CrmService, validate_display_name},
};

use super::{CrmToolContext, ToolContact, contact_receipt, crm_error};

/// Rename, hide or unhide a contact.
#[derive(Debug, Deserialize, JsonSchema, Clone)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "EditContact",
    description = "Change a contact in the user's team CRM: rename it, or hide it from the CRM's lists (hidden: true) or show it again (hidden: false). Hiding deletes nothing and only a team admin or owner can hide or unhide. Pass at least one of name and hidden. A contact's email cannot be changed."
)]
pub struct EditContact {
    /// The contact.
    #[schemars(description = "The CRM contact id, from SearchContacts or GetContact.")]
    pub contact_id: Uuid,
    /// New name.
    #[schemars(description = "A new display name for the contact.")]
    #[serde(default)]
    pub name: Option<String>,
    /// Hide or show.
    #[schemars(description = "true hides the contact from CRM lists; false shows it again.")]
    #[serde(default)]
    pub hidden: Option<bool>,
}

impl ToolAnnotated for EditContact {
    const ANNOTATIONS: ToolAnnotations =
        ToolAnnotations::destructive("Edit CRM contact").with_idempotent();
}

#[async_trait]
impl<CSvc, ESvc, PSvc> AsyncTool<CrmToolContext<CSvc, ESvc, PSvc>> for EditContact
where
    CSvc: CrmService,
    ESvc: EntityAccessService,
    PSvc: PropertiesService,
{
    type Output = ToolContact;

    #[tracing::instrument(skip_all, fields(user_id=?request_context.user_id, contact_id=%self.contact_id), err)]
    async fn call(
        &self,
        service_context: ServiceContext<CrmToolContext<CSvc, ESvc, PSvc>>,
        request_context: RequestContext,
    ) -> ToolResult<Self::Output> {
        if self.name.is_none() && self.hidden.is_none() {
            return Err(ToolCallError {
                description: "pass a new name, hidden, or both".to_string(),
                internal_error: anyhow::anyhow!("EditContact with nothing to change"),
            });
        }
        // A name the rename would refuse is refused here, before the hide is
        // written: a call either makes every change it names or none.
        let name = self
            .name
            .as_deref()
            .map(validate_display_name)
            .transpose()
            .map_err(crm_error)?;
        let access = &*service_context.entity_access_service;
        // The level each route requires: view to read and rename
        // (`PUT /crm/contacts/{id}/name`), edit to hide
        // (`PUT /crm/contacts/{id}/hidden`). Both are checked before either
        // change is made.
        let view = contact_receipt::<ViewAccessLevel, _>(access, &request_context, self.contact_id)
            .await?;
        let edit = match self.hidden {
            Some(_) => Some(
                contact_receipt::<EditAccessLevel, _>(access, &request_context, self.contact_id)
                    .await?,
            ),
            None => None,
        };
        // Hiding first: the service refuses it below admin, and then nothing
        // has been renamed.
        if let (Some(hidden), Some(edit)) = (self.hidden, &edit) {
            service_context
                .service
                .set_contact_hidden(edit, hidden)
                .await
                .map_err(crm_error)?;
        }
        if let Some(name) = name {
            service_context
                .service
                .set_contact_name(&view, name)
                .await
                .map_err(crm_error)?;
        }
        service_context
            .service
            .get_contact_for_team(&view)
            .await
            .map_err(crm_error)?
            .map(|detail| ToolContact::from(detail.contact))
            .ok_or_else(|| crm_error(CrmError::ContactNotFoundForTeam))
    }
}
