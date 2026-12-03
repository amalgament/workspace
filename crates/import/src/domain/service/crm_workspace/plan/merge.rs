//! Contacts that share an email address become one Macro contact (CRM
//! contacts are kept by email). Their records are merged into the first
//! one in the snapshot's order, so the result never depends on which is
//! written first: empty fields are filled, tags and channels united, notes
//! and tasks all kept, and differing values kept side by side.

use std::collections::HashMap;

use import_crm::model::{Contact, Property};

/// Labels whose value is a comma-separated set.
const SET_LABELS: [&str; 2] = ["Tags", "Do not contact channels"];
/// Labels whose value is one entry per line.
const LINE_LABELS: [&str; 2] = ["Notes", "Tasks"];
/// The label whose value is Yes, Unknown or No; the strictest is kept.
const DO_NOT_CONTACT: &str = "Do not contact";
/// The label naming the other records merged into a contact.
const MERGED_RECORD: &str = "Merged record";

/// Contacts by normalized email, in the snapshot's order, for each email
/// more than one contact has.
pub(super) fn duplicates<'a>(
    contacts: impl Iterator<Item = (String, &'a Contact)>,
) -> Vec<(String, Vec<&'a Contact>)> {
    let mut order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, Vec<&'a Contact>> = HashMap::new();
    for (email, contact) in contacts {
        let group = groups.entry(email.clone()).or_default();
        if group.is_empty() {
            order.push(email);
        }
        group.push(contact);
    }
    order
        .into_iter()
        .filter_map(|email| {
            let group = groups.remove(&email)?;
            (group.len() > 1).then_some((email, group))
        })
        .collect()
}

/// The properties of `records` (first the one kept) as one record's.
pub(super) fn properties(records: &[&Contact]) -> Vec<Property> {
    let mut labels: Vec<&str> = Vec::new();
    let mut values: HashMap<&str, Vec<&str>> = HashMap::new();
    for property in records.iter().flat_map(|record| &record.properties) {
        let found = values.entry(property.label.as_str()).or_default();
        if found.is_empty() {
            labels.push(property.label.as_str());
        }
        if !found.contains(&property.value.as_str()) {
            found.push(property.value.as_str());
        }
    }
    let mut merged: Vec<Property> = labels
        .into_iter()
        .filter_map(|label| {
            Some(Property {
                label: label.to_owned(),
                value: combined(label, values.get(label)?),
            })
        })
        .collect();
    for other in records.iter().skip(1) {
        merged.push(Property {
            label: MERGED_RECORD.to_owned(),
            value: other
                .url
                .clone()
                .unwrap_or_else(|| other.id.as_str().to_owned()),
        });
    }
    merged
}

/// One label's distinct values, in order, as one value.
fn combined(label: &str, values: &[&str]) -> String {
    if SET_LABELS.contains(&label) {
        let mut items: Vec<&str> = Vec::new();
        for item in values
            .iter()
            .flat_map(|value| value.split(','))
            .map(str::trim)
        {
            if !item.is_empty() && !items.contains(&item) {
                items.push(item);
            }
        }
        return items.join(", ");
    }
    if LINE_LABELS.contains(&label) {
        return values.join("\n");
    }
    if label == DO_NOT_CONTACT {
        for strictest in ["Yes", "Unknown", "No"] {
            if values.contains(&strictest) {
                return strictest.to_owned();
            }
        }
    }
    values.join("; ")
}
