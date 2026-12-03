#![deny(missing_docs)]
//! A fake Composio API for tests: the endpoints our Composio clients call
//! (`pipedream_mcp`'s `ComposioClient`, `provider_transport`'s
//! `ComposioProxy`), answering from synthetic data, with the rules Composio
//! enforces that our code has to live with.
//!
//! Endpoints (under both `/api/v3.1` and `/api/v3`, `x-api-key` required):
//! - `GET /toolkits/{slug}`: a toolkit's token fields (`auth_config_details`).
//! - `GET`/`POST /auth_configs`: auth configs, listed by toolkit or created.
//! - `POST /connected_accounts`: a token connection; every required field
//!   must be filled (HighLevel's `highlevel_mcp` needs `location_id` besides
//!   the token), and the token `rejected-token` is refused like a token the
//!   app refused (400).
//! - `POST /connected_accounts/link`: an OAuth link flow, the account
//!   `INITIATED` until [`FakeComposio::authorize`] makes it `ACTIVE`.
//! - `GET /connected_accounts`, `DELETE /connected_accounts/{id}`.
//! - `POST /tools/execute/{slug}`: a toolkit's tool ([`ghl`] for
//!   `HIGHLEVEL_MCP_*`).
//! - `POST /tools/execute/proxy`: a call to the app's own API ([`hubspot`]
//!   for `hubspot`). An absolute endpoint whose registrable domain differs
//!   from the toolkit's base URL is refused with 400 and Composio's
//!   `ExternalProxy_OriginMismatch` (code 2810) body; `highlevel_mcp`'s base
//!   URL is `https://www.gohighlevel.com`, so HighLevel's API host is refused.
//! - `GET /tools`: an empty listing.
//!
//! Every request is logged ([`FakeComposio::requests`]); a request no route
//! takes is answered 404 and listed in [`FakeComposio::unexpected`], so a test
//! can prove its code called only what the fake knows.
//!
//! The registrable domain is the host's last two labels. That is right for
//! every host the fake serves; it is not a public-suffix list.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use serde_json::{Value, json};

pub mod ghl;
pub mod hubspot;

#[cfg(test)]
mod test;

/// The API key the fake accepts. Not a secret: it opens nothing else.
pub const API_KEY: &str = "fake-composio-api-key";
/// The token the fake refuses, like a key the app itself rejected.
pub const REJECTED_TOKEN: &str = "rejected-token";
/// HighLevel's private-integration toolkit.
pub const HIGHLEVEL_MCP: &str = "highlevel_mcp";
/// HubSpot's toolkit.
pub const HUBSPOT: &str = "hubspot";
/// Composio's error code for a proxy endpoint off the toolkit's domain.
pub const ORIGIN_MISMATCH_CODE: u64 = 2810;
/// Its slug.
pub const ORIGIN_MISMATCH_SLUG: &str = "ExternalProxy_OriginMismatch";

/// How a toolkit connects.
#[derive(Debug, Clone)]
pub enum ToolkitAuth {
    /// A pasted token: Composio's `mode` (`API_KEY` or `BEARER_TOKEN`) and
    /// the fields a connection must fill.
    Token {
        /// The scheme.
        mode: &'static str,
        /// The required initiation fields.
        fields: Vec<AuthField>,
    },
    /// An OAuth sign-in Composio manages.
    OAuth,
}

/// One field a token connection fills.
#[derive(Debug, Clone)]
pub struct AuthField {
    /// The field's name in `val`.
    pub name: &'static str,
    /// Its label.
    pub display_name: &'static str,
    /// Whether it holds the secret.
    pub secret: bool,
}

/// A toolkit the fake knows.
#[derive(Debug, Clone)]
pub struct Toolkit {
    /// Composio's slug.
    pub slug: &'static str,
    /// Display name.
    pub name: &'static str,
    /// The base URL proxy endpoints must share a registrable domain with.
    pub base_url: String,
    /// How it connects.
    pub auth: ToolkitAuth,
}

