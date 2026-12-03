//! Copying a contact pipeline's text fields onto its contacts as team
//! properties, for contact fields an import kept on a separate record list:
//! a missing property is created by the field's name, and only an empty
//! value is filled, so nothing a person set is overwritten.

use std::collections::{BTreeMap, HashMap, HashSet};

use databases::domain::models::Viewer;
use uuid::Uuid;

use super::pipeline_workflows::{
    EntryQuery, FieldKind, FieldValue, MAX_SCANNED_ROWS, PipelineWorkflowService, WorkflowError,
};
use super::pipelines::PipelineRecordType;

/// Why contact properties could not be read or written.
#[derive(Debug, thiserror::Error)]
pub enum ContactPropertyError {
    /// The caller may not do this; the reason says why.
    #[error("{0}")]
    Refused(String),
    /// Reading or writing failed.
    #[error(transparent)]
    Failed(#[from] anyhow::Error),
}

/// The team's text properties on contacts, as the viewer. Hosts implement
/// it over the properties service, so writes keep its access rules.
pub trait ContactPropertyStore: Send + Sync + 'static {
    /// Whether the viewer is an owner or admin of their team.
    fn team_admin(
        &self,
        viewer: &Viewer,
    ) -> impl Future<Output = Result<bool, ContactPropertyError>> + Send;

    /// The viewer's team's text properties for contacts named `names`
    /// (ignoring case), by the name asked; created first when `create`.
    fn text_definitions(
        &self,
        viewer: &Viewer,
        names: &[String],
        create: bool,
    ) -> impl Future<Output = Result<HashMap<String, Uuid>, ContactPropertyError>> + Send;

    /// Of `definitions`, those holding a value on each of `contacts`.
    fn filled(
        &self,
        viewer: &Viewer,
        contacts: &[Uuid],
        definitions: &[Uuid],
    ) -> impl Future<Output = Result<HashMap<Uuid, HashSet<Uuid>>, ContactPropertyError>> + Send;

    /// Set a text property on a contact.
    fn set_text(
        &self,
        viewer: &Viewer,
        contact: Uuid,
        definition: Uuid,
        value: &str,
    ) -> impl Future<Output = Result<(), ContactPropertyError>> + Send;
}

/// What to copy.
#[derive(Debug, Clone)]
pub struct CopyFieldsRequest {
    /// The contact pipeline.
    pub pipeline: Uuid,
    /// Its text fields to copy, by name; each becomes a contact property of
    /// the same name.
    pub fields: Vec<String>,
    /// Only count; write nothing.
    pub dry_run: bool,
}

/// One field's counts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FieldCopy {
    /// The field and property name.
    pub field: String,
    /// Whether the team lacked the property (and, applied, now has it).
    pub new_property: bool,
    /// Contacts whose property was empty and is (or would be) filled.
    pub filled: usize,
    /// Contacts whose property already held a value, left as it is.
    pub kept: usize,
    /// Entries with no value in the field.
    pub empty: usize,
}

/// What a copy did or would do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CopiedFields {
    /// Whether nothing was written.
    pub dry_run: bool,
    /// Entries read.
    pub entries: usize,
    /// Per field, in the order asked.
    pub fields: Vec<FieldCopy>,
}

