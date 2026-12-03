//! The import crate's [`CrmWriter`] over the CRM's own record and pipeline
//! services, acting as Macro AI for the user, so a CRM import keeps the
//! access, validation and field rules of the CRM tools.

use std::collections::HashMap;
use std::sync::Arc;

use crm::domain::crm_transfer::{Created, CrmTransferRecords, TransferError, TransferRecords};
use crm::domain::pipeline_workflows::{
    EntryAddition, FieldInput, NewField, NewFieldKind, NewPipeline, PipelineWorkflowService,
    RecordTarget, WorkflowError,
};
use crm::domain::pipelines::{PipelineError, PipelineRecordType, PipelineSharing};
use databases::domain::models::{DatabaseError, Viewer};
use entity_access::domain::ports::EntityAccessService;
use import::domain::models::ImportSource;
use import::domain::ports::{
    CrmEntryRecord, CrmFieldKind, CrmRecordType, CrmWriteError, CrmWriter, ImportCalls,
    NewCrmPipeline,
};
use import::outbound::counted_proxy::CountedProxy;
use import_crm::checkpoint::ReadCheckpoints;
use import_crm::model::CrmConnections;
use macro_user_id::user_id::MacroUserIdStr;
use pipedream_mcp::domain::ports::{ConnectedAppProxy, ConnectionStore, ProviderAccounts};
use uuid::Uuid;

#[cfg(test)]
mod test;

use crate::tool_context::{
    ToolCrmService, ToolCrmToolContext, ToolEntityAccessService, ToolPipelineToolContext,
    ToolPipelineWorkflows, ToolTeamService,
};

/// The read-only CRM readers every host registers, over the user's
/// connected-app grants. Readers that resume keep their pages in
/// `checkpoints`. GoHighLevel's reader takes its settings from the
/// environment (`import_ghl::settings`).
pub fn crm_readers<Store, Proxy, Calls>(
    store: &Arc<Store>,
    proxy: &Option<Arc<Proxy>>,
    calls: &Arc<import::outbound::counted_proxy::ImportMeter<Calls>>,
    checkpoints: Arc<dyn ReadCheckpoints>,
) -> Vec<(ImportSource, Arc<dyn CrmConnections>)>
where
    Store: ConnectionStore + ProviderAccounts,
    Proxy: ConnectedAppProxy,
    Calls: ImportCalls,
{
    let counted = |source| CountedProxy::wrap(proxy, calls, source);
    vec![
        (
            ImportSource::Hubspot,
            Arc::new(import_hubspot::client::HubSpotConnections::new(
                store.clone(),
                counted(ImportSource::Hubspot),
            )),
        ),
        (
            ImportSource::Pipedrive,
            Arc::new(import_pipedrive::client::PipedriveConnections::new(
                store.clone(),
                counted(ImportSource::Pipedrive),
            )),
        ),
        (
            ImportSource::Attio,
            Arc::new(import_attio::client::AttioConnections::new(
                store.clone(),
                counted(ImportSource::Attio),
            )),
        ),
        (
            ImportSource::Salesforce,
            Arc::new(import_salesforce::client::SalesforceConnections::new(
                store.clone(),
                counted(ImportSource::Salesforce),
            )),
        ),
        (
            ImportSource::Close,
            Arc::new(import_close::client::CloseConnections::new(
                store.clone(),
                counted(ImportSource::Close),
            )),
        ),
        (
            ImportSource::Gohighlevel,
            Arc::new(import_ghl::client::GhlConnections::new(
                store.clone(),
                counted(ImportSource::Gohighlevel),
                checkpoints,
                // Per deployment: `GHL_IMPORT_*`, safe when unset (a dry run
                // at 2 requests a second, no custom fields, notes or tasks).
                import_ghl::settings::GhlSettings::from_lookup(macro_env_var::maybe_read_env),
            )),
        ),
    ]
}

/// Writes CRM imports into the user's team CRM.
pub struct CrmImportWriter {
    workflows: Arc<ToolPipelineWorkflows>,
    records: CrmTransferRecords<ToolCrmService, ToolEntityAccessService>,
    access: Arc<ToolEntityAccessService>,
    teams: Arc<ToolTeamService>,
    actor: bot_id::BotId,
    dnd: crm::outbound::dnd::PgDndRepo,
    contacts: crate::contact_properties::ContactProperties<
        crate::tool_context::ToolPropertiesService,
        ToolEntityAccessService,
    >,
}

