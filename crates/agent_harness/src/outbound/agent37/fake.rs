//! An in-process stand-in for agent37's API, for the client, manager and
//! sweeper tests. No real account, no real call.
//!
//! One local server plays all three agent37 hosts: the control API under
//! `/v1`, the exec host at `/v1/instances/{id}/exec`, and instance port URLs
//! under `/i/{id}-{port}`. It checks the key the way agent37 does (a bearer
//! token on control calls, `X-Agent37-Key` on the rest) and records every
//! request so a test can read back exactly what was sent.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde_json::{Value, json};

use super::manager::DEPLOYMENT_LABEL;
use super::types::{Agent37Settings, RawAgent37Settings};
use crate::outbound::provision::SESSION_LABEL;

/// The workspace key the fake accepts. Shaped like a real one so a leak test
/// has something realistic to look for.
pub(super) const TEST_KEY: &str = "sk_live_fake0workspace0key0never0real0123";
pub(super) const TEST_TEMPLATE: &str = "amalgament-agent@3";
pub(super) const TEST_DEPLOYMENT: &str = "test";
/// The host `test_egress()` points sandboxes at.
pub(super) const TEST_EGRESS_HOST: &str = "egress.test";
/// The egress host's address, the one entry on the fake's allow list.
pub(super) const TEST_EGRESS_ADDRESS: &str = "203.0.113.10";
const KEY_HEADER: &str = "x-agent37-key";

/// Fields for [`FakeAgent37::seed`]: an instance carrying a session label, a
/// deployment tag, both, or neither, created at `created` epoch seconds.
pub(super) fn tagged(session: Option<&str>, deployment: Option<&str>, created: i64) -> Value {
    let mut metadata = serde_json::Map::new();
    if let Some(session) = session {
        metadata.insert(SESSION_LABEL.to_owned(), json!(session));
    }
    if let Some(deployment) = deployment {
        metadata.insert(DEPLOYMENT_LABEL.to_owned(), json!(deployment));
    }
    json!({ "metadata": metadata, "created": created })
}

/// One request the fake received.
#[derive(Clone, Debug)]
pub(super) struct Recorded {
    pub(super) method: String,
    pub(super) path: String,
    pub(super) headers: Vec<(String, String)>,
    pub(super) body: Value,
}

impl Recorded {
    pub(super) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub(super) fn is(&self, method: &str, path: &str) -> bool {
        self.method == method && self.path == path
    }
}

/// A response the fake gives instead of its normal one.
struct Canned {
    status: u16,
    body: Value,
    location: Option<String>,
}

#[derive(Default)]
struct Inner {
    /// Newest first, as agent37 lists them.
    instances: Vec<Value>,
    /// The write-only environment of each instance, by id.
    envs: HashMap<String, Value>,
    requests: Vec<Recorded>,
    canned: HashMap<&'static str, VecDeque<Canned>>,
    delays: HashMap<&'static str, Duration>,
    /// What a create stores as the network policy, instead of what was sent.
    stored_network: Option<Value>,
    /// What a read of one instance reports as its policy, instead of what is
    /// stored.
    reported_network: Option<Value>,
    exec_exit: i32,
    /// Answers commands it recognises (instance id, command) with an exit
    /// code and stdout; anything it passes on gets the default answer.
    exec_handler: Option<ExecHandler>,
    /// Report the handler's answers as cut short, as agent37 does past
    /// about 512 KB.
    exec_truncated: bool,
    next: u32,
    created: i64,
}

/// A test's stand-in for what runs inside an instance.
pub(super) type ExecHandler = Arc<dyn Fn(&str, &str) -> Option<(i32, String)> + Send + Sync>;

/// The fake API and its address.
#[derive(Clone)]
pub(super) struct FakeAgent37 {
    inner: Arc<Mutex<Inner>>,
    pub(super) base: String,
}