impl Toolkit {
    /// `highlevel_mcp` as Composio has it: an API key plus the location id,
    /// base URL `https://www.gohighlevel.com`.
    pub fn highlevel_mcp() -> Self {
        Self {
            slug: HIGHLEVEL_MCP,
            name: "HighLevel MCP",
            base_url: "https://www.gohighlevel.com".into(),
            auth: ToolkitAuth::Token {
                mode: "API_KEY",
                fields: vec![
                    AuthField {
                        name: "generic_api_key",
                        display_name: "API Key",
                        secret: true,
                    },
                    AuthField {
                        name: "location_id",
                        display_name: "Location ID",
                        secret: false,
                    },
                ],
            },
        }
    }

    /// `hubspot`: an OAuth sign-in, base URL `https://api.hubapi.com`.
    pub fn hubspot() -> Self {
        Self {
            slug: HUBSPOT,
            name: "HubSpot",
            base_url: "https://api.hubapi.com".into(),
            auth: ToolkitAuth::OAuth,
        }
    }
}

/// A connected account the fake holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    /// Composio's id.
    pub id: String,
    /// The Composio user id it belongs to.
    pub user_id: String,
    /// Its toolkit.
    pub toolkit: String,
    /// `ACTIVE`, `INITIATED` or `DELETED`.
    pub status: String,
    /// The non-secret fields it was connected with (a location id), by name.
    pub fields: Vec<(String, String)>,
}

/// One request the fake answered.
#[derive(Debug, Clone)]
pub struct Logged {
    /// HTTP method.
    pub method: String,
    /// Path, without the `/api/v3.1` prefix.
    pub path: String,
    /// Raw query string.
    pub query: String,
    /// JSON body, or null.
    pub body: Value,
    /// The status answered.
    pub status: u16,
}

impl Logged {
    /// The tool a `tools/execute/{slug}` call ran.
    pub fn tool(&self) -> Option<&str> {
        self.path
            .strip_prefix("/tools/execute/")
            .filter(|slug| *slug != "proxy")
    }

    /// The endpoint a proxy call asked for.
    pub fn proxied(&self) -> Option<&str> {
        (self.path == "/tools/execute/proxy")
            .then(|| self.body.get("endpoint").and_then(Value::as_str))
            .flatten()
    }
}

#[derive(Debug)]
struct Inner {
    toolkits: HashMap<&'static str, Toolkit>,
    auth_configs: Vec<Value>,
    accounts: Vec<Account>,
    requests: Vec<Logged>,
    unexpected: Vec<String>,
    ghl: ghl::GhlLocation,
    hubspot: hubspot::HubSpotPortal,
    next_id: u64,
}

impl Inner {
    fn id(&mut self, prefix: &str) -> String {
        self.next_id += 1;
        format!("{prefix}_fake{:04}", self.next_id)
    }

    /// The active account `id` of `user_id`, or Composio's refusal.
    fn active(&self, id: &str, user_id: &str) -> Result<Account, Response> {
        self.accounts
            .iter()
            .find(|account| {
                account.id == id && account.status == "ACTIVE" && account.user_id == user_id
            })
            .cloned()
            .ok_or_else(|| {
                refusal(
                    StatusCode::BAD_REQUEST,
                    json!({ "error": {
                        "message": format!("Connected account {id} not found or inactive"),
                        "code": 1803,
                        "slug": "ConnectedAccount_NotFound",
                        "status": 400,
                    } }),
                )
            })
    }
}

