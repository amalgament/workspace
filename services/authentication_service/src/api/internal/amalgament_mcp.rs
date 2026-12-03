//! The MCP OAuth broker redeems the one-time code `GET /amalgament/mcp/session`
//! handed the browser, for the FusionAuth tokens of the bridged user who
//! signed in on the Amalgament platform. Internal key only; the code is bound
//! to the broker session it was minted for and works once.

use axum::{
    Json,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use base64::Engine;
use macro_authorization::{InternalOnly, MacroAuthorizationExtractor};
use macro_user_id::{cowlike::CowLike, user_id::MacroUserIdStr};
use uuid::Uuid;

use crate::api::amalgament::{mcp_hop_state, passwordless_session};
use crate::api::context::{ApiContext, AuthorizationService};
use crate::api::utils::default_redirect_url;
use crate::outbound::amalgament::{LaunchPurpose, PgLaunchCodes};

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RedeemRequest {
    code: String,
    session: Uuid,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct RedeemResponse {
    access_token: String,
    refresh_token: String,
    expires_in: u64,
}

/// Used when an access token's `exp` cannot be read: FusionAuth's default.
const FALLBACK_EXPIRES_IN: u64 = 3600;

/// Seconds until the JWT's `exp`, read without verifying it: FusionAuth just
/// issued it to us, and the number only tells the client when to refresh.
pub(crate) fn seconds_until_exp(jwt: &str, now: u64) -> u64 {
    let exp = jwt
        .split('.')
        .nth(1)
        .and_then(|payload| {
            base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(payload)
                .ok()
        })
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|claims| claims.get("exp").and_then(serde_json::Value::as_u64));
    match exp {
        Some(exp) if exp > now => exp - now,
        Some(_) => 0,
        None => FALLBACK_EXPIRES_IN,
    }
}

#[tracing::instrument(skip_all)]
pub async fn redeem(
    State(ctx): State<ApiContext>,
    _internal: MacroAuthorizationExtractor<AuthorizationService, InternalOnly>,
    Json(request): Json<RedeemRequest>,
) -> Response {
    if ctx.amalgament_bridge.is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let codes = PgLaunchCodes::new(ctx.db.clone());
    let redeemed = match codes
        .consume(
            LaunchPurpose::Mcp,
            &request.code,
            &mcp_hop_state(request.session),
        )
        .await
    {
        Ok(Some(redeemed)) => redeemed,
        Ok(None) => return StatusCode::UNAUTHORIZED.into_response(),
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    let email = match codes.email_of(&redeemed.macro_user_id).await {
        Ok(Some(email)) => email.to_lowercase(),
        Ok(None) => return StatusCode::UNAUTHORIZED.into_response(),
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    let redirect = default_redirect_url();
    let completed = match passwordless_session(&ctx, &email, redirect.as_str()).await {
        Ok(completed) => completed,
        Err(status) => return status.into_response(),
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    tracing::info!("amalgament mcp: platform sign-in redeemed");
    Json(RedeemResponse {
        expires_in: seconds_until_exp(&completed.token, now),
        access_token: completed.token,
        refresh_token: completed.refresh_token,
    })
    .into_response()
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CurrentRequest {
    /// The Macro user an MCP access token names.
    user_id: String,
    /// The MCP client the grant belongs to: its consent must still stand.
    client_id: Option<Uuid>,
}

#[derive(serde::Serialize)]
struct CurrentResponse {
    current: bool,
}

/// Asked by the MCP broker at every refresh: may this person still hold an
/// MCP grant? The console's refresh recheck, for MCP: a user outside the
/// bridge is always current; a linked user only while the platform still
/// reports the membership and role and the team membership matches. 503 when
/// the platform or MacroDB cannot answer; the broker then refuses that
/// refresh without ending the grant.
#[tracing::instrument(skip_all)]
pub async fn current(
    State(ctx): State<ApiContext>,
    _internal: MacroAuthorizationExtractor<AuthorizationService, InternalOnly>,
    Json(request): Json<CurrentRequest>,
) -> Response {
    let Some(bridge) = ctx.amalgament_bridge.as_ref() else {
        return Json(CurrentResponse { current: true }).into_response();
    };
    let Ok(user) = MacroUserIdStr::parse_from_str(&request.user_id).map(CowLike::into_owned) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let unavailable = |error: crate::domain::amalgament::BridgeError| {
        tracing::warn!(error = ?error, "mcp holder check unavailable");
        StatusCode::SERVICE_UNAVAILABLE.into_response()
    };
    // Naming the client lets the platform judge a support seat's connection
    // by that client's consent (30 days) rather than its staff sign-in.
    match bridge
        .session_still_current_for(&user, request.client_id)
        .await
    {
        Ok(true) => bridge.support_session_confirmed(&user).await,
        Ok(false) => return Json(CurrentResponse { current: false }).into_response(),
        Err(error) => return unavailable(error),
    }
    // A linked person must still let this client act as them: removing it on
    // the platform's Connected apps tab ends the grant at its next refresh.
    let Some(client_id) = request.client_id else {
        return Json(CurrentResponse { current: true }).into_response();
    };
    match bridge.platform_identity(&user).await {
        Ok(None) => Json(CurrentResponse { current: true }).into_response(),
        Ok(Some((platform_user, platform_org))) => match bridge
            .verifier()
            .mcp_consent_current(platform_user, platform_org, client_id)
            .await
        {
            Ok(current) => Json(CurrentResponse { current }).into_response(),
            Err(error) => unavailable(error),
        },
        Err(error) => unavailable(error),
    }
}

#[cfg(test)]
mod test {
    use super::*;

    const MCP_CONSENT_VECTOR: &str = "hXBA9bBvc8hiLs75EQx9UWKWzoBX82HCMviL6dhV8ow";

    fn jwt(claims: &str) -> String {
        let enc = |s: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(s);
        format!("{}.{}.sig", enc(r#"{"alg":"RS256"}"#), enc(claims))
    }

    #[test]
    fn expiry_comes_from_the_token_and_falls_back_when_unreadable() {
        assert_eq!(seconds_until_exp(&jwt(r#"{"exp":1100}"#), 1000), 100);
        assert_eq!(seconds_until_exp(&jwt(r#"{"exp":900}"#), 1000), 0);
        assert_eq!(
            seconds_until_exp(&jwt(r#"{"sub":"x"}"#), 1000),
            FALLBACK_EXPIRES_IN
        );
        assert_eq!(seconds_until_exp("not a jwt", 1000), FALLBACK_EXPIRES_IN);
    }

    #[test]
    fn a_launch_refuses_the_reserved_hop_state() {
        let hop = mcp_hop_state(Uuid::new_v4());
        assert!(!crate::api::amalgament::launch_state_allowed(&hop));
        assert!(crate::api::amalgament::launch_state_allowed(
            &crate::outbound::amalgament::random_token()
        ));
        assert!(!crate::api::amalgament::launch_state_allowed("short"));
    }

    #[test]
    fn the_consent_signature_matches_the_platform_and_covers_every_field() {
        use crate::outbound::amalgament::mcp_consent_signature;
        // Same vector as the platform's tests/launch-route.test.ts.
        let key = "k".repeat(32);
        let sig = mcp_consent_signature(
            &key,
            &"s".repeat(43),
            "0f0f0f0f-1111-4111-8111-222222222222",
            "Claude",
            "claude.ai",
        );
        assert_eq!(sig, MCP_CONSENT_VECTOR);
        for changed in [
            mcp_consent_signature(
                &key,
                &"t".repeat(43),
                "0f0f0f0f-1111-4111-8111-222222222222",
                "Claude",
                "claude.ai",
            ),
            mcp_consent_signature(
                &key,
                &"s".repeat(43),
                "0f0f0f0f-1111-4111-8111-222222222223",
                "Claude",
                "claude.ai",
            ),
            mcp_consent_signature(
                &key,
                &"s".repeat(43),
                "0f0f0f0f-1111-4111-8111-222222222222",
                "Claude!",
                "claude.ai",
            ),
            mcp_consent_signature(
                &key,
                &"s".repeat(43),
                "0f0f0f0f-1111-4111-8111-222222222222",
                "Claude",
                "evil.example",
            ),
        ] {
            assert_ne!(changed, sig);
        }
    }

    #[test]
    fn format_characters_are_stripped_from_a_client_name() {
        use crate::api::amalgament::display_name;
        assert_eq!(display_name("Cla\u{202E}ude\u{200B}"), "Claude");
        assert_eq!(display_name("\u{FEFF}Claude\u{2066}"), "Claude");
    }

    #[test]
    fn a_client_name_is_cut_for_display() {
        use crate::api::amalgament::display_name;
        assert_eq!(display_name("Claude"), "Claude");
        assert_eq!(display_name("  \u{0007}evil\nname  "), "evilname");
        assert_eq!(display_name(&"x".repeat(200)).len(), 60);
        assert_eq!(display_name("   "), "MCP client");
    }

    #[test]
    fn the_hop_state_cannot_collide_with_a_console_launch_state() {
        let session = Uuid::nil();
        let hop = mcp_hop_state(session);
        assert!(crate::outbound::amalgament::is_token_shaped(&hop));
        // Console states are 43 URL-safe base64 characters; the hop is 40 and
        // always carries the prefix.
        assert_eq!(hop.len(), 40);
        assert!(hop.starts_with("mcp-"));
        assert_eq!(crate::outbound::amalgament::random_token().len(), 43);
    }
}
