//! How many inboxes one person may connect. Amalgament has no paid plan that
//! lifts this: the workspace is free and people pay for AI, so the same limit
//! applies to everyone (owner decision, 2026-11-25). It counts every inbox the
//! person can reach, across Gmail, Outlook and Composio mail, and is checked
//! by every connection path (native Gmail, native Outlook, Composio).

/// The most inboxes one person may have connected, across all providers.
pub const INBOX_LIMIT: i64 = 5;

/// What a person is told when a new connection would pass [`INBOX_LIMIT`].
pub const INBOX_LIMIT_MESSAGE: &str =
    "You can connect up to 5 inboxes. Disconnect one in Settings to add another.";

/// The stable code a client reads instead of parsing [`INBOX_LIMIT_MESSAGE`].
pub const INBOX_LIMIT_CODE: &str = "INBOX_LIMIT_REACHED";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InboxConnectionFacts {
    pub accessible_inboxes: i64,
    /// Existing access, verified by the server, does not consume another slot.
    pub reconnecting: bool,
}

impl InboxConnectionFacts {
    /// A reconnect always proceeds; a new inbox needs a free slot.
    pub fn permits_connection(self) -> bool {
        self.reconnecting || self.accessible_inboxes < INBOX_LIMIT
    }
}

/// Admission checks use verified inbox access, including provider, for reconnects.
#[cfg(feature = "ports")]
pub struct InboxConnectionService<R>(pub R);

#[cfg(feature = "ports")]
impl<R: super::ports::EmailUserRepo> InboxConnectionService<R> {
    pub async fn permits_connection(
        &self,
        actor: macro_user_id::user_id::MacroUserIdStr<'static>,
        provider: super::models::UserProvider,
        reconnect: Option<uuid::Uuid>,
    ) -> Result<bool, super::models::EmailErr> {
        let inboxes = self.0.user_accessible_inboxes(actor).await?;
        Ok(InboxConnectionFacts {
            accessible_inboxes: inboxes.len() as i64,
            reconnecting: inboxes
                .iter()
                .any(|link| Some(link.id) == reconnect && link.provider == provider),
        }
        .permits_connection())
    }
}

#[cfg(test)]
mod test {
    use super::*;

    fn facts(accessible_inboxes: i64, reconnecting: bool) -> InboxConnectionFacts {
        InboxConnectionFacts {
            accessible_inboxes,
            reconnecting,
        }
    }

    #[test]
    fn the_second_to_fifth_inbox_can_be_connected() {
        for connected in 1..INBOX_LIMIT {
            assert!(
                facts(connected, false).permits_connection(),
                "inbox {} should be allowed",
                connected + 1
            );
        }
    }

    #[test]
    fn a_sixth_inbox_is_refused() {
        assert!(!facts(INBOX_LIMIT, false).permits_connection());
        assert!(!facts(INBOX_LIMIT + 1, false).permits_connection());
    }

    #[test]
    fn reconnecting_at_the_limit_is_allowed() {
        assert!(facts(INBOX_LIMIT, true).permits_connection());
        assert!(facts(INBOX_LIMIT + 1, true).permits_connection());
    }

    #[test]
    fn the_message_names_the_limit_and_never_a_subscription() {
        assert_eq!(INBOX_LIMIT, 5);
        assert!(INBOX_LIMIT_MESSAGE.contains(&format!("up to {INBOX_LIMIT} inboxes")));
        assert!(!INBOX_LIMIT_MESSAGE.to_lowercase().contains("subscription"));
    }
}
