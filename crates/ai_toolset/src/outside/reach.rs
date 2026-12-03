//! Who an outside action reaches (owner decision 2026-11-21): the one
//! place that splits outside actions into those that touch only the person's
//! own data and those that reach anyone else.
//!
//! - [`Reach::SelfOnly`]: the call changes only the person's own mailbox,
//!   calendar or drive and contacts nobody. Before the organization has made
//!   a purchase, a few of these are allowed each day; after one, they count
//!   like any other outside action.
//! - [`Reach::Others`]: everything else that writes outside: sending,
//!   replying to or forwarding email, an event or invite with guests, chat
//!   and social posts, form submissions, and any write we cannot positively
//!   identify. These need a past purchase.
//!
//! Self-only is an explicit allowlist. A tool that is not listed, or a
//! listed one whose arguments name anyone or anything we cannot read, is
//! [`Reach::Others`]. An unknown tool is never self-only.
//!
//! The list:
//!
//! Native tools, by name:
//! - `UpdateThreadLabels`: archive, mark read, star, trash, label one of the
//!   person's threads.
//! - `CreateCalendarEvent`, `CreateConfirmedCalendarEvent`: only the fields
//!   `title`, `time`, `description`, `location`, `recurrenceLines`,
//!   `reminders`, `addMacroCall`, `addConference` (and the confirmation),
//!   with a regular `eventType`; any other field set (attendees, a
//!   `calendarId`, out-of-office, guest permissions, a field added later)
//!   reaches others.
//! - `UpdateCalendarEvent`: only a change to the person's own `reminders`,
//!   which stay on their copy. Any other change to an existing event (time,
//!   title, guests, an RSVP) reaches its guests, and the call alone does not
//!   say whether the event has any.
//!
//! Connected-app tools, as `<app>:<TOOL>` with the Composio app slug and its
//! exact tool slug (a Pipedream tool, or a tool under any other app, is never
//! matched):
//! - `gmail`: `GMAIL_ADD_LABEL_TO_EMAIL`, `GMAIL_MODIFY_THREAD_LABELS`,
//!   `GMAIL_BATCH_MODIFY_MESSAGES`, `GMAIL_MOVE_TO_TRASH`,
//!   `GMAIL_CREATE_LABEL`, `GMAIL_PATCH_LABEL`, `GMAIL_REMOVE_LABEL`, for the
//!   person's own mailbox only (`user_id` absent or `me`).
//! - `googlecalendar`: `GOOGLECALENDAR_CREATE_EVENT`, only with no
//!   attendees, on the primary calendar, and a regular event.
//! - `googledrive`: `GOOGLEDRIVE_CREATE_FILE`,
//!   `GOOGLEDRIVE_CREATE_FILE_FROM_TEXT`, `GOOGLEDRIVE_CREATE_FOLDER`,
//!   `GOOGLEDRIVE_UPLOAD_FILE`, `GOOGLEDRIVE_EDIT_FILE`,
//!   `GOOGLEDRIVE_COPY_FILE`.
//! - `googledocs`: `GOOGLEDOCS_CREATE_DOCUMENT`,
//!   `GOOGLEDOCS_CREATE_DOCUMENT_MARKDOWN`,
//!   `GOOGLEDOCS_UPDATE_EXISTING_DOCUMENT`,
//!   `GOOGLEDOCS_UPDATE_DOCUMENT_MARKDOWN`.
//!
//! A listed connected-app call is still [`Reach::Others`] when any argument,
//! at any depth of its objects and arrays, looks like a person or a share
//! (see `REACHING_KEY_PARTS` and `REACHING_KEYS`) and is not empty.

#[cfg(test)]
mod test;

use serde_json::Value;

/// Who an outside action reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// Only the person's own data; nobody is contacted.
    SelfOnly,
    /// Anyone else, or not positively known to be self-only.
    Others,
}

impl Reach {
    /// Whether this is [`Reach::SelfOnly`].
    pub fn is_self_only(self) -> bool {
        self == Self::SelfOnly
    }
}

/// Who a call to `tool` with `arguments` reaches. `tool` is a native tool's
/// name, or `<app>:<TOOL>` for a connected app (the form the egress proxy and
/// chat meter with).
pub fn reach(tool: &str, arguments: &Value) -> Reach {
    let self_only = match tool.split_once(':') {
        None => native_self_only(tool, arguments),
        Some((app, name)) => connected_self_only(app, name, arguments),
    };
    if self_only {
        Reach::SelfOnly
    } else {
        Reach::Others
    }
}

