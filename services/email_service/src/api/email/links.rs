pub(crate) mod access;
pub(crate) mod calendar;
pub(crate) mod composio;
pub(crate) mod delete;
pub(crate) mod health_check;
pub(crate) mod list;
pub(crate) mod resync;

use crate::api::ApiContext;
use axum::Router;
use axum::routing::{delete, get, post};

pub fn router() -> Router<ApiContext> {
    Router::new()
        .route("/", get(list::list_links_handler))
        .route("/health-check", post(health_check::health_check_handler))
        .route("/composio", get(composio::list_handler))
        .route("/composio/start", post(composio::start_handler))
        .route("/composio/complete", post(composio::complete_handler))
        .route("/{link_id}", delete(delete::delete_link_handler))
        .route(
            "/{link_id}/calendar",
            delete(calendar::disable_link_calendar_handler),
        )
        .route("/{link_id}/resync", post(resync::resync_link_handler))
        .route("/{link_id}/refresh", post(composio::refresh_handler))
}
