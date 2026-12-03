//! Holding an action, deciding it, and running it once.

#[cfg(test)]
mod test;

use std::time::Duration;

use chrono::{DateTime, Utc};
use macro_user_id::user_id::MacroUserIdStr;
use serde_json::Value;

use super::model::{HeldAction, HeldActionId, HeldStatus, fingerprint};
use super::ports::HeldActionStore;

/// How long a hold waits for the person, and how long an approval stays
/// usable: long enough to switch to the workspace and back, short enough
/// that an approval never lingers.
pub const HOLD_FOR: Duration = Duration::from_secs(30 * 60);

/// One call an agent asks to run.
#[derive(Debug, Clone)]
pub struct Ask<'call> {
    /// As whom it runs; only this person decides it.
    pub user: &'call MacroUserIdStr<'static>,
    /// The tool.
    pub tool: &'call str,
    /// Its arguments.
    pub arguments: &'call Value,
    /// What else it is bound to (for a delete, the rows it removes); `Null`
    /// when nothing.
    pub binding: Value,
    /// One sentence for the card.
    pub summary: String,
    /// Who asked, when known.
    pub requester: Option<String>,
}

/// What a call that needs approval may do now.
#[derive(Debug, Clone)]
pub enum Admission {
    /// Approved: run it, once. The hold is already marked used.
    Run(HeldAction),
    /// Waiting for the person; `new` when this call held it.
    Waiting {
        /// The hold.
        held: HeldAction,
        /// Whether this call created it (announce it once).
        new: bool,
    },
    /// The person declined it: it does not run, and the same call asks
    /// again only once this answer is past its expiry.
    Declined(HeldAction),
}

/// Why a hold could not be decided or read.
#[derive(Debug, thiserror::Error)]
pub enum HeldError {
    /// No such hold for this person.
    #[error("no such approval")]
    NotFound,
    /// It is no longer waiting: decided, used or expired.
    #[error("this approval was already decided or has expired")]
    NotPending,
    /// The store failed.
    #[error("the held action store failed")]
    Internal(rootcause::Report),
}

/// Held actions over a store.
pub struct HeldActions<Store> {
    store: Store,
    hold_for: chrono::Duration,
}

impl<Store: HeldActionStore> HeldActions<Store> {
    /// Over `store`, holding for [`HOLD_FOR`].
    pub fn new(store: Store) -> Self {
        Self {
            store,
            hold_for: chrono::Duration::from_std(HOLD_FOR).unwrap_or(chrono::Duration::MAX),
        }
    }

    /// Hold `ask`, or, for the same call asked before, answer with that hold:
    /// run it once if the person approved it, else keep waiting or report
    /// their decline.
    #[tracing::instrument(skip_all, fields(tool = ask.tool), err)]
    pub async fn admit(&self, ask: Ask<'_>) -> Result<Admission, HeldError> {
        let now = Utc::now();
        self.admit_at(ask, now, now + self.hold_for).await
    }

    /// [`Self::admit`] for a call that runs at a set time (a scheduled
    /// post): a new hold stays open until `expires_at` instead of
    /// [`HOLD_FOR`], so the person can approve it any time before then.
    #[tracing::instrument(skip_all, fields(tool = ask.tool), err)]
    pub async fn admit_until(
        &self,
        ask: Ask<'_>,
        expires_at: DateTime<Utc>,
    ) -> Result<Admission, HeldError> {
        self.admit_at(ask, Utc::now(), expires_at).await
    }

    async fn admit_at(
        &self,
        ask: Ask<'_>,
        now: DateTime<Utc>,
        expires_at: DateTime<Utc>,
    ) -> Result<Admission, HeldError> {
        let print = fingerprint(ask.tool, ask.arguments, &ask.binding);
        if let Some(held) = self
            .store
            .latest(ask.user, &print, now)
            .await
            .map_err(internal)?
        {
            match held.status {
                HeldStatus::Pending => return Ok(Admission::Waiting { held, new: false }),
                HeldStatus::Declined => return Ok(Admission::Declined(held)),
                HeldStatus::Approved => {
                    if self
                        .store
                        .claim(held.id, ask.user, &print, now)
                        .await
                        .map_err(internal)?
                    {
                        return Ok(Admission::Run(held));
                    }
                    // Another caller ran it first: this one asks anew.
                }
                HeldStatus::Used | HeldStatus::Expired => {}
            }
        }
        let held = HeldAction {
            id: HeldActionId::generate(),
            user: ask.user.clone(),
            tool: ask.tool.to_owned(),
            arguments: ask.arguments.clone(),
            binding: ask.binding,
            summary: ask.summary,
            requester: ask.requester,
            fingerprint: print.clone(),
            status: HeldStatus::Pending,
            created_at: now,
            expires_at,
            decided_at: None,
            used_at: None,
        };
        let stored = self.store.insert(&held).await.map_err(internal)?;
        if stored.id == held.id {
            return Ok(Admission::Waiting { held, new: true });
        }
        // An identical call held it a moment ago: answer with that hold.
        match stored.status {
            HeldStatus::Declined => Ok(Admission::Declined(stored)),
            HeldStatus::Approved
                if self
                    .store
                    .claim(stored.id, ask.user, &print, now)
                    .await
                    .map_err(internal)? =>
            {
                Ok(Admission::Run(stored))
            }
            _ => Ok(Admission::Waiting {
                held: stored,
                new: false,
            }),
        }
    }

    /// `user`'s hold `id`, for the card or a status check.
    pub async fn get(
        &self,
        id: HeldActionId,
        user: &MacroUserIdStr<'static>,
    ) -> Result<HeldAction, HeldError> {
        match self.store.get(id).await.map_err(internal)? {
            Some(held) if held.user == *user => Ok(held),
            _ => Err(HeldError::NotFound),
        }
    }

    /// The person's decision. Only the caller's own signed-in session may
    /// call this: the route checks that before it does.
    #[tracing::instrument(skip_all, fields(held_action_id = %id, approve), err)]
    pub async fn decide(
        &self,
        id: HeldActionId,
        user: &MacroUserIdStr<'static>,
        approve: bool,
    ) -> Result<HeldAction, HeldError> {
        self.get(id, user).await?;
        self.store
            .decide(id, user, approve, Utc::now())
            .await
            .map_err(internal)?
            .ok_or(HeldError::NotPending)
    }
}

fn internal<E: std::error::Error + Send + Sync + 'static>(error: E) -> HeldError {
    HeldError::Internal(rootcause::Report::new(error).into_dynamic())
}
