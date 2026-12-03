use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;

use super::*;
use crate::domain::fetch::FetchServiceImpl;
use crate::domain::models::{FetchMethod, Secrets};
use crate::domain::ports::{
    HttpTransport, OutboundRequest, OutboundResponse, SecretSealer, TransportError,
};
use crate::test_support::{
    FakeSealer, MemoryRepo, OTHER_TEAM, Roles, TEAM, settings, stored, user,
};

/// A transport that answers `body` and records each request's URL.
#[derive(Clone)]
struct Recorder {
    sent: Arc<Mutex<Vec<String>>>,
    body: Vec<u8>,
}

impl Recorder {
    fn answering(body: &[u8]) -> Self {
        Self {
            sent: Arc::default(),
            body: body.to_vec(),
        }
    }
}

impl HttpTransport for Recorder {
    async fn send(&self, request: OutboundRequest) -> Result<OutboundResponse, TransportError> {
        self.sent.lock().unwrap().push(request.url.to_string());
        Ok(OutboundResponse {
            status: 200,
            content_type: Some("application/json".to_owned()),
            body: self.body.clone(),
        })
    }

    fn max_response_bytes(&self) -> usize {
        1 << 20
    }

    fn timeout(&self) -> Duration {
        Duration::from_secs(1)
    }
}

fn sealer() -> Arc<dyn SecretSealer> {
    Arc::new(FakeSealer)
}

fn bearer() -> Secrets {
    Secrets {
        token: Some("tok-SECRET-1".to_owned()),
        ..Secrets::default()
    }
}

fn uses(rows: &[StoredConnection], transport: Recorder) -> ConnectionUseImpl<MemoryRepo, Roles> {
    let repo = MemoryRepo::default();
    for row in rows {
        repo.rows
            .lock()
            .unwrap()
            .insert(row.connection.id, row.clone());
    }
    let fetch: Arc<dyn ConnectionFetch> =
        Arc::new(FetchServiceImpl::new(repo.clone(), sealer(), transport));
    ConnectionUseImpl::new(repo, Roles, fetch)
}

fn read(connection: Uuid) -> FetchRequest {
    FetchRequest {
        connection,
        method: None,
        path: "/v1/items".to_owned(),
        host: None,
        query: None,
        headers: None,
        body: None,
    }
}

#[tokio::test]
async fn every_member_lists_only_confirmed_connections_with_a_login() {
    let sealer = sealer();
    let ready = stored(
        &sealer,
        TEAM,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        Some(&bearer()),
        true,
    );
    let no_login = stored(
        &sealer,
        TEAM,
        &["api.other.com"],
        settings(AuthKind::Bearer),
        None,
        false,
    );
    let mut unconfirmed = stored(
        &sealer,
        TEAM,
        &["api.third.com"],
        settings(AuthKind::Bearer),
        Some(&bearer()),
        false,
    );
    unconfirmed.connection.access_confirmed = false;
    let elsewhere = stored(
        &sealer,
        OTHER_TEAM,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        Some(&bearer()),
        false,
    );
    let uses = uses(
        &[ready.clone(), no_login, unconfirmed, elsewhere],
        Recorder::answering(b"{}"),
    );

    for member in ["alice", "bob"] {
        let listed = uses.usable(&user(member)).await.unwrap();
        assert_eq!(listed.len(), 1, "{member}");
        assert_eq!(listed[0].id, ready.connection.id);
        assert_eq!(listed[0].host, "api.example.com");
        assert_eq!(listed[0].changes.len(), 1);
        let text = serde_json::to_string(&listed).unwrap();
        assert!(!text.contains("tok-SECRET-1"));
    }
    assert!(matches!(
        uses.usable(&user("dana")).await,
        Err(ConnectionError::NoTeam)
    ));
}

#[tokio::test]
async fn a_member_reads_through_a_teams_connection_under_its_login() {
    let sealer = sealer();
    let row = stored(
        &sealer,
        TEAM,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        Some(&bearer()),
        false,
    );
    let transport = Recorder::answering(b"{\"items\":[1,2]}");
    let uses = uses(std::slice::from_ref(&row), transport.clone());

    let answer = uses
        .call(&user("bob"), read(row.connection.id))
        .await
        .unwrap();

    assert_eq!(answer.status, 200);
    assert_eq!(answer.json, Some(json!({"items": [1, 2]})));
    assert!(!answer.cut);
    assert_eq!(
        transport.sent.lock().unwrap().as_slice(),
        ["https://api.example.com/v1/items"]
    );
}

#[tokio::test]
async fn another_teams_connection_and_undeclared_calls_are_refused() {
    let sealer = sealer();
    let mine = stored(
        &sealer,
        TEAM,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        Some(&bearer()),
        false,
    );
    let theirs = stored(
        &sealer,
        OTHER_TEAM,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        Some(&bearer()),
        false,
    );
    let transport = Recorder::answering(b"{}");
    let uses = uses(&[mine.clone(), theirs.clone()], transport.clone());

    assert!(matches!(
        uses.call(&user("bob"), read(theirs.connection.id)).await,
        Err(UseError::Fetch(FetchError::NotFound))
    ));
    let mut undeclared = read(mine.connection.id);
    undeclared.path = "/v1/admin".to_owned();
    assert!(matches!(
        uses.call(&user("bob"), undeclared).await,
        Err(UseError::Fetch(FetchError::Undeclared(_)))
    ));
    // A change the connection does not declare.
    let mut write = read(mine.connection.id);
    write.method = Some(FetchMethod::Post);
    write.body = Some(json!({"name": "x"}));
    assert!(uses.call(&user("bob"), write).await.is_err());
    assert!(transport.sent.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_change_that_names_a_person_is_refused_unsent() {
    let sealer = sealer();
    let row = stored(
        &sealer,
        TEAM,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        Some(&bearer()),
        true,
    );
    let transport = Recorder::answering(b"{}");
    let uses = uses(std::slice::from_ref(&row), transport.clone());
    let mut write = read(row.connection.id);
    write.method = Some(FetchMethod::Post);
    write.body = Some(json!({"name": "x", "email": "someone@example.com"}));

    assert!(matches!(
        uses.call(&user("bob"), write).await,
        Err(UseError::NamesPeople)
    ));
    assert!(transport.sent.lock().unwrap().is_empty());

    // The same declared change naming no one runs.
    let mut plain = read(row.connection.id);
    plain.method = Some(FetchMethod::Post);
    plain.body = Some(json!({"name": "x"}));
    assert_eq!(uses.call(&user("bob"), plain).await.unwrap().status, 200);
}

#[tokio::test]
async fn a_long_answer_is_cut_and_said_so() {
    let sealer = sealer();
    let row = stored(
        &sealer,
        TEAM,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        Some(&bearer()),
        false,
    );
    let long = format!("{{\"text\":\"{}\"}}", "a".repeat(MAX_ANSWER_CHARS + 10));
    let uses = uses(
        std::slice::from_ref(&row),
        Recorder::answering(long.as_bytes()),
    );

    let answer = uses
        .call(&user("alice"), read(row.connection.id))
        .await
        .unwrap();

    assert!(answer.cut);
    assert!(answer.json.is_none());
    assert_eq!(answer.text.unwrap().chars().count(), MAX_ANSWER_CHARS);
}
