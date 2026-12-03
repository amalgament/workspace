//! Writing transformed records as native objects through the host's
//! existing ports: the `WorkspaceWriter` (tasks, projects, documents,
//! database tables) and the `CrmWriter` (companies, contacts, deals).
//!
//! Every write is safe to repeat where the port allows it: tasks, projects
//! and documents take ids derived from their ledger key (an id in use is
//! already written), companies are matched by domain and contacts by email.
//! A database page's rows and a deal are the exceptions: a crash between
//! writing them and recording them in the ledger writes that page or deal
//! again on resume.

use std::collections::HashMap;
use std::sync::Arc;

use macro_user_id::user_id::MacroUserIdStr;
use models_databases::{
    CellValue, CellWrite, ColumnChange, ColumnId, ColumnKind, DatabaseOp, NewColumn, OpResult,
    RowsChange, RowsResult, TableId,
};
use uuid::Uuid;

use super::schema::TABLE_TITLE;
use super::transform::{Transformed, Typed};
use crate::domain::models::mapped::{
    FieldType, MappedTarget, ResourceMapping, ResourceProgress, TableContainer,
};
use crate::domain::ports::mapped::{MappedLedgerRecord, PendingRecord};
use crate::domain::ports::{
    CrmEntryRecord, CrmFieldKind, CrmRecordType, CrmWriteError, CrmWriter,
    ImportedDocumentProperties, ImportedTaskProperties, NewCrmPipeline, NotionLinks,
    TrackerTaskRelations, WorkspaceWriter,
};
use crate::domain::service::tracker_workspace::values::target_id;
use crate::domain::service::{map_linear_priority, map_linear_status};

/// The namespace of the ids mapped records are written under.
const MAPPED_NAMESPACE: Uuid = Uuid::from_u128(0x6d61_7070_6564_5f69_6d70_6f72_745f_7631);

/// The longest object name written.
const MAX_NAME: usize = 200;

/// The id the record `foreign_id` from `source` is written under for `user`:
/// stable, so a resumed copy finds what it already wrote.
pub fn record_id(user: &MacroUserIdStr<'static>, source: &str, foreign_id: &str) -> Uuid {
    target_id(Uuid::new_v5(
        &MAPPED_NAMESPACE,
        format!("{user}\n{source}\n{foreign_id}").as_bytes(),
    ))
}

/// A column's id in a table the copier made: stable, derived from the
/// database and the column's name.
fn column_id(database: Uuid, name: &str) -> ColumnId {
    ColumnId::from_uuid(Uuid::new_v5(&database, format!("column/{name}").as_bytes()))
}

fn capped(name: &str) -> String {
    let name = name.trim();
    let name = if name.is_empty() { "Untitled" } else { name };
    name.chars().take(MAX_NAME).collect()
}

/// The domain a value names: a bare host, without scheme, `www.` or path.
pub fn bare_domain(value: &str) -> Option<String> {
    let value = value.trim().to_lowercase();
    let host = match url::Url::parse(&value) {
        Ok(url) if url.has_host() => url.host_str()?.to_owned(),
        _ => value.split('/').next()?.to_owned(),
    };
    let host = host.trim_start_matches("www.").trim_end_matches('.');
    (host.contains('.') && !host.contains(char::is_whitespace) && !host.contains('@'))
        .then(|| host.to_owned())
}

/// What a table target's columns are: name and kind, title excluded.
fn table_columns(resource: &ResourceMapping) -> Vec<(String, ColumnKind)> {
    let fixed = |names: &[(&str, ColumnKind)]| -> Vec<(String, ColumnKind)> {
        names
            .iter()
            .map(|(name, kind)| ((*name).to_owned(), kind.clone()))
            .collect()
    };
    match resource.target {
        MappedTarget::CalendarEvent => fixed(&[
            ("start", ColumnKind::Date),
            ("end", ColumnKind::Date),
            ("location", ColumnKind::Text),
            ("description", ColumnKind::Text),
            ("attendees", ColumnKind::Text),
        ]),
        MappedTarget::File => fixed(&[
            ("url", ColumnKind::Link),
            ("mime_type", ColumnKind::Text),
            ("size", ColumnKind::Number),
            ("modified", ColumnKind::Date),
        ]),
        _ => resource
            .fields
            .iter()
            .filter(|field| field.target != TABLE_TITLE)
            .map(|field| {
                let kind = match field.field_type {
                    FieldType::Number => ColumnKind::Number,
                    FieldType::Date => ColumnKind::Date,
                    FieldType::Boolean => ColumnKind::Boolean,
                    FieldType::Url => ColumnKind::Link,
                    FieldType::Text | FieldType::Markdown | FieldType::Email => ColumnKind::Text,
                };
                (field.target.trim().to_owned(), kind)
            })
            .collect(),
    }
}

