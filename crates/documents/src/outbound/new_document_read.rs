//! Reading a Markdown document's collaborative content when it may have
//! just been created. The document's first snapshot is stored after the
//! create call answers, so a read right behind it finds no content for a
//! moment: the lexical service answers 404 for a document that exists.

use std::future::Future;
use std::time::Duration;

use lexical_client::parse_markdown::has_no_content_yet;

#[cfg(test)]
mod test;

/// What a reader is told when a document's content is not there yet.
pub const STILL_PREPARING: &str =
    "The document was just created and is still being prepared. Read it again in a moment.";

/// Waits between tries: about three seconds in all.
const RETRY_DELAYS: [Duration; 5] = [
    Duration::from_millis(100),
    Duration::from_millis(200),
    Duration::from_millis(400),
    Duration::from_millis(800),
    Duration::from_millis(1500),
];

/// Why a read of a document that exists did not answer.
#[derive(Debug)]
pub enum ReadFailure {
    /// Its content is still not stored after every try; the caller says
    /// [`STILL_PREPARING`] and the read can be sent again.
    StillPreparing,
    /// The read failed for another reason, on its only try.
    Failed(anyhow::Error),
}

/// Read a document that is known to exist. Only "no content yet" is tried
/// again, for about three seconds; any other failure answers at once, so an
/// outage costs one upstream call and is never called a new document.
pub async fn read_when_ready<Content, Read, Reading>(
    document_id: &str,
    mut read: Read,
) -> Result<Content, ReadFailure>
where
    Read: FnMut() -> Reading,
    Reading: Future<Output = anyhow::Result<Content>>,
{
    for delay in RETRY_DELAYS {
        match read().await {
            Ok(content) => return Ok(content),
            Err(error) if has_no_content_yet(&error) => tokio::time::sleep(delay).await,
            Err(error) => return Err(ReadFailure::Failed(error)),
        }
    }
    match read().await {
        Ok(content) => Ok(content),
        Err(error) if has_no_content_yet(&error) => {
            tracing::warn!(%document_id, "document content still not stored after retries");
            Err(ReadFailure::StillPreparing)
        }
        Err(error) => Err(ReadFailure::Failed(error)),
    }
}