/// Why a copy did not run.
#[derive(Debug, thiserror::Error)]
pub enum CopyFieldsError {
    /// Reading the pipeline failed or was refused.
    #[error(transparent)]
    Workflow(#[from] WorkflowError),
    /// Contact properties failed or were refused.
    #[error(transparent)]
    Properties(#[from] ContactPropertyError),
}

/// Copy `request.fields` of a contact pipeline onto its contacts.
pub async fn copy_pipeline_fields_to_contacts(
    workflows: &impl PipelineWorkflowService,
    properties: &impl ContactPropertyStore,
    viewer: &Viewer,
    request: CopyFieldsRequest,
) -> Result<CopiedFields, CopyFieldsError> {
    if !properties.team_admin(viewer).await? {
        return Err(WorkflowError::Forbidden(
            "Only an owner or admin of the team may copy pipeline fields onto its contacts."
                .into(),
        )
        .into());
    }
    let found = workflows
        .find(
            viewer,
            request.pipeline,
            EntryQuery {
                limit: MAX_SCANNED_ROWS,
                ..Default::default()
            },
        )
        .await?;
    let pipeline = &found.pipeline;
    if pipeline.pipeline.pipeline.record_type != Some(PipelineRecordType::Contact) {
        return Err(WorkflowError::Invalid(format!(
            "Pipeline \"{}\" does not track contacts.",
            pipeline.pipeline.pipeline.name
        ))
        .into());
    }
    if !found.complete {
        return Err(WorkflowError::Invalid(format!(
            "Pipeline \"{}\" has more than {MAX_SCANNED_ROWS} entries, too many to copy at once.",
            pipeline.pipeline.pipeline.name
        ))
        .into());
    }
    let mut names: Vec<String> = Vec::new();
    for name in &request.fields {
        let field = pipeline.field(name)?;
        if field.kind != FieldKind::Text {
            return Err(WorkflowError::Invalid(format!(
                "Field \"{}\" is not a text field.",
                field.name
            ))
            .into());
        }
        if !names.iter().any(|seen| seen.eq_ignore_ascii_case(&field.name)) {
            names.push(field.name.clone());
        }
    }

    // Each contact's value per field; a contact with several entries takes
    // its first non-empty value.
    let mut values: BTreeMap<Uuid, HashMap<&str, &str>> = BTreeMap::new();
    let mut empty: HashMap<&str, usize> = HashMap::new();
    for entry in &found.entries {
        let Some(record) = &entry.record else {
            continue;
        };
        let contact = values.entry(record.id).or_default();
        for name in &names {
            let value = entry.fields.iter().find_map(|(field, value)| match value {
                FieldValue::Text(text) if field == name && !text.trim().is_empty() => {
                    Some(text.as_str())
                }
                _ => None,
            });
            match value {
                Some(text) => {
                    contact.entry(name.as_str()).or_insert(text);
                }
                None => *empty.entry(name.as_str()).or_default() += 1,
            }
        }
    }

    let definitions = properties
        .text_definitions(viewer, &names, false)
        .await?;
    let lowercase = |name: &str| name.to_lowercase();
    let existing: HashSet<String> = definitions.keys().map(|name| lowercase(name)).collect();
    let definitions = if request.dry_run {
        definitions
    } else {
        properties.text_definitions(viewer, &names, true).await?
    };
    let definition_of = |name: &str| {
        definitions
            .iter()
            .find(|(held, _)| held.eq_ignore_ascii_case(name))
            .map(|(_, id)| *id)
    };
    let contacts: Vec<Uuid> = values.keys().copied().collect();
    let ids: Vec<Uuid> = names.iter().filter_map(|name| definition_of(name)).collect();
    let filled = if ids.is_empty() {
        HashMap::new()
    } else {
        properties.filled(viewer, &contacts, &ids).await?
    };

    let mut copies: Vec<FieldCopy> = names
        .iter()
        .map(|name| FieldCopy {
            field: name.clone(),
            new_property: !existing.contains(&lowercase(name)),
            empty: empty.get(name.as_str()).copied().unwrap_or_default(),
            ..Default::default()
        })
        .collect();
    for (contact, held) in &values {
        for copy in &mut copies {
            let Some(value) = held.get(copy.field.as_str()) else {
                continue;
            };
            let definition = definition_of(&copy.field);
            let set = definition.is_some_and(|definition| {
                filled
                    .get(contact)
                    .is_some_and(|filled| filled.contains(&definition))
            });
            if set {
                copy.kept += 1;
                continue;
            }
            if !request.dry_run {
                let definition = definition.ok_or_else(|| {
                    ContactPropertyError::Failed(anyhow::anyhow!(
                        "the property for a copied field was not created"
                    ))
                })?;
                properties
                    .set_text(viewer, *contact, definition, value)
                    .await?;
            }
            copy.filled += 1;
        }
    }
    Ok(CopiedFields {
        dry_run: request.dry_run,
        entries: found.entries.len(),
        fields: copies,
    })
}
