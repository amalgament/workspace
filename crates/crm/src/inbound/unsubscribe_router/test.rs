use std::sync::{Arc, Mutex};

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode};
use tower::ServiceExt;
use uuid::Uuid;

use super::*;
use crate::domain::dnd::DndError;

#[derive(Default)]
struct Store {
    known: Mutex<Vec<[u8; 32]>>,
    applied: Mutex<usize>,
    fail: bool,
}

impl UnsubscribeStore for Store {
    async fn save(&self, hash: [u8; 32], _: &[Uuid], _: &str) -> Result<(), DndError> {
        self.known.lock().unwrap().push(hash);
        Ok(())
    }

    async fn apply(&self, hash: [u8; 32]) -> Result<bool, DndError> {
        if self.fail {
            return Err(DndError::Storage(anyhow::anyhow!("down")));
        }
        *self.applied.lock().unwrap() += 1;
        Ok(self.known.lock().unwrap().contains(&hash))
    }
}

async fn call(store: Arc<Store>, method: Method, path: &str, body: &str) -> (StatusCode, String) {
    let router: Router = unsubscribe_router(store);
    let response = router
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(body.to_owned()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert_eq!(response.headers()["referrer-policy"], "no-referrer");
    let text = String::from_utf8(
        to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    (status, text)
}

async fn issued(store: &Store) -> String {
    let link = crate::domain::dnd::unsubscribe::issue(
        store,
        "https://api.example.test",
        &[Uuid::new_v4()],
        "pat@example.com",
    )
    .await
    .unwrap()
    .unwrap();
    link.url
        .trim_start_matches("https://api.example.test")
        .to_owned()
}

#[tokio::test]
async fn opening_the_link_changes_nothing() {
    let store = Arc::new(Store::default());
    let path = issued(&store).await;
    let (status, page) = call(store.clone(), Method::GET, &path, "").await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("<form method=\"post\">"));
    assert_eq!(*store.applied.lock().unwrap(), 0);
}

#[tokio::test]
async fn one_click_and_the_button_both_unsubscribe() {
    let store = Arc::new(Store::default());
    let path = issued(&store).await;
    let (status, page) = call(store.clone(), Method::POST, &path, ONE_CLICK).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("unsubscribed"));
    let (status, _) = call(store.clone(), Method::POST, &path, "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(*store.applied.lock().unwrap(), 2);
}

const ONE_CLICK: &str = crate::domain::dnd::unsubscribe::ONE_CLICK_POST;

#[tokio::test]
async fn every_token_gets_the_same_answer() {
    let store = Arc::new(Store::default());
    let known = issued(&store).await;
    let (_, known_page) = call(store.clone(), Method::POST, &known, ONE_CLICK).await;
    let unknown = format!("/unsubscribe/mun_{}", "C".repeat(43));
    let (status, unknown_page) = call(store.clone(), Method::POST, &unknown, ONE_CLICK).await;
    assert_eq!(status, StatusCode::OK);
    let (status, garbage_page) = call(
        store.clone(),
        Method::POST,
        "/unsubscribe/whatever",
        ONE_CLICK,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(known_page, unknown_page);
    assert_eq!(known_page, garbage_page);
}

#[tokio::test]
async fn a_storage_failure_asks_to_try_again() {
    let store = Arc::new(Store {
        fail: true,
        ..Store::default()
    });
    let path = format!("/unsubscribe/mun_{}", "D".repeat(43));
    let (status, page) = call(store, Method::POST, &path, ONE_CLICK).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(page.contains("try again"));
}