impl CrmImportWriter {
    /// A writer over the pipeline tools' workflows and the CRM tools'
    /// records, matching owners against `teams`, recording do-not-contact
    /// in `dnd`.
    pub fn new(
        pipelines: &ToolPipelineToolContext,
        crm: &ToolCrmToolContext,
        teams: Arc<ToolTeamService>,
        dnd: crm::outbound::dnd::PgDndRepo,
    ) -> Self {
        Self {
            workflows: pipelines.service.clone(),
            records: CrmTransferRecords::new(
                crm.service.clone(),
                crm.entity_access_service.clone(),
            ),
            access: crm.entity_access_service.clone(),
            teams,
            actor: pipelines.actor,
            dnd,
            contacts: crate::contact_properties::ContactProperties::new(
                crm.properties.clone(),
                crm.entity_access_service.clone(),
            ),
        }
    }

    fn viewer(&self, user: &MacroUserIdStr<'static>) -> Viewer {
        Viewer {
            user_id: user.clone(),
            acting_bot: Some(self.actor),
        }
    }
}

/// A workflow error as a CRM write error: `Refused` only when nothing was
/// written (a refusal before the write, or an op the database refused and
/// rolled back), so callers may write again; anything else may follow a
/// write and is `Failed`.
fn workflow_error(error: WorkflowError) -> CrmWriteError {
    match error {
        WorkflowError::Invalid(reason) => CrmWriteError::Refused(reason),
        WorkflowError::NoTeam => CrmWriteError::Refused(error.to_string()),
        WorkflowError::Pipeline(PipelineError::Invalid(reason)) => {
            CrmWriteError::Refused(reason.to_owned())
        }
        // The batch's transaction rolled back. A refusal naming an id that is
        // already taken may mean an earlier attempt committed, so it is not
        // proof that nothing was written.
        WorkflowError::Pipeline(PipelineError::Database(DatabaseError::InvalidOp(refusal)))
            if refusal.taken.is_none() =>
        {
            CrmWriteError::Refused(refusal.reason)
        }
        other => CrmWriteError::Failed(other.into()),
    }
}

fn transfer_error(error: TransferError) -> CrmWriteError {
    match error {
        TransferError::Invalid(reason) => CrmWriteError::Refused(reason),
        TransferError::Workflow(error) => workflow_error(error),
        other => CrmWriteError::Failed(other.into()),
    }
}

fn created(created: Created) -> Result<Uuid, CrmWriteError> {
    match created {
        Created::New(id) => Ok(id),
        Created::Exists => Err(CrmWriteError::Refused(
            "The team already has it where you cannot see it, such as a hidden company.".into(),
        )),
        Created::Refused(reason) => Err(CrmWriteError::Refused(reason)),
    }
}

#[async_trait::async_trait]
impl CrmWriter for CrmImportWriter {
    async fn record_do_not_contact(
        &self,
        user: &MacroUserIdStr<'static>,
        source: &str,
        dnd: &import_crm::model::DoNotContact,
    ) -> Result<(), CrmWriteError> {
        use crm::domain::dnd::{AddressKind, ContactChannel, DndRepo as _, DndState};
        use import_crm::model::{ContactChannel as Read, ContactPermission};
        let team = self
            .access
            .get_user_team(user)
            .await
            .map_err(|error| {
                CrmWriteError::Failed(anyhow::anyhow!("reading the user's team: {error:?}"))
            })?
            .ok_or_else(|| CrmWriteError::Refused("The import needs a team.".into()))?;
        let state = |channel: Read| match dnd.on(channel) {
            ContactPermission::Blocked => DndState::Blocked,
            ContactPermission::Allowed => DndState::Allowed,
            ContactPermission::Unknown => DndState::Unknown,
        };
        let mut states = Vec::new();
        for email in &dnd.emails {
            states.push((
                AddressKind::Email,
                email.clone(),
                ContactChannel::Email,
                state(Read::Email),
            ));
        }
        for phone in &dnd.phones {
            for (read, channel) in [
                (Read::Sms, ContactChannel::Sms),
                (Read::Call, ContactChannel::Call),
                (Read::Whatsapp, ContactChannel::Whatsapp),
            ] {
                states.push((AddressKind::Phone, phone.clone(), channel, state(read)));
            }
        }
        self.dnd
            .record_import(
                team.team_id,
                None,
                source,
                &states,
                &format!("import:{source}"),
            )
            .await
            .map_err(|error| CrmWriteError::Failed(anyhow::anyhow!(error)))?;
        Ok(())
    }