impl FakeAgent37 {
    /// Start a fake on a free local port.
    pub(super) async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("binding a local port should succeed");
        let address = listener
            .local_addr()
            .expect("a bound listener should have an address");
        let fake = Self {
            inner: Arc::new(Mutex::new(Inner::default())),
            base: format!("http://{address}"),
        };
        let app = Router::new()
            .route("/v1/instances", get(list).post(create))
            .route("/v1/instances/{id}", get(read).delete(delete).patch(patch))
            .route("/v1/instances/{id}/{verb}", axum::routing::post(action))
            .route("/i/{slot}/ping", get(ping))
            .route("/i/{slot}", get(sidecar))
            .with_state(fake.clone());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        fake
    }

    /// Raw settings pointing every agent37 host at this fake.
    pub(super) fn raw_settings(&self) -> RawAgent37Settings {
        RawAgent37Settings {
            api_key: Some(TEST_KEY.to_owned()),
            api_url: Some(format!("{}/v1", self.base)),
            sandbox_url: Some(self.base.clone()),
            instance_url_template: Some(format!("{}/i/{{id}}-{{port}}", self.base)),
            template: Some(TEST_TEMPLATE.to_owned()),
            egress_addresses: Some(TEST_EGRESS_ADDRESS.to_owned()),
            deployment: Some(TEST_DEPLOYMENT.to_owned()),
            ..RawAgent37Settings::default()
        }
    }

    /// Checked settings pointing at this fake.
    pub(super) fn settings(&self) -> Agent37Settings {
        Agent37Settings::from_raw(self.raw_settings()).expect("fake settings should be valid")
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .expect("fake state should not be poisoned")
    }

    /// Every request received so far, in order.
    pub(super) fn requests(&self) -> Vec<Recorded> {
        self.lock().requests.clone()
    }

    /// How many requests matched a method and path.
    pub(super) fn count(&self, method: &str, path: &str) -> usize {
        self.lock()
            .requests
            .iter()
            .filter(|request| request.is(method, path))
            .count()
    }

    /// The bodies of every create received.
    pub(super) fn creates(&self) -> Vec<Value> {
        self.lock()
            .requests
            .iter()
            .filter(|request| request.is("POST", "/v1/instances"))
            .map(|request| request.body.clone())
            .collect()
    }

    /// The instances that exist now, newest first.
    pub(super) fn instances(&self) -> Vec<Value> {
        self.lock().instances.clone()
    }

    /// The ids of the instances that exist now.
    pub(super) fn ids(&self) -> Vec<String> {
        self.lock()
            .instances
            .iter()
            .filter_map(|instance| instance["id"].as_str().map(str::to_owned))
            .collect()
    }

    /// Answer the next `operation` with this status and body.
    pub(super) fn respond(&self, operation: &'static str, status: u16, body: Value) {
        self.lock()
            .canned
            .entry(operation)
            .or_default()
            .push_back(Canned {
                status,
                body,
                location: None,
            });
    }

    /// Answer the next `operation` with a redirect to `location`.
    pub(super) fn redirect(&self, operation: &'static str, location: &str) {
        self.lock()
            .canned
            .entry(operation)
            .or_default()
            .push_back(Canned {
                status: 307,
                body: Value::Null,
                location: Some(location.to_owned()),
            });
    }

    /// Hold every `operation` for this long before answering.
    pub(super) fn delay(&self, operation: &'static str, delay: Duration) {
        self.lock().delays.insert(operation, delay);
    }

    /// Make creates store this network policy whatever was sent.
    pub(super) fn store_network(&self, network: Value) {
        self.lock().stored_network = Some(network);
    }

    /// Make reads of one instance report this network policy.
    pub(super) fn report_network(&self, network: Value) {
        self.lock().reported_network = Some(network);
    }

    /// Answer the commands `handler` recognises with what it returns.
    pub(super) fn handle_exec(&self, handler: ExecHandler) {
        self.lock().exec_handler = Some(handler);
    }

    /// Report every handled command's answer as cut short.
    pub(super) fn truncate_exec(&self) {
        self.lock().exec_truncated = true;
    }

    /// Make every command exit with this code.
    pub(super) fn exec_exit(&self, code: i32) {
        self.lock().exec_exit = code;
    }

    /// The environment agent37 holds for an instance: what its create sent,
    /// with later edits applied.
    pub(super) fn env_of(&self, id: &str) -> Value {
        self.lock().envs.get(id).cloned().unwrap_or(Value::Null)
    }

    /// Set one metadata key on a seeded instance.
    pub(super) fn set_metadata(&self, id: &str, key: &str, value: &str) {
        let mut inner = self.lock();
        let position = inner.position(id).expect("a seeded instance");
        let instance = &mut inner.instances[position];
        if !instance["metadata"].is_object() {
            instance["metadata"] = json!({});
        }
        instance["metadata"][key] = json!(value);
    }

    /// Put an instance in place as if it had been created earlier, and
    /// return its id. `fields` overrides the defaults.
    pub(super) fn seed(&self, fields: Value) -> String {
        let mut inner = self.lock();
        let id = inner.next_id();
        let mut instance = json!({
            "id": id,
            "status": "running",
            "status_reason": null,
            "type": "vm",
            "region": "us",
            "mount_path": "/workspace",
            "resources": { "cpu": 2, "memory": 4, "disk": 12 },
            "metadata": {},
            "network": { "allow": [TEST_EGRESS_ADDRESS] },
            "past_due": false,
            "created": inner.created,
        });
        if let (Some(target), Some(overrides)) = (instance.as_object_mut(), fields.as_object()) {
            for (key, value) in overrides {
                target.insert(key.clone(), value.clone());
            }
        }
        inner.instances.insert(0, instance);
        id
    }

    /// Change one instance's status.
    pub(super) fn set_status(&self, id: &str, status: &str) {
        let mut inner = self.lock();
        if let Some(position) = inner.position(id) {
            inner.instances[position]["status"] = json!(status);
        }
    }

    fn record(&self, method: &Method, uri: &Uri, headers: &HeaderMap, body: &[u8]) {
        let headers = headers
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str().to_owned(),
                    value.to_str().unwrap_or_default().to_owned(),
                )
            })
            .collect();
        self.lock().requests.push(Recorded {
            method: method.as_str().to_owned(),
            path: uri.path().to_owned(),
            headers,
            body: serde_json::from_slice(body).unwrap_or(Value::Null),
        });
    }

    /// Wait out any delay, then hand back a canned answer if one is queued.
    async fn interrupt(&self, operation: &'static str) -> Option<Response> {
        let delay = self.lock().delays.get(operation).copied();
        if let Some(delay) = delay {
            tokio::time::sleep(delay).await;
        }
        let canned = self
            .lock()
            .canned
            .get_mut(operation)
            .and_then(VecDeque::pop_front)?;
        let status = StatusCode::from_u16(canned.status).unwrap_or(StatusCode::IM_A_TEAPOT);
        Some(match canned.location {
            Some(location) => (status, [(header::LOCATION, location)]).into_response(),
            None => (status, axum::Json(canned.body)).into_response(),
        })
    }
}

