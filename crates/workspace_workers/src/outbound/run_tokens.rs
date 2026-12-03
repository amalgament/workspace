//! Worker run tokens, signed with a key that exists only in this process.
//!
//! The key is random per process and never stored, so a run token is
//! refused by every other service and every other host: Macro's validators
//! accept kid `macro` (RS256, pinned issuer) or their own HS256 secret, and
//! this token has neither. A run's program reaches only its own host's
//! worker routes (its network allowlist is that one address), which verify
//! with the same key.

#[cfg(test)]
mod test;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use bot_id::BotId;

use crate::domain::run::models::{RunClaims, RunProgram};
use crate::domain::run::ports::{RunTokenError, RunTokens};

/// The key id every worker run token carries.
pub const RUN_TOKEN_KID: &str = "macro-worker-run";
/// The issuer every worker run token carries.
pub const RUN_TOKEN_ISSUER: &str = "macro-worker-run";

#[derive(Serialize, Deserialize)]
struct Claims {
    iss: String,
    exp: u64,
    iat: u64,
    sub: String,
    run_id: Uuid,
    worker_id: Uuid,
    version: i32,
    team_id: Option<Uuid>,
    /// Nobody is waiting on the run; old tokens never outlive their process.
    #[serde(default)]
    unattended: bool,
    /// The agent that asked for the run, if one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent: Option<BotId>,
    /// The routine whose run asked for it, if one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    routine_id: Option<Uuid>,
}

/// Run tokens under this process's own key.
pub struct ProcessRunTokens {
    encoding: EncodingKey,
    decoding: DecodingKey,
}

impl ProcessRunTokens {
    /// A fresh random key.
    pub fn new() -> Self {
        let secret: [u8; 32] = rand::random();
        Self {
            encoding: EncodingKey::from_secret(&secret),
            decoding: DecodingKey::from_secret(&secret),
        }
    }
}

impl Default for ProcessRunTokens {
    fn default() -> Self {
        Self::new()
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default()
}

impl RunTokens for ProcessRunTokens {
    fn mint(&self, claims: &RunClaims, lifetime: Duration) -> Result<String, rootcause::Report> {
        let issued = now();
        let mut header = Header::new(Algorithm::HS256);
        header.kid = Some(RUN_TOKEN_KID.to_owned());
        jsonwebtoken::encode(
            &header,
            &Claims {
                iss: RUN_TOKEN_ISSUER.to_owned(),
                exp: issued + lifetime.as_secs(),
                iat: issued,
                sub: claims.user.clone(),
                run_id: claims.run_id,
                worker_id: claims.worker_id,
                version: claims.version,
                team_id: claims.team_id,
                unattended: claims.unattended,
                agent: claims.program.agent,
                routine_id: claims.program.routine_id,
            },
            &self.encoding,
        )
        .map_err(|error| rootcause::report!("could not sign a worker run token: {error}"))
    }

    fn verify(&self, token: &str) -> Result<RunClaims, RunTokenError> {
        let header = jsonwebtoken::decode_header(token).map_err(|_| RunTokenError::Invalid)?;
        if header.kid.as_deref() != Some(RUN_TOKEN_KID) || header.alg != Algorithm::HS256 {
            return Err(RunTokenError::Invalid);
        }
        let mut validation = Validation::new(Algorithm::HS256);
        validation.set_issuer(&[RUN_TOKEN_ISSUER]);
        validation.set_required_spec_claims(&["exp", "iss", "sub"]);
        validation.leeway = 0;
        let claims = jsonwebtoken::decode::<Claims>(token, &self.decoding, &validation)
            .map_err(|error| match error.kind() {
                jsonwebtoken::errors::ErrorKind::ExpiredSignature => RunTokenError::Expired,
                _ => RunTokenError::Invalid,
            })?
            .claims;
        Ok(RunClaims {
            run_id: claims.run_id,
            worker_id: claims.worker_id,
            version: claims.version,
            team_id: claims.team_id,
            user: claims.sub,
            unattended: claims.unattended,
            program: RunProgram {
                agent: claims.agent,
                routine_id: claims.routine_id,
            },
        })
    }
}
