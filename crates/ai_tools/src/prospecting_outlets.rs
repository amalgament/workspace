//! The CRM and Macro's files as the Prospecting app's outlets: a list sent
//! to the CRM goes through the CRM's CSV import (companies deduplicated by
//! domain, contacts by email), and an export is a CSV file in the person's
//! files. Prospecting defines the port and knows nothing about either; this
//! bridge lives in the composition root, like [`crate::crm_csv_files`].

use std::collections::HashSet;
use std::sync::Arc;

use bot_id::BotId;
use crm::domain::crm_transfer::{
    CrmTransferService, CsvFiles, CsvInput, PipelineDestination, PipelineImportOutcome,
};
use crm::domain::dnd::{ContactChannel, DndRepo, normalize_email};
use crm::domain::pipelines::PipelineSharing;
use databases::domain::models::Viewer;
use prospecting::domain::models::{Caller, CrmSent, PipelineChoice};
use prospecting::domain::ports::Outlets;
use uuid::Uuid;

/// [`Outlets`] over the CRM's CSV transfer, its do-not-contact store and
/// Macro's CSV files.
pub struct CrmOutlets<Transfer, Files, Dnd> {
    transfer: Arc<Transfer>,
    files: Files,
    dnd: Dnd,
    actor: BotId,
}

impl<Transfer, Files, Dnd> CrmOutlets<Transfer, Files, Dnd> {
    /// Sends through `transfer`, checks do-not-contact in `dnd` and saves
    /// through `files`, attributed to `actor` acting for the caller.
    pub fn new(transfer: Arc<Transfer>, files: Files, dnd: Dnd, actor: BotId) -> Self {
        Self {
            transfer,
            files,
            dnd,
            actor,
        }
    }

    fn viewer(&self, caller: &Caller) -> Viewer {
        Viewer {
            user_id: caller.user.clone(),
            acting_bot: Some(self.actor),
        }
    }
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn pipeline_sent(outcome: &PipelineImportOutcome) -> CrmSent {
    CrmSent {
        created: count(outcome.created_records),
        existing: count(outcome.already_present),
        added_to_pipeline: count(outcome.added),
        pipeline_id: Some(outcome.pipeline_id),
        skipped: count(outcome.skipped_rows + outcome.unresolved.len() + outcome.invalid.len()),
        // The service counts do-not-contact before the CRM sees the rows.
        do_not_contact: 0,
    }
}

#[async_trait::async_trait]
impl<Transfer, Files, Dnd> Outlets for CrmOutlets<Transfer, Files, Dnd>
where
    Transfer: CrmTransferService,
    Files: CsvFiles,
    Dnd: DndRepo,
{
    async fn companies(
        &self,
        caller: &Caller,
        csv: String,
        pipeline: Option<PipelineChoice>,
    ) -> Result<CrmSent, String> {
        let viewer = self.viewer(caller);
        match pipeline {
            // Into an existing pipeline: entries, creating companies the
            // workspace lacks.
            Some(PipelineChoice::Existing { id }) => self
                .transfer
                .import_to_pipeline(&viewer, id, CsvInput::Text(csv))
                .await
                .map(|outcome| pipeline_sent(&outcome))
                .map_err(|error| error.to_string()),
            pipeline => {
                let destination = match pipeline {
                    Some(PipelineChoice::New { name }) => Some(PipelineDestination::New {
                        name: Some(name),
                        sharing: PipelineSharing::Team,
                    }),
                    _ => None,
                };
                let outcome = self
                    .transfer
                    .import_companies(&viewer, CsvInput::Text(csv), destination)
                    .await
                    .map_err(|error| error.to_string())?;
                let mut sent = CrmSent {
                    created: count(outcome.created),
                    existing: count(outcome.existing),
                    skipped: count(outcome.skipped_rows + outcome.failed.len()),
                    ..CrmSent::default()
                };
                if let Some(pipeline) = &outcome.pipeline {
                    sent.added_to_pipeline = count(pipeline.added);
                    sent.pipeline_id = Some(pipeline.pipeline_id);
                }
                Ok(sent)
            }
        }
    }

    async fn people(
        &self,
        caller: &Caller,
        csv: String,
        pipeline: Uuid,
    ) -> Result<CrmSent, String> {
        self.transfer
            .import_to_pipeline(&self.viewer(caller), pipeline, CsvInput::Text(csv))
            .await
            .map(|outcome| pipeline_sent(&outcome))
            .map_err(|error| error.to_string())
    }

    async fn do_not_contact(
        &self,
        caller: &Caller,
        emails: &[String],
    ) -> Result<HashSet<String>, String> {
        // Each address as given, beside its stored spelling.
        let normalized: Vec<(&String, String)> = emails
            .iter()
            .filter_map(|email| normalize_email(email).map(|stored| (email, stored)))
            .collect();
        let addresses: Vec<String> = normalized
            .iter()
            .map(|(_, stored)| stored.clone())
            .collect();
        let held: HashSet<String> = self
            .dnd
            .held(&[caller.team_id], ContactChannel::Email, &addresses)
            .await
            .map_err(|error| error.to_string())?
            .into_iter()
            .collect();
        Ok(normalized
            .into_iter()
            .filter(|(_, stored)| held.contains(stored))
            .map(|(email, _)| email.clone())
            .collect())
    }

    async fn save_csv(&self, caller: &Caller, name: &str, csv: String) -> Result<Uuid, String> {
        self.files
            .save(&self.viewer(caller), name, csv)
            .await
            .map_err(|error| error.to_string())
    }
}
