//! Which sandbox provider this deployment runs on.
//!
//! One value, `SANDBOX_PROVIDER`, names it. Unset keeps what the service did
//! before the value existed: local Docker when
//! `DEV_DANGEROUS_LOCAL_CONTAINERS` is on, Daytona otherwise. `daytona` and
//! `local` name those two outright and must agree with that flag. `agent37`
//! selects the third arm, which this module builds.
//!
//! Everything agent37 needs is checked here, at startup. A missing key,
//! template, deployment tag or egress address list stops the service; none of them has
//! a fallback.

use std::sync::Arc;

use agent_harness::domain::pending::PendingCommands;
use agent_harness::domain::sandbox_billing::SandboxBilling;
use agent_harness::outbound::agent37::{
    Agent37ContainerManager, Agent37Settings, RUNNER_SHAPES, RawAgent37Settings, RunnerProfile,
    WorkspaceArchives,
};
use agent_harness::outbound::containers::HarnessContainers;
use agent_harness::outbound::daytona::AnthropicApiKey;
use anyhow::Context;

use crate::config::Config;

#[cfg(test)]
mod test;

/// The value of `SANDBOX_PROVIDER`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SandboxProvider {
    /// Unset: the default the service had before the value existed.
    Unchanged,
    /// Daytona sandboxes.
    Daytona,
    /// Containers on the local Docker daemon.
    Local,
    /// agent37 instances.
    Agent37,
}

impl SandboxProvider {
    /// Read the setting. Anything but a known name is a startup error, so a
    /// typo cannot quietly select the default.
    pub(crate) fn from_setting(value: Option<&str>) -> anyhow::Result<Self> {
        match value.map(str::trim).filter(|value| !value.is_empty()) {
            None => Ok(Self::Unchanged),
            Some("daytona") => Ok(Self::Daytona),
            Some("local") => Ok(Self::Local),
            Some("agent37") => Ok(Self::Agent37),
            Some(other) => {
                anyhow::bail!("SANDBOX_PROVIDER must be daytona, local or agent37, got {other:?}")
            }
        }
    }
}

/// The agent37 provider, when `SANDBOX_PROVIDER` selects it.
///
/// `None` means the caller builds Daytona or local Docker exactly as before.
/// `model_access` is what Daytona and local sandboxes are given; an agent37
/// sandbox takes it only when it is the metered egress route.
///
/// `billing` charges sandbox time to session owners; it is set wherever AI is
/// prepaid (`sandbox_billing::from_config`), so every cost is on one bill.
pub(crate) fn agent37_containers(
    config: &Config,
    pending: &PendingCommands,
    model_access: &AnthropicApiKey,
    billing: Option<Arc<dyn SandboxBilling>>,
    archives: Arc<dyn WorkspaceArchives>,
) -> anyhow::Result<Option<HarnessContainers>> {
    if !selects_agent37(
        config.sandbox_provider.value(),
        config.dev_dangerous_local_containers,
    )? {
        return Ok(None);
    }
    let settings = Agent37Settings::from_raw(raw_agent37_settings(config))
        .context("SANDBOX_PROVIDER=agent37 is misconfigured")?;
    let mut manager = Agent37ContainerManager::new(&settings, pending.clone())
        .context("could not build the agent37 sandbox provider")?
        .with_model_access(model_access.clone())
        .with_archives(archives);
    let charged = billing.is_some();
    if let Some(billing) = billing {
        manager = manager.with_billing(billing);
    }
    tracing::info!(
        instance_type = %settings.instance_type(),
        egress_addresses = ?settings.allow_list().addresses(),
        sandbox_time_charged = charged,
        "sandbox provider: agent37; every sandbox is locked to the egress addresses"
    );
    Ok(Some(HarnessContainers::Agent37(manager)))
}

/// Minutes an idle runner is kept when `AGENT37_RUNNER_IDLE_MINUTES` is
/// unset (owner decision 2026-11-22: an open but abandoned chat stops
/// charging after a few minutes).
pub(crate) const DEFAULT_RUNNER_IDLE_MINUTES: u64 = 10;

