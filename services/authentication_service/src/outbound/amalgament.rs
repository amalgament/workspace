//! Platform HTTP and MacroDB adapters for the explicit identity bridge.

mod agent_actions;
mod credits;
#[cfg(test)]
mod document_test;
pub mod expected_account;
mod first_arrival;
#[cfg(test)]
mod session_test;
mod support_access;
#[cfg(test)]
mod test;

use std::{sync::Arc, time::Duration};

use entity_access::domain::{
    models::{AccessError, AccessLevel, EntityType},
    ports::EntityAccessService,
};
use macro_auth::amalgament::{PlatformOrgId, PlatformRole, PlatformUserId};
use macro_user_id::{
    cowlike::CowLike,
    user_id::{MacroUserId, MacroUserIdStr},
};
use reqwest::{Client, StatusCode};
use serde::Deserialize;
use sqlx::PgPool;
use url::Url;
use uuid::Uuid;

pub use agent_actions::PgAgentActionLedger;
pub use credits::PgChargeBatches;
pub use first_arrival::{FusionAuthMacroAccounts, PgFirstArrivals};

use crate::domain::amalgament::{
    BridgeError, CurrentPlatformMember, LinkedTeamMember, PlatformMemberVerifier,
    TeamDocumentResources, TeamMemberLinks, first_arrival::VerifiedEmail,
};

/// A server-to-server client. The platform consumes the assertion's JTI and
/// checks its signature, audience and epoch before returning identity facts.
pub struct HttpPlatformMemberVerifier {
    client: Client,
    origin: Url,
    bridge_key: String,
    /// Recent "not staff" answers, by (platform user, organization); see
    /// `credits::NOT_STAFF_FOR`. Never a "staff" answer.
    pub(super) not_staff: std::sync::Arc<
        std::sync::Mutex<std::collections::HashMap<(uuid::Uuid, uuid::Uuid), std::time::Instant>>,
    >,
}

