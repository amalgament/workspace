//! Adapters for replacing a live markdown document's body: lexical-service
//! computes the update, sync-service reads and commits the live state. The
//! same two read a body with its revision where the editing worker does not
//! run.

use std::sync::Arc;

use lexical_client::{LexicalClient, parse_markdown::MarkdownTarget};
use macro_sync_service_jwt::DocumentPermissionToken;
use sync_service_client::{SyncServiceClient, document_state::DocumentUpdate};

use super::new_document_read::{ReadFailure, STILL_PREPARING, read_when_ready};
use crate::domain::markdown_body::StoredMarkdownReader;
use crate::domain::replace_content::{
    LiveCommit, LiveDocumentState, LiveDocumentStore, MarkdownReplacement,
};

/// Reads a markdown document's revision from sync-service and its body from
/// lexical-service, with no editing worker.
#[derive(Clone)]
pub struct SyncLexicalMarkdownReader {
    sync: Arc<SyncServiceClient>,
    lexical: Arc<LexicalClient>,
}

impl SyncLexicalMarkdownReader {
    /// Read through these clients.
    pub fn new(sync: Arc<SyncServiceClient>, lexical: Arc<LexicalClient>) -> Self {
        Self { sync, lexical }
    }
}

impl StoredMarkdownReader for SyncLexicalMarkdownReader {
    async fn revision(
        &self,
        document_id: &str,
        token: &DocumentPermissionToken,
    ) -> anyhow::Result<Vec<u8>> {
        Ok(self.sync.document_state(document_id, token).await?.revision)
    }

    async fn markdown(&self, document_id: &str) -> anyhow::Result<String> {
        // The internal format: the one a revision-checked write parses, so a
        // body read here and written back unchanged stays unchanged.
        read_when_ready(document_id, || {
            self.lexical
                .get_markdown(document_id, MarkdownTarget::Internal)
        })
        .await
        .map_err(|failure| match failure {
            ReadFailure::StillPreparing => anyhow::anyhow!(STILL_PREPARING),
            ReadFailure::Failed(error) => error,
        })
    }
}

impl MarkdownReplacement for LexicalClient {
    async fn replacement_update(&self, base: &[u8], markdown: &str) -> anyhow::Result<Vec<u8>> {
        LexicalClient::markdown_replacement_update(self, base, markdown).await
    }
}

impl LiveDocumentStore for SyncServiceClient {
    async fn read(
        &self,
        document_id: &str,
        token: &DocumentPermissionToken,
    ) -> anyhow::Result<LiveDocumentState> {
        let state = self.document_state(document_id, token).await?;
        Ok(LiveDocumentState {
            snapshot: state.snapshot,
            revision: state.revision,
        })
    }

    async fn commit(
        &self,
        document_id: &str,
        token: &DocumentPermissionToken,
        expected_revision: &[u8],
        update: &[u8],
    ) -> anyhow::Result<LiveCommit> {
        Ok(
            match self
                .update_document(document_id, token, expected_revision, update)
                .await?
            {
                DocumentUpdate::Applied { .. } => LiveCommit::Applied,
                DocumentUpdate::Conflict => LiveCommit::Conflict,
            },
        )
    }
}