fn native_self_only(tool: &str, arguments: &Value) -> bool {
    let Some(arguments) = arguments.as_object() else {
        return false;
    };
    match tool {
        "UpdateThreadLabels" => true,
        // A key allowlist, so a field added later reaches others until it
        // is listed here. Guests, another calendar, guest permissions and
        // out-of-office (which can decline others' meetings) are left out.
        "CreateCalendarEvent" | "CreateConfirmedCalendarEvent" => {
            const OWN_EVENT: [&str; 8] = [
                "title",
                "time",
                "description",
                "location",
                "recurrenceLines",
                "reminders",
                "addMacroCall",
                "addConference",
            ];
            arguments.iter().all(|(key, value)| {
                let key = key.as_str();
                OWN_EVENT.contains(&key)
                    || (tool == "CreateConfirmedCalendarEvent" && key == "userConfirmation")
                    || (key == "eventType" && is_regular_event(Some(value)))
                    || is_off(value)
            })
        }
        // Only the person's reminders: every other field reaches the
        // meeting (`CalendarEventPatch::reaches_meeting`), and an RSVP
        // answers the organizer. Which copy (`inbox`, `calendarId`) is left
        // out too, since a copy can be a delegated inbox's.
        "UpdateCalendarEvent" => {
            const OWN_COPY: [&str; 4] = ["eventId", "scope", "recurrenceId", "reminders"];
            !is_empty(arguments.get("reminders"))
                && arguments
                    .iter()
                    .all(|(key, value)| OWN_COPY.contains(&key.as_str()) || is_off(value))
        }
        _ => false,
    }
}

/// Composio tools that touch only the person's own data, by app slug.
const CONNECTED_SELF_ONLY: &[(&str, &[&str])] = &[
    (
        "gmail",
        &[
            "GMAIL_ADD_LABEL_TO_EMAIL",
            "GMAIL_MODIFY_THREAD_LABELS",
            "GMAIL_BATCH_MODIFY_MESSAGES",
            "GMAIL_MOVE_TO_TRASH",
            "GMAIL_CREATE_LABEL",
            "GMAIL_PATCH_LABEL",
            "GMAIL_REMOVE_LABEL",
        ],
    ),
    ("googlecalendar", &["GOOGLECALENDAR_CREATE_EVENT"]),
    (
        "googledrive",
        &[
            "GOOGLEDRIVE_CREATE_FILE",
            "GOOGLEDRIVE_CREATE_FILE_FROM_TEXT",
            "GOOGLEDRIVE_CREATE_FOLDER",
            "GOOGLEDRIVE_UPLOAD_FILE",
            "GOOGLEDRIVE_EDIT_FILE",
            "GOOGLEDRIVE_COPY_FILE",
        ],
    ),
    (
        "googledocs",
        &[
            "GOOGLEDOCS_CREATE_DOCUMENT",
            "GOOGLEDOCS_CREATE_DOCUMENT_MARKDOWN",
            "GOOGLEDOCS_UPDATE_EXISTING_DOCUMENT",
            "GOOGLEDOCS_UPDATE_DOCUMENT_MARKDOWN",
        ],
    ),
];

/// Parts of an argument name, at any depth, that mark it as naming a person
/// or a share. Matched anywhere in the lowercased name; over-matching only
/// makes a call reach others.
const REACHING_KEY_PARTS: [&str; 18] = [
    "attendee",
    "guest",
    "invite",
    "recipient",
    "email",
    "shar",
    "permission",
    "notify",
    "send_update",
    "member",
    "participant",
    "collaborator",
    "people",
    "owner",
    "transfer",
    "role",
    "domain",
    "anyone",
];

/// Argument names, at any depth, that name recipients when they are the
/// whole name (lowercased).
const REACHING_KEYS: [&str; 3] = ["to", "cc", "bcc"];

/// Whether any key at any depth of `value` names a person or a share and is
/// set to something.
fn names_someone(value: &Value) -> bool {
    match value {
        Value::Object(fields) => fields_name_someone(fields),
        Value::Array(items) => items.iter().any(names_someone),
        _ => false,
    }
}

fn fields_name_someone(fields: &serde_json::Map<String, Value>) -> bool {
    fields.iter().any(|(key, value)| {
        let key = key.to_ascii_lowercase();
        let reaching = REACHING_KEYS.contains(&key.as_str())
            || REACHING_KEY_PARTS.iter().any(|part| key.contains(part));
        (reaching && !is_off(value)) || names_someone(value)
    })
}

fn connected_self_only(app: &str, name: &str, arguments: &Value) -> bool {
    let listed = CONNECTED_SELF_ONLY
        .iter()
        .any(|(slug, tools)| *slug == app && tools.contains(&name));
    let Some(arguments) = arguments.as_object() else {
        return false;
    };
    if !listed {
        return false;
    }
    // Anything at any depth that names a person or shares something, set
    // to a value, reaches others whatever the tool is.
    if fields_name_someone(arguments) {
        return false;
    }
    match app {
        // The person's own mailbox only.
        "gmail" => arguments
            .get("user_id")
            .is_none_or(|user| user.is_null() || user.as_str() == Some("me")),
        "googlecalendar" => {
            arguments
                .get("calendar_id")
                .is_none_or(|calendar| calendar.is_null() || calendar.as_str() == Some("primary"))
                && is_regular_event(arguments.get("eventType"))
                && is_regular_event(arguments.get("event_type"))
        }
        _ => true,
    }
}

/// Absent, null, an empty string, array or object.
fn is_empty(value: Option<&Value>) -> bool {
    value.is_none_or(is_off)
}

/// Null, false, an empty string, array or object: a field that asks for
/// nothing.
fn is_off(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Bool(set) => !set,
        Value::String(text) => text.trim().is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        Value::Number(_) => false,
    }
}

/// Absent or a regular event: no out-of-office, focus time or working
/// location, which can decline other people's meetings.
fn is_regular_event(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::String(kind)) => kind == "default",
        Some(_) => false,
    }
}
