//! Telling a person an email they sent or scheduled was refused before
//! delivery (a recipient may not be contacted), so a refused send never
//! vanishes unseen.

use futures::future::BoxFuture;
use macro_user_id::user_id::MacroUserIdStr;

/// Sends the person an in-app notification that their email was refused.
/// Object safe, so delivery workers can hold the host's notification
/// ingress.
pub trait RefusedSendNotifier: Send + Sync + 'static {
    /// Tell `person` the email `subject` was refused for `reason`.
    fn notify<'a>(
        &'a self,
        person: &'a MacroUserIdStr<'static>,
        subject: &'a str,
        reason: &'a str,
    ) -> BoxFuture<'a, anyhow::Result<()>>;
}
