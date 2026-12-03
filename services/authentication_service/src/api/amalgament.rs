//! The Amalgament identity bridge.
//!
//! Two summary routes prove the platform-to-Macro actor and team map; each
//! consumes one assertion and confers nothing else.
//!
//! The browser handoff gives a linked member an ordinary Macro session:
//!
//! 1. `GET /amalgament/start?org=` sets a launch-state cookie and sends the
//!    browser to the platform.
//! 2. The platform mints an assertion for whoever is signed in there and posts
//!    it to `POST /amalgament/launch` with that state; the bridge verifies it,
//!    resolves the linked Macro user and returns a one-time code bound to the
//!    state.
//! 3. The platform redirects the browser to `GET /amalgament/session?code=`,
//!    which redeems the code only where the state cookie matches, then signs
//!    the mapped user in through FusionAuth's server-side passwordless flow, so
//!    the session is the same kind every other login produces and the existing
//!    refresh and logout paths apply. Refresh rechecks the platform for linked
//!    users (`api/jwt/refresh.rs`).
//!
//! A member the bridge has never seen is provisioned in step 2 before the code
//! is minted: a Macro account from the platform's verified email, a place on
//! the organization's team (created when it has none) and the links. See
//! `domain::amalgament::first_arrival` for the refusals. No step grants
//! entity access.

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use entity_access::{
    domain::models::MemberTeamRole, inbound::axum_extractors::OptionalMacroUserTeamExtractorV2,
};
use serde::{Deserialize, Serialize};
use tower_cookies::{Cookie, CookieManagerLayer, Cookies, cookie::SameSite};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    api::{
        context::{ApiContext, AuthorizationService, EntityAccessServiceType},
        utils::{create_access_token_cookie, create_refresh_token_cookie, default_redirect_url},
    },
    domain::amalgament::BridgeError,
    outbound::amalgament::{
        LAUNCH_CODE_TTL_SECONDS, LaunchPurpose, PgLaunchCodes, PgTeamMemberLinks, is_token_shaped,
        random_token,
    },
};

const LAUNCH_STATE_COOKIE: &str = "__Host-amg_launch_state";
const LAUNCH_STATE_HEADER: &str = "x-amalgament-launch-state";
const LAUNCH_STATE_TTL_SECONDS: i64 = 120;

const ASSERTION_HEADER: &str = "x-amalgament-assertion";
const MAX_ASSERTION_BYTES: usize = 8 * 1024;