impl Inner {
    fn next_id(&mut self) -> String {
        self.next += 1;
        // Ten lowercase characters, like agent37's ids.
        format!("inst{:06}", self.next)
    }

    fn position(&self, id: &str) -> Option<usize> {
        self.instances
            .iter()
            .position(|instance| instance["id"] == json!(id))
    }
}

/// A policy as agent37 writes it back: a single address becomes a `/32`
/// range, as the live check saw.
fn as_stored(network: &Value) -> Value {
    let Some(allow) = network.get("allow").and_then(Value::as_array) else {
        return network.clone();
    };
    let stored: Vec<Value> = allow
        .iter()
        .map(|entry| match entry.as_str() {
            Some(text) if !text.contains('/') && text.parse::<std::net::Ipv4Addr>().is_ok() => {
                json!(format!("{text}/32"))
            }
            _ => entry.clone(),
        })
        .collect();
    json!({ "allow": stored })
}

fn respond(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
}

/// The control API's error shape.
fn not_found() -> Response {
    respond(
        StatusCode::NOT_FOUND,
        json!({ "error": { "code": "not_found", "message": "no such instance" } }),
    )
}

/// The edge's flat error shape, for requests turned away before an instance.
fn flat_not_found() -> Response {
    respond(StatusCode::NOT_FOUND, json!({ "error": "not_found" }))
}

