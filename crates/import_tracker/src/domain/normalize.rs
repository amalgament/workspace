//! Helpers shared by task-tool readers (Asana, Trello, ClickUp, GitHub,
//! Todoist, monday.com) whose workflow states are names a person chose rather
//! than a fixed category. The importer maps these categories onto Macro's
//! statuses (`import`'s `tracker_workspace::values::properties`).

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::model::{Inventory, TrackerError};

/// Not started yet.
pub const UNSTARTED: &str = "unstarted";
/// Being worked on.
pub const STARTED: &str = "started";
/// Finished.
pub const COMPLETED: &str = "completed";
/// Abandoned.
pub const CANCELED: &str = "canceled";

/// The status category a free-text column, list, section or label name
/// suggests. Anything unrecognized is treated as not started, since the item
/// is still open.
pub fn category_from_name(name: &str) -> &'static str {
    let name = name.trim().to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| name.contains(word));
    if has(&[
        "cancel",
        "won't",
        "wont",
        "abandon",
        "duplicate",
        "rejected",
    ]) {
        CANCELED
    } else if has(&[
        "done", "complete", "closed", "finished", "shipped", "resolved", "merged",
    ]) {
        COMPLETED
    } else if has(&[
        "progress", "doing", "started", "review", "working", "active", "testing", "blocked",
        "stuck",
    ]) {
        STARTED
    } else {
        UNSTARTED
    }
}

/// Decode one provider object, recording a bounded warning and returning
/// `None` when it is unreadable, so one odd record never fails a workspace.
pub fn decode_or_warn<T: DeserializeOwned>(
    inventory: &mut Inventory,
    what: &str,
    raw: Value,
) -> Option<T> {
    match serde_json::from_value(raw) {
        Ok(value) => Some(value),
        Err(error) => {
            inventory.warnings.push(
                format!("Skipped an unreadable {what}: {error}")
                    .chars()
                    .take(500)
                    .collect(),
            );
            None
        }
    }
}

/// Deserialize an id the provider sends as a string or an integer (ClickUp
/// users, GitHub and monday.com objects).
pub fn flexible_id<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<super::model::ObjectId, D::Error> {
    let raw = match Value::deserialize(deserializer)? {
        Value::String(text) => text,
        Value::Number(number) if number.is_u64() || number.is_i64() => number.to_string(),
        _ => return Err(serde::de::Error::custom("expected a string or integer id")),
    };
    super::model::ObjectId::parse(raw).map_err(serde::de::Error::custom)
}

/// [`flexible_id`] for an optional field.
pub fn flexible_id_opt<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<super::model::ObjectId>, D::Error> {
    match Option::<Value>::deserialize(deserializer)? {
        None | Some(Value::Null) => Ok(None),
        Some(value) => flexible_id(value)
            .map(Some)
            .map_err(serde::de::Error::custom),
    }
}

/// Decode a whole provider response.
pub fn decode<T: DeserializeOwned>(raw: Value) -> Result<T, TrackerError> {
    serde_json::from_value(raw).map_err(|error| TrackerError::Decode(error.to_string()))
}

/// A provider name used as a URL path segment (a GitHub owner or repository),
/// refused unless it holds only characters the provider allows, so no read
/// can be steered to another path.
pub fn path_segment(value: &str) -> Result<&str, TrackerError> {
    if !value.is_empty()
        && value.len() <= 100
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
    {
        Ok(value)
    } else {
        Err(TrackerError::Decode("invalid path segment".into()))
    }
}

/// Percent-encode an opaque provider cursor for a query string.
pub fn query_value(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// Refuse a GraphQL answer that carries `errors`; the transport already
/// retried rate-limit codes it knows, so what remains is a real failure.
pub fn graphql_data(mut answer: Value) -> Result<Value, TrackerError> {
    if let Some(errors) = answer
        .get("errors")
        .and_then(Value::as_array)
        .filter(|errors| !errors.is_empty())
    {
        return Err(TrackerError::Upstream {
            status: 200,
            message: Value::Array(errors.clone())
                .to_string()
                .chars()
                .take(500)
                .collect(),
        });
    }
    answer
        .get_mut("data")
        .map(Value::take)
        .ok_or_else(|| TrackerError::Decode("GraphQL answer without data".into()))
}

/// A Unix epoch in milliseconds (ClickUp's due dates) as an ISO date.
pub fn date_from_millis(millis: &str) -> Option<String> {
    let millis: i64 = millis.trim().parse().ok()?;
    let days = millis.div_euclid(86_400_000);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

/// The date part of an ISO date or timestamp.
pub fn date_part(value: &str) -> Option<String> {
    let date = value.get(..10)?;
    (date.len() == 10 && date.as_bytes()[4] == b'-' && date.as_bytes()[7] == b'-')
        .then(|| date.to_string())
}

#[cfg(test)]
mod test;
