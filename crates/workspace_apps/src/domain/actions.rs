//! An app's named actions: what its buttons do, as data the server runs.
//!
//! An action is one row write to a table the manifest declares it writes.
//! The app's code runs it with `workspace.runAction(name, input)`, and the
//! AI and MCP clients run the same one with `RunAppAction`, so the three
//! take one server path. Every app with declared writes also has the
//! built-in `addRow` and `updateRow`, the bridge's own writes, which is how
//! an app saved before named actions is driven; they stay open alongside
//! declared actions. A `createTask` action makes a task as the viewer
//! instead of writing a row; it needs the manifest's `createTasks`.

#[cfg(test)]
mod test;

use std::collections::HashSet;

use models_databases::{CellValue, CellWrite, ColumnId};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::models::{
    AppAction, AppActionKind, AppError, AppManifest, AppViewer, BUILTIN_ADD_ROW, BUILTIN_UPDATE_ROW,
    ListedActionInput, ListedAppAction, MAX_ACTION_INPUTS, MAX_ACTION_TEXT_CHARS, MAX_ACTIONS,
    MAX_APP_CELLS, MAX_TASK_NOTES_CHARS, MAX_TASK_TITLE_CHARS, NamedQuery, NewAppTask,
    ROW_ID_INPUT, SampledColumn, TableSample, TaskField,
};

/// Whether `name` is a name code can call: a letter, then up to 63
/// letters, digits or `_`.
pub fn is_action_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|first| first.is_ascii_alphabetic())
        && name.len() <= 64
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn invalid(message: impl Into<String>) -> AppError {
    AppError::Invalid(message.into())
}

