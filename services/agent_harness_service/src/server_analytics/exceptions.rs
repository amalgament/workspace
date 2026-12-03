//! `$exception` events for ERROR-level failures in the harness and the agent
//! crates it runs, through [`macro_entrypoint::MacroEntrypoint::with_error_hook`].
//!
//! Only the event's place (target, file, line), its message and its `alert`
//! key are sent, never its other fields, which can hold ids, user data or
//! whole error chains. Email-shaped words in the message are replaced and the
//! message is cut short. Each call site reports at most once a minute, and
//! the process at most [`MAX_PER_MINUTE`] a minute.

#[cfg(test)]
mod test;

use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use macro_entrypoint::ErrorEvent;
use serde_json::{Map, Value, json};

use super::{ServerAnalytics, Subject};

/// PostHog's error tracking event.
pub const EXCEPTION: &str = "$exception";

/// The service every event names, and its fixed distinct id.
const SERVICE: &str = "agent_harness_service";
const DISTINCT_ID: &str = "server:agent_harness_service";

/// Targets whose errors are reported: the harness and the agent paths it
/// hosts. A target matches its prefix exactly or a module under it.
const REPORTED_TARGETS: [&str; 9] = [
    "agent_harness_service",
    "agent_session",
    "agent",
    "agent_inmem",
    "agent_harness",
    "agent_egress",
    "ai_usage",
    "ai_billing",
    "mcp_auth_proxy",
];

/// Longest message sent.
const MAX_MESSAGE_CHARS: usize = 200;
/// Least time between two reports from one call site.
const PER_SITE_INTERVAL: Duration = Duration::from_secs(60);
/// Most reports a minute from the whole process.
pub const MAX_PER_MINUTE: u32 = 30;
/// Call sites remembered at once; past it the memory is cleared.
const MAX_SITES: usize = 1_000;

static REPORTER: OnceLock<ExceptionReporter> = OnceLock::new();

/// Report this process's ERROR events, when capture is on. Call once at
/// startup; until then (and when off) [`on_error_event`] does nothing.
pub fn install(analytics: &ServerAnalytics) {
    if analytics.is_enabled() {
        let _ = REPORTER.set(ExceptionReporter::new(analytics.clone()));
    }
}

/// The hook `main` gives [`macro_entrypoint::MacroEntrypoint::with_error_hook`].
pub fn on_error_event(event: &ErrorEvent<'_>) {
    if let Some(reporter) = REPORTER.get() {
        reporter.report(event, Instant::now());
    }
}

/// Rate-limits ERROR events and captures the ones it lets through.
pub(crate) struct ExceptionReporter {
    analytics: ServerAnalytics,
    limits: Mutex<Limits>,
}

struct Limits {
    last_by_site: HashMap<(String, u32), Instant>,
    window_start: Option<Instant>,
    in_window: u32,
}

impl ExceptionReporter {
    pub(crate) fn new(analytics: ServerAnalytics) -> Self {
        Self {
            analytics,
            limits: Mutex::new(Limits {
                last_by_site: HashMap::new(),
                window_start: None,
                in_window: 0,
            }),
        }
    }

    pub(crate) fn report(&self, event: &ErrorEvent<'_>, now: Instant) {
        if !reported_target(event.target) || !self.admit(event, now) {
            return;
        }
        self.analytics.capture(
            Subject::Anonymous(DISTINCT_ID),
            EXCEPTION,
            exception_properties(event),
        );
    }

    fn admit(&self, event: &ErrorEvent<'_>, now: Instant) -> bool {
        let Ok(mut limits) = self.limits.lock() else {
            return false;
        };
        let site = (
            event.file.unwrap_or(event.target).to_owned(),
            event.line.unwrap_or(0),
        );
        if limits
            .last_by_site
            .get(&site)
            .is_some_and(|last| now.saturating_duration_since(*last) < PER_SITE_INTERVAL)
        {
            return false;
        }
        let window_open = limits
            .window_start
            .is_some_and(|start| now.saturating_duration_since(start) < Duration::from_secs(60));
        if !window_open {
            limits.window_start = Some(now);
            limits.in_window = 0;
        }
        if limits.in_window >= MAX_PER_MINUTE {
            return false;
        }
        limits.in_window += 1;
        if limits.last_by_site.len() >= MAX_SITES {
            limits.last_by_site.clear();
        }
        limits.last_by_site.insert(site, now);
        true
    }
}

fn reported_target(target: &str) -> bool {
    REPORTED_TARGETS.iter().any(|prefix| {
        target == *prefix
            || target
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with("::"))
    })
}

/// PostHog's error tracking shape: one exception, typed by its alert key or
/// target, with its call site as the only frame and as the fingerprint.
pub(crate) fn exception_properties(event: &ErrorEvent<'_>) -> Map<String, Value> {
    let kind = event.alert.unwrap_or(event.target);
    let value = event.message.map(scrub).unwrap_or_else(|| kind.to_owned());
    let file = event.file.unwrap_or(event.target);
    let line = event.line.unwrap_or(0);
    let mut properties = Map::new();
    properties.insert(
        "$exception_list".to_owned(),
        json!([{
            "type": kind,
            "value": value,
            "mechanism": { "handled": true, "synthetic": false, "type": "tracing" },
            "stacktrace": {
                "type": "raw",
                "frames": [{
                    "platform": "custom",
                    "lang": "rust",
                    "filename": file,
                    "lineno": line,
                    "function": event.target,
                    "in_app": true,
                    "resolved": true,
                }],
            },
        }]),
    );
    properties.insert("$exception_level".to_owned(), json!("error"));
    properties.insert(
        "$exception_fingerprint".to_owned(),
        json!(format!("{file}:{line}")),
    );
    properties.insert("service".to_owned(), json!(SERVICE));
    properties.insert("target".to_owned(), json!(event.target));
    if let Some(alert) = event.alert {
        properties.insert("alert".to_owned(), json!(alert));
    }
    properties
}

/// The message without email-shaped words, cut to [`MAX_MESSAGE_CHARS`].
pub(crate) fn scrub(message: &str) -> String {
    let words: Vec<&str> = message
        .split(' ')
        .map(|word| if word.contains('@') { "[email]" } else { word })
        .collect();
    words.join(" ").chars().take(MAX_MESSAGE_CHARS).collect()
}