/// The name of the title field of a target.
fn title_field(target: MappedTarget) -> &'static str {
    match target {
        MappedTarget::Company
        | MappedTarget::Contact
        | MappedTarget::Deal
        | MappedTarget::Project
        | MappedTarget::File => "name",
        MappedTarget::Task | MappedTarget::Document | MappedTarget::CalendarEvent => "title",
        MappedTarget::Table => TABLE_TITLE,
    }
}

fn cell(kind: &ColumnKind, value: &Typed) -> Option<CellValue> {
    Some(match (kind, value) {
        (ColumnKind::Number, Typed::Number(number)) => CellValue::Number(*number),
        (ColumnKind::Date, Typed::Date(date)) => CellValue::Date(*date),
        (ColumnKind::Boolean, Typed::Boolean(flag)) => CellValue::Boolean(*flag),
        (ColumnKind::Link, Typed::Url(url)) => CellValue::Link(vec![url.clone()]),
        (ColumnKind::Text, value) => CellValue::Text(value.display()),
        _ => return None,
    })
}

/// The body of a task, project or document: one mapped body value as it
/// is, several as `Label: value` lines.
fn body(record: &Transformed, target: &str) -> String {
    let values: Vec<&Typed> = record
        .values
        .iter()
        .filter(|(name, _, _)| name == target)
        .map(|(_, _, value)| value)
        .collect();
    match values.as_slice() {
        [] => String::new(),
        [only] => only.display(),
        _ => record.lines(target).join("\n\n"),
    }
}

/// Writes one resource's records.
pub struct RecordWriter<W> {
    /// Tasks, projects, documents and tables.
    pub workspace: Arc<W>,
    /// Companies, contacts and deals, where the host wired a CRM.
    pub crm: Option<Arc<dyn CrmWriter>>,
}

impl<W> Clone for RecordWriter<W> {
    fn clone(&self) -> Self {
        Self {
            workspace: self.workspace.clone(),
            crm: self.crm.clone(),
        }
    }
}

/// Records writes that cannot be repeated safely as pending before they
/// happen, so a replay skips them instead of writing them twice.
#[async_trait::async_trait]
pub trait PendingMarker: Send + Sync {
    /// Record `records` as pending; false when the copy no longer holds its
    /// run, and nothing may be written.
    async fn mark(&self, records: Vec<PendingRecord>) -> bool;

    /// Forget pending `foreign_ids` whose write definitely did not happen
    /// (the table answered an error for its one-transaction insert, or the
    /// CRM refused the deal before writing), so a later run retries them.
    /// Only a write that may have happened stays pending.
    async fn release(&self, foreign_ids: Vec<String>);
}

/// Whether a target's records go into the team's CRM: recorded as the
/// team's copies, and skipped when a teammate imported them.
pub fn team_target(target: MappedTarget) -> bool {
    matches!(
        target,
        MappedTarget::Company | MappedTarget::Contact | MappedTarget::Deal
    )
}

/// Why a record was not written because the copy stopped first.
const STOPPED: &str = "the import stopped before writing it";

