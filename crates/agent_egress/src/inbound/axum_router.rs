//! The sandbox-facing HTTP surface.
//!
//! Deliberately thin. It reads the session token off the request, turns a path
//! into an [`EgressTarget`], and converts in both directions; every decision
//! about whether the call may happen belongs to
//! [`crate::domain::service::EgressService`]. Nothing here touches a database
//! or a network.

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use axum_extra::headers::authorization::{Basic, Bearer};
use axum_extra::headers::{Authorization, HeaderMapExt};
use http::{HeaderMap, StatusCode};
use http_body_util::BodyExt;
use std::sync::Arc;
use tracing::Level;

use crate::domain::error::EgressError;
use crate::domain::model::{
    BoxError, CustomMcpServerKey, EgressTarget, GitEndpoint, McpDestination, McpServerSlug,
    ProxyRequest, ProxyResponse, SessionToken,
};
use crate::domain::model_error;
use crate::domain::service::EgressService;

#[cfg(test)]
mod test;

/// What the routes need: the service, and nothing else.
///
/// An `Arc` because axum clones state per request and the service holds
/// connection pools that must not be cloned with it.
pub struct EgressRouterState<Service> {
    service: Arc<Service>,
}

impl<Service> EgressRouterState<Service> {
    /// Wrap the service the routes call.
    pub fn new(service: Arc<Service>) -> Self {
        Self { service }
    }
}

// Derived `Clone` would demand `Service: Clone`, which the service is not.
impl<Service> Clone for EgressRouterState<Service> {
    fn clone(&self) -> Self {
        Self {
            service: Arc::clone(&self.service),
        }
    }
}

/// The egress routes.
///
/// `/mcp` takes any method because the streamable transport uses three, and
/// which are acceptable is the domain's allowlist to enforce, not this
/// router's. `/git` is narrower only because axum needs a method filter to
/// build a route at all.
pub fn egress_router<Service>(state: EgressRouterState<Service>) -> Router
where
    Service: EgressService + 'static,
{
    let router = Router::new()
        .route("/health", get(health))
        .route("/mcp/{slug}", any(mcp_handler::<Service>))
        .route("/mcp-custom/{key}", any(custom_mcp_handler::<Service>))
        .route("/mcp-shared/{key}", any(shared_mcp_handler::<Service>))
        .route("/mcp-macro", any(macro_mcp_handler::<Service>))
        .route("/mcp-preview", any(preview_mcp_handler::<Service>))
        .route(
            "/git/{*path}",
            get(git_handler::<Service>).post(git_handler::<Service>),
        );
    // The sandbox's Anthropic Messages endpoint: opencode's `anthropic`
    // provider with `baseURL` set to `<egress>/model/v1` posts here. Mounted
    // only when the service was given metered models; otherwise the path is
    // not routed at all and answers exactly as an unknown path does.
    let router = if state.service.serves_models() {
        router.route(MODEL_MESSAGES_PATH, post(model_handler::<Service>))
    } else {
        router
    };
    router.with_state(state)
}

/// Where a sandbox's Anthropic Messages requests are served.
pub const MODEL_MESSAGES_PATH: &str = "/model/v1/messages";

async fn health() -> &'static str {
    "ok"
}

/// One Anthropic Messages request from the sandbox, metered and charged to
/// the session's owner.
///
/// Every failure is answered as Anthropic's error envelope
/// ([`model_error`]), which the sandbox's client reads; a token problem stays
/// the plain 401 every egress route answers.
#[tracing::instrument(skip_all, err(level = Level::INFO))]
async fn model_handler<Service>(
    State(state): State<EgressRouterState<Service>>,
    request: Request,
) -> Result<Response, EgressError>
where
    Service: EgressService,
{
    let token = model_session_token(request.headers())?;
    match state
        .service
        .proxy_model(&token, into_proxy_request(request))
        .await
    {
        Ok(response) => Ok(from_proxy_response(response)),
        Err(error) => match model_error_code(&error) {
            Some(code) => {
                tracing::info!(error = %error, code = code.as_str(), "model call refused");
                Ok(model_error_response(code.answer()))
            }
            None => Err(error),
        },
    }
}