/// Refuse actions that cannot run as declared: bad or repeated names, a
/// name a query or a built-in already has, a table `writes` does not
/// declare, or an input written twice.
pub fn check_actions(manifest: &AppManifest, queries: &[NamedQuery]) -> Result<(), AppError> {
    if manifest.actions.len() > MAX_ACTIONS {
        return Err(invalid(format!("a manifest declares at most {MAX_ACTIONS} actions")));
    }
    let query_names: HashSet<&str> = queries.iter().map(|query| query.name.as_str()).collect();
    let mut names = HashSet::new();
    for action in &manifest.actions {
        let name = action.name.as_str();
        if !is_action_name(name) {
            return Err(invalid(format!(
                "action {name:?} needs a name that starts with a letter and uses letters, digits and _"
            )));
        }
        if name == BUILTIN_ADD_ROW || name == BUILTIN_UPDATE_ROW {
            return Err(invalid(format!(
                "action {name:?} is a built-in; give the action its own name, such as addLoan"
            )));
        }
        if query_names.contains(name) {
            return Err(invalid(format!("action {name:?} has the name of one of the app's queries")));
        }
        if !names.insert(name) {
            return Err(invalid(format!("the manifest declares action {name:?} twice")));
        }
        if action.label.chars().count() > MAX_ACTION_TEXT_CHARS
            || action.description.chars().count() > MAX_ACTION_TEXT_CHARS
        {
            return Err(invalid(format!(
                "action {name:?}: a label or description is at most {MAX_ACTION_TEXT_CHARS} characters"
            )));
        }
        let task = action.kind == AppActionKind::CreateTask;
        if task {
            if !manifest.create_tasks {
                return Err(invalid(format!(
                    "action {name:?} creates tasks, so the manifest needs createTasks"
                )));
            }
            if let Some((database, table)) = action.target()
                && !manifest.writes_table(database, table)
                && !manifest.reads_table(database, table)
            {
                return Err(invalid(format!(
                    "action {name:?} links to table {table} of database {database}, which the \
                     manifest does not declare"
                )));
            }
        } else {
            match action.target() {
                Some((database, table)) if manifest.writes_table(database, table) => {}
                Some((database, table)) => {
                    return Err(invalid(format!(
                        "action {name:?} writes table {table} of database {database}, which the \
                         manifest's writes do not declare"
                    )));
                }
                None => {
                    return Err(invalid(format!(
                        "action {name:?} needs the databaseId and tableId it writes"
                    )));
                }
            }
        }
        if action.inputs.len() > MAX_ACTION_INPUTS {
            return Err(invalid(format!(
                "action {name:?} takes at most {MAX_ACTION_INPUTS} inputs"
            )));
        }
        let mut inputs = HashSet::new();
        let mut columns = HashSet::new();
        let mut fields = HashSet::new();
        // Each value goes to one column (row actions) or one task field
        // (createTask), never both, and never twice.
        let mut target = |what: &str, column: Option<Uuid>, field: Option<TaskField>| {
            match (task, column, field) {
                (false, Some(column), None) if columns.insert(column) => Ok(()),
                (false, Some(column), None) => Err(invalid(format!(
                    "action {name:?} writes column {column} twice"
                ))),
                (true, None, Some(field)) if fields.insert(field) => Ok(()),
                (true, None, Some(_)) => Err(invalid(format!(
                    "action {name:?} sets one task field twice ({what})"
                ))),
                (false, _, _) => Err(invalid(format!(
                    "action {name:?}: {what} needs a columnId and no field"
                ))),
                (true, _, _) => Err(invalid(format!(
                    "action {name:?}: {what} needs a field (title, notes, dueDate, companyId \
                     or rowId) and no columnId"
                ))),
            }
        };
        for input in &action.inputs {
            if !is_action_name(&input.name) || input.name == ROW_ID_INPUT {
                return Err(invalid(format!(
                    "action {name:?}: input {:?} needs a name that starts with a letter and uses \
                     letters, digits and _, other than {ROW_ID_INPUT}",
                    input.name
                )));
            }
            if !inputs.insert(input.name.as_str()) {
                return Err(invalid(format!("action {name:?} takes input {:?} twice", input.name)));
            }
            target(&format!("input {:?}", input.name), input.column_id, input.field)?;
        }
        for fixed in &action.fixed {
            target("a fixed value", fixed.column_id, fixed.field)?;
        }
        if action.inputs.len() + action.fixed.len() > MAX_APP_CELLS {
            return Err(invalid(format!(
                "action {name:?} writes at most {MAX_APP_CELLS} cells"
            )));
        }
        if action.kind == AppActionKind::AddRow && action.inputs.is_empty() && action.fixed.is_empty()
        {
            return Err(invalid(format!("action {name:?} writes no cells")));
        }
        if task && !fields.contains(&TaskField::Title) {
            return Err(invalid(format!(
                "action {name:?} needs a title: an input or fixed value with field title"
            )));
        }
        if task && action.fixed.iter().any(|fixed| viewer_part(&fixed.value).is_some()) {
            return Err(invalid(format!(
                "action {name:?}: a task is always the person's own, so it takes no viewer value"
            )));
        }
        if task && fields.contains(&TaskField::RowId) && action.target().is_none() {
            return Err(invalid(format!(
                "action {name:?} links a row, so it needs the databaseId and tableId of that row"
            )));
        }
    }
    Ok(())
}

/// A fixed value that stands for the person running the action, filled in
/// on the server from the signed-in viewer, never from the page:
/// `{"viewer": "user"}` (a person column, or their name in a text column),
/// `{"viewer": "name"}` or `{"viewer": "email"}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewerPart {
    /// The person themself.
    User,
    /// Their display name, else their email.
    Name,
    /// Their email.
    Email,
}

/// The viewer part a fixed value names, when it is a viewer value.
pub fn viewer_part(value: &Value) -> Option<ViewerPart> {
    let Value::Object(object) = value else {
        return None;
    };
    match object.get("viewer")?.as_str()? {
        "user" => Some(ViewerPart::User),
        "name" => Some(ViewerPart::Name),
        "email" => Some(ViewerPart::Email),
        _ => None,
    }
}

/// Whether running `action` needs the viewer's display name.
pub fn needs_viewer_name(action: &AppAction) -> bool {
    action.fixed.iter().any(|fixed| {
        matches!(viewer_part(&fixed.value), Some(ViewerPart::User | ViewerPart::Name))
    })
}

