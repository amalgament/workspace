//! `/unsubscribe/{token}`: the public end of an unsubscribe link
//! (`domain::dnd::unsubscribe`). No sign-in.
//!
//! `GET` only shows a page with a button, so a mail scanner opening the
//! link changes nothing. `POST` (the button, or a mail client's RFC 8058
//! one-click `List-Unsubscribe=One-Click`) uses the link. Every token,
//! issued or not, used before or not, gets the same page, so the route
//! tells nobody whether an address was on any list.

use std::sync::Arc;

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};

use crate::domain::dnd::unsubscribe::{UNSUBSCRIBE_PATH, UnsubscribeStore, redeem};

#[cfg(test)]
mod test;

/// The routes, to merge at the root of a public listener.
pub fn unsubscribe_router<S: UnsubscribeStore, T: Send + Sync + 'static + Clone>(
    store: Arc<S>,
) -> Router<T> {
    Router::new()
        .route(
            &format!("{UNSUBSCRIBE_PATH}/{{token}}"),
            get(confirm_page).post(unsubscribe::<S>),
        )
        .with_state(store)
}

const CONFIRM: &str = r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<meta name="robots" content="noindex"><title>Unsubscribe</title></head>
<body style="font-family:system-ui,sans-serif;max-width:32rem;margin:4rem auto;padding:0 1rem;color:#111">
<h1 style="font-size:1.25rem">Unsubscribe</h1>
<p>Stop receiving these emails from this sender?</p>
<form method="post"><button type="submit" style="padding:.5rem 1rem;font-size:1rem">Unsubscribe</button></form>
</body></html>"#;

const DONE: &str = r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<meta name="robots" content="noindex"><title>Unsubscribed</title></head>
<body style="font-family:system-ui,sans-serif;max-width:32rem;margin:4rem auto;padding:0 1rem;color:#111">
<h1 style="font-size:1.25rem">You're unsubscribed</h1>
<p>You won't receive these emails from this sender again.</p>
</body></html>"#;

const UNAVAILABLE: &str = r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<meta name="robots" content="noindex"><title>Try again</title></head>
<body style="font-family:system-ui,sans-serif;max-width:32rem;margin:4rem auto;padding:0 1rem;color:#111">
<h1 style="font-size:1.25rem">Something went wrong</h1>
<p>We couldn't record this just now. Please try again in a few minutes.</p>
</body></html>"#;

fn page(status: StatusCode, body: &'static str) -> Response {
    let mut response = (status, body).into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert("x-robots-tag", HeaderValue::from_static("noindex"));
    response
}

async fn confirm_page() -> Response {
    page(StatusCode::OK, CONFIRM)
}

#[tracing::instrument(name = "crm.unsubscribe", skip_all)]
async fn unsubscribe<S: UnsubscribeStore>(
    State(store): State<Arc<S>>,
    Path(token): Path<String>,
) -> Response {
    // The body (`List-Unsubscribe=One-Click`, or the page's empty form) is
    // not read: either way the link is used.
    match redeem(store.as_ref(), &token).await {
        Ok(()) => page(StatusCode::OK, DONE),
        Err(error) => {
            tracing::warn!(error = ?error, "could not record an unsubscribe");
            page(StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE)
        }
    }
}
