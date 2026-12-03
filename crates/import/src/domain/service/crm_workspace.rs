//! One-click CRM imports (HubSpot, Pipedrive, Attio, Salesforce, Close)
//! into the team's Macro CRM. The shared workspace engine owns jobs,
//! leases, cancellation, adoption and the one-click run; this module plans a
//! CRM snapshot into ledger rows and writes them through [`CrmWriter`].
//!
//! Re-running adds nothing already imported: rows this user imported keep
//! their ledger status (the per-user foreign-id key), companies and
//! contacts are found by domain and email before any is created, record
//! list entries are added once per record, and pipelines and deals a
//! teammate imported and shared are linked instead of written again.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use import_crm::model::{CrmConnections, CrmError};
use import_notion::domain::ports::NotionConnections;
use macro_user_id::user_id::MacroUserIdStr;
use mcp_select::ConnectorSelect;
use uuid::Uuid;

use super::ImportServiceImpl;
use super::workspace::run::JobControl;
use crate::domain::models::{
    ImportEntity, ImportKind, ImportSource, ImportStatus, NotionAlreadyImported, NotionSharing,
    ScanCounts, WriteApproval,
};
use crate::domain::ports::{
    CanonicalImportRepo, CrmEntryRecord, CrmRecordType, CrmWriteError, CrmWriter, EntityCreator,
    ImportError, ImportRepo, NotionPlanRepo, NotionRunRepo, PlanRow, Result, SlackWorkspaceSource,
    WorkspaceWriter, WrittenObjects,
};

mod plan;
mod table;
use plan::{CrmMeta, CrmObject, DETAILS, EntryValues, OWNER};

#[cfg(test)]
mod test;

/// How long a preview is answered from memory: previews are free to the
/// caller but each costs provider reads, so an agent asking again and
/// again reads the CRM once.
pub(super) const PREVIEW_FRESH: std::time::Duration = std::time::Duration::from_secs(300);

/// Recent previews by person and source, with when each was read.
type Previews = std::sync::Mutex<
    HashMap<(String, ImportSource), (tokio::time::Instant, Option<import_crm::model::CrmPreview>)>,
>;

/// The CRM readers a host registered, and the writer into its CRM.
#[derive(Clone, Default)]
pub(super) struct CrmImport {
    /// Recent previews, shared by every source-scoped copy of the service.
    pub previews: Arc<Previews>,
    pub readers: HashMap<ImportSource, Arc<dyn CrmConnections>>,
    pub writer: Option<Arc<dyn CrmWriter>>,
    /// Where readers keep pages; the sweeper drops expired ones.
    pub checkpoints: Option<Arc<dyn import_crm::checkpoint::ReadCheckpoints>>,
}

impl CrmImport {
    /// `readers` and `writer`, keeping `previews` and `checkpoints`.
    pub(super) fn new(
        readers: HashMap<ImportSource, Arc<dyn CrmConnections>>,
        writer: Arc<dyn CrmWriter>,
        previews: Arc<Previews>,
        checkpoints: Option<Arc<dyn import_crm::checkpoint::ReadCheckpoints>>,
    ) -> Self {
        Self {
            previews,
            readers,
            writer: Some(writer),
            checkpoints,
        }
    }
}

const NO_TEAM: &str = "The CRM belongs to a team. Join or create a team to import a CRM.";

/// What `entry` writes: its values, with the owner on Owner when they are
/// a teammate and otherwise noted in Details.
fn entry_values(entry: &EntryValues, teammates: &HashSet<String>) -> Vec<(String, String)> {
    let mut values = entry.values.clone();
    match &entry.owner {
        Some(owner) if teammates.contains(owner) => values.push((OWNER.to_owned(), owner.clone())),
        Some(owner) => {
            let line = format!("Owner: {owner}");
            match values.iter_mut().find(|(name, _)| name == DETAILS) {
                Some((_, details)) => details.push_str(&format!("\n{line}")),
                None => values.push((DETAILS.to_owned(), line)),
            }
        }
        None => {}
    }
    values
}