impl HttpPlatformMemberVerifier {
    /// Create a verifier for one pinned HTTPS platform origin.
    pub fn new(origin: &str, bridge_key: String) -> Result<Self, BridgeError> {
        let parsed = Url::parse(origin).map_err(|_| BridgeError::Unavailable)?;
        if parsed.scheme() != "https"
            || parsed.host_str().is_none()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.path() != "/"
            || parsed.query().is_some()
            || parsed.fragment().is_some()
            || bridge_key.len() < 32
        {
            return Err(BridgeError::Unavailable);
        }
        let client = Client::builder()
            .timeout(Duration::from_secs(5))
            // Bridge requests carry a product secret in a custom header.
            // Never forward it to a redirect target, even at the same host.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| BridgeError::Unavailable)?;
        Ok(Self {
            client,
            origin: parsed,
            bridge_key,
            not_staff: std::sync::Arc::default(),
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VerifiedResponse {
    user_id: Uuid,
    org_id: Uuid,
    role: PlatformRole,
    epoch: i64,
    /// Present only for a caller holding the bridge key, and only for a
    /// verified, enabled platform account.
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    org_name: Option<String>,
}

/// Header carrying the product secret the platform's bridge endpoints check.
const BRIDGE_KEY_HEADER: &str = "x-amalgament-bridge-key";

#[derive(Deserialize)]
struct EpochResponse {
    epoch: i64,
    role: PlatformRole,
}

impl PlatformMemberVerifier for HttpPlatformMemberVerifier {
    async fn verify_current(
        &self,
        assertion: &str,
        requested_org: Uuid,
    ) -> Result<Option<CurrentPlatformMember>, BridgeError> {
        let verify_url = self
            .origin
            .join("/api/v1/bridge/verify")
            .map_err(|_| BridgeError::Unavailable)?;
        let response = self
            .client
            .post(verify_url)
            // With the key the platform also reports the verified email and
            // organization name, which first arrival needs.
            .header(BRIDGE_KEY_HEADER, &self.bridge_key)
            .json(&serde_json::json!({
                "token": assertion,
                "product": "macro",
                "orgId": requested_org,
            }))
            .send()
            .await
            .map_err(|_| BridgeError::Unavailable)?;
        if matches!(
            response.status(),
            StatusCode::UNAUTHORIZED | StatusCode::NOT_FOUND
        ) {
            return Ok(None);
        }
        if !response.status().is_success() {
            return Err(BridgeError::Unavailable);
        }
        let verified: VerifiedResponse = response
            .json()
            .await
            .map_err(|_| BridgeError::Unavailable)?;
        if verified.org_id != requested_org || verified.epoch < 1 {
            return Ok(None);
        }
        let user_id = PlatformUserId::new(verified.user_id).ok_or(BridgeError::Unauthorized)?;
        let org_id = PlatformOrgId::new(verified.org_id).ok_or(BridgeError::Unauthorized)?;

        // The verify endpoint consumes the assertion, but current membership
        // is checked separately because a removed member must never map here.
        let epoch_url = self
            .origin
            .join("/api/v1/bridge/epochs")
            .map_err(|_| BridgeError::Unavailable)?;
        let response = self
            .client
            .post(epoch_url)
            .header(BRIDGE_KEY_HEADER, &self.bridge_key)
            .json(&serde_json::json!({
                "orgId": verified.org_id,
                "userId": verified.user_id,
            }))
            .send()
            .await
            .map_err(|_| BridgeError::Unavailable)?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !response.status().is_success() {
            return Err(BridgeError::Unavailable);
        }
        let current: EpochResponse = response
            .json()
            .await
            .map_err(|_| BridgeError::Unavailable)?;
        if current.epoch != verified.epoch || current.role != verified.role {
            return Ok(None);
        }
        Ok(Some(CurrentPlatformMember {
            user_id,
            org_id,
            role: current.role,
            email: verified.email.as_deref().and_then(VerifiedEmail::parse),
            org_name: verified.org_name,
        }))
    }

    async fn current_role(
        &self,
        platform_user: PlatformUserId,
        platform_org: PlatformOrgId,
    ) -> Result<Option<PlatformRole>, BridgeError> {
        self.epoch_role(platform_user, platform_org, None).await
    }

    async fn current_role_for_mcp(
        &self,
        platform_user: PlatformUserId,
        platform_org: PlatformOrgId,
        mcp_client: Uuid,
    ) -> Result<Option<PlatformRole>, BridgeError> {
        self.epoch_role(platform_user, platform_org, Some(mcp_client))
            .await
    }
}

impl HttpPlatformMemberVerifier {
    /// The epoch check behind `current_role`, naming the MCP client when an
    /// MCP refresh asks.
    async fn epoch_role(
        &self,
        platform_user: PlatformUserId,
        platform_org: PlatformOrgId,
        mcp_client: Option<Uuid>,
    ) -> Result<Option<PlatformRole>, BridgeError> {
        let epoch_url = self
            .origin
            .join("/api/v1/bridge/epochs")
            .map_err(|_| BridgeError::Unavailable)?;
        let mut body = serde_json::json!({
            "orgId": platform_org.as_uuid(),
            "userId": platform_user.as_uuid(),
        });
        if let Some(client) = mcp_client {
            body["mcpClientId"] = serde_json::json!(client);
        }
        let response = self
            .client
            .post(epoch_url)
            .header(BRIDGE_KEY_HEADER, &self.bridge_key)
            .json(&body)
            .send()
            .await
            .map_err(|_| BridgeError::Unavailable)?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !response.status().is_success() {
            return Err(BridgeError::Unavailable);
        }
        let current: EpochResponse = response
            .json()
            .await
            .map_err(|_| BridgeError::Unavailable)?;
        if current.epoch < 1 {
            return Ok(None);
        }
        Ok(Some(current.role))
    }
}

impl HttpPlatformMemberVerifier {
    /// The pinned platform origin, for sending a browser there.
    pub fn platform_origin(&self) -> &Url {
        &self.origin
    }

    /// Signs what the platform's MCP consent page shows, so it is the
    /// workspace's account of the waiting client and not the query's:
    /// base64url(HMAC-SHA256(bridge key, "amg-mcp-consent-v1\n" + state +
    /// "\n" + client + "\n" + name + "\n" + host)). The platform checks it
    /// with the same key (`BRIDGE_KEY`).
    pub fn sign_mcp_consent(&self, state: &str, client: &str, name: &str, host: &str) -> String {
        mcp_consent_signature(&self.bridge_key, state, client, name, host)
    }

    /// Whether the person still lets this MCP client act as them in the
    /// organization (the platform's Connected apps). Removing the app there
    /// ends the grant at its next refresh.
    pub async fn mcp_consent_current(
        &self,
        platform_user: PlatformUserId,
        platform_org: PlatformOrgId,
        client_id: Uuid,
    ) -> Result<bool, BridgeError> {
        let url = self
            .origin
            .join("/api/v1/bridge/mcp-consents/check")
            .map_err(|_| BridgeError::Unavailable)?;
        let response = self
            .client
            .post(url)
            .header(BRIDGE_KEY_HEADER, &self.bridge_key)
            .json(&serde_json::json!({
                "orgId": platform_org.as_uuid(),
                "userId": platform_user.as_uuid(),
                "clientId": client_id,
            }))
            .send()
            .await
            .map_err(|_| BridgeError::Unavailable)?;
        if !response.status().is_success() {
            return Err(BridgeError::Unavailable);
        }
        #[derive(Deserialize)]
        struct Answer {
            current: bool,
        }
        let answer: Answer = response
            .json()
            .await
            .map_err(|_| BridgeError::Unavailable)?;
        Ok(answer.current)
    }
}

/// See [`HttpPlatformMemberVerifier::sign_mcp_consent`].
pub fn mcp_consent_signature(
    key: &str,
    state: &str,
    client: &str,
    name: &str,
    host: &str,
) -> String {
    use base64::Engine;
    use hmac::{Hmac, Mac};
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(key.as_bytes()).expect("HMAC takes any key");
    mac.update(format!("amg-mcp-consent-v1\n{state}\n{client}\n{name}\n{host}").as_bytes());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
}

/// Reads explicit links and live Macro team membership in one query.
pub struct PgTeamMemberLinks {
    pool: PgPool,
}

impl PgTeamMemberLinks {
    /// Construct the mapping reader for MacroDB.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// The platform organization explicitly linked to a Macro team, if any.
    /// The caller has already proven the viewer belongs to `team_id`.
    pub async fn platform_org_of_team(&self, team_id: Uuid) -> Result<Option<Uuid>, BridgeError> {
        sqlx::query_scalar!(
            "SELECT platform_org_id FROM amalgament_team_link WHERE macro_team_id = $1",
            team_id,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)
    }
}

impl TeamMemberLinks for PgTeamMemberLinks {
    async fn platform_user_of(
        &self,
        macro_user: &MacroUserIdStr<'static>,
    ) -> Result<Option<PlatformUserId>, BridgeError> {
        let user = sqlx::query_scalar!(
            "SELECT platform_user_id FROM amalgament_user_link WHERE lower(macro_user_id) = lower($1)",
            macro_user.as_ref(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        user.map(|id| PlatformUserId::new(id).ok_or(BridgeError::Unavailable))
            .transpose()
    }

    async fn staff_cost_today(
        &self,
        platform_user: PlatformUserId,
        day: chrono::NaiveDate,
    ) -> Result<i64, BridgeError> {
        // AI recorded in usage over every account of this person (their own
        // links and their seats), plus outside actions and settled prepaid
        // AI kept by day. Held prepaid AI is not cost yet.
        let spent = sqlx::query_scalar!(
            r#"
            SELECT (
                amalgament_staff_usage_micros($1, $2)
                + COALESCE((
                    SELECT outside_micros + prepaid_ai_micros FROM amalgament_staff_cost_day
                    WHERE platform_user_id = $1 AND day = $2
                ), 0)
            )::bigint AS "spent!"
            "#,
            platform_user.as_uuid(),
            day,
        )
        .fetch_one(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        Ok(spent)
    }

    async fn take_staff_outside_cost(
        &self,
        platform_user: PlatformUserId,
        day: chrono::NaiveDate,
        micros: i64,
        cap_micros: i64,
    ) -> Result<bool, BridgeError> {
        sqlx::query!(
            r#"
            INSERT INTO amalgament_staff_cost_day (platform_user_id, day)
            VALUES ($1, $2)
            ON CONFLICT (platform_user_id, day) DO NOTHING
            "#,
            platform_user.as_uuid(),
            day,
        )
        .execute(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        // One conditional update: a concurrent taker (outside action or
        // prepaid AI hold) waits on the row and re-checks the cap against the
        // cost it committed, so the takers together never pass the cap. Held
        // prepaid AI counts here: it may still cost that much.
        let taken = sqlx::query_scalar!(
            r#"
            UPDATE amalgament_staff_cost_day AS d
            SET outside_micros = d.outside_micros + $3::BIGINT
            WHERE d.platform_user_id = $1 AND d.day = $2
              AND amalgament_staff_usage_micros($1, $2) + d.outside_micros
                  + d.prepaid_ai_micros + d.pending_ai_micros + $3::BIGINT <= $4::BIGINT
            RETURNING d.outside_micros
            "#,
            platform_user.as_uuid(),
            day,
            micros.max(0),
            cap_micros,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        Ok(taken.is_some())
    }

    async fn mark_staff_alerted(
        &self,
        platform_user: PlatformUserId,
        day: chrono::NaiveDate,
    ) -> Result<bool, BridgeError> {
        // Only the call that flips it gets a row back, so one alert a day.
        let flipped = sqlx::query_scalar!(
            r#"
            INSERT INTO amalgament_staff_cost_day AS d (platform_user_id, day, alerted)
            VALUES ($1, $2, TRUE)
            ON CONFLICT (platform_user_id, day) DO UPDATE SET alerted = TRUE
                WHERE NOT d.alerted
            RETURNING alerted
            "#,
            platform_user.as_uuid(),
            day,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        Ok(flipped.is_some())
    }

    async fn clear_staff_alerted(
        &self,
        platform_user: PlatformUserId,
        day: chrono::NaiveDate,
    ) -> Result<(), BridgeError> {
        sqlx::query!(
            r#"
            UPDATE amalgament_staff_cost_day SET alerted = FALSE
            WHERE platform_user_id = $1 AND day = $2
            "#,
            platform_user.as_uuid(),
            day,
        )
        .execute(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        Ok(())
    }

    async fn pending_usage(
        &self,
        platform_org: PlatformOrgId,
    ) -> Result<crate::domain::amalgament::credits::PendingUsage, BridgeError> {
        // Rows no batch holds (the charge worker's own selection), plus
        // batches the platform has not accepted yet.
        let row = sqlx::query!(
            r#"
            WITH unbatched AS (
                SELECT usage.total, usage.request_id, usage.feature,
                       usage.input_tokens + usage.cache_read_input_tokens
                           + usage.cache_write_input_tokens + usage.output_tokens AS tokens
                FROM ai_usage AS usage
                JOIN amalgament_user_link AS ul ON ul.macro_user_id = usage.user_id
                JOIN team_user AS tu ON tu.user_id = ul.macro_user_id
                JOIN amalgament_team_link AS tl ON tl.macro_team_id = tu.team_id
                WHERE tl.platform_org_id = $1
                  AND usage.count_usage = TRUE
                  AND usage.amalgament_charge_batch_id IS NULL
                  -- Listed staff's own usage is never billed to the
                  -- organization, so it never stands against its balance.
                  AND NOT usage.amalgament_unbilled
                  -- A prepaid message is already held on the platform; the
                  -- charge batches skip it, so it is not pending here either.
                  AND NOT EXISTS (
                      SELECT 1 FROM ai_platform_attempt_funding AS funded
                      WHERE funded.run_id = usage.request_id
                  )
                  -- Unpriced usage is held out of charges with its whole
                  -- chat message (close_batch). It still counts here, so
                  -- unpriced AI cannot run unchecked, but only for a day:
                  -- held longer it would grow the estimate until the org's
                  -- AI is refused. log_unpriced names it meanwhile.
                  AND NOT EXISTS (
                      SELECT 1 FROM ai_usage AS held
                      WHERE (held.id = usage.id
                             OR (usage.request_id IS NOT NULL AND held.request_id = usage.request_id))
                        AND held.total IS NULL
                        AND (held.input_tokens + held.output_tokens + held.cache_read_input_tokens
                                 + held.cache_write_input_tokens > 0
                             OR COALESCE(held.audio_seconds, 0) > 0)
                        AND held.created_at < NOW() - interval '24 hours'
                  )
            ), open_batches AS (
                SELECT id, cost_micros, writes, bulk_units, import_units, outside_calls,
                       outside_premium_calls
                FROM amalgament_ai_charge_batch
                WHERE platform_org_id = $1 AND charged_at IS NULL
            ), unbatched_actions AS (
                SELECT writes, bulk_units, import_units, outside_calls, outside_premium_calls
                FROM amalgament_agent_action
                WHERE platform_org_id = $1 AND amalgament_charge_batch_id IS NULL
                  -- An open action counts while its tool can still be running.
                  AND (settled_at IS NOT NULL OR created_at >= NOW() - interval '15 minutes')
            )
            SELECT
                ((SELECT COALESCE(SUM(CEIL(COALESCE(total, 0)::numeric * 1000000)), 0) FROM unbatched)
                 + (SELECT COALESCE(SUM(cost_micros), 0) FROM open_batches))::bigint AS "cost_micros!",
                ((SELECT COUNT(DISTINCT request_id) FROM unbatched WHERE feature = 'chat')
                 + (SELECT COUNT(DISTINCT usage.request_id)
                    FROM ai_usage AS usage
                    JOIN open_batches AS b ON b.id = usage.amalgament_charge_batch_id
                    WHERE usage.feature = 'chat'))::bigint AS "messages!",
                ((SELECT COALESCE(SUM(tokens), 0) FROM unbatched WHERE feature = 'chat')
                 + (SELECT COALESCE(SUM(usage.input_tokens + usage.cache_read_input_tokens
                                        + usage.cache_write_input_tokens + usage.output_tokens), 0)
                    FROM ai_usage AS usage
                    JOIN open_batches AS b ON b.id = usage.amalgament_charge_batch_id
                    WHERE usage.feature = 'chat'))::bigint AS "tokens!",
                ((SELECT COALESCE(SUM(writes), 0) FROM unbatched_actions)
                 + (SELECT COALESCE(SUM(writes), 0) FROM open_batches))::bigint AS "writes!",
                ((SELECT COALESCE(SUM(bulk_units), 0) FROM unbatched_actions)
                 + (SELECT COALESCE(SUM(bulk_units), 0) FROM open_batches))::bigint AS "bulk_units!",
                ((SELECT COALESCE(SUM(import_units), 0) FROM unbatched_actions)
                 + (SELECT COALESCE(SUM(import_units), 0) FROM open_batches))::bigint AS "import_units!",
                ((SELECT COALESCE(SUM(outside_calls), 0) FROM unbatched_actions)
                 + (SELECT COALESCE(SUM(outside_calls), 0) FROM open_batches))::bigint AS "outside_calls!",
                ((SELECT COALESCE(SUM(outside_premium_calls), 0) FROM unbatched_actions)
                 + (SELECT COALESCE(SUM(outside_premium_calls), 0) FROM open_batches))::bigint AS "outside_premium_calls!"
            "#,
            platform_org.as_uuid(),
        )
        .fetch_one(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        Ok(crate::domain::amalgament::credits::PendingUsage {
            cost_micros: row.cost_micros,
            messages: row.messages,
            tokens: row.tokens,
            actions: crate::domain::amalgament::credits::ActionUnits {
                writes: row.writes,
                bulk_units: row.bulk_units,
                import_units: row.import_units,
                outside_calls: row.outside_calls,
                outside_premium_calls: row.outside_premium_calls,
            },
        })
    }

    async fn linked_member(
        &self,
        platform_user: PlatformUserId,
        platform_org: PlatformOrgId,
    ) -> Result<Option<LinkedTeamMember>, BridgeError> {
        // A member's link, or else a support seat for this (user, org). A
        // seat reports the support role only while it is a team admin.
        let row = sqlx::query!(
            r#"
            SELECT u.id AS "macro_user_id!", t.id AS "team_id!", t.name AS "team_name!",
                   tu.team_role::text AS role, FALSE AS "seat!"
            FROM amalgament_user_link AS ul
            JOIN "User" AS u ON u.id = ul.macro_user_id
            JOIN amalgament_team_link AS tl ON tl.platform_org_id = $2
            JOIN team AS t ON t.id = tl.macro_team_id
            JOIN team_user AS tu ON tu.team_id = t.id AND tu.user_id = u.id
            WHERE ul.platform_user_id = $1
            UNION ALL
            SELECT u.id, t.id, t.name, tu.team_role::text, TRUE
            FROM amalgament_staff_seat AS seat
            JOIN "User" AS u ON u.id = seat.macro_user_id
            JOIN amalgament_team_link AS tl ON tl.platform_org_id = seat.platform_org_id
            JOIN team AS t ON t.id = tl.macro_team_id
            JOIN team_user AS tu ON tu.team_id = t.id AND tu.user_id = u.id
            WHERE seat.platform_user_id = $1 AND seat.platform_org_id = $2
            ORDER BY 5
            LIMIT 1
            "#,
            platform_user.as_uuid(),
            platform_org.as_uuid(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        let Some(row) = row else { return Ok(None) };
        let macro_user_id = MacroUserIdStr::parse_from_str(&row.macro_user_id)
            .map(CowLike::into_owned)
            .map_err(|_| BridgeError::Unavailable)?;
        let role = match (row.seat, row.role.as_deref()) {
            (true, Some("admin")) => PlatformRole::Support,
            // A seat moved to any other role no longer matches support.
            (true, Some("owner")) => PlatformRole::Owner,
            (true, Some("member")) => PlatformRole::Member,
            (false, Some("owner")) => PlatformRole::Owner,
            (false, Some("admin")) => PlatformRole::Admin,
            (false, Some("member")) => PlatformRole::Member,
            _ => return Err(BridgeError::Unavailable),
        };
        Ok(Some(LinkedTeamMember {
            macro_user_id,
            team_id: row.team_id,
            team_name: row.team_name,
            role,
        }))
    }

    async fn is_support_seat(
        &self,
        macro_user: &MacroUserIdStr<'static>,
    ) -> Result<bool, BridgeError> {
        let seat = sqlx::query_scalar!(
            r#"SELECT 1 AS "one!" FROM amalgament_staff_seat WHERE lower(macro_user_id) = lower($1)"#,
            macro_user.as_ref(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        Ok(seat.is_some())
    }

    async fn platform_identity_of(
        &self,
        macro_user: &MacroUserIdStr<'static>,
    ) -> Result<Option<(PlatformUserId, PlatformOrgId)>, BridgeError> {
        // The organization is the one whose linked team this user belongs to.
        // MacroDB allows one team per user, so there is at most one row.
        let row = sqlx::query!(
            r#"
            SELECT ul.platform_user_id AS "platform_user_id!", tl.platform_org_id AS "platform_org_id!"
            FROM amalgament_user_link AS ul
            JOIN team_user AS tu ON tu.user_id = ul.macro_user_id
            JOIN amalgament_team_link AS tl ON tl.macro_team_id = tu.team_id
            WHERE lower(ul.macro_user_id) = lower($1)
            UNION ALL
            -- A support seat names its organization; it must still be on that team.
            SELECT seat.platform_user_id, seat.platform_org_id
            FROM amalgament_staff_seat AS seat
            JOIN amalgament_team_link AS tl ON tl.platform_org_id = seat.platform_org_id
            JOIN team_user AS tu ON tu.user_id = seat.macro_user_id AND tu.team_id = tl.macro_team_id
            WHERE lower(seat.macro_user_id) = lower($1)
            LIMIT 1
            "#,
            macro_user.as_ref(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        let Some(row) = row else {
            // Linked to the platform but not on a linked team: still governed,
            // so report the user without an organization the caller can reach.
            let linked = sqlx::query_scalar!(
                r#"SELECT 1 AS "one!" FROM amalgament_user_link WHERE lower(macro_user_id) = lower($1)
                   UNION ALL SELECT 1 FROM amalgament_staff_seat WHERE lower(macro_user_id) = lower($1)
                   LIMIT 1"#,
                macro_user.as_ref(),
            )
            .fetch_optional(&self.pool)
            .await
            .map_err(|_| BridgeError::Unavailable)?;
            return if linked.is_some() {
                Err(BridgeError::NotFound)
            } else {
                Ok(None)
            };
        };
        let user = PlatformUserId::new(row.platform_user_id).ok_or(BridgeError::Unavailable)?;
        let org = PlatformOrgId::new(row.platform_org_id).ok_or(BridgeError::Unavailable)?;
        Ok(Some((user, org)))
    }
}

/// Reuses Macro's existing entity-access decisions and reads scoped metadata.
pub struct PgTeamDocumentResources<A> {
    pool: PgPool,
    access: Arc<A>,
}

impl<A> PgTeamDocumentResources<A> {
    pub fn new(pool: PgPool, access: Arc<A>) -> Self {
        Self { pool, access }
    }
}

impl<A: EntityAccessService> TeamDocumentResources for PgTeamDocumentResources<A> {
    async fn can_view(
        &self,
        actor: &MacroUserIdStr<'static>,
        document: Uuid,
    ) -> Result<bool, BridgeError> {
        let user = MacroUserId::parse_from_str(&actor.to_string().to_lowercase())
            .map_err(|_| BridgeError::Unavailable)?
            .into_owned()
            .lowercase();
        match self
            .access
            .check_access(
                Some(&user),
                &document.to_string(),
                EntityType::Document,
                AccessLevel::View,
            )
            .await
        {
            Ok(_) => Ok(true),
            Err(AccessError::Unavailable(_) | AccessError::Internal(_)) => {
                Err(BridgeError::Unavailable)
            }
            Err(
                AccessError::Unauthorized
                | AccessError::UnauthorizedWithMessage(_)
                | AccessError::NotFound(_)
                | AccessError::BadRequest(_),
            ) => Ok(false),
        }
    }

    async fn team_document_name(
        &self,
        team: Uuid,
        document: Uuid,
    ) -> Result<Option<String>, BridgeError> {
        let row = sqlx::query!(
            r#"SELECT name FROM "Document" WHERE id = $1 AND owner = $2 AND "deletedAt" IS NULL"#,
            document.to_string(),
            team.to_string(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        Ok(row.map(|row| row.name))
    }
}

/// One-time launch codes for the browser handoff, bound to the launch state
/// the starting browser holds. Only SHA-256 hashes are stored.
pub struct PgLaunchCodes {
    pool: PgPool,
}

/// What a redeemed code names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedeemedLaunch {
    pub macro_user_id: String,
    pub platform_user_id: Uuid,
    pub platform_org_id: Uuid,
}

/// The MCP client an authorization is waiting on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingMcpClient {
    pub client_id: String,
    pub client_name: String,
    pub redirect_uri: String,
}

/// Seconds a launch code stays redeemable.
pub const LAUNCH_CODE_TTL_SECONDS: i64 = 60;

/// True for a value shaped like a launch code or state: 16 to 64 URL-safe characters.
pub fn is_token_shaped(value: &str) -> bool {
    (16..=64).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// A random URL-safe token, 32 bytes of entropy.
pub fn random_token() -> String {
    use base64::Engine;
    use rand::RngCore;
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn sha256_hex(value: &str) -> String {
    use sha2::{Digest, Sha256};
    hex_lower(&Sha256::digest(value.as_bytes()))
}

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Which handoff a launch code belongs to (`amalgament_launch_purpose`). A code
/// redeems only for the purpose it was minted for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchPurpose {
    /// The console's browser session (`/amalgament/launch`, `/amalgament/session`).
    Console,
    /// An MCP client's sign-in (`/amalgament/mcp/*` and the broker's redemption).
    Mcp,
}

impl LaunchPurpose {
    fn as_str(self) -> &'static str {
        match self {
            LaunchPurpose::Console => "console",
            LaunchPurpose::Mcp => "mcp",
        }
    }
}

impl PgLaunchCodes {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Mint a code for a linked member, bound to the starting browser's state
    /// and to one purpose.
    pub async fn create(
        &self,
        purpose: LaunchPurpose,
        state: &str,
        macro_user_id: &str,
        platform_user_id: Uuid,
        platform_org_id: Uuid,
    ) -> Result<String, BridgeError> {
        if !is_token_shaped(state) {
            return Err(BridgeError::Unauthorized);
        }
        let code = random_token();
        sqlx::query!(
            r#"DELETE FROM amalgament_launch_code WHERE expires_at < NOW() - INTERVAL '1 hour'"#
        )
        .execute(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        sqlx::query!(
            r#"
            INSERT INTO amalgament_launch_code
                (code_hash, state_hash, platform_user_id, platform_org_id, macro_user_id, expires_at, purpose)
            VALUES ($1, $2, $3, $4, $5, NOW() + make_interval(secs => $6), $7::text::amalgament_launch_purpose)
            "#,
            sha256_hex(&code),
            sha256_hex(state),
            platform_user_id,
            platform_org_id,
            macro_user_id,
            LAUNCH_CODE_TTL_SECONDS as f64,
            purpose.as_str(),
        )
        .execute(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        Ok(code)
    }

    /// Redeem a code once, only with the state and for the purpose it was
    /// minted for. The conditional update makes concurrent redemptions safe.
    pub async fn consume(
        &self,
        purpose: LaunchPurpose,
        code: &str,
        state: &str,
    ) -> Result<Option<RedeemedLaunch>, BridgeError> {
        if !is_token_shaped(code) || !is_token_shaped(state) {
            return Ok(None);
        }
        let row = sqlx::query!(
            r#"
            UPDATE amalgament_launch_code
            SET consumed_at = NOW()
            WHERE code_hash = $1 AND state_hash = $2
              AND purpose = $3::text::amalgament_launch_purpose
              AND consumed_at IS NULL AND expires_at > NOW()
            RETURNING macro_user_id, platform_user_id, platform_org_id
            "#,
            sha256_hex(code),
            sha256_hex(state),
            purpose.as_str(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        Ok(row.map(|row| RedeemedLaunch {
            macro_user_id: row.macro_user_id,
            platform_user_id: row.platform_user_id,
            platform_org_id: row.platform_org_id,
        }))
    }

    /// The MCP client waiting on a broker session, from the broker's own
    /// tables in MacroDB (`mcp_auth_proxy`): its id, name and the redirect URI
    /// the code will go to. `None` when the session is unknown or expired.
    pub async fn pending_mcp_client(
        &self,
        session: Uuid,
    ) -> Result<Option<PendingMcpClient>, BridgeError> {
        let row = sqlx::query!(
            r#"
            SELECT c.client_id, c.client_name, p.client_redirect_uri
            FROM mcp_oauth_pending_authorizations AS p
            JOIN mcp_oauth_clients AS c ON c.client_id = p.client_id
            WHERE p.session_id = $1 AND p.expires_at > NOW() AND c.expires_at > NOW()
            "#,
            session.to_string(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        Ok(row.map(|row| PendingMcpClient {
            client_id: row.client_id,
            client_name: row.client_name,
            redirect_uri: row.client_redirect_uri,
        }))
    }

    /// The sign-in address of a Macro user, for the identity provider.
    pub async fn email_of(&self, macro_user_id: &str) -> Result<Option<String>, BridgeError> {
        sqlx::query_scalar!(r#"SELECT email FROM "User" WHERE id = $1"#, macro_user_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|_| BridgeError::Unavailable)
    }
}