fn unauthorized() -> Response {
    respond(
        StatusCode::UNAUTHORIZED,
        json!({ "error": { "code": "unauthorized", "message": "missing or invalid key" } }),
    )
}

fn has_bearer(headers: &HeaderMap) -> bool {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        == Some(format!("Bearer {TEST_KEY}").as_str())
}

fn has_sandbox_key(headers: &HeaderMap) -> bool {
    headers
        .get(KEY_HEADER)
        .and_then(|value| value.to_str().ok())
        == Some(TEST_KEY)
}

async fn create(
    State(fake): State<FakeAgent37>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    fake.record(&method, &uri, &headers, &body);
    if !has_bearer(&headers) {
        return unauthorized();
    }
    if let Some(response) = fake.interrupt("create").await {
        return response;
    }
    let request: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let mut inner = fake.lock();
    let id = inner.next_id();
    let network = inner
        .stored_network
        .clone()
        .unwrap_or_else(|| as_stored(&request["network"]));
    let instance = json!({
        "id": id,
        "status": "running",
        "status_reason": null,
        "type": request["type"],
        "region": request["region"],
        "mount_path": request["mount_path"],
        "resources": request["resources"],
        "url": format!("https://{id}.agent37.app"),
        "metadata": request["metadata"],
        "template": request["template"],
        "network": network,
        "past_due": false,
        "created": inner.created,
    });
    inner.envs.insert(id, request["env"].clone());
    inner.instances.insert(0, instance.clone());
    respond(StatusCode::CREATED, instance)
}

async fn list(
    State(fake): State<FakeAgent37>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    fake.record(&method, &uri, &headers, &[]);
    if !has_bearer(&headers) {
        return unauthorized();
    }
    if let Some(response) = fake.interrupt("list").await {
        return response;
    }
    let instances = fake.lock().instances.clone();
    respond(StatusCode::OK, json!({ "data": instances }))
}

async fn read(
    State(fake): State<FakeAgent37>,
    Path(id): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    fake.record(&method, &uri, &headers, &[]);
    if !has_bearer(&headers) {
        return unauthorized();
    }
    if let Some(response) = fake.interrupt("get").await {
        return response;
    }
    let inner = fake.lock();
    let Some(position) = inner.position(&id) else {
        return not_found();
    };
    let mut instance = inner.instances[position].clone();
    if let Some(network) = &inner.reported_network {
        instance["network"] = network.clone();
    }
    respond(StatusCode::OK, instance)
}

async fn delete(
    State(fake): State<FakeAgent37>,
    Path(id): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    fake.record(&method, &uri, &headers, &[]);
    if !has_bearer(&headers) {
        return unauthorized();
    }
    if let Some(response) = fake.interrupt("delete").await {
        return response;
    }
    let mut inner = fake.lock();
    let Some(position) = inner.position(&id) else {
        return not_found();
    };
    inner.instances.remove(position);
    respond(StatusCode::OK, json!({ "id": id, "deleted": true }))
}

