//! Contacts without an email address. CRM contacts are kept by email, so
//! these cannot be CRM contacts; rather than being dropped they go, with
//! every field the read gave and their source id, into one table per
//! import, written before the contacts so each one's row is there when the
//! contact's ledger row is settled. Their deals are listed on their row.

use import_crm::model::{Contact, DoNotContact, Snapshot};
use serde::{Deserialize, Serialize};

/// The table's columns after its title (the contact's name), in order.
pub(crate) const COLUMNS: [&str; 5] = [SOURCE_ID, PHONE, SOURCE_LINK, DEALS, DETAILS];
pub(crate) const SOURCE_ID: &str = "Source id";
pub(crate) const PHONE: &str = "Phone";
pub(crate) const SOURCE_LINK: &str = "Source";
pub(crate) const DEALS: &str = "Deals";
pub(crate) const DETAILS: &str = "Details";

/// The table and its rows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct TablePlan {
    pub name: String,
    pub rows: Vec<TableRow>,
    /// Do-not-contact for each row's person, recorded before the rows are
    /// written.
    pub do_not_contact: Vec<DoNotContact>,
}

/// One contact's row: its name, then a value per column.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct TableRow {
    pub name: String,
    /// Column name and value, only for values the contact has.
    pub values: Vec<(String, String)>,
}

/// The table's plan key.
pub(super) fn table_key(account: &str) -> String {
    format!("without-email:{account}")
}

/// The table's name.
pub(super) fn table_name(source: &str) -> String {
    format!("{source} contacts without email")
}

/// `contact`'s row, named `name`.
pub(super) fn row(snapshot: &Snapshot, contact: &Contact, name: &str) -> TableRow {
    let phone = contact
        .properties
        .iter()
        .find(|property| property.label.eq_ignore_ascii_case(PHONE))
        .map(|property| property.value.clone())
        .or_else(|| {
            contact
                .do_not_contact
                .as_ref()
                .and_then(|dnd| dnd.phones.first().cloned())
        });
    let deals: Vec<String> = snapshot
        .deals
        .iter()
        .filter(|deal| deal.contacts.contains(&contact.id))
        .map(|deal| {
            let pipeline = deal.pipeline.as_ref().and_then(|id| {
                snapshot
                    .pipelines
                    .iter()
                    .find(|pipeline| &pipeline.id == id)
            });
            let stage = deal.stage.as_ref().and_then(|id| {
                pipeline?
                    .stages
                    .iter()
                    .find(|stage| &stage.id == id)
                    .map(|stage| stage.name.clone())
            });
            let facts: Vec<String> = [
                pipeline.map(|pipeline| pipeline.name.clone()),
                stage,
                deal.amount.map(|amount| format!("Revenue {amount}")),
                deal.status.clone(),
            ]
            .into_iter()
            .flatten()
            .collect();
            if facts.is_empty() {
                deal.name.clone()
            } else {
                format!("{} ({})", deal.name, facts.join(", "))
            }
        })
        .collect();
    let details: Vec<String> = contact
        .properties
        .iter()
        .map(|property| format!("{}: {}", property.label, property.value))
        .collect();
    let values = [
        (SOURCE_ID, Some(contact.id.as_str().to_owned())),
        (PHONE, phone),
        (SOURCE_LINK, contact.url.clone()),
        (DEALS, (!deals.is_empty()).then(|| deals.join("\n"))),
        (DETAILS, (!details.is_empty()).then(|| details.join("\n"))),
    ]
    .into_iter()
    .filter_map(|(column, value)| Some((column.to_owned(), value?)))
    .collect();
    TableRow {
        name: name.to_owned(),
        values,
    }
}
