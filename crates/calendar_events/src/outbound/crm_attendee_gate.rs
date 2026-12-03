//! [`AttendeeGate`] over the CRM's do-not-contact gate, on the email
//! channel: an invitation is email to every guest it names.

use crm::domain::dnd::{ContactChannel, ContactGate};
use macro_user_id::user_id::MacroUserIdStr;

use crate::domain::ports::AttendeeGate;

/// The CRM's gate, checking invitations as email.
pub struct CrmAttendeeGate<G>(pub G);

impl<G: ContactGate> AttendeeGate for CrmAttendeeGate<G> {
    fn check<'a>(
        &'a self,
        requester: &'a str,
        emails: &'a [String],
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async move {
            if emails.is_empty() {
                return Ok(());
            }
            let Ok(requester) = MacroUserIdStr::parse_from_str(requester) else {
                return Err(
                    "Do-not-contact could not be checked, so no invitation was sent.".into(),
                );
            };
            self.0
                .check(&requester, ContactChannel::Email, emails)
                .await
                .map_err(|refusal| refusal.to_string())
        })
    }
}