/// Mark plan rows a teammate already imported and shared, so the write
/// links them instead of writing them again.
fn link_existing(rows: &mut [PlanRow], copies: &[ImportEntity]) -> Result<()> {
    for row in rows {
        let mut meta: CrmMeta = serde_json::from_value(row.metadata.clone())?;
        if meta.plan.shared
            && let Some(copy) = copies.iter().find(|copy| {
                copy.foreign_id == row.foreign_id && copy.status == ImportStatus::Imported
            })
            && let (Some(entity_id), Some(entity_type)) = (&copy.entity_id, &copy.entity_type)
        {
            meta.plan.already_imported = Some(NotionAlreadyImported {
                by: copy.user_id.clone(),
                entity_id: entity_id.clone(),
                entity_type: entity_type.clone(),
            });
            row.metadata = serde_json::to_value(meta)?;
        }
    }
    Ok(())
}

/// The team's company for `domain`, created as `name` when it has none.
async fn company_for(
    writer: &dyn CrmWriter,
    user: &MacroUserIdStr<'static>,
    domains: &mut HashMap<String, Uuid>,
    name: &str,
    domain: &str,
) -> std::result::Result<Uuid, CrmWriteError> {
    if let Some(id) = domains.get(domain) {
        return Ok(*id);
    }
    let id = writer.create_company(user, name, domain).await?;
    domains.insert(domain.to_owned(), id);
    Ok(id)
}

fn entity_type(kind: ImportKind) -> &'static str {
    match kind {
        ImportKind::CrmPipeline => "crm_pipeline",
        ImportKind::CrmContact => "crm_contact",
        ImportKind::CrmDeal => "crm_deal",
        _ => "crm_company",
    }
}

/// What the table of contacts without email is kept as in the ledger, and
/// what each of its contacts' rows points at.
const TABLE_ENTITY: &str = "database";

