//! The content scheduler's harness adapters: each post's approval card
//! (a held action, `outward_holds`), its media pinned to a version and
//! then served as fetchable URLs of exactly that version, and the
//! `enable-content-scheduler` flag.
//!
//! A scheduled post reaches people outside the workspace, so it never goes
//! out without its owner's own click on a card (owner decision,
//! 2026-11-25). The card is the same held action the approval page
//! (`/app/approvals/{id}`) decides, kept open until a little after the
//! post's time rather than the usual 30 minutes, and bound to the post's
//! exact terms. Approving it does not send anything: the scheduler sends at
//! the post's time, and its answer uses the approval up, so the post goes
//! out once.

#[cfg(test)]
mod test;

use std::sync::Arc;

use ai_tools::ToolServiceContext;
use content_scheduler::domain::gate::{ContentGate, FLAG};
use content_scheduler::domain::models::MediaRef;
use content_scheduler::domain::platforms::{MediaFile, MediaKind};
use content_scheduler::domain::ports::{
    ApprovalAnswer, ApprovalAsk, MediaAnswer, MediaLibrary, PinAnswer, PostApprovals,
};
use content_scheduler::domain::redact::redact_urls;
use documents::domain::{
    models::LocationQueryParams, ports::DocumentService, response::LocationResponseV3,
};
use entity_access::domain::{
    models::{EntityType, ViewAccessLevel},
    ports::EntityAccessService,
};
use feature_flags::FeatureFlags;
use held_approvals::domain::ports::HeldActionStore;
use held_approvals::domain::service::{Admission, HeldError};
use macro_user_id::user_id::MacroUserIdStr;

use crate::outward_holds::{HeldOutward, OutwardAsk};

/// The held action's tool label for a scheduled post (the approval page
/// shows it, and says it posts at its time).
pub const SCHEDULED_POST: &str = "ScheduledSocialPost";

/// Who asks, on the card and in the inbox note.
const REQUESTER: &str = "Your content calendar";

/// [`PostApprovals`] over the held outward actions.
pub struct HeldPostApprovals<Store>(pub Arc<HeldOutward<Store>>);

impl<Store: HeldActionStore> PostApprovals for HeldPostApprovals<Store> {
    type Err = HeldError;

    async fn ask(&self, ask: ApprovalAsk<'_>) -> Result<ApprovalAnswer, HeldError> {
        let admission = self
            .0
            .hold_until(
                OutwardAsk {
                    user: ask.user,
                    tool: SCHEDULED_POST,
                    arguments: ask.terms,
                    summary: ask.summary,
                    requester: REQUESTER.to_owned(),
                    // A scheduled post runs at its time, from no session.
                    session: None,
                },
                ask.until,
            )
            .await?;
        Ok(match admission {
            Admission::Run(_) => ApprovalAnswer::Approved,
            Admission::Waiting { held, .. } => ApprovalAnswer::Waiting { id: held.id.0 },
            Admission::Declined(held) => ApprovalAnswer::Declined { id: held.id.0 },
        })
    }
}

/// The document store failed while reading a post's media.
#[derive(Debug, thiserror::Error)]
#[error("a post's media could not be read: {0}")]
pub struct MediaError(String);

/// [`MediaLibrary`] over the documents service, read as the post's owner.
pub struct DocumentMedia(pub ToolServiceContext);

const IMAGE_TYPES: &[&str] = &["jpg", "jpeg", "png", "gif", "webp"];
const VIDEO_TYPES: &[&str] = &["mp4", "mov", "m4v", "webm"];

fn kind(file_type: Option<&str>) -> Option<MediaKind> {
    let file_type = file_type?.to_ascii_lowercase();
    if IMAGE_TYPES.contains(&file_type.as_str()) {
        return Some(MediaKind::Image);
    }
    VIDEO_TYPES
        .contains(&file_type.as_str())
        .then_some(MediaKind::Video)
}

/// Shown when a file is gone or no longer the owner's.
const GONE: &str = "One of its files is gone or no longer yours to share; remove it and retry.";

/// A file read as the owner.
struct ReadFile {
    receipt: entity_access::domain::models::EntityAccessReceipt<ViewAccessLevel>,
    document: model::document::DocumentBasic,
    kind: MediaKind,
    version: i64,
}

/// A file read as the owner, or why it cannot be posted.
enum Readable {
    File(Box<ReadFile>),
    Refused(String),
}