/// The longest `AGENT37_RUNNER_IDLE_MINUTES` may be.
pub(crate) const MAX_RUNNER_IDLE_MINUTES: u64 = 30;

/// The opencode runners for the in-process agent's chats, or `None` unless
/// agent37 is the provider and `AGENT37_RUNNER_TEMPLATE` names the runner
/// image. Built from the same agent37 settings as the sandboxes (account,
/// egress lock, prices), with no warm pool, the configured idle timeout and
/// shape, and `billing`, so a runner's time is sandbox time on the owner's
/// credit bill. A bad idle or shape value stops startup.
pub(crate) fn agent37_runner(
    config: &Config,
    pending: &PendingCommands,
    model_access: &AnthropicApiKey,
    billing: Option<Arc<dyn SandboxBilling>>,
) -> anyhow::Result<Option<Agent37ContainerManager>> {
    let Some(template) = config
        .agent37_runner_template
        .value()
        .map(str::trim)
        .filter(|template| !template.is_empty())
    else {
        return Ok(None);
    };
    if !selects_agent37(
        config.sandbox_provider.value(),
        config.dev_dangerous_local_containers,
    )? {
        anyhow::bail!("AGENT37_RUNNER_TEMPLATE is set but SANDBOX_PROVIDER is not agent37");
    }
    // Runners and coding sandboxes share a deployment tag; an instance made
    // before the kind label is told apart by its template's name, so the two
    // must never share one (a runner sweep would delete coding sandboxes).
    let base = |name: &str| name.split('@').next().unwrap_or(name).trim().to_owned();
    if let Some(coding) = config.agent37_template.value()
        && base(coding) == base(template)
    {
        anyhow::bail!(
            "AGENT37_RUNNER_TEMPLATE and AGENT37_TEMPLATE must be different templates, not revisions of one"
        );
    }
    let idle = runner_idle_minutes(config.agent37_runner_idle_minutes.value())?;
    let profile = RunnerProfile::new(crate::opencode_runtime::runner_config_text);
    let profile = match config.agent37_runner_shape.value() {
        None => profile,
        Some(name) => profile.with_shape(name).ok_or_else(|| {
            let known: Vec<&str> = RUNNER_SHAPES.iter().map(|(name, _)| *name).collect();
            anyhow::anyhow!("AGENT37_RUNNER_SHAPE must be one of {known:?}")
        })?,
    };
    let settings = Agent37Settings::from_raw(raw_agent37_settings(config))
        .context("SANDBOX_PROVIDER=agent37 is misconfigured")?
        .for_runner(template)
        .context("AGENT37_RUNNER_TEMPLATE is not a template")?;
    let manager = Agent37ContainerManager::new(&settings, pending.clone())
        .context("could not build the agent37 runner provider")?
        .with_model_access(model_access.clone());
    let shape = profile.shape();
    // Runner first: with_billing starts the billing loop on a clone.
    let mut manager = manager.with_runner(profile, std::time::Duration::from_secs(idle * 60));
    let charged = billing.is_some();
    if let Some(billing) = billing {
        manager = manager.with_billing(billing);
    }
    tracing::info!(
        template,
        idle_minutes = idle,
        cpu = shape.cpu,
        memory_gb = shape.memory,
        runner_time_charged = charged,
        "opencode runners: chats on the ai-runtime flag run in one each"
    );
    Ok(Some(manager))
}

/// The egress site runners dial: `EXTERNAL_EGRESS_BASE_URL`, which must be
/// an https URL (the public egress site on the agent37 allow list), as for
/// a coding sandbox. Without it a runner could reach neither its tools nor
/// its models, so startup stops.
pub(crate) fn runner_egress_base_url(value: Option<&str>) -> anyhow::Result<String> {
    match value.map(str::trim).filter(|value| !value.is_empty()) {
        Some(url) if url.starts_with("https://") => Ok(url.trim_end_matches('/').to_owned()),
        _ => anyhow::bail!(
            "AGENT37_RUNNER_TEMPLATE needs EXTERNAL_EGRESS_BASE_URL, the https egress site runners dial"
        ),
    }
}

