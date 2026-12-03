//! Turning provider JSON into snapshot values. Providers disagree on whether
//! ids are numbers or strings and on how a field's value is wrapped; these
//! helpers read both the same way.

use serde_json::Value;

use crate::model::{ObjectId, Property};

#[cfg(test)]
mod test;

/// Longest text kept for one property value.
pub const MAX_VALUE: usize = 2_000;

/// A provider id given as a string or a number.
pub fn id(value: &Value) -> Option<ObjectId> {
    match value {
        Value::String(text) => ObjectId::parse(text.trim()).ok(),
        Value::Number(number) => ObjectId::parse(number.to_string()).ok(),
        Value::Object(object) => ["id", "value"].iter().find_map(|key| id(object.get(*key)?)),
        _ => None,
    }
}

/// Deserialize an id given as a string or a number, for
/// `#[serde(deserialize_with = "...")]`.
pub fn de_id<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<ObjectId, D::Error> {
    let value = <Value as serde::Deserialize>::deserialize(deserializer)?;
    id(&value).ok_or_else(|| serde::de::Error::custom("invalid source identifier"))
}

/// A field's value as text: strings trimmed, numbers and booleans written
/// out, lists joined, and wrapped values (`{"name": ..}`, `{"value": ..}`)
/// unwrapped. Empty values are `None`.
pub fn text(value: &Value) -> Option<String> {
    let text = match value {
        Value::Null => return None,
        Value::String(text) => text.trim().to_owned(),
        Value::Number(number) => number.to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Array(items) => items.iter().filter_map(text).collect::<Vec<_>>().join(", "),
        Value::Object(object) => {
            return [
                "value",
                "name",
                "label",
                "title",
                "email",
                "email_address",
                "full_name",
                "domain",
                "option",
                "status",
            ]
            .iter()
            .find_map(|key| text(object.get(*key)?));
        }
    };
    (!text.is_empty()).then(|| text.chars().take(MAX_VALUE).collect())
}

/// A number given as a JSON number or numeric text.
pub fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse().ok(),
        Value::Object(object) => ["value", "amount"]
            .iter()
            .find_map(|key| number(object.get(*key)?)),
        _ => None,
    }
}

/// A property for `label` when `value` holds something.
pub fn property(label: &str, value: &Value) -> Option<Property> {
    Some(Property {
        label: label.trim().to_owned(),
        value: text(value)?,
    })
    .filter(|property| !property.label.is_empty())
}
