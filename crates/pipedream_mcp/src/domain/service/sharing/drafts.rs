//! The actions a [`ShareMode::RoutineDrafts`](crate::domain::models::ShareMode)
//! share runs: creating a draft in the owner's own mailbox, and nothing
//! else. A draft reaches no one until the owner sends it themselves, so it
//! is not outward; a send is, and no action that sends is ever listed here.
//!
//! The list is closed: an app or action not on it is refused, whatever the
//! provider's metadata says. Slugs are Composio's toolkit and tool slugs.

#[cfg(test)]
mod test;

/// Per app, the provider actions that only create a draft.
const DRAFT_ACTIONS: &[(&str, &[&str])] = &[
    (
        "outlook",
        &[
            "OUTLOOK_CREATE_DRAFT",
            "OUTLOOK_CREATE_DRAFT_REPLY",
        ],
    ),
    ("gmail", &["GMAIL_CREATE_EMAIL_DRAFT"]),
];

/// Name words that send; an action named with one is never a draft action,
/// even if it were listed by mistake.
const SEND_WORDS: [&str; 3] = ["SEND", "FORWARD", "SCHEDULE"];

/// How a person names `app` in a message: its product name for the
/// mailbox apps, else the slug as given.
pub fn app_name(app: &str) -> &str {
    match app {
        "outlook" => "Outlook",
        "gmail" => "Gmail",
        other => other,
    }
}

/// Whether team routines may be allowed to create drafts in `app`.
pub fn app_has_drafts(app: &str) -> bool {
    DRAFT_ACTIONS.iter().any(|(listed, _)| *listed == app)
}

/// Whether `action` on `app` only creates a draft.
pub fn is_draft_action(app: &str, action: &str) -> bool {
    let sends = action
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| SEND_WORDS.iter().any(|send| word.eq_ignore_ascii_case(send)));
    !sends
        && DRAFT_ACTIONS
            .iter()
            .any(|(listed, actions)| *listed == app && actions.contains(&action))
}

/// The draft actions of `app`, for telling a routine's author what it may
/// call; empty for an app without drafts.
pub fn draft_actions(app: &str) -> &'static [&'static str] {
    DRAFT_ACTIONS
        .iter()
        .find(|(listed, _)| *listed == app)
        .map_or(&[], |(_, actions)| actions)
}
