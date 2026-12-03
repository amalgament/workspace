//! Live document Markdown through the existing lexical exporter.
use super::new_document_read::{ReadFailure, STILL_PREPARING, read_when_ready};
use crate::domain::{models::DocumentError, text::LiveMarkdownReader};
use lexical_client::{LexicalClient, parse_markdown::MarkdownTarget};

impl LiveMarkdownReader for LexicalClient {
    async fn markdown(&self, document_id: &str) -> Result<String, DocumentError> {
        read_when_ready(document_id, || {
            self.get_markdown(document_id, MarkdownTarget::External)
        })
        .await
        .map_err(|failure| match failure {
            ReadFailure::StillPreparing => DocumentError::NotReady(STILL_PREPARING.to_owned()),
            ReadFailure::Failed(error) => DocumentError::Internal(error),
        })
    }
}