/// Route is POST because assertion verification consumes its JTI.
pub fn router() -> Router<ApiContext> {
    Router::new()
        .route("/teams/{team_id}/summary", post(team_summary))
        .route(
            "/teams/{team_id}/documents/{document_id}/summary",
            post(document_summary),
        )
        .route("/team/platform-org", get(team_platform_org))
        .route("/start", get(start).layer(CookieManagerLayer::new()))
        .route("/launch", post(launch))
        .route("/session", get(session).layer(CookieManagerLayer::new()))
        .route(
            "/mcp/start",
            get(mcp_start).layer(CookieManagerLayer::new()),
        )
        .route("/mcp/launch", post(mcp_launch))
        .route(
            "/mcp/session",
            get(mcp_session).layer(CookieManagerLayer::new()),
        )
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct TeamSummaryRequest {
    platform_org_id: Uuid,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct TeamSummaryResponse {
    team_id: Uuid,
    name: String,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct DocumentSummaryResponse {
    document_id: Uuid,
    name: String,
}

fn assertion_from(headers: &HeaderMap) -> Result<&str, StatusCode> {
    headers
        .get(ASSERTION_HEADER)
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.is_empty() && value.len() <= MAX_ASSERTION_BYTES)
        .ok_or(StatusCode::UNAUTHORIZED)
}

fn bridge_status(error: BridgeError) -> StatusCode {
    match error {
        BridgeError::Unauthorized => StatusCode::UNAUTHORIZED,
        BridgeError::NotFound => StatusCode::NOT_FOUND,
        BridgeError::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        BridgeError::EmailUnverified => StatusCode::FORBIDDEN,
        BridgeError::AccountExistsUnlinked | BridgeError::MemberOfAnotherTeam => {
            StatusCode::CONFLICT
        }
    }
}

/// Machine-readable refusal codes for the launch's first-arrival outcomes.
/// The platform shows the person what to do; the codes name no identity.
fn refusal_code(error: BridgeError) -> Option<&'static str> {
    match error {
        BridgeError::EmailUnverified => Some("email_unverified"),
        BridgeError::AccountExistsUnlinked => Some("account_exists_unlinked"),
        BridgeError::MemberOfAnotherTeam => Some("member_of_another_team"),
        BridgeError::Unauthorized | BridgeError::NotFound | BridgeError::Unavailable => None,
    }
}

#[derive(Serialize)]
pub(super) struct LaunchRefusal {
    code: &'static str,
}

fn launch_error(error: BridgeError) -> Response {
    let status = bridge_status(error);
    match refusal_code(error) {
        Some(code) => (status, Json(LaunchRefusal { code })).into_response(),
        None => status.into_response(),
    }
}

#[utoipa::path(
    post,
    path = "/amalgament/teams/{team_id}/summary",
    params(("team_id" = Uuid, Path, description = "Existing Macro team ID")),
    request_body = TeamSummaryRequest,
    responses(
        (status = 200, body = TeamSummaryResponse),
        (status = 401, description = "Invalid, replayed, or revoked assertion"),
        (status = 404, description = "Team unavailable to the bridged member"),
        (status = 503, description = "Identity bridge unavailable")
    )
)]
#[tracing::instrument(skip_all, err)]
pub(super) async fn team_summary(
    State(state): State<ApiContext>,
    Path(team_id): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<TeamSummaryRequest>,
) -> Result<Json<TeamSummaryResponse>, StatusCode> {
    let bridge = state
        .amalgament_bridge
        .as_ref()
        .ok_or(StatusCode::NOT_FOUND)?;
    let assertion = assertion_from(&headers)?;
    let summary = bridge
        .resolve_team(assertion, body.platform_org_id, team_id)
        .await
        .map_err(bridge_status)?;
    Ok(Json(TeamSummaryResponse {
        team_id: summary.id,
        name: summary.name,
    }))
}

