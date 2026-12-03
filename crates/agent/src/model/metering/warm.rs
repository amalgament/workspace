//! What a funded attempt may hold at the cache-read rate: the prompt the
//! provider has just cached for the same conversation.
//!
//! An attempt that extends the previous attempt of its conversation (same
//! model and route, same system prompt and tools, the previous messages an
//! exact prefix of its own) and starts within [`WARM_WINDOW`] of it reads
//! that attempt's prompt from the provider's cache. The hold prices those
//! tokens (`min(prompt, previous cache reads + cache writes)`) at the
//! cache-read rate. Anything else (a first attempt, compaction, a tools
//! change, a model switch, a restart, an attempt that reported no cache)
//! holds the whole prompt at the prompt rate. State lives in memory only.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use ai_usage::financial::ProviderModel;
use serde_json::Value;

#[cfg(test)]
mod test;

/// How long after a previous attempt started its cache is counted on: under
/// the provider's five-minute cache lifetime.
pub(crate) const WARM_WINDOW: Duration = Duration::from_secs(240);

/// One conversation on one model and route.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct WarmKey {
    user: String,
    conversation: u128,
    model: String,
}

impl WarmKey {
    /// The key for an attempt by `user` in `conversation` (an agent session
    /// or entity id) on `model`, when it has a conversation to be warm in.
    pub(crate) fn of(
        user: &str,
        conversation: Option<u128>,
        model: &ProviderModel,
    ) -> Option<Self> {
        Some(Self {
            user: user.to_owned(),
            conversation: conversation?,
            model: format!("{}/{}", model.provider(), model.model()),
        })
    }
}

/// A request's system prompt, tools and each message, hashed without their
/// `cache_control` markers (which move to the newest message every turn).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RequestShape {
    system: u64,
    tools: u64,
    messages: Vec<u64>,
}

impl RequestShape {
    /// The shape of an Anthropic Messages `body`.
    pub(crate) fn of(body: &Value) -> Self {
        let messages = body
            .get("messages")
            .and_then(Value::as_array)
            .map(|messages| messages.iter().map(digest).collect())
            .unwrap_or_default();
        Self {
            system: body.get("system").map_or(0, digest),
            tools: body.get("tools").map_or(0, digest),
            messages,
        }
    }

    /// Whether this request appends to `previous`: the same system prompt and
    /// tools, and `previous`'s messages an exact prefix of its own.
    fn extends(&self, previous: &Self) -> bool {
        self.system == previous.system
            && self.tools == previous.tools
            && self.messages.len() >= previous.messages.len()
            && self.messages[..previous.messages.len()] == previous.messages[..]
    }
}

/// The latest reported attempt of a conversation.
struct WarmAttempt {
    shape: RequestShape,
    started: Instant,
    /// Its reported cache reads plus cache writes.
    cached: u64,
}

static WARM: LazyLock<Mutex<HashMap<WarmKey, WarmAttempt>>> = LazyLock::new(Mutex::default);

/// The prompt tokens a new attempt of `shape` under `key` may hold at the
/// cache-read rate: the previous attempt's cached tokens, when it qualifies,
/// else 0.
pub(crate) fn cached_tokens(key: &WarmKey, shape: &RequestShape, now: Instant) -> u64 {
    let Ok(warm) = WARM.lock() else {
        return 0;
    };
    warm.get(key)
        .filter(|previous| now.saturating_duration_since(previous.started) < WARM_WINDOW)
        .filter(|previous| shape.extends(&previous.shape))
        .map_or(0, |previous| previous.cached)
}

/// Record a reported attempt as its conversation's latest, and drop
/// conversations past the window.
pub(crate) fn record(key: WarmKey, shape: RequestShape, started: Instant, cached: u64) {
    let Ok(mut warm) = WARM.lock() else {
        return;
    };
    let now = Instant::now();
    warm.retain(|_, attempt| now.saturating_duration_since(attempt.started) < WARM_WINDOW);
    warm.insert(
        key,
        WarmAttempt {
            shape,
            started,
            cached,
        },
    );
}

/// A stable digest of `value`, leaving out every `cache_control` marker.
fn digest(value: &Value) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    hash_value(value, &mut hasher);
    hasher.finish()
}

fn hash_value(value: &Value, hasher: &mut impl Hasher) {
    match value {
        Value::Null => 0_u8.hash(hasher),
        Value::Bool(flag) => (1_u8, flag).hash(hasher),
        Value::Number(number) => (2_u8, number.to_string()).hash(hasher),
        Value::String(text) => (3_u8, text).hash(hasher),
        Value::Array(items) => {
            (4_u8, items.len()).hash(hasher);
            for item in items {
                hash_value(item, hasher);
            }
        }
        Value::Object(fields) => {
            5_u8.hash(hasher);
            for (name, field) in fields {
                if name == "cache_control" {
                    continue;
                }
                name.hash(hasher);
                hash_value(field, hasher);
            }
        }
    }
}
