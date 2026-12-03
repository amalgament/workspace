//! Outbound adapters for the MCP OAuth broker.

/// Emailed sign-in codes through the authentication service.
pub mod email_sign_in;
/// FusionAuth-backed upstream OAuth provider.
pub mod fusionauth;
/// Sign-in through the Amalgament platform; refresh and revocation through FusionAuth.
pub mod platform;
/// Postgres-backed store for all broker state.
pub mod postgres;
/// Redis-backed store the broker used before Postgres; read during the cutover.
pub mod redis;
/// Postgres store of record that falls back to Redis during the cutover.
pub mod redis_cutover;
