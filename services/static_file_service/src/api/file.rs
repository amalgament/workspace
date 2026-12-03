pub mod bulk_delete_file;
pub mod delete_file;
pub mod get_file;
pub mod metadata;
pub mod put_presigned_url;
pub mod serve_file;

use crate::api::context::AppState;
use axum::Router;
use axum::routing::{delete, get, post, put};

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/file/metadata/{file_id}",
            get(metadata::handle_get_metadata),
        )
        .route(
            "/file/{file_id}/presigned-url",
            get(get_file::handle_get_presigned_url),
        )
        .route("/file", put(put_presigned_url::put_presigned_url))
        .route("/file/{file_id}", delete(delete_file::handle_delete_file))
        .route(
            "/file/bulk-delete",
            post(bulk_delete_file::handle_bulk_delete_file),
        )
}

/// The file links clients are given, `{StaticFilePublicUrl}/file/{file_id}`,
/// served at the root (the edge strips its `/static-file` prefix). Upstream a
/// CDN answers this path; see `serve_file`.
pub fn link_router() -> Router<AppState> {
    Router::new().route(
        "/file/{file_id}",
        get(serve_file::handle_serve_file).head(serve_file::handle_head_file),
    )
}