#[derive(Debug)]
struct Shared(Mutex<Inner>);

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A running fake. Dropping it stops the server.
pub struct FakeComposio {
    addr: SocketAddr,
    state: Arc<Shared>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for FakeComposio {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl FakeComposio {
    /// Serve `highlevel_mcp` and `hubspot` on a free local port, with
    /// `ghl` and `hubspot` as the apps' data.
    pub async fn start(ghl: ghl::GhlLocation, hubspot: hubspot::HubSpotPortal) -> Self {
        let toolkits = [Toolkit::highlevel_mcp(), Toolkit::hubspot()]
            .into_iter()
            .map(|toolkit| (toolkit.slug, toolkit))
            .collect();
        let state = Arc::new(Shared(Mutex::new(Inner {
            toolkits,
            auth_configs: Vec::new(),
            accounts: Vec::new(),
            requests: Vec::new(),
            unexpected: Vec::new(),
            ghl,
            hubspot,
            next_id: 0,
        })));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("binding the fake Composio port");
        let addr = listener.local_addr().expect("the fake's address");
        let app = Router::new()
            .nest("/api/v3.1", api())
            .nest("/api/v3", api())
            .fallback(unexpected)
            .layer(axum::middleware::from_fn_with_state(state.clone(), record))
            .with_state(state.clone());
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            addr,
            state,
            server,
        }
    }

    /// The API base URL to configure clients with (`.../api/v3.1`).
    pub fn api_url(&self) -> String {
        format!("http://{}/api/v3.1", self.addr)
    }

    /// Change a toolkit's proxy base URL.
    pub fn set_base_url(&self, toolkit: &str, base_url: &str) {
        if let Some(found) = self.state.lock().toolkits.get_mut(toolkit) {
            found.base_url = base_url.to_owned();
        }
    }

    /// Change the HighLevel location's data or behaviour.
    pub fn ghl(&self, change: impl FnOnce(&mut ghl::GhlLocation)) {
        change(&mut self.state.lock().ghl);
    }

    /// Change the HubSpot portal's data or behaviour.
    pub fn hubspot(&self, change: impl FnOnce(&mut hubspot::HubSpotPortal)) {
        change(&mut self.state.lock().hubspot);
    }

    /// Finish an OAuth link flow: the account becomes `ACTIVE`.
    pub fn authorize(&self, account_id: &str) {
        for account in &mut self.state.lock().accounts {
            if account.id == account_id {
                account.status = "ACTIVE".into();
            }
        }
    }

    /// Every connected account, deleted ones included.
    pub fn accounts(&self) -> Vec<Account> {
        self.state.lock().accounts.clone()
    }

    /// Every request answered, in order.
    pub fn requests(&self) -> Vec<Logged> {
        self.state.lock().requests.clone()
    }

    /// The tools run, in order, with their arguments.
    pub fn tool_calls(&self) -> Vec<(String, Value)> {
        self.requests()
            .iter()
            .filter_map(|logged| {
                Some((
                    logged.tool()?.to_owned(),
                    logged.body.get("arguments").cloned().unwrap_or_default(),
                ))
            })
            .collect()
    }

    /// Requests no route takes (method and path).
    pub fn unexpected(&self) -> Vec<String> {
        self.state.lock().unexpected.clone()
    }

    /// Forget the request log.
    pub fn clear_requests(&self) {
        self.state.lock().requests.clear();
    }
}

fn api() -> Router<Arc<Shared>> {
    Router::new()
        .route("/toolkits/{slug}", get(toolkit))
        .route(
            "/auth_configs",
            get(list_auth_configs).post(create_auth_config),
        )
        .route(
            "/connected_accounts",
            get(list_accounts).post(create_account),
        )
        .route("/connected_accounts/link", post(link_account))
        .route("/connected_accounts/{id}", delete(delete_account))
        .route("/tools", get(list_tools))
        .route("/tools/execute/proxy", post(proxy))
        .route("/tools/execute/{slug}", post(execute_tool))
}

fn refusal(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
}

/// Checks the API key and logs the request and its answer.
async fn record(State(state): State<Arc<Shared>>, request: Request, next: Next) -> Response {
    let method = request.method().to_string();
    let uri = request.uri().clone();
    let authorized = request
        .headers()
        .get("x-api-key")
        .is_some_and(|key| key == API_KEY);
    let (parts, body) = request.into_parts();
    let bytes = axum::body::to_bytes(body, 32 << 20)
        .await
        .unwrap_or_default();
    let json_body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let response = if authorized {
        next.run(Request::from_parts(parts, Body::from(bytes)))
            .await
    } else {
        refusal(
            StatusCode::UNAUTHORIZED,
            json!({ "error": { "message": "Invalid API key", "status": 401 } }),
        )
    };
    let path = uri.path();
    let path = path
        .strip_prefix("/api/v3.1")
        .or_else(|| path.strip_prefix("/api/v3"))
        .unwrap_or(path)
        .to_owned();
    state.lock().requests.push(Logged {
        method,
        path,
        query: uri.query().unwrap_or_default().to_owned(),
        body: json_body,
        status: response.status().as_u16(),
    });
    response
}

async fn unexpected(
    State(state): State<Arc<Shared>>,
    method: Method,
    uri: axum::http::Uri,
) -> Response {
    state.lock().unexpected.push(format!("{method} {uri}"));
    refusal(
        StatusCode::NOT_FOUND,
        json!({ "error": { "message": "no such route on the fake", "status": 404 } }),
    )
}

async fn toolkit(State(state): State<Arc<Shared>>, Path(slug): Path<String>) -> Response {
    let inner = state.lock();
    let Some(toolkit) = inner.toolkits.get(slug.as_str()) else {
        return refusal(
            StatusCode::NOT_FOUND,
            json!({ "error": { "message": "Toolkit not found" } }),
        );
    };
    let (details, managed) = match &toolkit.auth {
        ToolkitAuth::Token { mode, fields } => (
            vec![json!({
                "mode": mode,
                "fields": { "connected_account_initiation": {
                    "required": fields.iter().map(|field| json!({
                        "name": field.name,
                        "displayName": field.display_name,
                        "is_secret": field.secret,
                    })).collect::<Vec<_>>(),
                    "optional": [],
                } },
            })],
            Vec::new(),
        ),
        ToolkitAuth::OAuth => (
            vec![
                json!({ "mode": "OAUTH2", "fields": { "connected_account_initiation": { "required": [] } } }),
            ],
            vec!["OAUTH2"],
        ),
    };
    axum::Json(json!({
        "slug": toolkit.slug,
        "name": toolkit.name,
        "no_auth": false,
        "composio_managed_auth_schemes": managed,
        "auth_config_details": details,
        "meta": { "tools_count": 5, "description": "fake", "categories": [] },
    }))
    .into_response()
}

async fn list_auth_configs(
    State(state): State<Arc<Shared>>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let inner = state.lock();
    let items: Vec<Value> = inner
        .auth_configs
        .iter()
        .filter(|config| {
            query
                .get("toolkit_slug")
                .is_none_or(|slug| config["toolkit"]["slug"] == slug.as_str())
        })
        .cloned()
        .collect();
    axum::Json(json!({ "items": items, "next_cursor": null })).into_response()
}

async fn create_auth_config(
    State(state): State<Arc<Shared>>,
    axum::Json(body): axum::Json<Value>,
) -> Response {
    let mut inner = state.lock();
    let Some(slug) = body["toolkit"]["slug"].as_str().map(str::to_owned) else {
        return refusal(
            StatusCode::BAD_REQUEST,
            json!({ "error": { "message": "toolkit.slug is required" } }),
        );
    };
    let Some(toolkit) = inner.toolkits.get(slug.as_str()).cloned() else {
        return refusal(
            StatusCode::NOT_FOUND,
            json!({ "error": { "message": "Toolkit not found" } }),
        );
    };
    let managed = body["auth_config"]["type"] == "use_composio_managed_auth";
    let scheme = match (&toolkit.auth, managed) {
        (ToolkitAuth::OAuth, true) => "OAUTH2".to_owned(),
        (ToolkitAuth::Token { mode, .. }, false) => body["auth_config"]["authScheme"]
            .as_str()
            .unwrap_or(mode)
            .to_owned(),
        _ => {
            return refusal(
                StatusCode::BAD_REQUEST,
                json!({ "error": { "message": "This toolkit does not support that auth config" } }),
            );
        }
    };
    let id = inner.id("ac");
    inner.auth_configs.push(json!({
        "id": id,
        "status": "ENABLED",
        "auth_scheme": scheme,
        "is_composio_managed": managed,
        "toolkit": { "slug": slug },
        "created_at": "2026-11-13T00:00:00Z",
    }));
    axum::Json(json!({ "auth_config": { "id": id }, "toolkit": { "slug": slug } })).into_response()
}

async fn create_account(
    State(state): State<Arc<Shared>>,
    axum::Json(body): axum::Json<Value>,
) -> Response {
    let mut inner = state.lock();
    let config_id = body["auth_config"]["id"].as_str().unwrap_or_default();
    let Some(config) = inner
        .auth_configs
        .iter()
        .find(|config| config["id"] == config_id)
        .cloned()
    else {
        return refusal(
            StatusCode::BAD_REQUEST,
            json!({ "error": { "message": "Auth config not found" } }),
        );
    };
    let slug = config["toolkit"]["slug"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let Some(ToolkitAuth::Token { fields, .. }) =
        inner.toolkits.get(slug.as_str()).map(|t| t.auth.clone())
    else {
        return refusal(
            StatusCode::BAD_REQUEST,
            json!({ "error": { "message": "Not a token toolkit" } }),
        );
    };
    let val = &body["connection"]["state"]["val"];
    let missing: Vec<&str> = fields
        .iter()
        .filter(|field| {
            val[field.name]
                .as_str()
                .is_none_or(|value| value.trim().is_empty())
        })
        .map(|field| field.name)
        .collect();
    if !missing.is_empty() {
        return refusal(
            StatusCode::BAD_REQUEST,
            json!({ "error": {
                "message": format!("Missing required fields: {}", missing.join(", ")),
                "slug": "ConnectedAccount_MissingRequiredFields",
                "status": 400,
            } }),
        );
    }
    if fields
        .iter()
        .any(|field| field.secret && val[field.name] == REJECTED_TOKEN)
    {
        return refusal(
            StatusCode::BAD_REQUEST,
            json!({ "error": { "message": "The app rejected the credentials", "status": 400 } }),
        );
    }
    let id = inner.id("ca");
    let account = Account {
        id: id.clone(),
        user_id: body["connection"]["user_id"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        toolkit: slug,
        status: "ACTIVE".into(),
        // Only non-secret fields are kept: the fake never holds a token.
        fields: fields
            .iter()
            .filter(|field| !field.secret)
            .map(|field| {
                (
                    field.name.to_owned(),
                    val[field.name].as_str().unwrap_or_default().to_owned(),
                )
            })
            .collect(),
    };
    inner.accounts.push(account);
    axum::Json(json!({ "id": id, "status": "ACTIVE" })).into_response()
}

async fn link_account(
    State(state): State<Arc<Shared>>,
    axum::Json(body): axum::Json<Value>,
) -> Response {
    let mut inner = state.lock();
    let config_id = body["auth_config_id"].as_str().unwrap_or_default();
    let Some(slug) = inner
        .auth_configs
        .iter()
        .find(|config| config["id"] == config_id)
        .and_then(|config| config["toolkit"]["slug"].as_str())
        .map(str::to_owned)
    else {
        return refusal(
            StatusCode::BAD_REQUEST,
            json!({ "error": { "message": "Auth config not found" } }),
        );
    };
    let id = inner.id("ca");
    inner.accounts.push(Account {
        id: id.clone(),
        user_id: body["user_id"].as_str().unwrap_or_default().to_owned(),
        toolkit: slug,
        status: "INITIATED".into(),
        fields: Vec::new(),
    });
    axum::Json(json!({
        "redirect_url": format!("https://connect.fake-composio.example.com/link/{id}"),
        "connected_account_id": id,
    }))
    .into_response()
}

async fn list_accounts(
    State(state): State<Arc<Shared>>,
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    let inner = state.lock();
    let any = |name: &str, value: &str| {
        let wanted: Vec<&str> = query
            .iter()
            .filter(|(key, _)| key == name)
            .flat_map(|(_, list)| list.split(','))
            .collect();
        wanted.is_empty() || wanted.contains(&value)
    };
    let items: Vec<Value> = inner
        .accounts
        .iter()
        .filter(|account| account.status != "DELETED")
        .filter(|account| {
            any("connected_account_ids", &account.id)
                && any("user_ids", &account.user_id)
                && any("toolkit_slugs", &account.toolkit)
                && any("statuses", &account.status)
        })
        .map(|account| {
            json!({
                "id": account.id,
                "status": account.status,
                "user_id": account.user_id,
                "toolkit": { "slug": account.toolkit },
                "created_at": "2026-11-13T00:00:00Z",
            })
        })
        .collect();
    axum::Json(json!({ "items": items, "next_cursor": null })).into_response()
}

async fn delete_account(State(state): State<Arc<Shared>>, Path(id): Path<String>) -> Response {
    let mut inner = state.lock();
    match inner
        .accounts
        .iter_mut()
        .find(|account| account.id == id && account.status != "DELETED")
    {
        Some(account) => {
            account.status = "DELETED".into();
            axum::Json(json!({ "success": true })).into_response()
        }
        None => refusal(
            StatusCode::NOT_FOUND,
            json!({ "error": { "message": "Connected account not found" } }),
        ),
    }
}

async fn list_tools() -> Response {
    axum::Json(json!({ "items": [], "next_cursor": null })).into_response()
}

async fn execute_tool(
    State(state): State<Arc<Shared>>,
    Path(slug): Path<String>,
    axum::Json(body): axum::Json<Value>,
) -> Response {
    let mut inner = state.lock();
    let account = match inner.active(
        body["connected_account_id"].as_str().unwrap_or_default(),
        body["user_id"].as_str().unwrap_or_default(),
    ) {
        Ok(account) => account,
        Err(refused) => return refused,
    };
    let prefix = format!("{}_", account.toolkit.to_ascii_uppercase());
    if !slug.starts_with(&prefix) {
        return refusal(
            StatusCode::BAD_REQUEST,
            json!({ "error": { "message": format!("Tool {slug} is not in toolkit {}", account.toolkit) } }),
        );
    }
    let arguments = body.get("arguments").cloned().unwrap_or_default();
    match account.toolkit.as_str() {
        HIGHLEVEL_MCP => inner.ghl.execute(&slug, &arguments).into_response(),
        _ => refusal(
            StatusCode::NOT_FOUND,
            json!({ "error": { "message": "Tool not found" } }),
        ),
    }
}

/// A host's registrable domain: its last two labels.
pub fn registrable_domain(host: &str) -> String {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let labels: Vec<&str> = host.split('.').collect();
    labels[labels.len().saturating_sub(2)..].join(".")
}

/// Composio's refusal of `endpoint` for a toolkit based at `base_url`, or
/// `None` when the proxy takes it.
pub fn origin_mismatch(endpoint: &str, base_url: &str) -> Option<Value> {
    let endpoint = url::Url::parse(endpoint).ok()?;
    let base = url::Url::parse(base_url).ok()?;
    let (host, base_host) = (endpoint.host_str()?, base.host_str()?);
    (registrable_domain(host) != registrable_domain(base_host)).then(|| {
        json!({ "error": {
            "message": format!(
                "Proxy endpoint host {host} is not on the same registrable domain as the toolkit's base URL {base_host} for this connected account"
            ),
            "code": ORIGIN_MISMATCH_CODE,
            "slug": ORIGIN_MISMATCH_SLUG,
            "status": 400,
        } })
    })
}

async fn proxy(State(state): State<Arc<Shared>>, axum::Json(body): axum::Json<Value>) -> Response {
    let inner = state.lock();
    let account = match inner.active(
        body["connected_account_id"].as_str().unwrap_or_default(),
        body["user_id"].as_str().unwrap_or_default(),
    ) {
        Ok(account) => account,
        Err(refused) => return refused,
    };
    let endpoint = body["endpoint"].as_str().unwrap_or_default().to_owned();
    let base_url = inner
        .toolkits
        .get(account.toolkit.as_str())
        .map(|toolkit| toolkit.base_url.clone())
        .unwrap_or_default();
    // A relative endpoint is joined to the base URL, which always matches.
    let absolute = if endpoint.starts_with("http://") || endpoint.starts_with("https://") {
        endpoint
    } else {
        format!(
            "{}/{}",
            base_url.trim_end_matches('/'),
            endpoint.trim_start_matches('/')
        )
    };
    if let Some(refused) = origin_mismatch(&absolute, &base_url) {
        return refusal(StatusCode::BAD_REQUEST, refused);
    }
    let Ok(mut url) = url::Url::parse(&absolute) else {
        return refusal(
            StatusCode::BAD_REQUEST,
            json!({ "error": { "message": "Invalid endpoint" } }),
        );
    };
    // Query parameters may come in the endpoint or as `parameters`.
    for parameter in body["parameters"].as_array().into_iter().flatten() {
        if parameter["type"] == "query" {
            url.query_pairs_mut().append_pair(
                parameter["name"].as_str().unwrap_or_default(),
                parameter["value"].as_str().unwrap_or_default(),
            );
        }
    }
    let method = body["method"].as_str().unwrap_or("GET").to_owned();
    let (status, data) = match account.toolkit.as_str() {
        HUBSPOT => inner.hubspot.answer(&method, &url),
        _ => (404, json!({ "message": "no fake API for this toolkit" })),
    };
    axum::Json(json!({ "data": data, "status": status, "headers": {} })).into_response()
}