impl<R, S, C, W, N> ImportServiceImpl<R, S, C, W, N>
where
    R: ImportRepo + CanonicalImportRepo + NotionPlanRepo + NotionRunRepo + WrittenObjects + Clone,
    S: ConnectorSelect,
    C: EntityCreator + WorkspaceWriter,
    W: SlackWorkspaceSource,
    N: NotionConnections,
{
    fn crm_writer(&self) -> Result<&Arc<dyn CrmWriter>> {
        self.crm
            .writer
            .as_ref()
            .ok_or(ImportError::NotReady("CRM imports are not available here."))
    }

    /// Whether the user can import a CRM: the CRM is the team's.
    /// What the CRM holds, counted without copying anything; `None` when
    /// it has nothing to choose before importing.
    pub(super) async fn read_crm_preview(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> Result<Option<import_crm::model::CrmPreview>> {
        let key = (user.to_string(), self.workspace_source);
        let now = tokio::time::Instant::now();
        if let Some((read_at, preview)) = self
            .crm
            .previews
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&key)
            && now.duration_since(*read_at) < PREVIEW_FRESH
        {
            return Ok(preview.clone());
        }
        let reader = self
            .crm
            .readers
            .get(&self.workspace_source)
            .ok_or(CrmError::NotConnected)?;
        let preview = reader.preview(user).await?;
        let mut previews = self
            .crm
            .previews
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        previews.retain(|_, (read_at, _)| now.duration_since(*read_at) < PREVIEW_FRESH);
        previews.insert(key, (now, preview.clone()));
        Ok(preview)
    }

    pub(super) async fn check_crm_import(&self, user: &MacroUserIdStr<'static>) -> Result<()> {
        self.crm_writer()?;
        if !self.crm.readers.contains_key(&self.workspace_source) {
            return Err(CrmError::NotConnected.into());
        }
        if self.repo.user_team_id(user).await?.is_none() {
            return Err(ImportError::NotReady(NO_TEAM));
        }
        Ok(())
    }

    /// Read the CRM and stage every record as a copy, copying what the run
    /// chose (custom fields, notes and tasks). No decision model is asked:
    /// a one-click run writes the plan at once, a reviewed one waits for a
    /// person's approval.
    #[tracing::instrument(skip_all, fields(source = self.workspace_source.as_ref()), err)]
    pub(super) async fn plan_crm(
        &self,
        user: &MacroUserIdStr<'static>,
        sharing: NotionSharing,
        control: &JobControl,
    ) -> Result<()> {
        let reader = self
            .crm
            .readers
            .get(&self.workspace_source)
            .ok_or(CrmError::NotConnected)?;
        if self.repo.user_team_id(user).await?.is_none() {
            return Err(ImportError::NotReady(NO_TEAM));
        }
        let options = self.repo.crm_read_options(user).await?;
        let (counts, scanned) = tokio::sync::watch::channel(ScanCounts::default());
        let read = async {
            let found = reader
                .snapshot(user, &options, &|records, pipelines| {
                    counts.send_replace(ScanCounts {
                        pages: u32::try_from(records).unwrap_or(u32::MAX),
                        data_sources: u32::try_from(pipelines).unwrap_or(u32::MAX),
                    });
                })
                .await;
            drop(counts);
            found
        };
        let (found, ()) = tokio::join!(
            read,
            super::workspace::scan::record_scan(&self.repo, user, scanned, self.workspace_source)
        );
        let snapshot = found?;
        if control.reason().is_some() {
            return Ok(());
        }
        let mut rows = plan::rows(
            self.workspace_source,
            &snapshot,
            sharing == NotionSharing::Team,
        )?;
        let copies = self
            .repo
            .team_copies(
                user,
                &rows
                    .iter()
                    .map(|row| row.foreign_id.clone())
                    .collect::<Vec<_>>(),
            )
            .await?;
        link_existing(&mut rows, &copies)?;
        self.repo
            .replace_plan(user, self.workspace_source, &rows)
            .await?;
        self.notify(user).await;
        Ok(())
    }

    /// Write every claimed row: pipelines, then companies, contacts and
    /// deals, so each finds what it points at. One record failing never
    /// stops the others; it stays staged with its reason for the next run.
    #[tracing::instrument(skip_all, fields(source = self.workspace_source.as_ref()), err)]
    pub(super) async fn write_crm(
        &self,
        user: &MacroUserIdStr<'static>,
        approval: WriteApproval,
        control: &JobControl,
    ) -> Result<usize> {
        let writer = self.crm_writer()?.clone();
        let rows: Vec<ImportEntity> = self
            .repo
            .list(user, Some(self.workspace_source), None)
            .await?
            .into_iter()
            .filter(|row| row.user_id == user.as_ref() && row.status != ImportStatus::Discarded)
            .collect();
        let team = self.repo.user_team_id(user).await?;
        let teammates: HashSet<String> = writer
            .teammate_emails(user)
            .await
            .map_err(ImportError::Other)?
            .into_iter()
            .map(|email| email.to_ascii_lowercase())
            .collect();
        let mut domains = writer
            .company_domains(user)
            .await
            .map_err(ImportError::Other)?;
        // What earlier runs (or the rows written above) made, by plan key.
        let mut targets: HashMap<String, String> = rows
            .iter()
            .filter(|row| row.status == ImportStatus::Imported)
            .filter_map(|row| Some((row.foreign_id.clone(), row.entity_id.clone()?)))
            .collect();
        // Tables of contacts without email this run made or brought up to
        // its plan: their rows are all there.
        let mut current_tables: HashSet<Uuid> = HashSet::new();
        let mut failed = 0;
        for kind in [
            ImportKind::CrmPipeline,
            ImportKind::CrmCompany,
            ImportKind::CrmContact,
            ImportKind::CrmDeal,
        ] {
            for row in rows.iter().filter(|row| {
                row.kind == kind && row.status == ImportStatus::Importing && approval.covers(row)
            }) {
                if control.reason().is_some() {
                    return Ok(failed);
                }
                let meta: CrmMeta = serde_json::from_value(row.metadata.clone())?;
                let written = match (&meta.plan.already_imported, &meta.object) {
                    // The table made before is reused: the contacts without
                    // email that appeared since get their rows in it.
                    (Some(copy), CrmObject::Table(plan)) => {
                        self.append_crm_table(user, writer.as_ref(), plan, &copy.entity_id)
                            .await
                    }
                    (Some(copy), _) => Ok((copy.entity_id.clone(), entity_type(kind))),
                    (None, _) => {
                        self.write_crm_object(
                            user,
                            writer.as_ref(),
                            &meta,
                            &targets,
                            &teammates,
                            &mut domains,
                            &current_tables,
                        )
                        .await
                    }
                };
                if let (CrmObject::Table(_), Ok((entity_id, _))) = (&meta.object, &written)
                    && let Ok(table) = entity_id.parse::<Uuid>()
                {
                    current_tables.insert(table);
                }
                match written {
                    Ok((entity_id, entity_type)) => {
                        self.repo
                            .mark_imported(
                                user,
                                row.id,
                                &entity_id,
                                entity_type,
                                team.filter(|_| meta.plan.shared),
                            )
                            .await?;
                        targets.insert(row.foreign_id.clone(), entity_id);
                    }
                    Err(error) => {
                        failed += 1;
                        self.repo
                            .mark_import_failed(user, row.id, &error.to_string())
                            .await?;
                    }
                }
                self.notify(user).await;
            }
        }
        Ok(failed)
    }

    /// Append to the table of contacts without email an earlier import
    /// made (`entity_id`) the rows of `plan` it lacks.
    async fn append_crm_table(
        &self,
        user: &MacroUserIdStr<'static>,
        writer: &dyn CrmWriter,
        plan: &plan::TablePlan,
        entity_id: &str,
    ) -> std::result::Result<(String, &'static str), CrmWriteError> {
        let database = entity_id.parse::<Uuid>().map_err(|_| {
            CrmWriteError::Failed(anyhow::anyhow!(
                "the contacts without email table id {entity_id} is not a database id"
            ))
        })?;
        let id = table::append_missing_rows(
            self.creator.as_ref(),
            writer,
            user,
            self.workspace_source.as_ref(),
            plan,
            database,
        )
        .await?;
        Ok((id.to_string(), TABLE_ENTITY))
    }

    /// Write one record; returns the id the ledger keeps for it and what
    /// that id is.
    async fn write_crm_object(
        &self,
        user: &MacroUserIdStr<'static>,
        writer: &dyn CrmWriter,
        meta: &CrmMeta,
        targets: &HashMap<String, String>,
        teammates: &HashSet<String>,
        domains: &mut HashMap<String, Uuid>,
        current_tables: &HashSet<Uuid>,
    ) -> std::result::Result<(String, &'static str), CrmWriteError> {
        let object = &meta.object;
        let target = |key: &str| targets.get(key).and_then(|id| id.parse::<Uuid>().ok());
        let list_entry = |list: String, id: Uuid, entry: &EntryValues| {
            let values = entry_values(entry, teammates);
            async move {
                // Records with nothing of their own to keep need no entry.
                let Some(list) = target(&list).filter(|_| !values.is_empty()) else {
                    return Ok::<_, CrmWriteError>(());
                };
                writer
                    .add_entry(user, list, CrmEntryRecord::Id(id), &values, true)
                    .await?;
                Ok(())
            }
        };
        match object {
            CrmObject::Pipeline(pipeline) => Ok((
                writer.create_pipeline(user, pipeline).await?.to_string(),
                entity_type(ImportKind::CrmPipeline),
            )),
            CrmObject::Table(plan) => {
                let id = table::write_table(
                    self.creator.as_ref(),
                    writer,
                    user,
                    self.workspace_source.as_ref(),
                    plan,
                    meta.plan.shared,
                )
                .await?;
                Ok((id.to_string(), TABLE_ENTITY))
            }
            CrmObject::Company(company) => {
                let domain = company.domain.as_deref().ok_or_else(|| {
                    CrmWriteError::Refused(
                        "It has no domain, and none of its contacts' emails give one; CRM companies are kept by domain.".into(),
                    )
                })?;
                let id = company_for(writer, user, domains, &company.name, domain).await?;
                list_entry(company.list.clone(), id, &company.entry).await?;
                Ok((id.to_string(), entity_type(ImportKind::CrmCompany)))
            }
            CrmObject::Contact(contact) => {
                // A contact without email is a row of its table, which
                // recorded its do-not-contact before writing it. A table an
                // earlier run made may lack the row of a contact that
                // appeared since: it is appended (do-not-contact first).
                if contact.email.is_none()
                    && let Some(table) = contact.without_email.as_deref().and_then(target)
                {
                    if let Some(row) = &contact.without_email_row
                        && !current_tables.contains(&table)
                    {
                        let plan = plan::TablePlan {
                            name: String::new(),
                            rows: vec![row.clone()],
                            do_not_contact: contact.do_not_contact.clone().into_iter().collect(),
                        };
                        table::append_missing_rows(
                            self.creator.as_ref(),
                            writer,
                            user,
                            self.workspace_source.as_ref(),
                            &plan,
                            table,
                        )
                        .await?;
                    }
                    return Ok((table.to_string(), TABLE_ENTITY));
                }
                // Do-not-contact is recorded first, for every address the
                // CRM holds, even for a contact refused below: a contact
                // must never exist, or be reachable, without it.
                if let Some(dnd) = &contact.do_not_contact {
                    writer
                        .record_do_not_contact(user, self.workspace_source.as_ref(), dnd)
                        .await?;
                }
                let email = contact.email.as_deref().ok_or_else(|| {
                    CrmWriteError::Refused(
                        "It has no email address; CRM contacts are kept by email.".into(),
                    )
                })?;
                let domain = plan::bare_domain(email).ok_or_else(|| {
                    CrmWriteError::Refused("Its email address has no usable domain.".into())
                })?;
                let company =
                    company_for(writer, user, domains, &contact.company_name, &domain).await?;
                let id = writer.contact(user, &contact.name, email, company).await?;
                if let Some(list) = contact.list.clone() {
                    list_entry(list, id, &contact.entry).await?;
                }
                if !contact.properties.is_empty() {
                    writer
                        .set_contact_properties(user, id, &contact.properties)
                        .await?;
                }
                Ok((id.to_string(), entity_type(ImportKind::CrmContact)))
            }
            CrmObject::Deal(deal) => {
                let pipeline = target(&deal.pipeline).ok_or_else(|| {
                    CrmWriteError::Refused(
                        "Its pipeline has not been imported; the next import retries it.".into(),
                    )
                })?;
                let record = match deal.tracks {
                    // A per-person deal is the contact's own entry, never a
                    // stand-in company's.
                    CrmRecordType::Contact => deal
                        .contacts
                        .iter()
                        .find_map(|(key, _)| target(key))
                        .map(CrmEntryRecord::Id),
                    CrmRecordType::Company => deal
                        .companies
                        .iter()
                        .find_map(|key| target(key))
                        .map(CrmEntryRecord::Id)
                        .or_else(|| {
                            deal.contacts
                                .iter()
                                .find(|(key, _)| targets.contains_key(key))
                                .map(|(_, email)| CrmEntryRecord::Email(email.clone()))
                        }),
                }
                .ok_or_else(|| {
                    CrmWriteError::Refused(match (&deal.contacts_without_email, deal.tracks) {
                        (Some(table), _) => format!(
                            "Its contacts have no email address, so it has no CRM contact to track it on; it is listed on their rows in {table}."
                        ),
                        (None, CrmRecordType::Contact) => {
                            "None of its contacts is in the CRM, so it has no contact to track it on.".to_owned()
                        }
                        (None, CrmRecordType::Company) => {
                            "None of its companies or contacts is in the CRM, so it has no company to track it on.".to_owned()
                        }
                    })
                })?;
                let values = entry_values(&deal.entry, teammates);
                let added = match writer
                    .add_entry(user, pipeline, record.clone(), &values, false)
                    .await
                {
                    Err(CrmWriteError::Refused(reason)) => {
                        tracing::info!(reason, "deal refused; writing it with its values as text");
                        let fallback = entry_values(
                            &EntryValues {
                                values: deal.fallback.clone(),
                                owner: deal.entry.owner.clone(),
                            },
                            teammates,
                        );
                        writer
                            .add_entry(user, pipeline, record, &fallback, false)
                            .await?
                    }
                    other => other?,
                };
                added
                    .map(|id| (id, entity_type(ImportKind::CrmDeal)))
                    .ok_or_else(|| {
                        CrmWriteError::Failed(anyhow::anyhow!("the pipeline added no entry"))
                    })
            }
        }
    }
}
