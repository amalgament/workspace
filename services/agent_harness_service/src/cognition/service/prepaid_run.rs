//! Financial admission and completion for one bounded AI run; shared with
//! other hosts through `ai_billing`.

pub use ai_billing::outbound::prepaid_run::{CloseOnDrop, PrepaidRun};
