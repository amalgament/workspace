//! Hand-written fakes of the ports, for the domain and ticker tests.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use macro_user_id::user_id::MacroUserIdStr;
use serde_json::Value;
use uuid::Uuid;

use crate::domain::models::{
    ApprovalState, MediaRef, PostFilter, PostId, PostStatus, ScheduledPost,
};
use crate::domain::platforms::{MediaFile, MediaKind};
use crate::domain::ports::{
    ActionAnswer, AppCall, ApprovalAnswer, ApprovalAsk, MediaAnswer, MediaLibrary, PinAnswer,
    PostApprovals, PostRepo, SocialAccounts, SocialActions,
};

/// The fakes never fail.
#[derive(Debug, thiserror::Error)]
#[error("fake failure")]
pub struct Never;

/// The owner every test uses.
pub fn owner() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from("macro|owner@example.com".to_owned()).unwrap()
}

/// Posts in memory, with the same revision rule as Postgres.
#[derive(Clone, Default)]
pub struct MemoryRepo(pub Arc<Mutex<Vec<ScheduledPost>>>);

impl MemoryRepo {
    pub fn post(&self, id: PostId) -> ScheduledPost {
        self.0
            .lock()
            .unwrap()
            .iter()
            .find(|post| post.id == id)
            .cloned()
            .unwrap()
    }

    pub fn put(&self, post: ScheduledPost) {
        self.0.lock().unwrap().push(post);
    }
}

impl PostRepo for MemoryRepo {
    type Err = Never;

    async fn insert(&self, post: &ScheduledPost) -> Result<(), Never> {
        self.put(post.clone());
        Ok(())
    }

    async fn get(
        &self,
        user: &MacroUserIdStr<'static>,
        id: PostId,
    ) -> Result<Option<ScheduledPost>, Never> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .iter()
            .find(|post| post.id == id && post.user_id == *user)
            .cloned())
    }

    async fn list(
        &self,
        user: &MacroUserIdStr<'static>,
        filter: &PostFilter,
        limit: u32,
    ) -> Result<Vec<ScheduledPost>, Never> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|post| post.user_id == *user)
            .filter(|post| filter.status.is_none_or(|status| post.status == status))
            .take(limit as usize)
            .cloned()
            .collect())
    }

    async fn update(&self, post: &ScheduledPost, read_revision: i32) -> Result<bool, Never> {
        let mut posts = self.0.lock().unwrap();
        let Some(stored) = posts
            .iter_mut()
            .find(|stored| stored.id == post.id && stored.revision == read_revision)
        else {
            return Ok(false);
        };
        *stored = post.clone();
        Ok(true)
    }

    async fn unasked(&self, limit: u32) -> Result<Vec<ScheduledPost>, Never> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|post| {
                post.status == PostStatus::Scheduled && post.approval == ApprovalState::NotAsked
            })
            .take(limit as usize)
            .cloned()
            .collect())
    }

    async fn due(&self, now: DateTime<Utc>, limit: u32) -> Result<Vec<ScheduledPost>, Never> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|post| {
                post.status == PostStatus::Scheduled
                    && post.scheduled_at.is_some_and(|at| at <= now)
            })
            .take(limit as usize)
            .cloned()
            .collect())
    }

    async fn stalled(
        &self,
        before: DateTime<Utc>,
        limit: u32,
    ) -> Result<Vec<ScheduledPost>, Never> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|post| post.status == PostStatus::Posting && post.updated_at < before)
            .take(limit as usize)
            .cloned()
            .collect())
    }
}

/// One card per distinct terms, decided by the test as the owner would,
/// used up by the first approved answer (as `held_approvals` does).
#[derive(Clone, Default)]
pub struct FakeApprovals(pub Arc<Mutex<Vec<Card>>>);

/// A card.
#[derive(Debug, Clone)]
pub struct Card {
    pub id: Uuid,
    pub terms: Value,
    pub decision: Option<bool>,
    pub used: bool,
}

impl FakeApprovals {
    /// The owner approves every card asked so far.
    pub fn approve_all(&self) {
        for card in self.0.lock().unwrap().iter_mut() {
            card.decision = Some(true);
        }
    }

    /// The owner declines every card asked so far.
    pub fn decline_all(&self) {
        for card in self.0.lock().unwrap().iter_mut() {
            card.decision = Some(false);
        }
    }

    pub fn cards(&self) -> usize {
        self.0.lock().unwrap().len()
    }
}

impl PostApprovals for FakeApprovals {
    type Err = Never;

