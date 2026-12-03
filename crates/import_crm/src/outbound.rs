//! The read session provider readers share: fixed requests through the
//! user's grant (paced and retried by `import_tracker`'s transport, which
//! honours `Retry-After` on 429s), cursor bookkeeping, and records that do
//! not decode turned into warnings instead of failing the whole snapshot.

use std::collections::HashSet;
use std::sync::{Mutex, PoisonError};

use http::Method;
use import_tracker::outbound::pipedream::Session;
use pipedream_mcp::domain::ports::ConnectedAppProxy;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::model::CrmError;

/// Warnings one snapshot keeps at most.
const MAX_WARNINGS: usize = 50;
/// Records of one object type a snapshot reads at most. Past this a listing
/// stops with a plan warning, so a runaway listing can't hold a snapshot
/// (and every page's proxy call) open without end.
pub const MAX_RECORDS_PER_OBJECT: usize = 200_000;

/// One provider's reads for one snapshot.
pub struct Reader<Proxy> {
    session: Session<Proxy>,
    provider: &'static str,
    warnings: Mutex<Vec<String>>,
}

impl<Proxy: ConnectedAppProxy> Reader<Proxy> {
    /// Reads through `session`, naming `provider` in warnings.
    pub fn new(session: Session<Proxy>, provider: &'static str) -> Self {
        Self {
            session,
            provider,
            warnings: Mutex::new(Vec::new()),
        }
    }

    /// A fixed GET.
    pub async fn get(&self, url: &str) -> Result<Value, CrmError> {
        Ok(self.session.read(Method::GET, url, None).await?)
    }

    /// A fixed read-only POST, for providers whose list endpoints take a
    /// query body.
    pub async fn post(&self, url: &str, body: &Value) -> Result<Value, CrmError> {
        Ok(self.session.read(Method::POST, url, Some(body)).await?)
    }

    /// One of the app's own tools with fixed arguments, for apps the proxy
    /// cannot reach; answers the tool's `data` as Composio gave it.
    pub async fn tool(&self, tool: &str, arguments: &Value) -> Result<Value, CrmError> {
        Ok(self.session.tool(tool, arguments).await?)
    }

    /// Decode each item, keeping a warning for those that do not decode so
    /// one odd record never loses its neighbours.
    pub fn decode<T: DeserializeOwned>(&self, kind: &str, items: Vec<Value>) -> Vec<T> {
        items
            .into_iter()
            .filter_map(|item| match serde_json::from_value(item) {
                Ok(item) => Some(item),
                Err(error) => {
                    self.warn(format!(
                        "Skipped an unreadable {} {kind}: {error}",
                        self.provider
                    ));
                    None
                }
            })
            .collect()
    }

    /// Whether `items` of `kind` reached [`MAX_RECORDS_PER_OBJECT`]. If so,
    /// they are cut to it, a warning says so, and the listing should stop.
    pub fn reached_cap<T>(&self, kind: &str, items: &mut Vec<T>) -> bool {
        if items.len() < MAX_RECORDS_PER_OBJECT {
            return false;
        }
        items.truncate(MAX_RECORDS_PER_OBJECT);
        self.warn(format!(
            "Only the first {MAX_RECORDS_PER_OBJECT} {} {kind} were read.",
            self.provider
        ));
        true
    }

    /// Keep a warning for the import report.
    pub fn warn(&self, warning: String) {
        let mut warnings = self.warnings.lock().unwrap_or_else(PoisonError::into_inner);
        if warnings.len() < MAX_WARNINGS && !warnings.contains(&warning) {
            warnings.push(warning.chars().take(500).collect());
        }
    }

    /// The warnings kept so far.
    pub fn warnings(&self) -> Vec<String> {
        self.warnings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// Cursors one listing has followed. A provider that hands back a cursor it
/// already gave would loop forever; it fails instead of truncating.
#[derive(Debug, Default)]
pub struct Cursors(HashSet<String>);

impl Cursors {
    /// Record `cursor`, failing when it repeats.
    pub fn follow(&mut self, cursor: &str) -> Result<(), CrmError> {
        if cursor.is_empty() || !self.0.insert(cursor.to_owned()) {
            return Err(CrmError::Decode("a list cursor repeated".into()));
        }
        Ok(())
    }
}

/// `value` encoded for a URL query.
pub fn query(value: &str) -> String {
    urlencoding::encode(value).into_owned()
}
