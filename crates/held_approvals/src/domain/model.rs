//! A held action and its life.

use chrono::{DateTime, Utc};
use macro_user_id::user_id::MacroUserIdStr;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// A held action's id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct HeldActionId(pub Uuid);

impl HeldActionId {
    /// A new id.
    #[must_use]
    pub fn generate() -> Self {
        Self(Uuid::now_v7())
    }
}

impl std::fmt::Display for HeldActionId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// Where a held action stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, strum::Display, strum::EnumString)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum HeldStatus {
    /// Waiting for the person.
    Pending,
    /// Approved and not run yet.
    Approved,
    /// Declined: it never runs.
    Declined,
    /// Approved and run: it never runs again.
    Used,
    /// Its time ran out before it ran: it never runs. Marked when the same
    /// call is held again, so one active hold per call stays unique.
    Expired,
}

/// One action held for a person's approval.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HeldAction {
    /// Its id.
    pub id: HeldActionId,
    /// The person who decides it, and as whom it runs.
    #[serde(skip)]
    pub user: MacroUserIdStr<'static>,
    /// The tool it runs.
    pub tool: String,
    /// The call's arguments, as the card shows them.
    pub arguments: Value,
    /// What the caller bound besides the arguments (for a delete, the exact
    /// rows), as the card shows it.
    pub binding: Value,
    /// One sentence for the card: what runs if the person approves.
    pub summary: String,
    /// Who asked: the MCP client's name, when it gave one.
    pub requester: Option<String>,
    /// [`fingerprint`] of the tool, arguments and binding.
    #[serde(skip)]
    pub fingerprint: String,
    /// Where it stands.
    pub status: HeldStatus,
    /// When it was held.
    pub created_at: DateTime<Utc>,
    /// After this it cannot be approved or run.
    pub expires_at: DateTime<Utc>,
    /// When the person decided.
    pub decided_at: Option<DateTime<Utc>>,
    /// When it ran.
    pub used_at: Option<DateTime<Utc>>,
}

impl HeldAction {
    /// Whether it can no longer be approved or run.
    #[must_use]
    pub fn expired(&self, now: DateTime<Utc>) -> bool {
        now >= self.expires_at
    }
}

/// A call's identity for binding: SHA-256 over the tool and the canonical
/// JSON (object keys sorted at every depth) of its arguments and binding, so
/// the same call in another key order matches and any other call does not.
#[must_use]
pub fn fingerprint(tool: &str, arguments: &Value, binding: &Value) -> String {
    let mut hasher = Sha256::new();
    hasher.update(tool.as_bytes());
    hasher.update([0]);
    hasher.update(canonical(arguments).as_bytes());
    hasher.update([0]);
    hasher.update(canonical(binding).as_bytes());
    hex::encode(hasher.finalize())
}

/// `value` as JSON text with every object's keys sorted.
fn canonical(value: &Value) -> String {
    fn sorted(value: &Value) -> Value {
        match value {
            Value::Object(map) => {
                let mut entries: Vec<_> = map.iter().collect();
                entries.sort_by(|a, b| a.0.cmp(b.0));
                let mut out = serde_json::Map::new();
                for (key, inner) in entries {
                    out.insert(key.clone(), sorted(inner));
                }
                Value::Object(out)
            }
            Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
            other => other.clone(),
        }
    }
    // A Map keeps insertion order only with `preserve_order`; the sort above
    // makes the text the same either way.
    sorted(value).to_string()
}
