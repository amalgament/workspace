//! HighLevel records to the shared CRM snapshot.
//!
//! Businesses become companies. Contacts keep their do-not-contact state,
//! tags, allowed custom fields, notes and tasks as `Property` text, since the
//! CRM model has no place for them; the import writes them as text fields on
//! the contact's record-list entry (or into Details past its field limit),
//! notes and tasks one field each. Opportunities
//! become deals in their pipeline and stage, with their contact's business
//! as the company.
//!
//! Do-not-contact comes first on every contact, so it always gets a field of
//! its own: "Do not contact" is Yes, No or Unknown, and No only when HighLevel
//! said so for the contact as a whole and for every channel. Custom fields
//! are copied only when their key or id is allowed
//! ([`crate::settings::GhlSettings::custom_fields`]); the names (never the
//! values) of the rest are logged and kept as a warning.

use std::collections::{HashMap, HashSet};

use import_crm::model::{
    Company, Contact, ContactChannel, ContactPermission, Deal, DoNotContact, ObjectId, Owner,
    Pipeline, Property, Snapshot, Stage,
};
use import_crm::read;
use serde::Deserialize;
use serde_json::Value;

use crate::client::MAX_ACTIVITY;

#[cfg(test)]
mod test;

/// The HighLevel app, for record links.
const APP: &str = "https://app.gohighlevel.com/v2/location";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireUser {
    id: ObjectId,
    name: Option<String>,
    first_name: Option<String>,
    last_name: Option<String>,
    email: Option<String>,
    #[serde(default)]
    deleted: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireField {
    id: ObjectId,
    name: String,
    field_key: Option<String>,
}

impl WireField {
    /// Whether `allowed` names this field, by key or id.
    pub(crate) fn allowed(&self, allowed: &HashSet<String>) -> bool {
        allowed.contains(self.id.as_str())
            || self
                .field_key
                .as_ref()
                .is_some_and(|key| allowed.contains(key.trim()))
    }

    /// The field as a person picks it for an import: the key copying it
    /// takes (the field key, or the id when it has none), and its name.
    pub(crate) fn previewed(&self) -> import_crm::model::PreviewField {
        import_crm::model::PreviewField {
            key: present(self.field_key.as_deref())
                .map(str::to_owned)
                .unwrap_or_else(|| self.id.as_str().to_owned()),
            name: self.name.clone(),
        }
    }

    /// Its name and key, as a person would pick it for the allowlist.
    pub(crate) fn described(&self) -> String {
        match present(self.field_key.as_deref()) {
            Some(key) => format!("{} ({key})", self.name),
            None => format!("{} ({})", self.name, self.id.as_str()),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WirePipeline {
    id: ObjectId,
    name: String,
    #[serde(default)]
    stages: Vec<WireStage>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireStage {
    id: ObjectId,
    name: String,
    position: Option<f64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireBusiness {
    id: ObjectId,
    name: String,
    website: Option<String>,
    phone: Option<String>,
    email: Option<String>,
    address: Option<String>,
    city: Option<String>,
    state: Option<String>,
    postal_code: Option<String>,
    country: Option<String>,
    description: Option<String>,
}

/// A custom field value: contacts carry `value`, opportunities
/// `fieldValue` as HighLevel's spec documents, or a key named for the
/// value's type (`fieldValueString`, `fieldValueNumber`, `fieldValueArray`,
/// `fieldValueDate`). Each is its own field so an answer carrying several,
/// some null, still reads.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireFieldValue {
    id: ObjectId,
    #[serde(default)]
    value: Value,
    #[serde(default)]
    field_value: Value,
    #[serde(default)]
    field_value_string: Value,
    #[serde(default)]
    field_value_number: Value,
    #[serde(default)]
    field_value_array: Value,
    #[serde(default)]
    field_value_date: Value,
}

impl WireFieldValue {
    /// The first value present, in the order the keys are listed.
    fn value(&self) -> &Value {
        [
            &self.value,
            &self.field_value,
            &self.field_value_string,
            &self.field_value_number,
            &self.field_value_array,
            &self.field_value_date,
        ]
        .into_iter()
        .find(|value| !value.is_null())
        .unwrap_or(&Value::Null)
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireContact {
    pub(crate) id: ObjectId,
    contact_name: Option<String>,
    first_name: Option<String>,
    last_name: Option<String>,
    email: Option<String>,
    phone: Option<String>,
    company_name: Option<String>,
    business_id: Option<ObjectId>,
    assigned_to: Option<ObjectId>,
    source: Option<String>,
    website: Option<String>,
    address1: Option<String>,
    city: Option<String>,
    state: Option<String>,
    postal_code: Option<String>,
    country: Option<String>,
    date_added: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    custom_fields: Vec<WireFieldValue>,
    /// Do not disturb on every channel. Kept raw so an odd value reads as
    /// unknown instead of dropping the contact.
    #[serde(default)]
    dnd: Option<Value>,
    /// Do not disturb per channel (`SMS`, `Email`, `Call`, `WhatsApp`,
    /// `GMB`, `FB`), each `{ "status": "active" | "inactive" | "permanent" }`.
    #[serde(default)]
    dnd_settings: Option<Value>,
    /// Other email addresses, as strings or `{ "email": ... }`.
    #[serde(default)]
    additional_emails: Option<Value>,
    /// Other phone numbers, as strings or `{ "phone": ... }`.
    #[serde(default)]
    additional_phones: Option<Value>,
}

/// HighLevel's name for each channel do-not-contact is kept for.
const CHANNEL_NAMES: [(&str, ContactChannel); 4] = [
    ("Email", ContactChannel::Email),
    ("SMS", ContactChannel::Sms),
    ("Call", ContactChannel::Call),
    ("WhatsApp", ContactChannel::Whatsapp),
];

/// Each channel's state from `dnd` and `dndSettings`: blocked on every
/// channel when `dnd` is `true`, or on a channel whose status is `active` or
/// `permanent`; allowed only when `dnd` is `false` and the channel's status
/// is `inactive`; unknown otherwise, so a channel HighLevel did not state is
/// never read as allowed, and an unknown on one channel says nothing of
/// another.
fn channel_states(
    dnd: Option<&Value>,
    settings: Option<&Value>,
) -> Vec<(ContactChannel, ContactPermission)> {
    CHANNEL_NAMES
        .into_iter()
        .map(|(name, channel)| {
            if dnd == Some(&Value::Bool(true)) {
                return (channel, ContactPermission::Blocked);
            }
            let status = settings
                .and_then(Value::as_object)
                .and_then(|channels| {
                    channels
                        .iter()
                        .find(|(key, _)| key.eq_ignore_ascii_case(name))
                        .map(|(_, setting)| setting)
                })
                .and_then(|setting| setting.get("status"))
                .and_then(Value::as_str)
                .map(|status| status.trim().to_ascii_lowercase());
            let state = match status.as_deref() {
                Some("active" | "permanent") => ContactPermission::Blocked,
                Some("inactive") if dnd == Some(&Value::Bool(false)) => ContactPermission::Allowed,
                _ => ContactPermission::Unknown,
            };
            (channel, state)
        })
        .collect()
}

/// Addresses from the main field and an `additional...` list of strings or
/// objects keyed `key`, trimmed, empty ones and repeats dropped.
fn addresses(main: Option<&str>, more: Option<&Value>, key: &str) -> Vec<String> {
    let extra = more
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| match item {
            Value::String(text) => Some(text.as_str()),
            Value::Object(fields) => fields.get(key).and_then(Value::as_str),
            _ => None,
        });
    let mut seen = HashSet::new();
    main.into_iter()
        .chain(extra)
        .map(str::trim)
        .filter(|address| !address.is_empty())
        .filter(|address| seen.insert(address.to_ascii_lowercase()))
        .map(str::to_owned)
        .collect()
}

/// The "Do not contact" property.
pub(crate) const DO_NOT_CONTACT: &str = "Do not contact";
/// The channels a contact must not be contacted on.
pub(crate) const DO_NOT_CONTACT_CHANNELS: &str = "Do not contact channels";

/// A contact's do-not-contact properties: always "Do not contact" (Yes, No
/// or Unknown), and the channels when any is blocked. Display only: what is
/// enforced is [`channel_states`]. No only when `dnd` is `false` and email,
/// SMS, call and WhatsApp are each stated inactive; anything missing or
/// unreadable is Unknown, never No.
fn do_not_contact(dnd: Option<&Value>, settings: Option<&Value>) -> Vec<Property> {
    let mut blocked = Vec::new();
    let mut unknown = false;
    if dnd == Some(&Value::Bool(true)) {
        blocked.push("All channels".to_owned());
    } else if dnd != Some(&Value::Bool(false)) {
        unknown = true;
    }
    match settings {
        Some(Value::Object(channels)) => {
            let mut channels: Vec<_> = channels.iter().collect();
            channels.sort_by(|a, b| a.0.cmp(b.0));
            for (channel, setting) in channels {
                let status = setting
                    .get("status")
                    .and_then(Value::as_str)
                    .map(|status| status.trim().to_ascii_lowercase());
                match status.as_deref() {
                    Some("inactive") => {}
                    Some("active") => blocked.push(channel.clone()),
                    Some("permanent") => blocked.push(format!("{channel} (permanent)")),
                    _ => unknown = true,
                }
            }
        }
        _ => unknown = true,
    }
    // No only when every enforced channel is allowed, so the text never
    // says No where enforcement reads Unknown.
    let unstated = channel_states(dnd, settings)
        .iter()
        .any(|(_, state)| *state != ContactPermission::Allowed);
    let state = if !blocked.is_empty() {
        "Yes"
    } else if unknown || unstated {
        "Unknown"
    } else {
        "No"
    };
    let mut properties = Vec::from_iter(property(DO_NOT_CONTACT, Some(state)));
    if !blocked.is_empty() {
        properties.extend(property(DO_NOT_CONTACT_CHANNELS, Some(&blocked.join(", "))));
    }
    properties
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireNote {
    body: Option<String>,
    date_added: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireTask {
    title: Option<String>,
    body: Option<String>,
    due_date: Option<String>,
    #[serde(default)]
    completed: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireOpportunity {
    id: ObjectId,
    name: Option<String>,
    monetary_value: Option<f64>,
    pipeline_id: Option<ObjectId>,
    pipeline_stage_id: Option<ObjectId>,
    assigned_to: Option<ObjectId>,
    status: Option<String>,
    source: Option<String>,
    contact_id: Option<ObjectId>,
    #[serde(default)]
    custom_fields: Vec<WireFieldValue>,
}

/// Everything one snapshot read, notes and tasks in contact order.
pub(crate) struct Records {
    pub(crate) users: Vec<WireUser>,
    pub(crate) fields: Vec<WireField>,
    pub(crate) pipelines: Vec<WirePipeline>,
    pub(crate) businesses: Vec<WireBusiness>,
    pub(crate) contacts: Vec<WireContact>,
    pub(crate) notes: Vec<Vec<WireNote>>,
    pub(crate) tasks: Vec<Vec<WireTask>>,
    pub(crate) opportunities: Vec<WireOpportunity>,
}

fn present(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

fn joined_name(first: Option<&str>, last: Option<&str>) -> Option<String> {
    let name = [present(first), present(last)]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    (!name.is_empty()).then_some(name)
}

fn property(label: &str, value: Option<&str>) -> Option<Property> {
    read::property(label, &Value::String(present(value)?.to_owned()))
}

/// The date part of an ISO 8601 timestamp.
fn day(timestamp: Option<&str>) -> Option<&str> {
    present(timestamp).map(|timestamp| timestamp.get(..10).unwrap_or(timestamp))
}

fn custom_fields<'a>(
    labels: &'a HashMap<ObjectId, String>,
    allowed: &'a HashSet<ObjectId>,
    values: &'a [WireFieldValue],
) -> impl Iterator<Item = Property> + 'a {
    values
        .iter()
        .filter(|field| allowed.contains(&field.id))
        .filter_map(|field| {
            let label = labels
                .get(&field.id)
                .cloned()
                .unwrap_or_else(|| format!("Custom field {}", field.id.as_str()));
            read::property(&label, field.value())
        })
}

/// One note as a line: its date, then its text.
fn note_line(note: &WireNote) -> Option<String> {
    let body = present(note.body.as_deref())?;
    Some(match day(note.date_added.as_deref()) {
        Some(day) => format!("{day}: {body}"),
        None => body.to_owned(),
    })
}

/// One task as a line: done or open, its title and due date, then its text.
fn task_line(task: &WireTask) -> String {
    let state = if task.completed { "Done" } else { "Open" };
    let mut line = format!(
        "{state}: {}",
        present(task.title.as_deref()).unwrap_or("Task")
    );
    if let Some(due) = day(task.due_date.as_deref()) {
        line.push_str(&format!(" (due {due})"));
    }
    if let Some(body) = present(task.body.as_deref()) {
        line.push_str(&format!(". {body}"));
    }
    line
}

/// `lines` as one property, so a contact's notes or tasks fill one field
/// rather than one per date. At most [`MAX_ACTIVITY`] lines are kept, and
/// the text is cut at the property limit, each with a warning.
fn activity(
    label: &str,
    kind: &str,
    lines: Vec<String>,
    warn: &dyn Fn(String),
) -> Option<Property> {
    if lines.len() > MAX_ACTIVITY {
        warn(format!(
            "Only {MAX_ACTIVITY} GoHighLevel {kind} per contact were kept."
        ));
    }
    let text = lines
        .into_iter()
        .take(MAX_ACTIVITY)
        .collect::<Vec<_>>()
        .join("\n");
    if text.chars().count() > read::MAX_VALUE {
        warn(format!(
            "Some GoHighLevel contacts' {kind} were cut to {} characters.",
            read::MAX_VALUE
        ));
    }
    property(label, Some(&text))
}

/// The snapshot of `location`'s records, without its account and warnings.
/// Custom field values are copied only for fields `allowed` names by key or
/// id; the rest are named (never valued) in a log line and a warning.
pub(crate) fn build(
    location: &str,
    records: Records,
    allowed: &HashSet<String>,
    warn: &dyn Fn(String),
) -> Snapshot {
    let mut copied: HashSet<ObjectId> = allowed
        .iter()
        .filter_map(|id| ObjectId::parse(id).ok())
        .collect();
    let mut skipped = Vec::new();
    for field in &records.fields {
        if field.allowed(allowed) {
            copied.insert(field.id.clone());
        } else {
            skipped.push(field.described());
        }
    }
    let known: HashSet<&ObjectId> = records.fields.iter().map(|field| &field.id).collect();
    let mut unknown: Vec<String> = records
        .contacts
        .iter()
        .flat_map(|contact| &contact.custom_fields)
        .chain(records.opportunities.iter().flat_map(|o| &o.custom_fields))
        .filter(|value| !known.contains(&value.id) && !copied.contains(&value.id))
        .map(|value| format!("Custom field {}", value.id.as_str()))
        .collect();
    unknown.sort();
    unknown.dedup();
    skipped.extend(unknown);
    if !skipped.is_empty() {
        tracing::info!(fields = ?skipped, "GoHighLevel custom fields not chosen for this import were not copied");
        warn(format!(
            "{} GoHighLevel custom fields were not copied (not chosen for this import): {}",
            skipped.len(),
            skipped.join("; ")
        ));
    }
    let labels: HashMap<ObjectId, String> = records
        .fields
        .into_iter()
        .map(|field| (field.id, field.name))
        .collect();
    let contact_business: HashMap<ObjectId, ObjectId> = records
        .contacts
        .iter()
        .filter_map(|contact| Some((contact.id.clone(), contact.business_id.clone()?)))
        .collect();
    let contact_link = |id: &ObjectId| format!("{APP}/{location}/contacts/detail/{}", id.as_str());

    let contacts = records
        .contacts
        .iter()
        .enumerate()
        .map(|(index, contact)| {
            let notes = records
                .notes
                .get(index)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let tasks = records
                .tasks
                .get(index)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let mut properties =
                do_not_contact(contact.dnd.as_ref(), contact.dnd_settings.as_ref());
            properties.extend(
                [
                    ("Phone", contact.phone.as_deref()),
                    ("Company name", contact.company_name.as_deref()),
                    ("Source", contact.source.as_deref()),
                    ("Website", contact.website.as_deref()),
                    ("Address", contact.address1.as_deref()),
                    ("City", contact.city.as_deref()),
                    ("State", contact.state.as_deref()),
                    ("Postal code", contact.postal_code.as_deref()),
                    ("Country", contact.country.as_deref()),
                    ("Added", day(contact.date_added.as_deref())),
                ]
                .into_iter()
                .filter_map(|(label, value)| property(label, value)),
            );
            let tags: Vec<&str> = contact
                .tags
                .iter()
                .filter_map(|tag| present(Some(tag)))
                .collect();
            properties.extend(property("Tags", Some(&tags.join(", "))));
            properties.extend(custom_fields(&labels, &copied, &contact.custom_fields));
            properties.extend(activity(
                "Notes",
                "notes",
                notes.iter().filter_map(note_line).collect(),
                warn,
            ));
            properties.extend(activity(
                "Tasks",
                "tasks",
                tasks.iter().map(task_line).collect(),
                warn,
            ));
            Contact {
                id: contact.id.clone(),
                name: present(contact.contact_name.as_deref())
                    .map(str::to_owned)
                    .or_else(|| {
                        joined_name(contact.first_name.as_deref(), contact.last_name.as_deref())
                    }),
                email: present(contact.email.as_deref()).map(str::to_owned),
                companies: contact.business_id.iter().cloned().collect(),
                owner: contact.assigned_to.clone(),
                url: Some(contact_link(&contact.id)),
                properties,
                do_not_contact: Some(DoNotContact {
                    emails: addresses(
                        contact.email.as_deref(),
                        contact.additional_emails.as_ref(),
                        "email",
                    ),
                    phones: addresses(
                        contact.phone.as_deref(),
                        contact.additional_phones.as_ref(),
                        "phone",
                    ),
                    channels: channel_states(contact.dnd.as_ref(), contact.dnd_settings.as_ref()),
                }),
            }
        })
        .collect();

    Snapshot {
        account: String::new(),
        owners: records
            .users
            .into_iter()
            .filter(|user| !user.deleted)
            .map(|user| Owner {
                name: present(user.name.as_deref())
                    .map(str::to_owned)
                    .or_else(|| joined_name(user.first_name.as_deref(), user.last_name.as_deref()))
                    .or_else(|| user.email.clone())
                    .unwrap_or_else(|| user.id.as_str().to_owned()),
                id: user.id,
                email: present(user.email.as_deref()).map(str::to_owned),
            })
            .collect(),
        companies: records
            .businesses
            .into_iter()
            .map(|business| Company {
                url: None,
                id: business.id,
                name: business.name,
                domain: present(business.website.as_deref()).map(str::to_owned),
                owner: None,
                properties: [
                    ("Phone", business.phone.as_deref()),
                    ("Email", business.email.as_deref()),
                    ("Address", business.address.as_deref()),
                    ("City", business.city.as_deref()),
                    ("State", business.state.as_deref()),
                    ("Postal code", business.postal_code.as_deref()),
                    ("Country", business.country.as_deref()),
                    ("Description", business.description.as_deref()),
                ]
                .into_iter()
                .filter_map(|(label, value)| property(label, value))
                .collect(),
            })
            .collect(),
        contacts,
        pipelines: records
            .pipelines
            .into_iter()
            .map(|pipeline| {
                let mut stages = pipeline.stages;
                stages.sort_by(|a, b| {
                    a.position
                        .unwrap_or(f64::MAX)
                        .total_cmp(&b.position.unwrap_or(f64::MAX))
                });
                Pipeline {
                    id: pipeline.id,
                    name: pipeline.name,
                    stages: stages
                        .into_iter()
                        .map(|stage| Stage {
                            id: stage.id,
                            name: stage.name,
                        })
                        .collect(),
                }
            })
            .collect(),
        deals: records
            .opportunities
            .into_iter()
            .map(|opportunity| Deal {
                name: present(opportunity.name.as_deref())
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("Opportunity {}", opportunity.id.as_str())),
                url: None,
                pipeline: opportunity.pipeline_id,
                stage: opportunity.pipeline_stage_id,
                amount: opportunity.monetary_value,
                // A location has one currency, which the opportunity does
                // not repeat; the amount stays a plain number.
                currency: None,
                close_date: None,
                status: opportunity.status,
                owner: opportunity.assigned_to,
                companies: opportunity
                    .contact_id
                    .as_ref()
                    .and_then(|contact| contact_business.get(contact))
                    .cloned()
                    .into_iter()
                    .collect(),
                contacts: opportunity.contact_id.into_iter().collect(),
                properties: property("Source", opportunity.source.as_deref())
                    .into_iter()
                    .chain(custom_fields(&labels, &copied, &opportunity.custom_fields))
                    .collect(),
                id: opportunity.id,
            })
            .collect(),
        warnings: Vec::new(),
    }
}
