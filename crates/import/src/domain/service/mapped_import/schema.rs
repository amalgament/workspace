//! The native types a mapping may target, and server-side validation of a
//! proposed mapping against them and against the sampled records. Nothing
//! the model proposes is trusted: an unknown type, field, tool or path
//! rejects the whole mapping.

use std::collections::{BTreeMap, HashSet};

use serde_json::Value;

use super::transform::value_at;
use crate::domain::models::mapped::{
    FieldType, MAX_RESOURCES, MappedTarget, Mapping, ResourceMapping,
};

#[cfg(test)]
mod test;

/// How a native field takes values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// The object's name; exactly one field maps to it.
    Title,
    /// Must be mapped once.
    Required,
    /// May be mapped once.
    Optional,
    /// May be mapped many times; each value is kept as a `Label: value`
    /// line.
    Repeatable,
}

/// One field of a native type.
#[derive(Debug, Clone, Copy)]
pub struct NativeField {
    /// Its name, as a mapping's `target`.
    pub name: &'static str,
    /// The source types it accepts.
    pub types: &'static [FieldType],
    /// How it takes values.
    pub role: Role,
}

const ANY: &[FieldType] = &[
    FieldType::Text,
    FieldType::Markdown,
    FieldType::Number,
    FieldType::Date,
    FieldType::Boolean,
    FieldType::Url,
    FieldType::Email,
];
const TEXT: &[FieldType] = &[FieldType::Text];
const DOMAIN: &[FieldType] = &[FieldType::Text, FieldType::Url];
const EMAIL: &[FieldType] = &[FieldType::Email, FieldType::Text];
const DATE: &[FieldType] = &[FieldType::Date];
const NUMBER: &[FieldType] = &[FieldType::Number];
const NUMBER_OR_TEXT: &[FieldType] = &[FieldType::Number, FieldType::Text];
const LONG_TEXT: &[FieldType] = &[FieldType::Text, FieldType::Markdown];
const URL: &[FieldType] = &[FieldType::Url];

const fn field(name: &'static str, types: &'static [FieldType], role: Role) -> NativeField {
    NativeField { name, types, role }
}

const COMPANY: &[NativeField] = &[
    field("name", TEXT, Role::Title),
    field("domain", DOMAIN, Role::Required),
];
const CONTACT: &[NativeField] = &[
    field("name", TEXT, Role::Title),
    field("email", EMAIL, Role::Required),
    field("company_domain", DOMAIN, Role::Optional),
];
const DEAL: &[NativeField] = &[
    field("name", TEXT, Role::Title),
    field("stage", TEXT, Role::Optional),
    field("amount", NUMBER_OR_TEXT, Role::Optional),
    field("close_date", DATE, Role::Optional),
    field("company_domain", DOMAIN, Role::Optional),
    field("details", ANY, Role::Repeatable),
];
const TASK: &[NativeField] = &[
    field("title", TEXT, Role::Title),
    field("body", ANY, Role::Repeatable),
    field("status", TEXT, Role::Optional),
    field("priority", TEXT, Role::Optional),
    field("due_date", DATE, Role::Optional),
    field("assignee_email", EMAIL, Role::Optional),
];
const PROJECT: &[NativeField] = &[
    field("name", TEXT, Role::Title),
    field("body", ANY, Role::Repeatable),
];
const DOCUMENT: &[NativeField] = &[
    field("title", TEXT, Role::Title),
    field("body", ANY, Role::Repeatable),
];
const CALENDAR_EVENT: &[NativeField] = &[
    field("title", TEXT, Role::Title),
    field("start", DATE, Role::Required),
    field("end", DATE, Role::Optional),
    field("location", TEXT, Role::Optional),
    field("description", LONG_TEXT, Role::Optional),
    field("attendees", TEXT, Role::Optional),
];
const FILE: &[NativeField] = &[
    field("name", TEXT, Role::Title),
    field("url", URL, Role::Optional),
    field("mime_type", TEXT, Role::Optional),
    field("size", NUMBER, Role::Optional),
    field("modified", DATE, Role::Optional),
];

/// The column a table target's title maps to.
pub const TABLE_TITLE: &str = "title";

/// The most columns a table target may have, title included.
const MAX_COLUMNS: usize = 50;

/// The longest label, table or column name.
const MAX_NAME: usize = 100;

/// The longest source path.
const MAX_PATH: usize = 200;

