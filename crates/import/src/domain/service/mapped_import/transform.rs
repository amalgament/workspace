//! Turning one source record into typed native values with the approved
//! mapping. Deterministic: no model is involved after the proposal.

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use serde_json::Value;
use sha2::Digest;

use crate::domain::models::mapped::{FieldType, ResourceMapping};

#[cfg(test)]
mod test;

/// The longest text kept from one source value.
const MAX_TEXT: usize = 10_000;

/// The value at a dot-separated path (`properties.email`, `emails.0`).
pub fn value_at<'a>(record: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(record, |value, key| match value {
        Value::Object(object) => object.get(key),
        Value::Array(items) => key.parse::<usize>().ok().and_then(|index| items.get(index)),
        _ => None,
    })
}

/// A value read as its mapped type.
#[derive(Debug, Clone, PartialEq)]
pub enum Typed {
    /// Text (plain or markdown).
    Text(String),
    /// A finite number.
    Number(f64),
    /// A date-time.
    Date(DateTime<Utc>),
    /// A checkbox.
    Boolean(bool),
    /// An http or https link.
    Url(String),
    /// An email address, lowercase.
    Email(String),
}

impl Typed {
    /// The value as text, for bodies and text-only fields.
    pub fn display(&self) -> String {
        match self {
            Self::Text(text) | Self::Url(text) | Self::Email(text) => text.clone(),
            Self::Number(number) => number.to_string(),
            Self::Date(date) => date.to_rfc3339(),
            Self::Boolean(flag) => if *flag { "yes" } else { "no" }.to_owned(),
        }
    }
}

fn truncate(text: &str) -> String {
    text.chars().take(MAX_TEXT).collect()
}

fn scalar_text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(text) => Some(text.trim().to_owned()).filter(|text| !text.is_empty()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().filter_map(scalar_text).collect();
            (!parts.is_empty()).then(|| parts.join(", "))
        }
        // Objects keep their content as compact JSON rather than vanish.
        Value::Object(_) => Some(value.to_string()),
    }
}

/// Read `value` as `field_type`; `None` when it does not fit.
pub fn read(value: &Value, field_type: FieldType) -> Option<Typed> {
    match field_type {
        FieldType::Text | FieldType::Markdown => {
            scalar_text(value).map(|text| Typed::Text(truncate(&text)))
        }
        FieldType::Number => match value {
            Value::Number(number) => number.as_f64(),
            Value::String(text) => text.trim().replace(',', "").parse::<f64>().ok(),
            _ => None,
        }
        .filter(|number| number.is_finite())
        .map(Typed::Number),
        FieldType::Date => read_date(value).map(Typed::Date),
        FieldType::Boolean => match value {
            Value::Bool(flag) => Some(*flag),
            Value::String(text) => match text.trim().to_ascii_lowercase().as_str() {
                "true" | "yes" | "1" => Some(true),
                "false" | "no" | "0" => Some(false),
                _ => None,
            },
            Value::Number(number) => number.as_i64().map(|number| number != 0),
            _ => None,
        }
        .map(Typed::Boolean),
        FieldType::Url => scalar_text(value)
            .filter(|text| {
                url::Url::parse(text)
                    .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.has_host())
            })
            .map(Typed::Url),
        FieldType::Email => scalar_text(value)
            .map(|text| text.to_lowercase())
            .filter(|text| {
                text.split_once('@').is_some_and(|(local, domain)| {
                    !local.is_empty() && domain.contains('.') && !text.contains(char::is_whitespace)
                })
            })
            .map(Typed::Email),
    }
}

fn read_date(value: &Value) -> Option<DateTime<Utc>> {
    match value {
        Value::String(text) => {
            let text = text.trim();
            DateTime::parse_from_rfc3339(text)
                .map(|date| date.with_timezone(&Utc))
                .ok()
                .or_else(|| {
                    NaiveDate::parse_from_str(text, "%Y-%m-%d")
                        .ok()
                        .and_then(|date| date.and_hms_opt(0, 0, 0))
                        .map(|date| Utc.from_utc_datetime(&date))
                })
                .or_else(|| text.parse::<i64>().ok().and_then(epoch))
        }
        Value::Number(number) => number.as_i64().and_then(epoch),
        _ => None,
    }
}

/// Seconds or milliseconds since the epoch, told apart by size.
fn epoch(value: i64) -> Option<DateTime<Utc>> {
    if value > 100_000_000_000 {
        Utc.timestamp_millis_opt(value).single()
    } else {
        Utc.timestamp_opt(value, 0).single()
    }
}

/// A record's identity in the source: its key as text.
pub fn record_key(record: &Value, path: &str) -> Option<String> {
    let key = match value_at(record, path)? {
        Value::String(text) if !text.trim().is_empty() => text.trim().to_owned(),
        Value::Number(number) => number.to_string(),
        _ => return None,
    };
    Some(bounded_key(key))
}

/// The longest key kept as it is. The ledger's unique index on
/// `(user_id, source, foreign_id)` cannot take keys of a few kilobytes, so a
/// longer key is stored as its readable start and a digest of the whole.
pub const MAX_KEY_BYTES: usize = 256;

/// How much of a long key is kept readable before its digest.
const KEY_PREFIX_BYTES: usize = 64;

fn bounded_key(key: String) -> String {
    if key.len() <= MAX_KEY_BYTES {
        return key;
    }
    let mut end = KEY_PREFIX_BYTES;
    while !key.is_char_boundary(end) {
        end -= 1;
    }
    let digest = hex::encode(sha2::Sha256::digest(key.as_bytes()));
    format!("{}~sha256:{digest}", &key[..end])
}

/// A source record read through its resource's mapping.
#[derive(Debug, Clone, PartialEq)]
pub struct Transformed {
    /// The record's key.
    pub key: String,
    /// Each mapped value that fit its type: native field (or column), the
    /// source path it came from, and the value.
    pub values: Vec<(String, String, Typed)>,
    /// The parent record's key, when the record names one.
    pub parent_key: Option<String>,
}

impl Transformed {
    /// The first value mapped to `target`.
    pub fn get(&self, target: &str) -> Option<&Typed> {
        self.values
            .iter()
            .find(|(name, _, _)| name == target)
            .map(|(_, _, value)| value)
    }

    /// The first value mapped to `target`, as text.
    pub fn text(&self, target: &str) -> Option<String> {
        self.get(target).map(Typed::display)
    }

    /// Every value mapped to `target`, as `Label: value` lines named by
    /// their source path's last part.
    pub fn lines(&self, target: &str) -> Vec<String> {
        self.values
            .iter()
            .filter(|(name, _, _)| name == target)
            .map(|(_, source, value)| {
                let label = source.rsplit('.').next().unwrap_or(source);
                format!("{label}: {}", value.display())
            })
            .collect()
    }
}

/// Read `record` through `mapping`. Fails only without a key; a value that
/// does not fit its type is left out.
pub fn transform(mapping: &ResourceMapping, record: &Value) -> Result<Transformed, String> {
    let key = record_key(record, &mapping.key)
        .ok_or_else(|| format!("a record has no `{}`", mapping.key))?;
    let values = mapping
        .fields
        .iter()
        .filter_map(|field| {
            let value = read(value_at(record, &field.source)?, field.field_type)?;
            Some((field.target.clone(), field.source.clone(), value))
        })
        .collect();
    let parent_key = mapping
        .parent
        .as_ref()
        .and_then(|parent| record_key(record, &parent.field));
    Ok(Transformed {
        key,
        values,
        parent_key,
    })
}