/// The cell a viewer value writes to `column`, for `viewer`.
fn viewer_cell(column: &SampledColumn, part: ViewerPart, viewer: &AppViewer) -> Result<CellValue, String> {
    match (column.kind.as_str(), part) {
        ("entity", ViewerPart::User) => typed(
            "entities",
            json!([{"entityType": "USER", "entityId": viewer.user_id}]),
        ),
        ("entity", _) => Err("a person column takes the viewer as {\"viewer\": \"user\"}".to_owned()),
        ("text", ViewerPart::User | ViewerPart::Name) => Ok(CellValue::Text(viewer.display().to_owned())),
        ("text", ViewerPart::Email) => Ok(CellValue::Text(viewer.email.clone())),
        (kind, _) => Err(format!("a {kind} column can't hold the viewer; use a person or text column")),
    }
}

/// Whether text names a row, option or entity by id.
fn as_uuid(value: &Value) -> Option<Uuid> {
    value.as_str().and_then(|text| Uuid::parse_str(text.trim()).ok())
}

fn typed(kind: &str, value: Value) -> Result<CellValue, String> {
    serde_json::from_value(json!({"type": kind, "value": value})).map_err(|error| error.to_string())
}

fn list(value: &Value) -> Vec<Value> {
    match value {
        Value::Array(items) => items.clone(),
        other => vec![other.clone()],
    }
}

/// A value in a column's plain form as the cell it writes: text, a number,
/// true or false, a calendar day or instant, an option's label or id (or a
/// list of them), a link, or a row id, by the column's type. A typed cell
/// `{type, value}` is taken as it is; `null` empties the cell.
pub fn plain_cell(column: &SampledColumn, value: &Value) -> Result<CellValue, String> {
    if let Value::Object(object) = value
        && object.contains_key("type")
    {
        return serde_json::from_value(value.clone()).map_err(|error| error.to_string());
    }
    if value.is_null() {
        return Ok(CellValue::Clear);
    }
    let kind = column.kind.as_str();
    match kind {
        "text" => match value {
            Value::String(text) => Ok(CellValue::Text(text.clone())),
            Value::Number(number) => Ok(CellValue::Text(number.to_string())),
            Value::Bool(flag) => Ok(CellValue::Text(flag.to_string())),
            _ => Err("a text column takes text".to_owned()),
        },
        "number" => match value {
            Value::Number(number) => number
                .as_f64()
                .filter(|number| number.is_finite())
                .map(CellValue::Number)
                .ok_or_else(|| "a number column takes a finite number".to_owned()),
            Value::String(text) => text
                .trim()
                .replace(',', "")
                .parse::<f64>()
                .ok()
                .filter(|number| number.is_finite())
                .map(CellValue::Number)
                .ok_or_else(|| format!("{text:?} is not a number")),
            _ => Err("a number column takes a number".to_owned()),
        },
        "boolean" | "checkbox" => match value {
            Value::Bool(flag) => Ok(CellValue::Boolean(*flag)),
            Value::String(text) if text.eq_ignore_ascii_case("true") => Ok(CellValue::Boolean(true)),
            Value::String(text) if text.eq_ignore_ascii_case("false") => {
                Ok(CellValue::Boolean(false))
            }
            _ => Err("a boolean column takes true or false".to_owned()),
        },
        "date" => match value {
            Value::String(_) => typed("date", value.clone()),
            _ => Err("a date column takes a day such as 2026-11-06 or an instant".to_owned()),
        },
        "select" => {
            let refs = list(value)
                .iter()
                .map(|option| match option {
                    Value::String(text) => Ok(match as_uuid(option) {
                        Some(id) => json!({"id": id}),
                        None => json!({"label": text.trim()}),
                    }),
                    Value::Object(object) => match (object.get("id"), object.get("label")) {
                        (Some(id), _) if as_uuid(id).is_some() => Ok(json!({"id": id})),
                        (_, Some(Value::String(label))) => Ok(json!({"label": label})),
                        _ => Err("a select option is its label or id".to_owned()),
                    },
                    _ => Err("a select option is its label or id".to_owned()),
                })
                .collect::<Result<Vec<_>, String>>()?;
            typed("options", Value::Array(refs))
        }
        "row" => {
            let rows = list(value)
                .iter()
                .map(|row| as_uuid(row).ok_or_else(|| "a row column takes row ids".to_owned()))
                .collect::<Result<Vec<_>, String>>()?;
            typed("rows", json!(rows))
        }
        "link" => typed("link", Value::Array(list(value))),
        _ => match value {
            // A column the sample could not type: the value's own shape.
            Value::String(text) => Ok(CellValue::Text(text.clone())),
            Value::Number(number) => number
                .as_f64()
                .map(CellValue::Number)
                .ok_or_else(|| "the number is not finite".to_owned()),
            Value::Bool(flag) => Ok(CellValue::Boolean(*flag)),
            _ => Err(format!(
                "a {kind} column takes a typed cell such as {{\"type\": \"entities\", \"value\": [...]}}"
            )),
        },
    }
}

