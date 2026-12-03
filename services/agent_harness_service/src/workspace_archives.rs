//! Where an idle coding sandbox's workspace waits between its save and its
//! restore: one object per session in the agent session changes bucket,
//! under the session's own prefix, replaced by each save and deleted by the
//! restore, a resume or the session's end.

use agent_harness::outbound::agent37::{ArchiveError, WorkspaceArchives};
use agent_session::domain::model::AgentSessionId;
use aws_sdk_s3::primitives::ByteStream;

/// S3-backed [`WorkspaceArchives`].
#[derive(Clone)]
pub(crate) struct S3WorkspaceArchives {
    client: aws_sdk_s3::Client,
    bucket: String,
}

impl S3WorkspaceArchives {
    pub(crate) fn new(client: aws_sdk_s3::Client, bucket: String) -> Self {
        Self { client, bucket }
    }
}

fn key(session: AgentSessionId) -> String {
    format!("agent-sessions/{session}/workspace.tar.gz")
}

fn store_error(operation: &str, session: AgentSessionId, error: impl std::fmt::Debug) -> ArchiveError {
    ArchiveError::Store(format!("{operation} workspace archive of {session}: {error:?}"))
}

#[async_trait::async_trait]
impl WorkspaceArchives for S3WorkspaceArchives {
    #[tracing::instrument(skip(self, archive), err, fields(bytes = archive.len()))]
    async fn put(&self, session: AgentSessionId, archive: Vec<u8>) -> Result<(), ArchiveError> {
        self.client
            .put_object()
            .bucket(&self.bucket)
            .key(key(session))
            .content_type("application/gzip")
            .body(ByteStream::from(archive))
            .send()
            .await
            .map_err(|error| store_error("put", session, error))?;
        Ok(())
    }

    #[tracing::instrument(skip(self), err)]
    async fn get(&self, session: AgentSessionId) -> Result<Option<Vec<u8>>, ArchiveError> {
        let response = match self
            .client
            .get_object()
            .bucket(&self.bucket)
            .key(key(session))
            .send()
            .await
        {
            Ok(response) => response,
            Err(error)
                if error
                    .as_service_error()
                    .is_some_and(|service_error| service_error.is_no_such_key()) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(store_error("get", session, error)),
        };
        let bytes = response
            .body
            .collect()
            .await
            .map_err(|error| store_error("read", session, error))?
            .into_bytes();
        Ok(Some(bytes.to_vec()))
    }

    #[tracing::instrument(skip(self), err)]
    async fn exists(&self, session: AgentSessionId) -> Result<bool, ArchiveError> {
        match self
            .client
            .head_object()
            .bucket(&self.bucket)
            .key(key(session))
            .send()
            .await
        {
            Ok(_) => Ok(true),
            Err(error)
                if error
                    .as_service_error()
                    .is_some_and(|service_error| service_error.is_not_found()) =>
            {
                Ok(false)
            }
            Err(error) => Err(store_error("head", session, error)),
        }
    }

    #[tracing::instrument(skip(self), err)]
    async fn delete(&self, session: AgentSessionId) -> Result<(), ArchiveError> {
        self.client
            .delete_object()
            .bucket(&self.bucket)
            .key(key(session))
            .send()
            .await
            .map_err(|error| store_error("delete", session, error))?;
        Ok(())
    }
}
