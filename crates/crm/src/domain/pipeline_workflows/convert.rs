//! Converting a company pipeline to one that tracks contacts, for pipelines
//! imported before their deals could name a contact: each entry is matched
//! to the team's contact by the first address in one of its text fields.

use entity_access::domain::{
    models::{EditAccessLevel, ViewAccessLevel},
    ports::EntityAccessService,
};
use models_properties::service::property_value::PropertyValue;
use uuid::Uuid;

use databases::domain::models::Viewer;

use super::{
    ContactConversion, ContactConversionRequest, FieldKind, MAX_SCANNED_ROWS,
    PipelineWorkflowServiceImpl, WorkflowError,
};
use crate::domain::{
    model::CrmError,
    pipelines::{PipelineRecordType, PipelineService},
    service::{CrmService, normalize_contact_email},
};

/// The addresses a text cell lists, in order: separated by commas,
/// semicolons or whitespace.
pub(super) fn addresses(text: &str) -> Vec<&str> {
    text.split(|c: char| c == ',' || c == ';' || c.is_whitespace())
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect()
}

impl<Pipelines, Crm, Access> PipelineWorkflowServiceImpl<Pipelines, Crm, Access>
where
    Pipelines: PipelineService,
    Crm: CrmService,
    Access: EntityAccessService,
{
    pub(super) async fn convert(
        &self,
        viewer: &Viewer,
        pipeline: Uuid,
        request: ContactConversionRequest,
    ) -> Result<ContactConversion, WorkflowError> {
        let receipt = self.receipt::<EditAccessLevel>(viewer, pipeline).await?;
        let view = receipt.clone().try_into_requirement::<ViewAccessLevel>()?;
        let overview = self.overview(&view).await?;
        let tracked = &overview.pipeline.pipeline;
        match tracked.record_type {
            Some(PipelineRecordType::Company) => {}
            Some(PipelineRecordType::Contact) => {
                return Err(WorkflowError::Invalid(format!(
                    "Pipeline \"{}\" already tracks contacts.",
                    tracked.name
                )));
            }
            None => {
                return Err(WorkflowError::Invalid(format!(
                    "Pipeline \"{}\" tracks no company, so it has none to convert.",
                    tracked.name
                )));
            }
        }
        let team = self.team(viewer).await?.ok_or(WorkflowError::NoTeam)?;
        if team.team_id() != tracked.team_id || !team.has_admin_role() {
            return Err(WorkflowError::Forbidden(
                "Only an owner or admin of the pipeline's team may convert it to contacts.".into(),
            ));
        }
        let field = overview.field(&request.email_field)?;
        if field.kind != FieldKind::Text {
            return Err(WorkflowError::Invalid(format!(
                "Field \"{}\" is not a text field of addresses.",
                field.name
            )));
        }
        let (rows, complete) = self.scan(&view).await?;
        if !complete {
            return Err(WorkflowError::Invalid(format!(
                "Pipeline \"{}\" has more than {MAX_SCANNED_ROWS} entries, too many to convert at once.",
                tracked.name
            )));
        }

        let mut found = ContactConversion {
            dry_run: request.dry_run,
            entries: rows.len(),
            ..Default::default()
        };
        for row in &rows {
            let text = match row.cells.get(&field.id) {
                Some(PropertyValue::Str(text)) => text.as_str(),
                _ => "",
            };
            let listed = addresses(text);
            let Some(email) = listed
                .first()
                .and_then(|first| normalize_contact_email(first).ok())
            else {
                found.no_email.push(row.row_id);
                continue;
            };
            match self.crm.get_contact_by_email(&team, &email).await {
                Ok(Some(contact)) => {
                    found.matched.push((row.row_id, contact.id));
                    if listed.len() > 1 {
                        found.several_addresses.push(row.row_id);
                    }
                }
                Ok(None) => found.no_contact.push(row.row_id),
                // Several contacts hold the address; the email was valid.
                Err(CrmError::InvalidRequest(_)) => found.ambiguous.push(row.row_id),
                Err(error) => return Err(error.into()),
            }
        }
        if request.dry_run {
            return Ok(found);
        }
        let unmatched = found.unmatched();
        if unmatched > 0 && !request.leave_unmatched {
            return Err(WorkflowError::Invalid(format!(
                "{unmatched} of {} entries match no contact ({} without an address, {} with no contact, {} with several contacts). Run a dry run to list them, or pass leaveUnmatched to keep them on their company.",
                found.entries,
                found.no_email.len(),
                found.no_contact.len(),
                found.ambiguous.len()
            )));
        }
        let version = self
            .pipelines
            .convert_to_contacts(receipt, overview.version, found.matched.clone())
            .await?;
        found.converted = true;
        found.version = Some(version);
        Ok(found)
    }
}