fn column_of<'a>(table: &'a TableSample, key: &str) -> Option<&'a SampledColumn> {
    match Uuid::parse_str(key) {
        Ok(id) => table.columns.iter().find(|column| column.id == id),
        Err(_) => table
            .columns
            .iter()
            .find(|column| column.name == key)
            .or_else(|| {
                table
                    .columns
                    .iter()
                    .find(|column| column.name.eq_ignore_ascii_case(key))
            }),
    }
}

fn cell(column: &SampledColumn, value: &Value, what: &str) -> Result<CellWrite, AppError> {
    plain_cell(column, value)
        .map(|value| CellWrite {
            column: ColumnId::from_uuid(column.id),
            value,
        })
        .map_err(|reason| invalid(format!("{what} (column {}): {reason}", column.name)))
}

/// The row an update names, from `rowId`.
fn row_input(input: &Map<String, Value>) -> Result<Uuid, AppError> {
    input
        .get(ROW_ID_INPUT)
        .and_then(as_uuid)
        .ok_or_else(|| invalid(format!("{ROW_ID_INPUT} must be the id of the row to change")))
}

/// What a declared action writes for `input`: its cells, and the row it
/// changes when it is an update. Inputs it does not declare are refused,
/// so a misspelled key never silently writes nothing.
pub fn action_cells(
    action: &AppAction,
    table: &TableSample,
    input: &Map<String, Value>,
    viewer: &AppViewer,
) -> Result<(Vec<CellWrite>, Option<Uuid>), AppError> {
    let name = &action.name;
    if let Some(unknown) = input.keys().find(|key| {
        !(action.kind == AppActionKind::UpdateRow && key.as_str() == ROW_ID_INPUT)
            && !action.inputs.iter().any(|declared| &declared.name == *key)
    }) {
        let known: Vec<&str> = action.inputs.iter().map(|input| input.name.as_str()).collect();
        return Err(invalid(format!(
            "action {name:?} takes no input {unknown:?}; it takes {}",
            if known.is_empty() { "none".to_owned() } else { known.join(", ") }
        )));
    }
    let column = |id: Option<Uuid>| {
        let id = id.ok_or_else(|| {
            invalid(format!("action {name:?} names no column for a value; edit the app"))
        })?;
        table
            .columns
            .iter()
            .find(|column| column.id == id)
            .ok_or_else(|| {
                invalid(format!(
                    "action {name:?} writes column {id}, which its table no longer has; edit the app"
                ))
            })
    };
    let mut cells = Vec::new();
    for declared in &action.inputs {
        match input.get(&declared.name) {
            Some(value) => cells.push(cell(
                column(declared.column_id)?,
                value,
                &format!("input {:?}", declared.name),
            )?),
            None if declared.required => {
                return Err(invalid(format!(
                    "action {name:?} needs input {:?}",
                    declared.name
                )));
            }
            None => {}
        }
    }
    for fixed in &action.fixed {
        let target = column(fixed.column_id)?;
        match viewer_part(&fixed.value) {
            // The viewer is the signed-in person, whatever the page sent.
            Some(part) => cells.push(CellWrite {
                column: ColumnId::from_uuid(target.id),
                value: viewer_cell(target, part, viewer)
                    .map_err(|reason| invalid(format!("the viewer (column {}): {reason}", target.name)))?,
            }),
            None => cells.push(cell(target, &fixed.value, "a fixed cell")?),
        }
    }
    if cells.is_empty() {
        return Err(invalid(format!("action {name:?} was given nothing to write")));
    }
    let row = match action.kind {
        AppActionKind::AddRow => None,
        AppActionKind::UpdateRow => Some(row_input(input)?),
        AppActionKind::CreateTask => {
            return Err(invalid(format!("action {name:?} creates a task, not a row")));
        }
    };
    Ok((cells, row))
}

