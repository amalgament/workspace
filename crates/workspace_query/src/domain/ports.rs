//! The query layer's port.

use super::models::{QueryError, QueryResult, QuerySpec, Viewer};

/// Runs stored queries as their viewer.
pub trait WorkspaceQueryService: Send + Sync + 'static {
    /// Run `spec` as `viewer`, reading only records the viewer may open.
    fn run(
        &self,
        viewer: &Viewer,
        spec: &QuerySpec,
    ) -> impl Future<Output = Result<QueryResult, QueryError>> + Send;
}
