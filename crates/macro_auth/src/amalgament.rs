//! Accepting an identity issued by the Amalgament platform.
//!
//! The platform authenticates the person; Macro remains the authority on its
//! users, teams and resources. This module translates a signed assertion into
//! verified claims. It creates no user and grants no resource access.
//!
//! This verifier does not consume the single-use token or check revocation.
//! The caller must consume `jti` and check `epoch` with the platform before
//! mapping the claims onto a Macro actor.

use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// The audiences a product assertion may carry. Each product has its own, so a
/// token minted for one is never accepted by another.
pub const MACRO_AUDIENCE: &str = "urn:amalgament:product:macro";
/// The longest assertion lifetime accepted by this product, in seconds.
const MAX_ASSERTION_LIFETIME: i64 = 300;

/// A platform user, distinct from a Macro user identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlatformUserId(Uuid);

impl PlatformUserId {
    /// Construct a platform user identifier, rejecting the nil UUID.
    pub fn new(value: Uuid) -> Option<Self> {
        (!value.is_nil()).then_some(Self(value))
    }

    /// Return the verified platform user UUID.
    pub fn as_uuid(&self) -> Uuid {
        self.0
    }
}

/// A platform organization, distinct from a Macro team identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlatformOrgId(Uuid);

impl PlatformOrgId {
    /// Construct a platform organization identifier, rejecting the nil UUID.
    pub fn new(value: Uuid) -> Option<Self> {
        (!value.is_nil()).then_some(Self(value))
    }

    /// Return the verified platform organization UUID.
    pub fn as_uuid(&self) -> Uuid {
        self.0
    }
}

/// One use identifier whose shape matches the platform assertion contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssertionId(String);

impl AssertionId {
    /// Return the verified one-use identifier.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A platform organization role. Macro resource permissions remain separate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlatformRole {
    /// Organization owner.
    Owner,
    /// Organization administrator.
    Admin,
    /// Ordinary organization member.
    Member,
    /// Amalgament staff with support access: never an organization member,
    /// signed in through a seat of its own on the team (workspace admin).
    Support,
}

/// The claims the platform signs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AmalgamentClaims {
    /// The platform user id.
    pub sub: String,
    /// The organization the assertion is scoped to.
    pub org: String,
    /// The member's role at issue time.
    pub role: PlatformRole,
    /// The authorization epoch. A later epoch invalidates this token.
    pub epoch: i64,
    pub iss: String,
    pub aud: String,
    pub exp: i64,
    pub iat: i64,
    pub jti: String,
}

/// A verified, well-formed identity. Only produced from a valid signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedAmalgament {
    pub user_id: PlatformUserId,
    pub org_id: PlatformOrgId,
    pub role: PlatformRole,
    pub epoch: i64,
    pub jti: AssertionId,
}

#[derive(Debug, thiserror::Error)]
pub enum AmalgamentError {
    #[error("the assertion did not verify")]
    Invalid,
    #[error("the assertion contains malformed claims")]
    Malformed,
}

/// Verify an assertion against one decoding key and the configured issuer.
///
/// Kept free of I/O so it can be tested without a network: the caller fetches
/// the key set and passes the key it needs.
pub fn verify(
    token: &str,
    key: &DecodingKey,
    issuer: &str,
) -> Result<VerifiedAmalgament, AmalgamentError> {
    let mut validation = Validation::new(Algorithm::ES256);
    // The platform uses an exact five-minute lifetime; the JWT crate's
    // default 60-second leeway would extend a captured assertion's validity.
    validation.leeway = 0;
    validation.set_issuer(&[issuer]);
    validation.set_audience(&[MACRO_AUDIENCE]);
    validation.set_required_spec_claims(&["exp", "iat", "iss", "aud", "sub"]);

    let decoded = decode::<AmalgamentClaims>(token, key, &validation)
        .map_err(|_| AmalgamentError::Invalid)?;
    let claims = decoded.claims;

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| AmalgamentError::Invalid)?
        .as_secs() as i64;
    let user_id =
        PlatformUserId::new(Uuid::parse_str(&claims.sub).map_err(|_| AmalgamentError::Malformed)?)
            .ok_or(AmalgamentError::Malformed)?;
    let org_id =
        PlatformOrgId::new(Uuid::parse_str(&claims.org).map_err(|_| AmalgamentError::Malformed)?)
            .ok_or(AmalgamentError::Malformed)?;
    if !(16..=128).contains(&claims.jti.len())
        || !claims
            .jti
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        || claims.epoch < 1
        || claims.iat < 0
        || claims.iat > now
        || claims
            .exp
            .checked_sub(claims.iat)
            .is_none_or(|lifetime| lifetime <= 0 || lifetime > MAX_ASSERTION_LIFETIME)
    {
        return Err(AmalgamentError::Malformed);
    }

    Ok(VerifiedAmalgament {
        user_id,
        org_id,
        role: claims.role,
        epoch: claims.epoch,
        jti: AssertionId(claims.jti),
    })
}

#[cfg(test)]
#[path = "amalgament/test.rs"]
mod test;