#[utoipa::path(
    post,
    path = "/amalgament/teams/{team_id}/documents/{document_id}/summary",
    params(
        ("team_id" = Uuid, Path, description = "Existing Macro team ID"),
        ("document_id" = Uuid, Path, description = "Team-owned Macro document ID")
    ),
    request_body = TeamSummaryRequest,
    responses(
        (status = 200, body = DocumentSummaryResponse),
        (status = 401, description = "Invalid, replayed, or revoked assertion"),
        (status = 404, description = "Document unavailable to the bridged member"),
        (status = 503, description = "Identity or database unavailable")
    )
)]
#[tracing::instrument(skip_all, err)]
pub(super) async fn document_summary(
    State(state): State<ApiContext>,
    Path((team_id, document_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    Json(body): Json<TeamSummaryRequest>,
) -> Result<Json<DocumentSummaryResponse>, StatusCode> {
    let bridge = state
        .amalgament_bridge
        .as_ref()
        .ok_or(StatusCode::NOT_FOUND)?;
    let summary = bridge
        .resolve_document(
            assertion_from(&headers)?,
            body.platform_org_id,
            team_id,
            document_id,
            state.amalgament_documents.as_ref(),
        )
        .await
        .map_err(bridge_status)?;
    Ok(Json(DocumentSummaryResponse {
        document_id: summary.id,
        name: summary.name,
    }))
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct TeamPlatformOrgResponse {
    /// The platform organization linked to the caller's team; null when the
    /// team has no link.
    platform_org_id: Option<Uuid>,
}

#[utoipa::path(
    get,
    path = "/amalgament/team/platform-org",
    operation_id = "get_team_platform_org",
    responses(
        (status = 200, body = TeamPlatformOrgResponse),
        (status = 204, description = "The caller has no team"),
        (status = 401, description = "Not signed in"),
        (status = 503, description = "Database unavailable")
    )
)]
/// The platform organization linked to the signed-in member's own team, so
/// the web app's team invite targets that organization and no other.
#[tracing::instrument(skip_all, err)]
pub(super) async fn team_platform_org(
    access: OptionalMacroUserTeamExtractorV2<
        MemberTeamRole,
        EntityAccessServiceType,
        AuthorizationService,
    >,
    State(state): State<ApiContext>,
) -> Result<Response, StatusCode> {
    let Some(receipt) = access.entity_access_receipt else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    let team_id = Uuid::parse_str(&receipt.entity().entity_id)
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let platform_org_id = PgTeamMemberLinks::new(state.db.clone())
        .platform_org_of_team(team_id)
        .await
        .map_err(bridge_status)?;
    Ok(Json(TeamPlatformOrgResponse { platform_org_id }).into_response())
}

#[derive(Deserialize)]
pub(super) struct StartQuery {
    org: Uuid,
}

fn no_store(status: StatusCode) -> Response {
    (status, [(header::CACHE_CONTROL, "no-store")]).into_response()
}

/// Step 1: give this browser a launch state and send it to the platform.
#[tracing::instrument(skip_all)]
pub(super) async fn start(
    State(state): State<ApiContext>,
    cookies: Cookies,
    Query(query): Query<StartQuery>,
) -> Response {
    let Some(bridge) = state.amalgament_bridge.as_ref() else {
        return no_store(StatusCode::NOT_FOUND);
    };
    let Ok(mut target) = bridge
        .verifier()
        .platform_origin()
        .join("/api/launch/macro")
    else {
        return no_store(StatusCode::SERVICE_UNAVAILABLE);
    };
    let launch_state = random_token();
    target
        .query_pairs_mut()
        .append_pair("org", &query.org.to_string())
        .append_pair("state", &launch_state);
    let mut cookie = Cookie::new(LAUNCH_STATE_COOKIE, launch_state);
    cookie.set_secure(true);
    cookie.set_http_only(true);
    cookie.set_same_site(SameSite::Lax);
    cookie.set_path("/");
    cookie.set_max_age(time::Duration::seconds(LAUNCH_STATE_TTL_SECONDS));
    cookies.add(cookie);
    (
        StatusCode::SEE_OTHER,
        [
            (header::LOCATION, target.to_string()),
            (header::CACHE_CONTROL, "no-store".to_string()),
            (header::REFERRER_POLICY, "no-referrer".to_string()),
        ],
    )
        .into_response()
}

#[derive(Serialize)]
pub(super) struct LaunchResponse {
    code: String,
    #[serde(rename = "expiresIn")]
    expires_in: i64,
}

/// Step 2, server to server: the platform trades an assertion for a code,
/// provisioning a member who has no link yet. Refusals of a first arrival
/// carry a `code`: 403 `email_unverified`, 409 `account_exists_unlinked`,
/// 409 `member_of_another_team`.
#[tracing::instrument(skip_all)]
pub(super) async fn launch(
    State(state): State<ApiContext>,
    headers: HeaderMap,
    Json(body): Json<TeamSummaryRequest>,
) -> Result<Json<LaunchResponse>, Response> {
    launch_for(LaunchPurpose::Console, state, headers, body).await
}

/// Step 2 of an MCP client's sign-in: the same trade as [`launch`], but the
/// code is an MCP one, redeemable only at `/amalgament/mcp/session`.
#[tracing::instrument(skip_all)]
pub(super) async fn mcp_launch(
    State(state): State<ApiContext>,
    headers: HeaderMap,
    Json(body): Json<TeamSummaryRequest>,
) -> Result<Json<LaunchResponse>, Response> {
    launch_for(LaunchPurpose::Mcp, state, headers, body).await
}

async fn launch_for(
    purpose: LaunchPurpose,
    state: ApiContext,
    headers: HeaderMap,
    body: TeamSummaryRequest,
) -> Result<Json<LaunchResponse>, Response> {
    let bridge = state
        .amalgament_bridge
        .as_ref()
        .ok_or_else(|| StatusCode::NOT_FOUND.into_response())?;
    let assertion = assertion_from(&headers).map_err(IntoResponse::into_response)?;
    let launch_state = headers
        .get(LAUNCH_STATE_HEADER)
        .and_then(|value| value.to_str().ok())
        .filter(|value| launch_state_allowed(value))
        .ok_or_else(|| StatusCode::BAD_REQUEST.into_response())?;
    let (member, actor) = bridge
        .resolve_session_actor(
            assertion,
            body.platform_org_id,
            state.amalgament_arrivals.as_ref(),
        )
        .await
        .map_err(|error| {
            tracing::warn!(error=?error, "amalgament launch refused");
            launch_error(error)
        })?;
    let code = PgLaunchCodes::new(state.db.clone())
        .create(
            purpose,
            launch_state,
            actor.macro_user_id.as_ref(),
            member.user_id.as_uuid(),
            member.org_id.as_uuid(),
        )
        .await
        .map_err(launch_error)?;
    Ok(Json(LaunchResponse {
        code,
        expires_in: LAUNCH_CODE_TTL_SECONDS,
    }))
}

#[derive(Deserialize)]
pub(super) struct SessionQuery {
    code: String,
}

/// Step 3, in the browser: redeem the code and sign the linked user in.
#[tracing::instrument(skip_all)]
pub(super) async fn session(
    State(state): State<ApiContext>,
    cookies: Cookies,
    Query(query): Query<SessionQuery>,
) -> Response {
    if state.amalgament_bridge.is_none() {
        return no_store(StatusCode::NOT_FOUND);
    }
    let Some(launch_state) = cookies
        .get(LAUNCH_STATE_COOKIE)
        .map(|cookie| cookie.value().to_owned())
    else {
        return no_store(StatusCode::UNAUTHORIZED);
    };
    let codes = PgLaunchCodes::new(state.db.clone());
    let redeemed = match codes
        .consume(LaunchPurpose::Console, &query.code, &launch_state)
        .await
    {
        Ok(Some(redeemed)) => redeemed,
        Ok(None) => return no_store(StatusCode::UNAUTHORIZED),
        Err(_) => return no_store(StatusCode::SERVICE_UNAVAILABLE),
    };
    let email = match codes.email_of(&redeemed.macro_user_id).await {
        Ok(Some(email)) => email.to_lowercase(),
        Ok(None) => return no_store(StatusCode::UNAUTHORIZED),
        Err(_) => return no_store(StatusCode::SERVICE_UNAVAILABLE),
    };

    let redirect = default_redirect_url();
    let completed = match passwordless_session(&state, &email, redirect.as_str()).await {
        Ok(completed) => completed,
        Err(status) => return no_store(status),
    };

    cookies.add(create_access_token_cookie(&completed.token));
    cookies.add(create_refresh_token_cookie(&completed.refresh_token));
    cookies.add(login_hint_cookie());
    let mut clear = Cookie::new(LAUNCH_STATE_COOKIE, "");
    clear.set_secure(true);
    clear.set_http_only(true);
    clear.set_path("/");
    clear.set_max_age(time::Duration::ZERO);
    cookies.add(clear);
    (
        StatusCode::SEE_OTHER,
        [
            (header::LOCATION, redirect.to_string()),
            (header::CACHE_CONTROL, "no-store".to_string()),
            (header::REFERRER_POLICY, "no-referrer".to_string()),
        ],
    )
        .into_response()
}

/// FusionAuth's server-side passwordless pair: start returns a code without
/// sending anything, complete returns an ordinary session for that user. The
/// provider must have signed in exactly the user the link names.
pub(super) async fn passwordless_session(
    state: &ApiContext,
    email: &str,
    redirect: &str,
) -> Result<fusionauth::passwordless::PasswordlessLoginCompleteResponse, StatusCode> {
    let login_code = state
        .auth_client
        .start_passwordless_login(email, redirect)
        .await
        .map_err(|error| {
            tracing::error!(error=?error, "amalgament session: passwordless start failed");
            StatusCode::SERVICE_UNAVAILABLE
        })?;
    let completed = state
        .auth_client
        .complete_passwordless_login(&login_code)
        .await
        .map_err(|error| {
            tracing::error!(error=?error, "amalgament session: passwordless complete failed");
            StatusCode::SERVICE_UNAVAILABLE
        })?;
    if completed.user.email.to_lowercase() != email {
        tracing::error!("amalgament session: identity provider returned another user");
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(completed)
}

// MCP sign-in through the platform -----------------------------------------
//
// An MCP client (ChatGPT, Claude) authorizes at the MCP OAuth broker, which
// sends the browser here with its session id instead of to FusionAuth's own
// sign-in. The rest is the console's launch, with two differences:
//
// 1. `GET /amalgament/mcp/start?session=` keeps the launch state and the
//    broker session in a host-only cookie and sends the browser to the
//    platform's `/api/launch/mcp`, which signs the person in (Google or
//    Microsoft) and picks their one organization.
// 2. The platform trades its assertion at `POST /amalgament/mcp/launch`: the
//    console's launch (same verification, same first arrival), minting an MCP
//    code. Codes carry their purpose, so console and MCP codes never redeem
//    as each other.
// 3. `GET /amalgament/mcp/session?code=` redeems that code where the cookie
//    matches, then mints a second one-time code bound to the broker session
//    and sends the browser to the broker's `/oauth/callback`.
// 4. The broker redeems that code server to server
//    (`POST /internal/amalgament/mcp/redeem`, internal key) for the
//    FusionAuth tokens of the same bridged user, through the same
//    passwordless pair the console session uses.
//
// No token reaches the browser. The second code is bound to the broker
// session, and the broker accepts a callback only for a session it started.

const MCP_STATE_COOKIE: &str = "__Host-amg_mcp_state";
/// The broker's pending authorization lives ten minutes; so does this.
const MCP_STATE_TTL_SECONDS: i64 = 600;

/// A launch state a browser may hold: token-shaped, and never the reserved
/// shape of the MCP hop to the broker, so no launch can mint a code that the
/// broker's redemption would accept.
pub(crate) fn launch_state_allowed(value: &str) -> bool {
    is_token_shaped(value) && !value.starts_with("mcp-")
}

/// The launch code store's state for the hop to the broker: never a value a
/// console launch state can take (those are random URL-safe tokens).
pub(crate) fn mcp_hop_state(session: Uuid) -> String {
    format!("mcp-{session}")
}

#[derive(Deserialize)]
pub(super) struct McpStartQuery {
    session: Uuid,
}

fn mcp_state_cookie(value: String, max_age: time::Duration) -> Cookie<'static> {
    let mut cookie = Cookie::new(MCP_STATE_COOKIE, value);
    cookie.set_secure(true);
    cookie.set_http_only(true);
    cookie.set_same_site(SameSite::Lax);
    cookie.set_path("/");
    cookie.set_max_age(max_age);
    cookie
}

fn see_other(location: String) -> Response {
    (
        StatusCode::SEE_OTHER,
        [
            (header::LOCATION, location),
            (header::CACHE_CONTROL, "no-store".to_string()),
            (header::REFERRER_POLICY, "no-referrer".to_string()),
        ],
    )
        .into_response()
}

/// Step 1 for MCP: remember the broker session and the launch state in this
/// browser, then go to the platform.
#[tracing::instrument(skip_all)]
pub(super) async fn mcp_start(
    State(state): State<ApiContext>,
    cookies: Cookies,
    Query(query): Query<McpStartQuery>,
) -> Response {
    let Some(bridge) = state.amalgament_bridge.as_ref() else {
        return no_store(StatusCode::NOT_FOUND);
    };
    let Ok(mut target) = bridge.verifier().platform_origin().join("/api/launch/mcp") else {
        return no_store(StatusCode::SERVICE_UNAVAILABLE);
    };
    // The client the person is about to connect, from the broker's own record
    // of this session, so the platform can ask "connect <client> to your
    // workspace?" before anything is minted. Only a live broker session starts.
    let client = match PgLaunchCodes::new(state.db.clone())
        .pending_mcp_client(query.session)
        .await
    {
        Ok(Some(client)) => client,
        Ok(None) => return no_store(StatusCode::NOT_FOUND),
        Err(_) => return no_store(StatusCode::SERVICE_UNAVAILABLE),
    };
    let Some(redirect_host) = url::Url::parse(&client.redirect_uri)
        .ok()
        .and_then(|uri| uri.host_str().map(str::to_owned))
    else {
        return no_store(StatusCode::NOT_FOUND);
    };
    let launch_state = random_token();
    let name = display_name(&client.client_name);
    let host = redirect_host.to_lowercase();
    let sig = bridge
        .verifier()
        .sign_mcp_consent(&launch_state, &client.client_id, &name, &host);
    target
        .query_pairs_mut()
        .append_pair("state", &launch_state)
        .append_pair("client", &client.client_id)
        .append_pair("name", &name)
        .append_pair("host", &host)
        .append_pair("sig", &sig);
    cookies.add(mcp_state_cookie(
        format!("{launch_state}.{}", query.session),
        time::Duration::seconds(MCP_STATE_TTL_SECONDS),
    ));
    see_other(target.to_string())
}

/// A client-chosen name, cut to something a confirm page can show: no control
/// characters and no format characters (Unicode Cf: bidi overrides,
/// zero-width), at most 60 characters.
pub(crate) fn display_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|c| !c.is_control() && !is_format_char(*c))
        .take(60)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "MCP client".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Unicode general category Cf (format characters), as of Unicode 15.
