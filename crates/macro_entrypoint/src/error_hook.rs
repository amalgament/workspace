//! A hook a binary can install to see every ERROR-level tracing event, for
//! example to report it to an error tracker.

#[cfg(test)]
mod test;

use tracing::field::{Field, Visit};
use tracing_subscriber::{Layer, layer::Context};

/// What a hook is told about one ERROR-level event: where it came from and
/// its message. Other fields are left out: they often hold ids, user data or
/// whole error chains.
#[derive(Debug, Clone, Copy)]
pub struct ErrorEvent<'a> {
    /// The event's target (by default its module path).
    pub target: &'a str,
    /// Source file, when recorded.
    pub file: Option<&'a str>,
    /// Source line, when recorded.
    pub line: Option<u32>,
    /// The event's message, when it has one.
    pub message: Option<&'a str>,
    /// The `alert` field, when the event names one (a fixed alert key).
    pub alert: Option<&'a str>,
}

/// Called for every ERROR-level event that passes the dependency filter. It
/// runs on the logging thread, so it must return at once and never log at
/// ERROR itself.
pub type ErrorHook = fn(&ErrorEvent<'_>);

/// Forwards ERROR events to an [`ErrorHook`].
pub(crate) struct ErrorHookLayer(pub(crate) ErrorHook);

impl<S: tracing::Subscriber> Layer<S> for ErrorHookLayer {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
        let metadata = event.metadata();
        if *metadata.level() != tracing::Level::ERROR {
            return;
        }
        let mut fields = MessageAndAlert::default();
        event.record(&mut fields);
        (self.0)(&ErrorEvent {
            target: metadata.target(),
            file: metadata.file(),
            line: metadata.line(),
            message: fields.message.as_deref(),
            alert: fields.alert.as_deref(),
        });
    }
}

#[derive(Default)]
struct MessageAndAlert {
    message: Option<String>,
    alert: Option<String>,
}

impl Visit for MessageAndAlert {
    fn record_str(&mut self, field: &Field, value: &str) {
        match field.name() {
            "message" => self.message = Some(value.to_owned()),
            "alert" => self.alert = Some(value.to_owned()),
            _ => {}
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.message = Some(format!("{value:?}"));
        }
    }
}
