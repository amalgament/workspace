//! Configuration for the notification service, loaded via the standard
//! `macro_config` pattern so it gets a `doppler_config` validation binary.
//!
//! Required env vars are declared here as typed fields. The `doppler_config`
//! binary loads this `Config` from Doppler for both the dev and prod
//! environments, surfacing any missing or mistyped values at CI time.

use anyhow::Context;
use database_env_vars::{DatabaseUrl, RedisUri};
use macro_auth::InternalApiKey;
use macro_env::Environment;
use macro_env_var::{env_var, env_vars, maybe_env_vars};

env_vars! {
    #[derive(Debug, Clone)]
    pub(crate) struct SenderBaseAddress;
    #[derive(Debug, Clone)]
    pub(crate) struct LastOnlineRedisUri;
    /// Comma-separated Kafka bootstrap servers for WebSocket notification delivery.
    #[derive(Debug, Clone)]
    pub(crate) struct KafkaBrokers;
}

maybe_env_vars! {
    /// SES configuration set that publishes email delivery events. Unset sends without one.
    #[derive(Debug, Clone)]
    pub(crate) struct SesConfigurationSet;
}

env_var!(
    #[derive(Debug, Clone)]
    pub(crate) struct UrlSigningHmac;
);

/// The configuration parameters for the application.
///
/// These are loaded from `APP_SECRETS_JSON` when present, otherwise from environment variables.
#[derive(macro_config::MacroConfig)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub struct Config {
    /// The connection URL for the Postgres database this application should use.
    pub(crate) database_url: DatabaseUrl,

    /// Internal API key.
    pub(crate) internal_api_key: InternalApiKey,

    /// Secret name/value for digest unsubscribe URL signing.
    pub(crate) url_signing_hmac: UrlSigningHmac,

    /// The port to listen for HTTP requests on.
    #[macro_config_default(8080)]
    pub(crate) port: usize,

    /// The environment we are in.
    #[macro_config_default(Environment::new_or_prod())]
    pub(crate) environment: Environment,

    /// Redis used by notification-service for digest batching, rate limiting, etc.
    pub(crate) redis_uri: RedisUri,

    /// Redis used by connection-gateway for last-online state.
    pub(crate) last_online_redis_uri: LastOnlineRedisUri,

    /// Comma-separated Kafka bootstrap servers for WebSocket notification delivery.
    pub(crate) kafka_brokers: KafkaBrokers,

    /// The SES configuration set every notification email is sent through, so delivery
    /// events are published per notification type. Optional: the set must exist in SES
    /// before this is configured, or sends fail.
    pub(crate) ses_configuration_set: SesConfigurationSet,
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        macro_config::ConfigLoader::load::<Config>()
            .context("failed to load notification service config")
    }
}