/// The fixed fields of a native type; `None` for a table, whose columns the
/// mapping names (besides [`TABLE_TITLE`]).
pub fn native_fields(target: MappedTarget) -> Option<&'static [NativeField]> {
    match target {
        MappedTarget::Company => Some(COMPANY),
        MappedTarget::Contact => Some(CONTACT),
        MappedTarget::Deal => Some(DEAL),
        MappedTarget::Task => Some(TASK),
        MappedTarget::Project => Some(PROJECT),
        MappedTarget::Document => Some(DOCUMENT),
        MappedTarget::CalendarEvent => Some(CALENDAR_EVENT),
        MappedTarget::File => Some(FILE),
        MappedTarget::Table => None,
    }
}

/// Whether a `child` record may link to a `parent` record.
pub fn parent_allowed(child: MappedTarget, parent: MappedTarget) -> bool {
    matches!(
        (child, parent),
        (MappedTarget::Contact, MappedTarget::Company)
            | (MappedTarget::Deal, MappedTarget::Company)
            | (MappedTarget::Task, MappedTarget::Project)
    )
}

/// Read the model's answer as a mapping and check it, returning every
/// problem found, or the mapping.
pub fn parse_and_validate(
    answer: Value,
    samples: &BTreeMap<String, Vec<Value>>,
) -> Result<Mapping, String> {
    let mapping: Mapping = serde_json::from_value(answer)
        .map_err(|error| format!("the mapping does not fit the native types: {error}"))?;
    validate(&mapping, samples)?;
    Ok(mapping)
}

/// Check a mapping against the native types and the sampled records of
/// each listing tool (`samples`, by tool).
pub fn validate(mapping: &Mapping, samples: &BTreeMap<String, Vec<Value>>) -> Result<(), String> {
    let mut problems = Vec::new();
    if mapping.resources.is_empty() {
        problems.push("the mapping copies nothing".to_owned());
    }
    if mapping.resources.len() > MAX_RESOURCES {
        problems.push(format!("at most {MAX_RESOURCES} resources may be copied"));
    }
    let mut tools = HashSet::new();
    for resource in &mapping.resources {
        if !tools.insert(resource.tool.as_str()) {
            problems.push(format!("{} is mapped twice", resource.tool));
        }
    }
    for resource in &mapping.resources {
        let Some(records) = samples.get(&resource.tool) else {
            problems.push(format!(
                "{} is not one of the app's listings that were read",
                resource.tool
            ));
            continue;
        };
        validate_resource(resource, records, mapping, &mut problems);
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("; "))
    }
}

fn present(records: &[Value], path: &str) -> bool {
    records
        .iter()
        .any(|record| value_at(record, path).is_some_and(|value| !value.is_null()))
}

fn validate_resource(
    resource: &ResourceMapping,
    records: &[Value],
    mapping: &Mapping,
    problems: &mut Vec<String>,
) {
    let tool = &resource.tool;
    if resource.label.trim().is_empty() || resource.label.len() > MAX_NAME {
        problems.push(format!(
            "{tool} needs a label of at most {MAX_NAME} characters"
        ));
    }
    if resource.key.is_empty() || !present(records, &resource.key) {
        problems.push(format!(
            "{tool}'s key `{}` is in none of its sampled records",
            resource.key
        ));
    }
    if resource.fields.len() > MAX_COLUMNS {
        problems.push(format!("{tool} maps more than {MAX_COLUMNS} fields"));
    }
    for field in &resource.fields {
        if field.source.is_empty()
            || field.source.len() > MAX_PATH
            || !present(records, &field.source)
        {
            problems.push(format!(
                "{tool}'s field `{}` is in none of its sampled records",
                field.source
            ));
        }
    }
    match native_fields(resource.target) {
        Some(native) => validate_native_fields(resource, native, problems),
        None => validate_table_columns(resource, problems),
    }
    if resource.target != MappedTarget::Table && resource.table_name.is_some() {
        problems.push(format!("{tool} names a table but does not target one"));
    }
    if let Some(parent) = &resource.parent {
        match mapping
            .resources
            .iter()
            .find(|other| other.tool == parent.tool && other.tool != resource.tool)
        {
            None => problems.push(format!(
                "{tool}'s parent {} is not another mapped resource",
                parent.tool
            )),
            Some(other) if !parent_allowed(resource.target, other.target) => {
                problems.push(format!(
                    "a {:?} cannot belong to a {:?}",
                    resource.target, other.target
                ));
            }
            Some(_) => {}
        }
        if !present(records, &parent.field) {
            problems.push(format!(
                "{tool}'s parent field `{}` is in none of its sampled records",
                parent.field
            ));
        }
    }
}

