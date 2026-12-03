//! Installing the process's Composio proxy from its environment.

use std::sync::Arc;

use macro_env::Environment;
use macro_env_var::maybe_env_var;
use remote_env_var::SecretManager;

use crate::{
    ComposioProxy, ComposioProxyConfig, DEFAULT_COMPOSIO_API_URL, UsageRecorder, install_composio,
};

maybe_env_var! {
    struct ComposioEnv {
        /// The Composio project API key: its Secrets Manager name in dev and
        /// prod, the key itself locally. Unset leaves Composio links unusable
        /// in this process (`TransportError::NotConfigured`).
        ComposioApiKeySecretName,
    }
}

/// Install the Composio proxy when `COMPOSIO_API_KEY_SECRET_NAME` is set,
/// counting every call with `usage`. Returns whether it was installed.
pub async fn install_composio_from_env(
    secrets: &impl SecretManager,
    environment: Environment,
    usage: Arc<dyn UsageRecorder>,
) -> anyhow::Result<bool> {
    let env = ComposioEnv::new();
    let Some(secret_name) = env
        .composio_api_key_secret_name
        .as_ref()
        .and_then(|value| value.value())
    else {
        tracing::info!("COMPOSIO_API_KEY_SECRET_NAME is unset; Composio mail links are off");
        return Ok(false);
    };
    let api_key = secrets
        .get_maybe_secret_value(environment, secret_name)
        .await
        .map_err(|error| anyhow::anyhow!("failed to load the Composio API key: {error:?}"))?;
    let proxy = ComposioProxy::new(ComposioProxyConfig {
        api_key: api_key.as_ref().to_owned(),
        api_url: DEFAULT_COMPOSIO_API_URL.to_owned(),
    })?
    .with_usage(usage);
    if install_composio(proxy).is_err() {
        anyhow::bail!("the Composio proxy was already installed");
    }
    Ok(true)
}