/// `AGENT37_RUNNER_IDLE_MINUTES`: unset is the default, else 1 to
/// [`MAX_RUNNER_IDLE_MINUTES`].
pub(crate) fn runner_idle_minutes(value: Option<&str>) -> anyhow::Result<u64> {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(DEFAULT_RUNNER_IDLE_MINUTES);
    };
    match value.parse::<u64>() {
        Ok(minutes) if (1..=MAX_RUNNER_IDLE_MINUTES).contains(&minutes) => Ok(minutes),
        _ => anyhow::bail!(
            "AGENT37_RUNNER_IDLE_MINUTES must be a whole number from 1 to {MAX_RUNNER_IDLE_MINUTES}"
        ),
    }
}

/// Whether `SANDBOX_PROVIDER` selects agent37. Unset, `daytona` or `local`
/// do not; a value that contradicts `DEV_DANGEROUS_LOCAL_CONTAINERS` (`local`
/// for the local flag) is a startup error.
pub(crate) fn selects_agent37(setting: Option<&str>, local: bool) -> anyhow::Result<bool> {
    match SandboxProvider::from_setting(setting)? {
        SandboxProvider::Unchanged => Ok(false),
        SandboxProvider::Daytona if local => anyhow::bail!(
            "SANDBOX_PROVIDER=daytona contradicts DEV_DANGEROUS_LOCAL_CONTAINERS, which selects local Docker"
        ),
        SandboxProvider::Local if !local => anyhow::bail!(
            "SANDBOX_PROVIDER=local needs DEV_DANGEROUS_LOCAL_CONTAINERS, which is only allowed when ENVIRONMENT=local"
        ),
        SandboxProvider::Daytona | SandboxProvider::Local => Ok(false),
        SandboxProvider::Agent37 => Ok(true),
    }
}

/// Refuse to start a provider whose sandbox time nobody is charged for
/// where AI is prepaid. Every cost there is on the credit bill, and only
/// agent37 time is metered: local Docker, or Daytona with a key (a Daytona
/// arm without one serves nothing), would run customers' sandboxes unpaid.
pub(crate) fn refuse_unbilled_sandboxes(
    prepaid: bool,
    agent37: bool,
    local: bool,
    daytona_armed: bool,
) -> anyhow::Result<()> {
    if !prepaid || agent37 {
        return Ok(());
    }
    if local {
        anyhow::bail!(
            "ENABLE_AI_USAGE_ENFORCEMENT=every_feature charges sandbox time only on agent37; \
             local Docker sandboxes would run unbilled"
        );
    }
    if daytona_armed {
        anyhow::bail!(
            "ENABLE_AI_USAGE_ENFORCEMENT=every_feature charges sandbox time only on agent37; \
             set SANDBOX_PROVIDER=agent37 or leave DAYTONA_API_KEY empty"
        );
    }
    Ok(())
}

/// The agent37 values as configuration holds them. The one place the
/// workspace key is read out of configuration.
fn raw_agent37_settings(config: &Config) -> RawAgent37Settings {
    let text = |value: Option<&str>| value.map(str::to_owned);
    RawAgent37Settings {
        api_key: text(config.agent37_api_key.value()),
        api_url: text(config.agent37_api_url.value()),
        sandbox_url: text(config.agent37_sandbox_url.value()),
        instance_url_template: text(config.agent37_instance_url_template.value()),
        template: text(config.agent37_template.value()),
        instance_type: text(config.agent37_instance_type.value()),
        region: text(config.agent37_region.value()),
        egress_addresses: text(config.agent37_egress_addresses.value()),
        deployment: text(config.agent37_deployment.value()),
        vcpu_minute_nanos: text(config.agent37_vcpu_minute_nanos.value()),
        memory_gb_minute_nanos: text(config.agent37_memory_gb_minute_nanos.value()),
        disk_gb_minute_nanos: text(config.agent37_disk_gb_minute_nanos.value()),
        sweep_max_deletes: text(config.agent37_sweep_max_deletes.value()),
        sweep_min_age_secs: text(config.agent37_sweep_min_age_secs.value()),
        stopped_disk_delete: text(config.agent37_stopped_disk_delete.value()),
        pool_running: text(config.agent37_pool_running.value()),
        pool_stopped: text(config.agent37_pool_stopped.value()),
    }
}