fn validate_native_fields(
    resource: &ResourceMapping,
    native: &[NativeField],
    problems: &mut Vec<String>,
) {
    let tool = &resource.tool;
    let mut seen: Vec<&str> = Vec::new();
    for mapped in &resource.fields {
        let Some(native_field) = native.iter().find(|field| field.name == mapped.target) else {
            problems.push(format!(
                "{tool}: a {:?} has no field `{}` (it has {})",
                resource.target,
                mapped.target,
                native
                    .iter()
                    .map(|field| field.name)
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
            continue;
        };
        if !native_field.types.contains(&mapped.field_type) {
            problems.push(format!(
                "{tool}: `{}` cannot hold a {:?} value",
                mapped.target, mapped.field_type
            ));
        }
        if native_field.role != Role::Repeatable && seen.contains(&native_field.name) {
            problems.push(format!("{tool}: `{}` is mapped twice", mapped.target));
        }
        seen.push(native_field.name);
    }
    for native_field in native {
        if matches!(native_field.role, Role::Title | Role::Required)
            && !seen.contains(&native_field.name)
        {
            problems.push(format!(
                "{tool}: a {:?} needs `{}`",
                resource.target, native_field.name
            ));
        }
    }
}

fn validate_table_columns(resource: &ResourceMapping, problems: &mut Vec<String>) {
    let tool = &resource.tool;
    match resource.table_name.as_deref().map(str::trim) {
        Some(name) if !name.is_empty() && name.len() <= MAX_NAME => {}
        _ => problems.push(format!(
            "{tool} needs a table name of at most {MAX_NAME} characters"
        )),
    }
    let mut names = HashSet::new();
    let mut titles = 0;
    for mapped in &resource.fields {
        let name = mapped.target.trim();
        if name.is_empty() || name.len() > MAX_NAME {
            problems.push(format!(
                "{tool}: a column needs a name of at most {MAX_NAME} characters"
            ));
        }
        if !names.insert(name.to_lowercase()) {
            problems.push(format!("{tool}: column `{name}` is mapped twice"));
        }
        if name == TABLE_TITLE {
            titles += 1;
            if mapped.field_type != FieldType::Text {
                problems.push(format!("{tool}: the `{TABLE_TITLE}` column holds text"));
            }
        }
    }
    if titles != 1 {
        problems.push(format!("{tool}: a table needs one `{TABLE_TITLE}` column"));
    }
}

/// The mapping's resources with every parent before its children.
pub fn in_write_order(mapping: &Mapping) -> Vec<&ResourceMapping> {
    let mut ordered: Vec<&ResourceMapping> = mapping
        .resources
        .iter()
        .filter(|resource| resource.parent.is_none())
        .collect();
    ordered.extend(
        mapping
            .resources
            .iter()
            .filter(|resource| resource.parent.is_some()),
    );
    ordered
}

/// The native types and their fields, as the model is told them.
pub fn describe_native_types() -> String {
    let targets = [
        (
            MappedTarget::Company,
            "company",
            "a CRM company, matched by its domain",
        ),
        (
            MappedTarget::Contact,
            "contact",
            "a CRM contact, matched by email; lands under its company (a parent company record, `company_domain`, or its email's domain)",
        ),
        (
            MappedTarget::Deal,
            "deal",
            "a deal in a pipeline the import creates; needs its company (a parent company record or `company_domain`)",
        ),
        (
            MappedTarget::Task,
            "task",
            "a task; may belong to a parent project record",
        ),
        (MappedTarget::Project, "project", "a project"),
        (
            MappedTarget::Document,
            "document",
            "a document whose body is markdown",
        ),
        (
            MappedTarget::CalendarEvent,
            "calendar_event",
            "a calendar event, kept as a row of an events table",
        ),
        (
            MappedTarget::File,
            "file",
            "a file's name, link and details (not its bytes), kept as a row of a files table",
        ),
    ];
    let mut lines = Vec::new();
    for (target, name, what) in targets {
        let fields = native_fields(target)
            .unwrap_or_default()
            .iter()
            .map(|field| {
                let role = match field.role {
                    Role::Title => " (title, required)",
                    Role::Required => " (required)",
                    Role::Optional => "",
                    Role::Repeatable => " (repeatable)",
                };
                let types = field
                    .types
                    .iter()
                    .map(|kind| format!("{kind:?}").to_lowercase())
                    .collect::<Vec<_>>()
                    .join("|");
                format!("{}: {types}{role}", field.name)
            })
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!("- {name}: {what}. Fields: {fields}."));
    }
    lines.push(format!(
        "- table: anything else, as rows of a workspace database table named `tableName`. Each field's `target` is a column name; exactly one column is `{TABLE_TITLE}` (text). Column types: text, markdown, number, date, boolean, url, email."
    ));
    lines.join("\n")
}