pub(crate) fn is_format_char(c: char) -> bool {
    matches!(c as u32,
        0x00AD | 0x0600..=0x0605 | 0x061C | 0x06DD | 0x070F | 0x0890..=0x0891 | 0x08E2
        | 0x180E | 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x2064 | 0x2066..=0x206F
        | 0xFEFF | 0xFFF9..=0xFFFB | 0x110BD | 0x110CD | 0x13430..=0x1343F
        | 0x1BCA0..=0x1BCA3 | 0x1D173..=0x1D17A | 0xE0001 | 0xE0020..=0xE007F)
}

#[derive(Deserialize)]
pub(super) struct McpSessionQuery {
    code: String,
}

/// Step 3 for MCP: redeem the platform's launch code in the browser that
/// started, then hand the broker a code for this broker session only.
#[tracing::instrument(skip_all)]
pub(super) async fn mcp_session(
    State(state): State<ApiContext>,
    cookies: Cookies,
    Query(query): Query<McpSessionQuery>,
) -> Response {
    if state.amalgament_bridge.is_none() {
        return no_store(StatusCode::NOT_FOUND);
    }
    let Some((launch_state, session)) = cookies.get(MCP_STATE_COOKIE).and_then(|cookie| {
        let (launch, session) = cookie.value().split_once('.')?;
        Some((launch.to_owned(), Uuid::parse_str(session).ok()?))
    }) else {
        return no_store(StatusCode::UNAUTHORIZED);
    };
    let codes = PgLaunchCodes::new(state.db.clone());
    let redeemed = match codes
        .consume(LaunchPurpose::Mcp, &query.code, &launch_state)
        .await
    {
        Ok(Some(redeemed)) => redeemed,
        Ok(None) => return no_store(StatusCode::UNAUTHORIZED),
        Err(_) => return no_store(StatusCode::SERVICE_UNAVAILABLE),
    };
    let hop = match codes
        .create(
            LaunchPurpose::Mcp,
            &mcp_hop_state(session),
            &redeemed.macro_user_id,
            redeemed.platform_user_id,
            redeemed.platform_org_id,
        )
        .await
    {
        Ok(code) => code,
        Err(_) => return no_store(StatusCode::SERVICE_UNAVAILABLE),
    };
    let Ok(broker) = macro_service_urls::McpPublicUrl::new() else {
        return no_store(StatusCode::SERVICE_UNAVAILABLE);
    };
    let Ok(mut callback) = url::Url::parse(&format!(
        "{}/oauth/callback",
        broker.to_string().trim_end_matches('/')
    )) else {
        return no_store(StatusCode::SERVICE_UNAVAILABLE);
    };
    callback
        .query_pairs_mut()
        .append_pair("code", &hop)
        .append_pair("state", &session.to_string());
    cookies.add(mcp_state_cookie(String::new(), time::Duration::ZERO));
    see_other(callback.to_string())
}

