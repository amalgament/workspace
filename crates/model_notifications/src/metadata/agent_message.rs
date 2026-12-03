//! A note an agent or routine leaves in a person's inbox: plain text, and a
//! link to open when there is one. Used for a routine telling its owner
//! something (`macro.notifications.send`) and for an action held for the
//! person's approval (`crates/held_approvals`), whose link is the approval
//! page.

use super::*;

/// The longest note text kept; the rest is cut at a character boundary.
pub const MAX_AGENT_MESSAGE_CHARS: usize = 2000;

/// A note in the recipient's inbox from an agent or routine.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentMessageMetadata {
    /// The note, as written.
    pub text: String,
    /// Where opening it goes: a link inside the workspace, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// Who it is from, as the inbox names them ("Daily funded loans", "Claude").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

impl AgentMessageMetadata {
    /// A note, its text cut to [`MAX_AGENT_MESSAGE_CHARS`].
    #[must_use]
    pub fn new(text: &str, link: Option<String>, from: Option<String>) -> Self {
        Self {
            text: text.chars().take(MAX_AGENT_MESSAGE_CHARS).collect(),
            link,
            from,
        }
    }
}

impl Notification for AgentMessageMetadata {
    const TYPE_NAME: &'static str = "agent_message";
}

impl NotificationTitle for AgentMessageMetadata {
    fn format_title(
        &self,
        _sender_id: Option<MacroUserIdStr<'_>>,
    ) -> Result<String, rootcause::Report> {
        Ok(self.from.clone().unwrap_or_else(|| "Amalgament".to_owned()))
    }

    fn format_body(
        &self,
        _sender_id: Option<MacroUserIdStr<'_>>,
    ) -> Result<String, rootcause::Report> {
        Ok(self.text.clone())
    }
}