impl DocumentMedia {
    async fn read(&self, user: &MacroUserIdStr<'static>, id: &str) -> Result<Readable, MediaError> {
        let documents = &self.0.document_tool_context;
        let Ok(receipt) = documents
            .entity_access_service
            .generate_entity_access_receipt::<ViewAccessLevel>(user, None, id, EntityType::Document)
            .await
        else {
            return Ok(Readable::Refused(GONE.to_owned()));
        };
        let document = documents
            .service
            .internal_get_basic_document(id)
            .await
            .map_err(|error| MediaError(redact_urls(&format!("{error:?}"))))?;
        let Some(kind) = kind(document.file_type.as_deref()) else {
            return Ok(Readable::Refused(format!(
                "{} is not an image or a video.",
                document.document_name
            )));
        };
        let version = documents
            .service
            .internal_current_version_id(&document)
            .await
            .map_err(|error| MediaError(redact_urls(&format!("{error:?}"))))?;
        Ok(Readable::File(Box::new(ReadFile {
            receipt,
            document,
            kind,
            version,
        })))
    }
}

impl MediaLibrary for DocumentMedia {
    type Err = MediaError;

    #[tracing::instrument(name = "content.media.pin", skip_all, fields(files = media.len()), err)]
    async fn pin(
        &self,
        user: &MacroUserIdStr<'static>,
        media: &[MediaRef],
    ) -> Result<PinAnswer, MediaError> {
        let mut pinned = Vec::with_capacity(media.len());
        for file in media {
            match self.read(user, &file.document_id).await? {
                Readable::Refused(reason) => return Ok(PinAnswer::Refused(reason)),
                Readable::File(read) => pinned.push(MediaRef {
                    document_id: file.document_id.clone(),
                    version_id: Some(read.version),
                }),
            }
        }
        Ok(PinAnswer::Pinned(pinned))
    }

    #[tracing::instrument(name = "content.media.resolve", skip_all, fields(files = media.len()), err)]
    async fn resolve(
        &self,
        user: &MacroUserIdStr<'static>,
        media: &[MediaRef],
    ) -> Result<MediaAnswer, MediaError> {
        let documents = &self.0.document_tool_context;
        let mut files = Vec::with_capacity(media.len());
        for file in media {
            let Some(pinned) = file.version_id else {
                return Ok(MediaAnswer::Changed);
            };
            let ReadFile {
                receipt,
                document,
                kind,
                version,
            } = match self.read(user, &file.document_id).await? {
                Readable::Refused(reason) => return Ok(MediaAnswer::Refused(reason)),
                Readable::File(read) => *read,
            };
            if version != pinned {
                return Ok(MediaAnswer::Changed);
            }
            let location = documents
                .service
                .get_document_location(
                    &document,
                    receipt,
                    LocationQueryParams {
                        get_converted_docx_url: Some(false),
                        // Exactly the approved version.
                        document_version_id: Some(pinned),
                    },
                )
                .await
                .map_err(|error| MediaError(redact_urls(&format!("{error:?}"))))?;
            let LocationResponseV3::PresignedUrl { presigned_url, .. } = location else {
                return Ok(MediaAnswer::Refused(format!(
                    "{} is not a single file, so it cannot be posted.",
                    document.document_name
                )));
            };
            // Read again after minting: a version made meanwhile is not the
            // approved one.
            match self.read(user, &file.document_id).await? {
                Readable::File(read) if read.version == pinned => {}
                Readable::File(_) => return Ok(MediaAnswer::Changed),
                Readable::Refused(reason) => return Ok(MediaAnswer::Refused(reason)),
            }
            files.push(MediaFile {
                url: presigned_url,
                kind,
            });
        }
        Ok(MediaAnswer::Ready(files))
    }
}

/// How long a person's flag answer is kept for routes, tools and tool
/// lists, so a chat turn does not wait on PostHog each time.
pub const FLAG_TTL: std::time::Duration = std::time::Duration::from_secs(30);

/// The longest one background refresh of a tool-list answer may take.
pub const REFRESH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

/// Most people whose answers are kept; past it the oldest are dropped.
const KEPT_MAX: usize = 10_000;

/// What is known of each person's flag.
#[derive(Default)]
struct Known {
    /// The last answer and when it was read.
    answers: std::collections::HashMap<MacroUserIdStr<'static>, (tokio::time::Instant, bool)>,
    /// People whose background refresh is running (one each at most).
    refreshing: std::collections::HashSet<MacroUserIdStr<'static>>,
}