async fn patch(
    State(fake): State<FakeAgent37>,
    Path(id): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    fake.record(&method, &uri, &headers, &body);
    if !has_bearer(&headers) {
        return unauthorized();
    }
    if let Some(response) = fake.interrupt("patch").await {
        return response;
    }
    let request: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let mut inner = fake.lock();
    let Some(position) = inner.position(&id) else {
        return not_found();
    };
    // agent37 edits only the fields sent: `network` applies at once,
    // `metadata` replaces the stored object whole, `env` sets the keys sent
    // (stored, applied on the next start), and `name` relabels.
    if !request["network"].is_null() {
        inner.instances[position]["network"] = as_stored(&request["network"]);
    }
    if !request["metadata"].is_null() {
        inner.instances[position]["metadata"] = request["metadata"].clone();
    }
    if !request["name"].is_null() {
        inner.instances[position]["name"] = request["name"].clone();
    }
    if let Some(sent) = request["env"].as_object() {
        let stored = inner
            .envs
            .entry(id.clone())
            .or_insert_with(|| json!({}));
        if let Some(stored) = stored.as_object_mut() {
            for (key, value) in sent {
                stored.insert(key.clone(), value.clone());
            }
        }
    }
    respond(StatusCode::OK, inner.instances[position].clone())
}

async fn action(
    State(fake): State<FakeAgent37>,
    Path((id, verb)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    fake.record(&method, &uri, &headers, &body);
    let operation = match verb.as_str() {
        "start" => "start",
        "stop" => "stop",
        "resize" => "resize",
        "exec" => "exec",
        _ => return not_found(),
    };
    let authorized = if operation == "exec" {
        has_sandbox_key(&headers)
    } else {
        has_bearer(&headers)
    };
    if !authorized {
        return unauthorized();
    }
    if let Some(response) = fake.interrupt(operation).await {
        return response;
    }
    let request: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let mut inner = fake.lock();
    let Some(position) = inner.position(&id) else {
        return if operation == "exec" {
            flat_not_found()
        } else {
            not_found()
        };
    };
    match operation {
        "start" => {
            inner.instances[position]["status"] = json!("running");
            respond(StatusCode::OK, json!({ "id": id, "status": "running" }))
        }
        "stop" => {
            inner.instances[position]["status"] = json!("stopped");
            respond(StatusCode::OK, json!({ "id": id, "status": "stopped" }))
        }
        "resize" => {
            inner.instances[position]["resources"] = request.clone();
            let status = inner.instances[position]["status"].clone();
            respond(
                StatusCode::OK,
                json!({ "id": id, "status": status, "resources": request }),
            )
        }
        _ => {
            let command = request["command"].as_str().unwrap_or_default();
            if let Some(handler) = inner.exec_handler.clone()
                && let Some((exit_code, stdout)) = handler(&id, command)
            {
                return respond(
                    StatusCode::OK,
                    json!({
                        "exit_code": exit_code,
                        "stdout": stdout,
                        "stderr": "",
                        "truncated": inner.exec_truncated,
                    }),
                );
            }
            // `printenv NAME` reads the instance's environment, which is how
            // the harness gets the session token back.
            let stdout = match command.strip_prefix("printenv ") {
                Some(name) => inner
                    .envs
                    .get(&id)
                    .and_then(|env| env[name.trim()].as_str())
                    .map(|value| format!("{value}\n"))
                    .unwrap_or_default(),
                None => "ready\n".to_owned(),
            };
            respond(
                StatusCode::OK,
                json!({
                    "exit_code": inner.exec_exit,
                    "stdout": stdout,
                    "stderr": "",
                    "truncated": false,
                }),
            )
        }
    }
}

async fn ping(
    State(fake): State<FakeAgent37>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    fake.record(&method, &uri, &headers, &[]);
    if !has_sandbox_key(&headers) {
        return unauthorized();
    }
    if let Some(response) = fake.interrupt("ping").await {
        return response;
    }
    respond(StatusCode::OK, json!({ "ok": true }))
}

/// The sidecar's WebSocket: accept the upgrade and hold the socket open.
async fn sidecar(
    State(fake): State<FakeAgent37>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    fake.record(&method, &uri, &headers, &[]);
    if !has_sandbox_key(&headers) {
        return unauthorized();
    }
    upgrade.on_upgrade(|mut socket| async move { while let Some(Ok(_)) = socket.recv().await {} })
}
