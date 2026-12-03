//! Which of a published app's named actions visitors may run. An action is
//! a button's write (`workspace.runAction(name, input)`); for visitors it
//! runs only when it is exactly a row add the owner already allowed with
//! `addRow`: an `addRow` action to a table the publication's inserts grant,
//! writing only granted columns, and never a "who did this" viewer value,
//! since a visitor is no workspace person. Anything else is not available.

#[cfg(test)]
mod test;

use serde::{Deserialize, Serialize};
use workspace_apps::domain::actions::viewer_part;
use workspace_apps::domain::models::{AppAction, AppActionKind};

use super::policy::PublicationPolicy;

/// Why visitors can't run one of the app's actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum ActionRefusal {
    /// The app declares no action by that name.
    NotDeclared,
    /// It changes a row or makes a task; visitors only add rows.
    NotAnAdd,
    /// Visitors may not add rows to its table.
    TableNotGranted,
    /// It fills a column visitors may not fill.
    ColumnNotGranted,
    /// It writes who pressed the button, and a visitor is no one.
    WritesViewer,
}

impl ActionRefusal {
    /// What the owner reads, and how to fix it.
    pub fn words(self) -> &'static str {
        match self {
            Self::NotDeclared => "the app declares no action by that name",
            Self::NotAnAdd => {
                "it changes a row or makes a task, and visitors can only add rows"
            }
            Self::TableNotGranted => "visitors were not allowed to add rows to its table",
            Self::ColumnNotGranted => "it fills a column visitors were not allowed to fill",
            Self::WritesViewer => {
                "it writes who pressed the button, and a visitor is not a workspace person"
            }
        }
    }
}

/// The action `name` when visitors of `policy` may run it.
pub fn visitor_action<'a>(
    actions: &'a [AppAction],
    policy: &PublicationPolicy,
    name: &str,
) -> Result<&'a AppAction, ActionRefusal> {
    let action = actions
        .iter()
        .find(|action| action.name == name)
        .ok_or(ActionRefusal::NotDeclared)?;
    if action.kind != AppActionKind::AddRow {
        return Err(ActionRefusal::NotAnAdd);
    }
    let (database_id, table_id) = action.target().ok_or(ActionRefusal::TableNotGranted)?;
    let grant = policy
        .inserts
        .iter()
        .find(|grant| grant.database_id == database_id && grant.table_id == table_id)
        .ok_or(ActionRefusal::TableNotGranted)?;

    // Grants hold column ids as `Uuid::to_string` writes them.
    let columns = action
        .inputs
        .iter()
        .map(|input| input.column_id)
        .chain(action.fixed.iter().map(|fixed| fixed.column_id));
    for column in columns {
        let granted = column.is_some_and(|id| grant.columns.contains(&id.to_string()));
        if !granted {
            return Err(ActionRefusal::ColumnNotGranted);
        }
    }

    if action
        .fixed
        .iter()
        .any(|fixed| viewer_part(&fixed.value).is_some())
    {
        return Err(ActionRefusal::WritesViewer);
    }
    Ok(action)
}

/// The names of the actions visitors of `policy` may run.
pub fn visitor_action_names(actions: &[AppAction], policy: &PublicationPolicy) -> Vec<String> {
    actions
        .iter()
        .filter(|action| visitor_action(actions, policy, &action.name).is_ok())
        .map(|action| action.name.clone())
        .collect()
}