/// The envelope code for a model route's failure; `None` for a token
/// problem, which keeps the egress's own answer.
fn model_error_code(error: &EgressError) -> Option<model_error::ModelErrorCode> {
    use model_error::ModelErrorCode as Code;
    Some(match error {
        EgressError::Unauthenticated(_) | EgressError::SessionClosed => return None,
        EgressError::ModelUnfunded => Code::OutOfCredit,
        EgressError::ModelPromptTooLong | EgressError::RequestTooLarge => Code::TooLong,
        EgressError::ModelNotOffered(_) => Code::NotOffered,
        EgressError::ModelNotBillable => Code::NotBillable,
        EgressError::ModelRequestRefused(_) => Code::ModelRefused,
        _ => Code::ProviderDown,
    })
}

/// `answer` as an HTTP response.
pub(crate) fn model_error_response(answer: model_error::ModelErrorAnswer) -> Response {
    let status = StatusCode::from_u16(answer.status).unwrap_or(StatusCode::BAD_GATEWAY);
    (
        status,
        [(http::header::CONTENT_TYPE, "application/json")],
        answer.body,
    )
        .into_response()
}

/// The session token on a model request: a bearer token, or `x-api-key`,
/// which is where Anthropic clients (opencode's included) put their key.
fn model_session_token(headers: &HeaderMap) -> Result<SessionToken, EgressError> {
    if let Some(Authorization(bearer)) = headers.typed_get::<Authorization<Bearer>>() {
        return Ok(SessionToken::new(bearer.token()));
    }
    headers
        .get(MODEL_API_KEY_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .map(SessionToken::new)
        .ok_or(EgressError::Unauthenticated("no session token presented"))
}

/// The header Anthropic clients send their key in.
const MODEL_API_KEY_HEADER: &str = "x-api-key";

// `skip_all` on every handler is load-bearing: the request's headers carry the
// sandbox's session token, and an instrument attribute that Debug-formatted
// `request` would put it in the trace.
#[tracing::instrument(skip_all, err(level = Level::INFO), fields(%slug))]
async fn mcp_handler<Service>(
    State(state): State<EgressRouterState<Service>>,
    Path(slug): Path<String>,
    request: Request,
) -> Result<Response, EgressError>
where
    Service: EgressService,
{
    // A slug that does not parse names no server, and that is the same answer
    // as a slug naming nobody's server: not found, with nothing said about
    // which of the two it was.
    let slug = McpServerSlug::parse(&slug)
        .ok_or_else(|| EgressError::Unroutable(format!("{slug} is not a server name")))?;

    mcp_proxy(state, McpDestination::Connected(slug), request).await
}

/// One of the owner's custom servers, on its own route: a key is not a slug,
/// and keeping the two apart means neither can be mistaken for the other.
#[tracing::instrument(skip_all, err(level = Level::INFO), fields(%key))]
async fn custom_mcp_handler<Service>(
    State(state): State<EgressRouterState<Service>>,
    Path(key): Path<String>,
    request: Request,
) -> Result<Response, EgressError>
where
    Service: EgressService,
{
    let key = CustomMcpServerKey::parse(&key)
        .ok_or_else(|| EgressError::Unroutable(format!("{key} is not a server key")))?;

    mcp_proxy(state, McpDestination::Custom(key), request).await
}

/// A custom server a teammate shared, on its own route: every call here
/// passes the share gate, and none can be mistaken for the owner's own.
#[tracing::instrument(skip_all, err(level = Level::INFO), fields(%key))]
async fn shared_mcp_handler<Service>(
    State(state): State<EgressRouterState<Service>>,
    Path(key): Path<String>,
    request: Request,
) -> Result<Response, EgressError>
where
    Service: EgressService,
{
    let key = crate::domain::model::SharedMcpServerKey::parse(&key)
        .ok_or_else(|| EgressError::Unroutable(format!("{key} is not a server key")))?;

    mcp_proxy(state, McpDestination::Shared(key), request).await
}

#[tracing::instrument(skip_all, err(level = Level::INFO))]
async fn preview_mcp_handler<Service: EgressService>(
    State(state): State<EgressRouterState<Service>>,
    request: Request,
) -> Result<Response, EgressError> {
    mcp_proxy(state, McpDestination::Preview, request).await
}

/// Macro's own MCP server, on its own route rather than under `/mcp/{slug}`:
/// with no name shared between the built-in server and the owner's connected
/// apps, no connected app can collide with it.
#[tracing::instrument(skip_all, err(level = Level::INFO))]
async fn macro_mcp_handler<Service>(
    State(state): State<EgressRouterState<Service>>,
    request: Request,
) -> Result<Response, EgressError>
where
    Service: EgressService,
{
    mcp_proxy(state, McpDestination::Macro, request).await
}

/// One MCP request through the proxy, whichever destination its route named.
async fn mcp_proxy<Service>(
    state: EgressRouterState<Service>,
    destination: McpDestination,
    request: Request,
) -> Result<Response, EgressError>
where
    Service: EgressService,
{
    let token = session_token(request.headers())?;
    dispatch(state, token, EgressTarget::McpServer(destination), request).await
}

/// The whole git route: no repository in the path, because the session has
/// exactly one and the service reads it from the grant. The sandbox's remote
/// is just `<egress>/git`, and git appends these suffixes itself.
async fn git_handler<Service>(
    State(state): State<EgressRouterState<Service>>,
    Path(path): Path<String>,
    request: Request,
) -> Result<Response, GitRefusal>
where
    Service: EgressService,
{
    git_proxy(state, path, request).await.map_err(GitRefusal)
}

/// One git smart-HTTP request through the proxy.
#[tracing::instrument(skip_all, err(level = Level::INFO), fields(%path))]
async fn git_proxy<Service>(
    state: EgressRouterState<Service>,
    path: String,
    request: Request,
) -> Result<Response, EgressError>
where
    Service: EgressService,
{
    let token = session_token(request.headers())?;

    let endpoint = GitEndpoint::parse(&path, request.uri().query()).ok_or_else(|| {
        EgressError::Unroutable(format!("git endpoint {path} is not served here"))
    })?;

    dispatch(state, token, EgressTarget::GitHubGit { endpoint }, request).await
}

/// A refusal on the git route, which renders like any other except that an
/// unauthenticated one advertises Basic.
///
/// The advertisement is load-bearing, and only on this route. git does not
/// send a credential up front: it makes the request bare, and only reaches for
/// its credential helper once the server asks. Asking is this header - libcurl
/// picks an auth scheme from it, and with no header there is no scheme to
/// pick, so git holds a perfectly good token it never sends and the clone
/// fails as "Authentication failed" with nothing to point at the cause.
///
/// Not on `/mcp`, where the credential is a bearer token the client already
/// sends up front, and where advertising Basic would only invite an MCP client
/// to prompt somebody for a password that does not exist.
struct GitRefusal(EgressError);

impl IntoResponse for GitRefusal {
    fn into_response(self) -> Response {
        let unauthenticated = matches!(self.0, EgressError::Unauthenticated(_));
        let mut response = self.0.into_response();
        if unauthenticated {
            response.headers_mut().insert(
                http::header::WWW_AUTHENTICATE,
                http::HeaderValue::from_static(r#"Basic realm="Macro egress", charset="UTF-8""#),
            );
        }
        response
    }
}

/// The shared tail of both proxies: hand the request to the domain service,
/// converting the body types in both directions.
async fn dispatch<Service>(
    state: EgressRouterState<Service>,
    token: SessionToken,
    target: EgressTarget,
    request: Request,
) -> Result<Response, EgressError>
where
    Service: EgressService,
{
    let response = state
        .service
        .proxy(&token, target, into_proxy_request(request))
        .await?;

    Ok(from_proxy_response(response))
}

/// Read the session token off a request.
///
/// Both schemes are accepted because git cannot manage the first: it only
/// knows how to hand a credential helper's username and password to Basic
/// auth, so the token arrives as the password. The username half is whatever
/// the helper chose and carries no meaning here.
fn session_token(headers: &HeaderMap) -> Result<SessionToken, EgressError> {
    if let Some(Authorization(bearer)) = headers.typed_get::<Authorization<Bearer>>() {
        return Ok(SessionToken::new(bearer.token()));
    }

    headers
        .typed_get::<Authorization<Basic>>()
        .map(|Authorization(basic)| SessionToken::new(basic.password()))
        .ok_or(EgressError::Unauthenticated("no session token presented"))
}

/// axum's body is already an `http_body::Body`, so this is an error-type
/// change and a box, not a copy. Collecting instead would break both things
/// this proxy carries: event streams that stay open for a tool call, and
/// packfiles the size of a repository.
fn into_proxy_request(request: Request) -> ProxyRequest {
    let (parts, body) = request.into_parts();
    ProxyRequest::from_parts(
        parts,
        body.map_err(|error| Box::new(error) as BoxError)
            .boxed_unsync(),
    )
}

fn from_proxy_response(response: ProxyResponse) -> Response {
    let (parts, body) = response.into_parts();
    Response::from_parts(parts, Body::new(body))
}

/// What a prompt over the prepaid ceiling is answered with: Anthropic's own
/// error shape and wording for a context overflow, with a 413, both of which
/// opencode and Claude Code read as "compact the conversation and retry".
pub const PROMPT_TOO_LONG_BODY: &str = r#"{"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: the conversation is over this workspace's AI size limit of 200000 tokens. Summarize the conversation and continue."}}"#;

impl IntoResponse for EgressError {
    fn into_response(self) -> Response {
        let status = match &self {
            Self::Unauthenticated(_) | Self::SessionClosed => StatusCode::UNAUTHORIZED,
            Self::UnknownServer(_) | Self::UnknownCustomServer(_) | Self::Unroutable(_) => {
                StatusCode::NOT_FOUND
            }
            Self::RepoUnavailable(_)
            | Self::GitNotApproved(_)
            | Self::CodeProjectUnavailable
            | Self::CodeProjectPush => StatusCode::FORBIDDEN,
            Self::ModelRequestRefused(_) | Self::ModelNotOffered(_) => StatusCode::BAD_REQUEST,
            Self::ModelPromptTooLong => StatusCode::PAYLOAD_TOO_LARGE,
            Self::ModelUnfunded => StatusCode::PAYMENT_REQUIRED,
            Self::ModelNotBillable => StatusCode::FORBIDDEN,
            Self::MethodNotAllowed(_) => StatusCode::METHOD_NOT_ALLOWED,
            Self::RequestTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            // The named upstream is unusable as configured. Someone has to
            // fix the URL; the agent cannot.
            Self::InsecureUpstream(_) => StatusCode::BAD_GATEWAY,
            Self::Upstream(_) => StatusCode::BAD_GATEWAY,
            Self::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };

        // Fixed text, never the error's own `Display`. An `EgressError`
        // carries a `rootcause::Report`, a reqwest failure, or an upstream URL,
        // and any of those can quote the request that produced it - which is a
        // request we had just stamped the owner's credential onto. Detail goes
        // to `tracing`, where the person debugging can see it and the model
        // cannot.
        let body = match &self {
            Self::Unauthenticated(reason) => {
                return (status, format!("Not authorized: {reason}.")).into_response();
            }
            Self::GitNotApproved(reason) => {
                return (
                    status,
                    format!(
                        "Code access needs the session owner's approval: {reason}. Ask the owner to run this, or to approve code access when asked."
                    ),
                )
                    .into_response();
            }
            Self::SessionClosed => "This session is no longer open.",
            Self::Unroutable(_) => "Nothing is served at that path.",
            Self::UnknownServer(_) | Self::UnknownCustomServer(_) => {
                "No such connected MCP server."
            }
            Self::RepoUnavailable(_) => {
                "This session's repository is not reachable with the workspace GitHub App."
            }
            Self::CodeProjectUnavailable => {
                "This session's code project is not available to its owner."
            }
            Self::CodeProjectPush => {
                "A code project does not take git pushes. Save changes with the code project tools: CreateDraft, then WriteFiles on that draft."
            }
            Self::ModelRequestRefused(reason) => {
                return (status, format!("Model request refused: {reason}.")).into_response();
            }
            Self::ModelPromptTooLong => {
                return (
                    status,
                    [(http::header::CONTENT_TYPE, "application/json")],
                    PROMPT_TOO_LONG_BODY,
                )
                    .into_response();
            }
            Self::ModelNotOffered(_) => "That model is not offered in this workspace.",
            Self::ModelNotBillable => "This session is not billable, so it cannot call AI models.",
            Self::ModelUnfunded => {
                "This workspace has no AI credit left for this call. Add credit and try again."
            }
            Self::MethodNotAllowed(_) => "That method is not allowed here.",
            Self::RequestTooLarge => "That request body is too large.",
            Self::InsecureUpstream(_) => "That upstream is misconfigured and cannot be reached.",
            Self::Upstream(_) => "The upstream could not be reached.",
            Self::Internal(_) => "Egress failed.",
        };

        (status, body).into_response()
    }
}