    async fn teammate_emails(&self, user: &MacroUserIdStr<'static>) -> anyhow::Result<Vec<String>> {
        use teams::domain::team_repo::TeamRepository as _;
        let Some(team) = self
            .access
            .get_user_team(user)
            .await
            .map_err(|error| anyhow::anyhow!("reading the user's team: {error:?}"))?
        else {
            return Ok(Vec::new());
        };
        Ok(self
            .teams
            .get_team_members(&team.team_id)
            .await?
            .into_iter()
            .filter_map(|member| {
                member
                    .user_id
                    .as_ref()
                    .strip_prefix("macro|")
                    .map(str::to_ascii_lowercase)
            })
            .collect())
    }

    async fn create_pipeline(
        &self,
        user: &MacroUserIdStr<'static>,
        pipeline: &NewCrmPipeline,
    ) -> Result<Uuid, CrmWriteError> {
        let created = self
            .workflows
            .create(
                &self.viewer(user),
                NewPipeline {
                    name: pipeline.name.clone(),
                    record_type: Some(match pipeline.record_type {
                        CrmRecordType::Company => PipelineRecordType::Company,
                        CrmRecordType::Contact => PipelineRecordType::Contact,
                    }),
                    sharing: if pipeline.team {
                        PipelineSharing::Team
                    } else {
                        PipelineSharing::Private
                    },
                    stages: pipeline.stages.clone(),
                    fields: pipeline
                        .fields
                        .iter()
                        .map(|(name, kind)| NewField {
                            name: name.clone(),
                            kind: match kind {
                                CrmFieldKind::Text => NewFieldKind::Text,
                                CrmFieldKind::Date => NewFieldKind::Date,
                                CrmFieldKind::Link => NewFieldKind::Link,
                            },
                            options: Vec::new(),
                        })
                        .collect(),
                },
            )
            .await
            .map_err(workflow_error)?;
        Ok(created.pipeline.pipeline.id)
    }

    async fn company_domains(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> anyhow::Result<HashMap<String, Uuid>> {
        Ok(self.records.company_domains(&self.viewer(user)).await?)
    }

    async fn create_company(
        &self,
        user: &MacroUserIdStr<'static>,
        name: &str,
        domain: &str,
    ) -> Result<Uuid, CrmWriteError> {
        created(
            self.records
                .create_company(&self.viewer(user), name, domain)
                .await
                .map_err(transfer_error)?,
        )
    }

    async fn contact(
        &self,
        user: &MacroUserIdStr<'static>,
        name: &str,
        email: &str,
        company: Uuid,
    ) -> Result<Uuid, CrmWriteError> {
        let viewer = self.viewer(user);
        if let Some(id) = self
            .records
            .contact(&viewer, email)
            .await
            .map_err(transfer_error)?
        {
            return Ok(id);
        }
        created(
            self.records
                .create_contact(&viewer, company, name, email)
                .await
                .map_err(transfer_error)?,
        )
    }

    async fn set_contact_properties(
        &self,
        user: &MacroUserIdStr<'static>,
        contact: Uuid,
        values: &[(String, String)],
    ) -> Result<(), CrmWriteError> {
        use crm::domain::contact_fields::ContactPropertyError;
        crate::contact_properties::fill_contact_properties(
            &self.contacts,
            &self.viewer(user),
            contact,
            values,
        )
        .await
        .map_err(|error| match error {
            ContactPropertyError::Refused(reason) => CrmWriteError::Refused(reason),
            ContactPropertyError::Failed(error) => CrmWriteError::Failed(error),
        })
    }

    async fn add_entry(
        &self,
        user: &MacroUserIdStr<'static>,
        pipeline: Uuid,
        record: CrmEntryRecord,
        values: &[(String, String)],
        once: bool,
    ) -> Result<Option<String>, CrmWriteError> {
        let added = self
            .workflows
            .add(
                &self.viewer(user),
                pipeline,
                vec![EntryAddition {
                    record: Some(match record {
                        CrmEntryRecord::Id(id) => RecordTarget::Id(id),
                        CrmEntryRecord::Email(email) => RecordTarget::Email(email),
                    }),
                    set: values
                        .iter()
                        .map(|(name, value)| (name.clone(), FieldInput::One(value.clone())))
                        .collect(),
                }],
                !once,
            )
            .await
            .map_err(workflow_error)?;
        Ok(added
            .added
            .first()
            .map(|entry| entry.entry_id.as_uuid().to_string()))
    }
}