/// What writing one page needs to know besides its records.
pub struct PageContext<'a> {
    /// Whose import it is.
    pub user: &'a MacroUserIdStr<'static>,
    /// The ledger source.
    pub source: &'a str,
    /// The resource's mapping.
    pub resource: &'a ResourceMapping,
    /// Parent records already written, by `<parent tool>:<key>`.
    pub parents: &'a HashMap<String, String>,
    /// The folder documents go in.
    pub folder: Option<Uuid>,
    /// Where writes that cannot be repeated are recorded first.
    pub pending: &'a dyn PendingMarker,
    /// For a team CRM target, the connected account the records come from.
    pub team_account: Option<&'a str>,
}

impl<W: WorkspaceWriter> RecordWriter<W> {
    fn crm(&self) -> anyhow::Result<&Arc<dyn CrmWriter>> {
        self.crm
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("the CRM is not available here"))
    }

    /// Make what a resource writes into, once: its table, or its deals'
    /// pipeline. Recorded in `progress` so a resumed copy reuses it.
    pub async fn prepare(
        &self,
        user: &MacroUserIdStr<'static>,
        app: &str,
        resource: &ResourceMapping,
        progress: &mut ResourceProgress,
    ) -> anyhow::Result<()> {
        match resource.target {
            MappedTarget::Table | MappedTarget::CalendarEvent | MappedTarget::File
                if progress.table.is_none() =>
            {
                let name = match resource.target {
                    MappedTarget::Table => resource
                        .table_name
                        .clone()
                        .unwrap_or_else(|| resource.label.clone()),
                    _ => format!("{app} {}", resource.label),
                };
                let created = self.workspace.create_database(user, &capped(&name)).await?;
                let table = created.table;
                let ops = table_columns(resource)
                    .into_iter()
                    .map(|(name, kind)| DatabaseOp::Column {
                        table,
                        column: column_id(created.database_id, &name),
                        change: ColumnChange::Create {
                            definition: NewColumn::New {
                                name,
                                kind,
                                options: Vec::new(),
                                infer_type: false,
                            },
                            after: None,
                        },
                    })
                    .collect::<Vec<_>>();
                if !ops.is_empty() {
                    self.workspace
                        .apply_database_ops(user, created.database_id, ops)
                        .await?;
                }
                progress.table = Some(TableContainer {
                    database_id: created.database_id,
                    table_id: table.into_uuid(),
                    title_column: created.title_column.into_uuid(),
                });
            }
            MappedTarget::Deal if progress.pipeline.is_none() => {
                let pipeline = NewCrmPipeline {
                    name: capped(&format!("{app} {}", resource.label)),
                    record_type: CrmRecordType::Company,
                    stages: Vec::new(),
                    fields: vec![
                        ("Amount".to_owned(), CrmFieldKind::Text),
                        ("Close date".to_owned(), CrmFieldKind::Date),
                        ("Details".to_owned(), CrmFieldKind::Text),
                    ],
                    team: true,
                };
                let id = self
                    .crm()?
                    .create_pipeline(user, &pipeline)
                    .await
                    .map_err(|error| anyhow::anyhow!("creating the deals pipeline: {error}"))?;
                progress.pipeline = Some(id);
            }
            MappedTarget::Company | MappedTarget::Contact => {
                self.crm()?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Write one page's records. Each record succeeds or fails on its own;
    /// a failure carries its reason.
    pub async fn write_page(
        &self,
        context: &PageContext<'_>,
        progress: &ResourceProgress,
        records: Vec<(String, Transformed)>,
        domains: &mut Option<HashMap<String, Uuid>>,
    ) -> Vec<Result<MappedLedgerRecord, String>> {
        match context.resource.target {
            MappedTarget::Table | MappedTarget::CalendarEvent | MappedTarget::File => {
                self.write_rows(context, progress, records).await
            }
            _ => {
                let mut results = Vec::with_capacity(records.len());
                for (foreign_id, record) in records {
                    let label = record
                        .text(title_field(context.resource.target))
                        .unwrap_or_default();
                    let written = self
                        .write_one(context, progress, &foreign_id, &record, domains)
                        .await;
                    results.push(written.map(|(entity_id, entity_type)| MappedLedgerRecord {
                        foreign_id,
                        entity_id,
                        entity_type: entity_type.to_owned(),
                        label: capped(&label),
                        team_account: context.team_account.map(str::to_owned),
                    }));
                }
                results
            }
        }
    }

    async fn write_rows(
        &self,
        context: &PageContext<'_>,
        progress: &ResourceProgress,
        records: Vec<(String, Transformed)>,
    ) -> Vec<Result<MappedLedgerRecord, String>> {
        let Some(container) = progress.table else {
            return records
                .iter()
                .map(|_| Err("its table was not made".to_owned()))
                .collect();
        };
        let columns = table_columns(context.resource);
        let title = title_field(context.resource.target);
        let rows: Vec<Vec<CellWrite>> = records
            .iter()
            .map(|(_, record)| {
                let mut cells = vec![CellWrite {
                    column: ColumnId::from_uuid(container.title_column),
                    value: CellValue::Text(capped(&record.text(title).unwrap_or_default())),
                }];
                for (name, kind) in &columns {
                    if let Some(value) = record.get(name).and_then(|value| cell(kind, value)) {
                        cells.push(CellWrite {
                            column: column_id(container.database_id, name),
                            value,
                        });
                    }
                }
                cells
            })
            .collect();
        if rows.is_empty() {
            return Vec::new();
        }
        // Inserted rows take no id of ours, so the page is recorded as
        // pending first: a stop between the insert and the ledger leaves
        // these rows skipped on replay rather than inserted twice.
        let pending = records
            .iter()
            .map(|(foreign_id, record)| PendingRecord {
                foreign_id: foreign_id.clone(),
                label: capped(&record.text(title).unwrap_or_default()),
                team_account: None,
            })
            .collect();
        if !context.pending.mark(pending).await {
            return records.iter().map(|_| Err(STOPPED.to_owned())).collect();
        }
        let inserted = self
            .workspace
            .apply_database_ops(
                context.user,
                container.database_id,
                vec![DatabaseOp::Rows {
                    table: TableId::from_uuid(container.table_id),
                    change: RowsChange::Insert { rows, ids: None },
                }],
            )
            .await;
        let ids: Vec<Uuid> = match inserted {
            Ok(results) => results
                .iter()
                .filter_map(|result| match result {
                    OpResult::Rows {
                        change: RowsResult::Inserted { rows },
                        ..
                    } => Some(rows.iter().map(|row| row.into_uuid())),
                    _ => None,
                })
                .flatten()
                .collect(),
            Err(error) => {
                tracing::warn!(error = ?error, "writing a page of mapped rows failed");
                // The insert is one transaction that answered an error:
                // nothing was written, so a later run may write the page.
                context
                    .pending
                    .release(records.iter().map(|(id, _)| id.clone()).collect())
                    .await;
                return records
                    .iter()
                    .map(|_| Err("the table refused this page of rows".to_owned()))
                    .collect();
            }
        };
        if ids.len() != records.len() {
            return records
                .iter()
                .map(|_| Err("the table wrote a different number of rows".to_owned()))
                .collect();
        }
        records
            .into_iter()
            .zip(ids)
            .map(|((foreign_id, record), id)| {
                Ok(MappedLedgerRecord {
                    foreign_id,
                    entity_id: id.to_string(),
                    entity_type: "database_row".to_owned(),
                    label: capped(&record.text(title).unwrap_or_default()),
                    team_account: None,
                })
            })
            .collect()
    }

    async fn write_one(
        &self,
        context: &PageContext<'_>,
        progress: &ResourceProgress,
        foreign_id: &str,
        record: &Transformed,
        domains: &mut Option<HashMap<String, Uuid>>,
    ) -> Result<(String, &'static str), String> {
        let user = context.user;
        let id = record_id(user, context.source, foreign_id);
        let parent = context.resource.parent.as_ref().and_then(|link| {
            let key = record.parent_key.as_ref()?;
            context.parents.get(&format!("{}:{key}", link.tool))
        });
        let name = |field: &str| capped(&record.text(field).unwrap_or_default());
        let failed = |error: anyhow::Error| {
            tracing::warn!(error = ?error, "writing a mapped record failed");
            "it could not be written".to_owned()
        };
        match context.resource.target {
            MappedTarget::Task => {
                let properties = ImportedTaskProperties {
                    status: record
                        .text("status")
                        .and_then(|status| task_status(&status))
                        .map(str::to_owned),
                    priority: record
                        .text("priority")
                        .and_then(|priority| map_linear_priority(&priority))
                        .map(str::to_owned),
                    due_date: match record.get("due_date") {
                        Some(Typed::Date(date)) => Some(date.date_naive().to_string()),
                        _ => None,
                    },
                    assignee_email: record.text("assignee_email"),
                };
                let task = self
                    .workspace
                    .create_tracker_task(
                        user,
                        id,
                        &name("title"),
                        &body(record, "body"),
                        &properties,
                        false,
                    )
                    .await
                    .map_err(failed)?;
                if let Some(project) = parent.and_then(|parent| parent.parse::<Uuid>().ok()) {
                    let relations = TrackerTaskRelations {
                        project: Some(project),
                        ..TrackerTaskRelations::default()
                    };
                    if let Err(error) = self.workspace.link_tracker_task(user, id, &relations).await
                    {
                        // The task exists; its project is best effort, as
                        // for tracker imports.
                        tracing::warn!(error = ?error, "linking a mapped task to its project failed");
                    }
                }
                Ok((task, "task"))
            }
            MappedTarget::Project => self
                .workspace
                .create_tracker_project(user, id, &name("name"), &body(record, "body"), false)
                .await
                .map(|project| (project.to_string(), "project"))
                .map_err(failed),
            MappedTarget::Document => self
                .workspace
                .create_document(
                    user,
                    id,
                    &name("title"),
                    &body(record, "body"),
                    &NotionLinks::default(),
                    &ImportedDocumentProperties::default(),
                    context.folder,
                    None,
                )
                .await
                .map(|document| (document, "document"))
                .map_err(failed),
            MappedTarget::Company => {
                let domain = record
                    .text("domain")
                    .and_then(|domain| bare_domain(&domain))
                    .ok_or("it has no usable domain")?;
                self.company(user, &name("name"), &domain, domains)
                    .await
                    .map(|company| (company.to_string(), "crm_company"))
            }
            MappedTarget::Contact => {
                let email = match record.get("email") {
                    Some(Typed::Email(email)) => email.clone(),
                    _ => return Err("it has no email address".to_owned()),
                };
                let company = match parent.and_then(|parent| parent.parse::<Uuid>().ok()) {
                    Some(company) => company,
                    None => {
                        let domain = record
                            .text("company_domain")
                            .and_then(|domain| bare_domain(&domain))
                            .or_else(|| {
                                email
                                    .split_once('@')
                                    .and_then(|(_, domain)| bare_domain(domain))
                            })
                            .ok_or("its email address has no usable domain")?;
                        self.company(user, &domain, &domain, domains).await?
                    }
                };
                let crm = self.crm().map_err(failed)?;
                crm.contact(user, &name("name"), &email, company)
                    .await
                    .map(|contact| (contact.to_string(), "crm_contact"))
                    .map_err(refusal)
            }
            MappedTarget::Deal => {
                let pipeline = progress.pipeline.ok_or("its pipeline was not made")?;
                let company = match parent.and_then(|parent| parent.parse::<Uuid>().ok()) {
                    Some(company) => company,
                    None => {
                        let domain = record
                            .text("company_domain")
                            .and_then(|domain| bare_domain(&domain))
                            .ok_or("it names no company")?;
                        self.company(user, &domain, &domain, domains).await?
                    }
                };
                let mut values = vec![("Deal".to_owned(), name("name"))];
                if let Some(stage) = record.text("stage") {
                    values.push(("Stage".to_owned(), stage));
                }
                if let Some(amount) = record.text("amount") {
                    values.push(("Amount".to_owned(), amount));
                }
                if let Some(Typed::Date(date)) = record.get("close_date") {
                    values.push(("Close date".to_owned(), date.date_naive().to_string()));
                }
                let details = record.lines("details");
                if !details.is_empty() {
                    values.push(("Details".to_owned(), details.join("\n")));
                }
                let crm = self.crm().map_err(failed)?;
                // An entry has no id of ours: record the deal as pending
                // first, so a replay skips it rather than adding it twice.
                let marked = context
                    .pending
                    .mark(vec![PendingRecord {
                        foreign_id: foreign_id.to_owned(),
                        label: name("name"),
                        team_account: context.team_account.map(str::to_owned),
                    }])
                    .await;
                if !marked {
                    return Err(STOPPED.to_owned());
                }
                let added = match crm
                    .add_entry(user, pipeline, CrmEntryRecord::Id(company), &values, false)
                    .await
                {
                    // A value the pipeline refuses (a stage it lacks): keep
                    // the deal, with everything else as text.
                    Err(CrmWriteError::Refused(_)) => {
                        let details = values
                            .iter()
                            .skip(1)
                            .map(|(name, value)| format!("{name}: {value}"))
                            .collect::<Vec<_>>()
                            .join("\n");
                        let mut fallback = vec![values[0].clone()];
                        if !details.is_empty() {
                            fallback.push(("Details".to_owned(), details));
                        }
                        crm.add_entry(
                            user,
                            pipeline,
                            CrmEntryRecord::Id(company),
                            &fallback,
                            false,
                        )
                        .await
                    }
                    other => other,
                };
                // `add_entry` (`ai_tools::import_crm`) is the pipeline
                // workflows' `add` (`crm::domain::pipeline_workflows`), which
                // is not atomic for its caller: it validates and resolves the
                // record first (refusals: `Invalid`, `NoTeam`, mapped to
                // `CrmWriteError::Refused`), inserts the entry in one
                // database transaction (`apply`), then reads the entry back.
                // So only a refusal proves nothing was written; any other
                // error, or no entry in the answer, may follow the insert
                // and stays pending.
                match added {
                    Ok(Some(entry)) => Ok((entry, "crm_deal")),
                    Ok(None) => Err("the pipeline answered without the entry".to_owned()),
                    Err(error @ CrmWriteError::Refused(_)) => {
                        context.pending.release(vec![foreign_id.to_owned()]).await;
                        Err(refusal(error))
                    }
                    Err(error) => Err(refusal(error)),
                }
            }
            MappedTarget::Table | MappedTarget::CalendarEvent | MappedTarget::File => {
                Err("rows are written a page at a time".to_owned())
            }
        }
    }

    /// The team's company for `domain`, created as `name` when it has none.
    async fn company(
        &self,
        user: &MacroUserIdStr<'static>,
        name: &str,
        domain: &str,
        domains: &mut Option<HashMap<String, Uuid>>,
    ) -> Result<Uuid, String> {
        let crm = self.crm().map_err(|error| error.to_string())?;
        if domains.is_none() {
            *domains = Some(crm.company_domains(user).await.map_err(|error| {
                tracing::warn!(error = ?error, "reading the CRM's company domains failed");
                "the CRM's companies could not be read".to_owned()
            })?);
        }
        let known = domains.get_or_insert_with(HashMap::new);
        if let Some(company) = known.get(domain) {
            return Ok(*company);
        }
        let company = crm
            .create_company(user, name, domain)
            .await
            .map_err(refusal)?;
        known.insert(domain.to_owned(), company);
        Ok(company)
    }
}

fn refusal(error: CrmWriteError) -> String {
    match error {
        CrmWriteError::Refused(reason) => reason,
        CrmWriteError::Failed(error) => {
            tracing::warn!(error = ?error, "a CRM write failed");
            "the CRM write failed".to_owned()
        }
    }
}

/// A source status read as one of Macro's task statuses.
fn task_status(status: &str) -> Option<&'static str> {
    map_linear_status(status).or_else(|| {
        let status = status.to_ascii_lowercase();
        if ["done", "complete", "closed", "resolved"]
            .iter()
            .any(|word| status.contains(word))
        {
            Some("Completed")
        } else if ["progress", "doing", "active", "started"]
            .iter()
            .any(|word| status.contains(word))
        {
            Some("In Progress")
        } else if status.contains("cancel") {
            Some("Canceled")
        } else {
            None
        }
    })
}
