//! The file link every client is given: `{StaticFilePublicUrl}/file/{file_id}`.
//!
//! Upstream serves this path from a CDN in front of the bucket. The single
//! host has no CDN: its edge sends all of `/static-file/*` to this service, so
//! without this route every image, video and email inline image link answered
//! 404. Here a GET redirects to a short-lived signed read of the object, and a
//! HEAD answers the stored content type, which is what `CdnStaticFileRepo`
//! reads.
//!
//! Like the CDN path it replaces, the link itself is the capability: the id is
//! a random UUID that only a reader of the message, document or email holding
//! it is given. Bytes come from the storage host, never this origin, so an
//! uploaded HTML or SVG file can not run script on the app's origin.

use crate::service::dynamodb::client::DynamodbClient;
use crate::service::dynamodb::model::MetadataObject;
use crate::service::s3::client::S3Client;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use std::sync::Arc;

#[cfg(test)]
mod test;

/// Browsers may reuse a redirect for this long. The signed read it points at
/// lasts an hour, so a cached redirect never outlives its target.
const CACHE_CONTROL: &str = "private, max-age=600";

#[derive(serde::Deserialize)]
pub struct Params {
    pub file_id: String,
}

/// Redirect to a signed read of an uploaded file.
#[tracing::instrument(skip(metadata_client, storage_client))]
pub async fn handle_serve_file(
    State(metadata_client): State<DynamodbClient>,
    State(storage_client): State<Arc<S3Client>>,
    Path(Params { file_id }): Path<Params>,
) -> Response {
    let metadata = match uploaded_metadata(&metadata_client, &file_id).await {
        Ok(metadata) => metadata,
        Err(response) => return response,
    };
    match storage_client.get_presigned_url(metadata.s3_key).await {
        Ok(url) => redirect(&url),
        Err(err) => {
            tracing::error!(error=?err, "could not sign a read of the file");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// Answer a HEAD with the stored content type, without touching storage.
#[tracing::instrument(skip(metadata_client))]
pub async fn handle_head_file(
    State(metadata_client): State<DynamodbClient>,
    Path(Params { file_id }): Path<Params>,
) -> Response {
    match uploaded_metadata(&metadata_client, &file_id).await {
        Ok(metadata) => head(&metadata),
        Err(response) => response,
    }
}

async fn uploaded_metadata(
    metadata_client: &DynamodbClient,
    file_id: &str,
) -> Result<MetadataObject, Response> {
    // Ids are UUIDs; anything else is no file, and never reaches the table.
    if uuid::Uuid::parse_str(file_id).is_err() {
        return Err(StatusCode::NOT_FOUND.into_response());
    }
    match metadata_client.get_metadata(file_id).await {
        Ok(Some(metadata)) if metadata.is_uploaded => Ok(metadata),
        Ok(_) => Err(StatusCode::NOT_FOUND.into_response()),
        Err(err) => {
            tracing::error!(error=?err, "error getting metadata");
            Err(StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
    }
}

fn redirect(url: &str) -> Response {
    let Ok(location) = HeaderValue::from_str(url) else {
        tracing::error!("signed read url is not a valid header value");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    (
        StatusCode::FOUND,
        [
            (header::LOCATION, location),
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static(CACHE_CONTROL),
            ),
            // The signed url carries a credential scope; keep it out of
            // Referer headers sent onward.
            (
                header::REFERRER_POLICY,
                HeaderValue::from_static("no-referrer"),
            ),
        ],
    )
        .into_response()
}

fn head(metadata: &MetadataObject) -> Response {
    let content_type = HeaderValue::from_str(&metadata.content_type)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, content_type),
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static(CACHE_CONTROL),
            ),
        ],
    )
        .into_response()
}