struct GateInner<Flags> {
    flags: Option<Flags>,
    ttl: std::time::Duration,
    known: std::sync::Mutex<Known>,
}

impl<Flags: FeatureFlags + 'static> GateInner<Flags> {
    /// The flag from PostHog, `None` when it could not be read.
    async fn read(&self, flags: &Flags, user: &MacroUserIdStr<'static>) -> Option<bool> {
        flags
            .load(user)
            .await
            .inspect_err(|error| {
                tracing::warn!(error = ?error, "could not read the content scheduler flag");
            })
            .ok()
            .map(|snapshot| snapshot.is_enabled(FLAG))
    }

    fn keep(&self, user: &MacroUserIdStr<'static>, on: bool) {
        if let Ok(mut known) = self.known.lock() {
            if known.answers.len() >= KEPT_MAX && !known.answers.contains_key(user) {
                known.answers.clear();
            }
            known
                .answers
                .insert(user.clone(), (tokio::time::Instant::now(), on));
        }
    }
}

/// [`ContentGate`] over the owner's PostHog flag. Without a flag client
/// (no `POSTHOG_API_KEY`) or when the flag cannot be read, it is off.
///
/// [`ContentGate::enabled`] (routes, tool calls, the sender) reads PostHog
/// when its answer is older than `ttl` (zero: every time).
/// [`ContentGate::listed`] (every tool list) never waits: it answers the
/// last known value (unknown: not listed) and, when that is missing or
/// older than `ttl`, starts one background refresh per person, at most
/// [`REFRESH_TIMEOUT`] long, that keeps the last good answer on failure.
pub struct PostHogContentGate<Flags> {
    inner: Arc<GateInner<Flags>>,
}

impl<Flags> PostHogContentGate<Flags> {
    /// Over `flags`, keeping answers for `ttl`.
    pub fn new(flags: Option<Flags>, ttl: std::time::Duration) -> Self {
        Self {
            inner: Arc::new(GateInner {
                flags,
                ttl,
                known: std::sync::Mutex::new(Known::default()),
            }),
        }
    }
}

impl<Flags: FeatureFlags + Send + Sync + 'static> PostHogContentGate<Flags> {
    /// Start `user`'s background refresh unless one is running.
    fn refresh(&self, user: &MacroUserIdStr<'static>) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let Ok(mut known) = self.inner.known.lock() else {
            return;
        };
        if !known.refreshing.insert(user.clone()) {
            return;
        }
        drop(known);
        let inner = Arc::clone(&self.inner);
        let user = user.clone();
        runtime.spawn(async move {
            if let Some(flags) = &inner.flags {
                match tokio::time::timeout(REFRESH_TIMEOUT, inner.read(flags, &user)).await {
                    Ok(Some(on)) => inner.keep(&user, on),
                    // Unread: keep the last good answer, but wait a full
                    // `ttl` before trying again; unknown stays not listed.
                    _ => {
                        let last = inner
                            .known
                            .lock()
                            .ok()
                            .and_then(|known| known.answers.get(&user).map(|(_, on)| *on));
                        inner.keep(&user, last.unwrap_or(false));
                    }
                }
            }
            if let Ok(mut known) = inner.known.lock() {
                known.refreshing.remove(&user);
            }
        });
    }
}

#[async_trait::async_trait]
impl<Flags: FeatureFlags + Send + Sync + 'static> ContentGate for PostHogContentGate<Flags> {
    async fn enabled(&self, user: &MacroUserIdStr<'static>) -> bool {
        let Some(flags) = &self.inner.flags else {
            return false;
        };
        if !self.inner.ttl.is_zero()
            && let Ok(known) = self.inner.known.lock()
            && let Some((at, on)) = known.answers.get(user)
            && at.elapsed() < self.inner.ttl
        {
            return *on;
        }
        let on = self.inner.read(flags, user).await.unwrap_or(false);
        if !self.inner.ttl.is_zero() {
            self.inner.keep(user, on);
        }
        on
    }

    fn listed(&self, user: &MacroUserIdStr<'static>) -> bool {
        if self.inner.flags.is_none() {
            return false;
        }
        let known = self
            .inner
            .known
            .lock()
            .ok()
            .and_then(|known| known.answers.get(user).copied());
        if known.is_none_or(|(at, _)| at.elapsed() >= self.inner.ttl) {
            self.refresh(user);
        }
        known.is_some_and(|(_, on)| on)
    }
}