/// Where a built-in write goes: the table `tableId` names among the
/// manifest's writes, and the database `databaseId` names, which may be
/// left out when only one declared database has that table.
pub fn builtin_target(
    manifest: &AppManifest,
    input: &Map<String, Value>,
) -> Result<(Uuid, Uuid), AppError> {
    let table = input.get("tableId").and_then(as_uuid).ok_or_else(|| {
        invalid("tableId must be the id of a table the app writes; ListAppActions lists them")
    })?;
    let database = match input.get("databaseId") {
        Some(value) => Some(as_uuid(value).ok_or_else(|| invalid("databaseId must be an id"))?),
        None => None,
    };
    let mut found = manifest
        .writes
        .iter()
        .filter(|declared| database.is_none_or(|database| declared.database_id == database))
        .filter(|declared| declared.table_ids.contains(&table))
        .map(|declared| declared.database_id);
    match (found.next(), found.next()) {
        (Some(database), None) => Ok((database, table)),
        (Some(_), Some(_)) => Err(invalid("give databaseId: more than one database has that table")),
        (None, _) => Err(AppError::Undeclared(
            "this app did not declare that it changes this table".to_owned(),
        )),
    }
}

/// A built-in write's cells, keyed by column id or exact column name, each
/// in its plain form or as a typed cell.
pub fn builtin_cells(
    table: &TableSample,
    input: &Map<String, Value>,
    viewer: &AppViewer,
) -> Result<Vec<CellWrite>, AppError> {
    let Some(Value::Object(cells)) = input.get("cells") else {
        return Err(invalid(
            "cells must be an object keyed by column id or name, such as {\"Borrower\": \"Acme\"}",
        ));
    };
    if cells.is_empty() || cells.len() > MAX_APP_CELLS {
        return Err(invalid(format!("a row write holds 1 to {MAX_APP_CELLS} cells")));
    }
    cells
        .iter()
        .map(|(key, value)| {
            let column = column_of(table, key)
                .ok_or_else(|| invalid(format!("the table has no column {key:?}")))?;
            match viewer_part(value) {
                Some(part) => Ok(CellWrite {
                    column: ColumnId::from_uuid(column.id),
                    value: viewer_cell(column, part, viewer)
                        .map_err(|reason| invalid(format!("cells (column {}): {reason}", column.name)))?,
                }),
                None => cell(column, value, "cells"),
            }
        })
        .collect()
}

/// The built-in update's row.
pub fn builtin_row(input: &Map<String, Value>) -> Result<Uuid, AppError> {
    row_input(input)
}

fn listed_input(
    name: &str,
    column: Option<&SampledColumn>,
    required: bool,
    description: &str,
) -> ListedActionInput {
    ListedActionInput {
        name: name.to_owned(),
        column: column.map(|column| column.name.clone()).unwrap_or_default(),
        kind: column.map_or_else(|| "unknown".to_owned(), |column| column.kind.clone()),
        options: column
            .map(|column| column.options.iter().map(|option| option.label.clone()).collect())
            .unwrap_or_default(),
        required,
        description: description.to_owned(),
    }
}

fn row_id_input() -> ListedActionInput {
    ListedActionInput {
        name: ROW_ID_INPUT.to_owned(),
        column: String::new(),
        kind: "id".to_owned(),
        options: Vec::new(),
        required: true,
        description: "the id of the row to change (rowIds from a read)".to_owned(),
    }
}

