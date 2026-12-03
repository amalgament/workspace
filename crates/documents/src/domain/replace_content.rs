//! Replace a live markdown document's whole body with given markdown, with no
//! model and no editing worker: read the live state, compute the update that
//! turns it into the markdown, and commit it against the revision read.

#[cfg(test)]
mod test;

use std::future::Future;

use entity_access::domain::models::{EditAccessLevel, EntityAccessReceipt};
use macro_sync_service_jwt::DocumentPermissionToken;

/// How many times a replacement re-reads the document after a concurrent edit
/// moved it past the revision it read.
const MAX_ATTEMPTS: usize = 3;

/// A live document's state: a Loro snapshot and the revision it is at.
pub struct LiveDocumentState {
    /// The Loro snapshot.
    pub snapshot: Vec<u8>,
    /// The encoded version the snapshot is at.
    pub revision: Vec<u8>,
}

/// Whether a commit landed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveCommit {
    /// The document now holds the update.
    Applied,
    /// The document moved past the expected revision; nothing was written.
    Conflict,
}

/// Signed reads and revision-checked writes of a live document's state.
pub trait LiveDocumentStore: Send + Sync + 'static {
    /// Read the document's current state with a grant scoped to it.
    fn read(
        &self,
        document_id: &str,
        token: &DocumentPermissionToken,
    ) -> impl Future<Output = anyhow::Result<LiveDocumentState>> + Send;

    /// Apply `update` if the document is still at `expected_revision`.
    fn commit(
        &self,
        document_id: &str,
        token: &DocumentPermissionToken,
        expected_revision: &[u8],
        update: &[u8],
    ) -> impl Future<Output = anyhow::Result<LiveCommit>> + Send;
}

/// Computes the Loro update that makes a markdown document's state hold
/// exactly some markdown.
pub trait MarkdownReplacement: Send + Sync + 'static {
    /// The update from `base`'s version to a state holding `markdown`.
    fn replacement_update(
        &self,
        base: &[u8],
        markdown: &str,
    ) -> impl Future<Output = anyhow::Result<Vec<u8>>> + Send;
}

/// Why a replacement did not land.
#[derive(Debug, thiserror::Error)]
pub enum ReplaceContentError {
    /// Others kept editing the document between every read and commit.
    #[error(
        "the document kept changing while it was being replaced; nothing was written. Read it again before retrying"
    )]
    KeptChanging,
    /// Reading, converting or committing failed.
    #[error("the document content could not be replaced")]
    Failed(#[from] anyhow::Error),
}

/// Replace the document's body with `markdown`. The edit receipt proves the
/// caller may change it; `token` is the edit grant the sync service checks.
/// The body always wins: an edit someone else made since the caller last read
/// the document is replaced, and one that lands between this function's read
/// and commit only causes a re-read (up to [`MAX_ATTEMPTS`] times) before the
/// same body is applied to the newer state. The revision check keeps the
/// write well formed; it does not preserve concurrent edits. Callers are told
/// to read immediately before replacing.
#[tracing::instrument(
    skip_all,
    fields(document_id = %receipt.entity().entity_id, attempts = tracing::field::Empty),
    err
)]
pub async fn replace_markdown<S: LiveDocumentStore, M: MarkdownReplacement>(
    store: &S,
    replacement: &M,
    receipt: &EntityAccessReceipt<EditAccessLevel>,
    token: &DocumentPermissionToken,
    markdown: &str,
) -> Result<(), ReplaceContentError> {
    let document_id = &receipt.entity().entity_id;
    for attempt in 1..=MAX_ATTEMPTS {
        let state = store.read(document_id, token).await?;
        let update = replacement
            .replacement_update(&state.snapshot, markdown)
            .await?;
        if store
            .commit(document_id, token, &state.revision, &update)
            .await?
            == LiveCommit::Applied
        {
            tracing::Span::current().record("attempts", attempt);
            return Ok(());
        }
    }
    tracing::Span::current().record("attempts", MAX_ATTEMPTS);
    Err(ReplaceContentError::KeptChanging)
}
