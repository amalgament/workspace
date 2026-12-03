//! [`OwnerAskFirst`] over the session store's per-person choice.

use agent_session::domain::ask_first::AskFirstSettings;
use macro_user_id::user_id::MacroUserIdStr;

use crate::domain::error::EgressError;
use crate::domain::ports::OwnerAskFirst;

/// Reads each owner's Ask first choice from `settings`.
pub struct SessionAskFirst<Settings>(pub Settings);

#[async_trait::async_trait]
impl<Settings: AskFirstSettings> OwnerAskFirst for SessionAskFirst<Settings> {
    async fn asks_first(&self, owner: &MacroUserIdStr<'static>) -> Result<bool, EgressError> {
        self.0.asks_first(owner).await.map_err(|error| {
            EgressError::Internal(rootcause::report!("could not read Ask first: {error}"))
        })
    }
}