    async fn ask(&self, ask: ApprovalAsk<'_>) -> Result<ApprovalAnswer, Never> {
        let mut cards = self.0.lock().unwrap();
        if let Some(card) = cards
            .iter_mut()
            .find(|card| card.terms == *ask.terms && !card.used)
        {
            return Ok(match card.decision {
                Some(true) => {
                    card.used = true;
                    ApprovalAnswer::Approved
                }
                Some(false) => ApprovalAnswer::Declined { id: card.id },
                None => ApprovalAnswer::Waiting { id: card.id },
            });
        }
        let id = Uuid::now_v7();
        cards.push(Card {
            id,
            terms: ask.terms.clone(),
            decision: None,
            used: false,
        });
        Ok(ApprovalAnswer::Waiting { id })
    }
}

/// Records every call and answers each with the next scripted answer, or
/// `{"id": "post-1"}` when none is left. It never reaches a platform. Each
/// toolkit's connected account is `ca-<toolkit>` unless the test changed
/// it (`None`: disconnected); a call through another account is refused as
/// [`ActionAnswer::AccountChanged`].
#[derive(Clone, Default)]
pub struct FakeActions {
    pub calls: Arc<Mutex<Vec<(String, Value, bool)>>>,
    pub answers: Arc<Mutex<Vec<ActionAnswer>>>,
    pub accounts: Arc<Mutex<HashMap<String, Option<String>>>>,
}

impl FakeActions {
    pub fn calls(&self) -> Vec<(String, Value, bool)> {
        self.calls.lock().unwrap().clone()
    }

    pub fn answer(&self, answer: ActionAnswer) {
        self.answers.lock().unwrap().push(answer);
    }

    /// The owner reconnects `toolkit` as `account` (`None`: disconnects it).
    pub fn reconnect(&self, toolkit: &str, account: Option<&str>) {
        self.accounts
            .lock()
            .unwrap()
            .insert(toolkit.to_owned(), account.map(str::to_owned));
    }

    fn current(&self, toolkit: &str) -> Option<String> {
        self.accounts
            .lock()
            .unwrap()
            .get(toolkit)
            .cloned()
            .unwrap_or_else(|| Some(format!("ca-{toolkit}")))
    }
}

impl SocialActions for FakeActions {
    type Err = Never;

    async fn account(
        &self,
        _user: &MacroUserIdStr<'static>,
        toolkit: &'static str,
    ) -> Result<Option<String>, Never> {
        Ok(self.current(toolkit))
    }

    async fn execute(&self, call: AppCall<'_>) -> Result<ActionAnswer, Never> {
        if self.current(call.toolkit).as_deref() != Some(call.connection_id) {
            return Ok(ActionAnswer::AccountChanged);
        }
        self.calls.lock().unwrap().push((
            call.action.to_owned(),
            call.arguments.clone(),
            call.metered,
        ));
        let mut answers = self.answers.lock().unwrap();
        if answers.is_empty() {
            return Ok(ActionAnswer::Done(serde_json::json!({ "id": "post-1" })));
        }
        Ok(answers.remove(0))
    }
}

/// Every toolkit in the list is connected.
#[derive(Clone, Default)]
pub struct FakeAccounts(pub Vec<String>);

impl SocialAccounts for FakeAccounts {
    type Err = Never;

    async fn connected(&self, _user: &MacroUserIdStr<'static>) -> Result<Vec<String>, Never> {
        Ok(self.0.clone())
    }
}

/// Every document is an image (ids ending `.mp4` are videos) at a fake URL
/// naming its version; each is at version 1 unless the test changed it.
#[derive(Clone, Default)]
pub struct FakeMedia(pub Arc<Mutex<HashMap<String, i64>>>);

impl FakeMedia {
    /// `document` gets a new version.
    pub fn change(&self, document: &str, version: i64) {
        self.0.lock().unwrap().insert(document.to_owned(), version);
    }

    fn version(&self, document: &str) -> i64 {
        self.0.lock().unwrap().get(document).copied().unwrap_or(1)
    }
}

impl MediaLibrary for FakeMedia {
    type Err = Never;

    async fn pin(
        &self,
        _user: &MacroUserIdStr<'static>,
        media: &[MediaRef],
    ) -> Result<PinAnswer, Never> {
        Ok(PinAnswer::Pinned(
            media
                .iter()
                .map(|file| MediaRef {
                    document_id: file.document_id.clone(),
                    version_id: Some(self.version(&file.document_id)),
                })
                .collect(),
        ))
    }

    async fn resolve(
        &self,
        _user: &MacroUserIdStr<'static>,
        media: &[MediaRef],
    ) -> Result<MediaAnswer, Never> {
        if media
            .iter()
            .any(|file| file.version_id != Some(self.version(&file.document_id)))
        {
            return Ok(MediaAnswer::Changed);
        }
        Ok(MediaAnswer::Ready(
            media
                .iter()
                .map(|file| MediaFile {
                    url: format!(
                        "https://files.example.com/{}?v={}",
                        file.document_id,
                        self.version(&file.document_id)
                    ),
                    kind: if file.document_id.ends_with(".mp4") {
                        MediaKind::Video
                    } else {
                        MediaKind::Image
                    },
                })
                .collect(),
        ))
    }
}