/// The web app's readable login hint (`login=true`, as its own
/// `getLoginCookieOptions` writes it). The app checks who is signed in only
/// when it sees this hint, and the session cookies above are HttpOnly, so
/// without it a first launch lands on the sign-in page, which sends the
/// person back to the platform, which launches again.
fn login_hint_cookie() -> Cookie<'static> {
    let mut hint = Cookie::new("login", "true");
    hint.set_secure(true);
    hint.set_http_only(false);
    hint.set_same_site(SameSite::Lax);
    hint.set_path("/");
    hint.set_max_age(time::Duration::days(30));
    hint
}

#[cfg(test)]
mod test {
    use super::*;

    /// The MCP sign-in routes are mounted with the methods the platform and the
    /// broker use. Axum panics when a route is added twice for the same method,
    /// so adding each again must panic; a route left out would not.
    #[test]
    fn the_mcp_routes_are_mounted() {
        async fn noop() {}
        let cases: [(&str, &str); 6] = [
            ("GET", "/team/platform-org"),
            ("POST", "/launch"),
            ("POST", "/mcp/launch"),
            ("GET", "/mcp/start"),
            ("GET", "/mcp/session"),
            ("GET", "/session"),
        ];
        for (method, path) in cases {
            let duplicate = std::panic::catch_unwind(|| match method {
                "POST" => {
                    let _ = router().route(path, post(noop));
                }
                _ => {
                    let _ = router().route(path, get(noop));
                }
            });
            assert!(duplicate.is_err(), "{method} {path} is not mounted");
        }
        // Positive control: a path that is not mounted can be added.
        assert!(
            std::panic::catch_unwind(|| {
                let _ = router().route("/mcp/not-a-route", post(noop));
            })
            .is_ok()
        );
    }

    /// The web app reads exactly `login=true` from `document.cookie`
    /// (`hasLoginCookie`), so the hint must be readable by scripts and sent on
    /// top-level navigations into the app.
    #[test]
    fn login_hint_is_the_readable_cookie_the_web_app_checks() {
        let hint = login_hint_cookie();
        assert_eq!(hint.name(), "login");
        assert_eq!(hint.value(), "true");
        assert_eq!(hint.http_only(), Some(false));
        assert_eq!(hint.secure(), Some(true));
        assert_eq!(hint.same_site(), Some(SameSite::Lax));
        assert_eq!(hint.path(), Some("/"));
        assert_eq!(hint.max_age(), Some(time::Duration::days(30)));
    }
}