/// Everything the version can do, for a person, the AI or an MCP client:
/// its declared actions with their columns described from `tables`, its
/// named queries, then the built-in writes to each table it writes.
pub fn listed(
    manifest: &AppManifest,
    queries: &[NamedQuery],
    tables: &[TableSample],
) -> Vec<ListedAppAction> {
    let table = |database: Uuid, table: Uuid| {
        tables
            .iter()
            .find(|sample| sample.database_id == database && sample.table_id == table)
    };
    let mut listed: Vec<ListedAppAction> = manifest
        .actions
        .iter()
        .map(|action| {
            let sample = action
                .target()
                .and_then(|(database, table_id)| table(database, table_id));
            let column = |id: Option<Uuid>| {
                id.and_then(|id| sample.and_then(|sample| sample.columns.iter().find(|c| c.id == id)))
            };
            let mut inputs: Vec<ListedActionInput> = action
                .inputs
                .iter()
                .map(|input| match input.field {
                    Some(field) => ListedActionInput {
                        name: input.name.clone(),
                        column: String::new(),
                        kind: task_field_kind(field).to_owned(),
                        options: Vec::new(),
                        required: input.required,
                        description: input.description.clone(),
                    },
                    None => listed_input(
                        &input.name,
                        column(input.column_id),
                        input.required,
                        &input.description,
                    ),
                })
                .collect();
            if action.kind == AppActionKind::UpdateRow {
                inputs.insert(0, row_id_input());
            }
            ListedAppAction {
                name: action.name.clone(),
                kind: "action".to_owned(),
                label: action.label.clone(),
                description: action.description.clone(),
                writes: true,
                inputs,
            }
        })
        .collect();
    listed.extend(queries.iter().map(|query| ListedAppAction {
        name: query.name.clone(),
        kind: "query".to_owned(),
        label: String::new(),
        description: "A named query the app reads with; takes no input.".to_owned(),
        writes: false,
        inputs: Vec::new(),
    }));
    if !manifest.writes.is_empty() {
        let tables: Vec<String> = manifest
            .writes
            .iter()
            .flat_map(|declared| {
                declared.table_ids.iter().map(|id| {
                    let sample = table(declared.database_id, *id);
                    let columns = sample
                        .map(|sample| {
                            sample
                                .columns
                                .iter()
                                .map(|column| format!("{} ({})", column.name, column.kind))
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_default();
                    let name = sample.map(|sample| sample.sql_name.as_str()).unwrap_or("");
                    format!("table {id} {name} in database {}: {columns}", declared.database_id)
                })
            })
            .collect();
        let tables = tables.join("; ");
        let write_input = |name: &str, description: &str| ListedActionInput {
            name: name.to_owned(),
            column: String::new(),
            kind: "object".to_owned(),
            options: Vec::new(),
            required: true,
            description: description.to_owned(),
        };
        let target = [
            write_input("tableId", "a table the app writes"),
            ListedActionInput {
                required: false,
                ..write_input("databaseId", "its database, when two have that table")
            },
            write_input(
                "cells",
                "the cells, keyed by column id or exact column name, in plain form",
            ),
        ];
        listed.push(ListedAppAction {
            name: BUILTIN_ADD_ROW.to_owned(),
            kind: "builtin".to_owned(),
            label: String::new(),
            description: format!(
                "Add a row the way the app's own form does, to a table it writes. Prefer a \
                 declared action when one fits. Tables: {tables}"
            ),
            writes: true,
            inputs: target.to_vec(),
        });
        let mut update = vec![row_id_input()];
        update.extend(target);
        listed.push(ListedAppAction {
            name: BUILTIN_UPDATE_ROW.to_owned(),
            kind: "builtin".to_owned(),
            label: String::new(),
            description: format!(
                "Change cells of one row the way the app's own buttons do, in a table it \
                 writes. Prefer a declared action when one fits. Tables: {tables}"
            ),
            writes: true,
            inputs: update,
        });
    }
    listed
}

/// How a listing names what a task field takes.
fn task_field_kind(field: TaskField) -> &'static str {
    match field {
        TaskField::Title => "task title (text)",
        TaskField::Notes => "task notes (text)",
        TaskField::DueDate => "task due day (YYYY-MM-DD)",
        TaskField::CompanyId => "CRM company id",
        TaskField::RowId => "row id",
    }
}

/// A plain value as text for a task: text as is, numbers and true or
/// false written out.
fn task_text(value: &Value, what: &str) -> Result<Option<String>, AppError> {
    match value {
        Value::Null => Ok(None),
        Value::String(text) => Ok(Some(text.trim().to_owned()).filter(|text| !text.is_empty())),
        Value::Number(number) => Ok(Some(number.to_string())),
        Value::Bool(flag) => Ok(Some(flag.to_string())),
        _ => Err(invalid(format!("{what} must be text"))),
    }
}

/// A `<m-document-mention>` for an item, which opens it for people with
/// access.
fn mention(id: Uuid, block: &str) -> String {
    format!(
        "<m-document-mention>{}</m-document-mention>",
        json!({"documentId": id, "documentName": "", "blockName": block, "blockParams": {}})
    )
}

/// The task a createTask action makes for `input`: its title, its notes,
/// then a line linking the CRM companies, the row's database and the app it
/// came from. Inputs it does not declare are refused.
pub fn action_task(
    action: &AppAction,
    app_id: Uuid,
    input: &Map<String, Value>,
) -> Result<NewAppTask, AppError> {
    let name = &action.name;
    if let Some(unknown) = input
        .keys()
        .find(|key| !action.inputs.iter().any(|declared| &declared.name == *key))
    {
        return Err(invalid(format!("action {name:?} takes no input {unknown:?}")));
    }
    let mut values: Vec<(TaskField, &Value)> = Vec::new();
    for declared in &action.inputs {
        match (declared.field, input.get(&declared.name)) {
            (Some(field), Some(value)) => values.push((field, value)),
            (_, None) if declared.required => {
                return Err(invalid(format!("action {name:?} needs input {:?}", declared.name)));
            }
            _ => {}
        }
    }
    for fixed in &action.fixed {
        if let Some(field) = fixed.field {
            values.push((field, &fixed.value));
        }
    }
    let mut title = None;
    let mut notes = None;
    let mut due_date = None;
    let mut links = Vec::new();
    for (field, value) in values {
        match field {
            TaskField::Title => title = task_text(value, "the title")?,
            TaskField::Notes => notes = task_text(value, "the notes")?,
            TaskField::DueDate => {
                if let Some(day) = task_text(value, "the due date")? {
                    let parsed = chrono::NaiveDate::parse_from_str(day.get(..10).unwrap_or(&day), "%Y-%m-%d")
                        .map_err(|_| invalid(format!("the due date {day:?} is not a day such as 2026-12-01")))?;
                    due_date = Some(parsed);
                }
            }
            TaskField::CompanyId => {
                for company in list(value) {
                    let id = as_uuid(&company)
                        .ok_or_else(|| invalid("companyId must be a CRM company's id"))?;
                    links.push(mention(id, "company"));
                }
            }
            TaskField::RowId => {
                let row = as_uuid(value).ok_or_else(|| invalid("rowId must be a row's id"))?;
                if let Some(database) = action.database_id {
                    links.push(format!("row {row} of {}", mention(database, "database")));
                }
            }
        }
    }
    let title = title.ok_or_else(|| invalid(format!("action {name:?} was given no title")))?;
    if title.chars().count() > MAX_TASK_TITLE_CHARS {
        return Err(invalid(format!("a task title is at most {MAX_TASK_TITLE_CHARS} characters")));
    }
    let mut markdown = notes.unwrap_or_default();
    if markdown.chars().count() > MAX_TASK_NOTES_CHARS {
        return Err(invalid(format!("task notes are at most {MAX_TASK_NOTES_CHARS} characters")));
    }
    links.push(format!("from {}", mention(app_id, "app")));
    if !markdown.is_empty() {
        markdown.push_str("\n\n");
    }
    markdown.push_str(&format!("Linked: {}", links.join(", ")));
    Ok(NewAppTask {
        title,
        markdown,
        due_date,
        team_id: None,
        acting_bot: None,
    })
}
