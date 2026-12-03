//! Settings and validated values for the agent37 provider.
//!
//! Everything here is checked once, at startup. A value that would weaken the
//! network lock or send the workspace key somewhere else is a startup error,
//! never a default.

use std::collections::BTreeSet;
use std::fmt;
use std::net::Ipv4Addr;
use std::time::Duration;

use serde::Serialize;

use super::metering::Agent37Prices;
use crate::domain::sandbox_billing::StoppedDiskMode;

#[cfg(test)]
mod test;

/// What a secret prints as.
pub(super) const REDACTED: &str = "[redacted]";

const DEFAULT_API_URL: &str = "https://api.agent37.com/v1";
const DEFAULT_SANDBOX_URL: &str = "https://sandbox.agent37.app";
const DEFAULT_INSTANCE_URL_TEMPLATE: &str = "https://{id}-{port}.agent37.app";
const DEFAULT_REGION: &str = "us";
const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_SWEEP_MAX_DELETES: u32 = 20;
const DEFAULT_SWEEP_MIN_AGE: Duration = Duration::from_secs(10 * 60);

const ID_PLACEHOLDER: &str = "{id}";
const PORT_PLACEHOLDER: &str = "{port}";
const SAMPLE_INSTANCE_ID: &str = "aaaaaaaaaa";
const SAMPLE_PORT: &str = "8700";

/// agent37's own domains. The key may go to these and nowhere else.
const PROVIDER_DOMAINS: [&str; 2] = ["agent37.com", "agent37.app"];

const MAX_ALLOW_ENTRIES: usize = 100;
const MAX_INSTANCE_ID_LENGTH: usize = 32;
const MAX_DEPLOYMENT_TAG_LENGTH: usize = 64;

/// A startup setting for the agent37 provider that is missing or unsafe.
///
/// No variant carries the workspace key.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Agent37ConfigError {
    /// `AGENT37_API_KEY` is unset or blank.
    #[error("AGENT37_API_KEY is required when the sandbox provider is agent37")]
    MissingApiKey,
    /// `AGENT37_API_KEY` holds characters a header cannot carry.
    #[error("AGENT37_API_KEY is not a valid header value")]
    InvalidApiKey,
    /// `AGENT37_TEMPLATE` is unset or blank.
    #[error("AGENT37_TEMPLATE is required when the sandbox provider is agent37")]
    MissingTemplate,
    /// `AGENT37_DEPLOYMENT` is unset, blank, or not a plain tag.
    #[error(
        "AGENT37_DEPLOYMENT must be 1 to 64 characters of a-z, 0-9, '-', '_' or '.', got {0:?}"
    )]
    InvalidDeployment(String),
    /// `AGENT37_EGRESS_ADDRESSES` is unset or names nothing.
    #[error(
        "AGENT37_EGRESS_ADDRESSES is required: an agent37 sandbox is never created without an address-only allow list"
    )]
    EmptyEgressAddresses,
    /// `AGENT37_EGRESS_ADDRESSES` holds more entries than agent37 accepts.
    #[error("AGENT37_EGRESS_ADDRESSES has {0} entries; agent37 accepts at most 100")]
    TooManyEgressAddresses(usize),
    /// An entry is not a literal IPv4 address: a name, a range, a port or an
    /// IPv6 address. A name would turn DNS back on inside the sandbox.
    #[error("AGENT37_EGRESS_ADDRESSES entry {0:?} is not a literal IPv4 address")]
    InvalidEgressAddress(String),
    /// An entry is an address agent37 never lets a sandbox reach.
    #[error("AGENT37_EGRESS_ADDRESSES entry {0:?} is not a public address")]
    UnreachableEgressAddress(String),
    /// `AGENT37_INSTANCE_TYPE` is not one of agent37's types.
    #[error("AGENT37_INSTANCE_TYPE must be default, vm or performance, got {0:?}")]
    InvalidInstanceType(String),
    /// A URL setting does not parse.
    #[error("{setting} is not a valid URL")]
    InvalidUrl {
        /// The setting that held the URL.
        setting: &'static str,
    },
    /// A URL setting would send the workspace key in the clear.
    #[error("{setting} must use https")]
    InsecureUrl {
        /// The setting that held the URL.
        setting: &'static str,
    },
    /// A URL setting points the workspace key at a host that is not agent37.
    #[error("{setting} must point at an agent37 host; the workspace key is sent nowhere else")]
    KeyHostNotAllowed {
        /// The setting that held the URL.
        setting: &'static str,
    },
    /// `AGENT37_INSTANCE_URL_TEMPLATE` lacks `{id}` or `{port}`.
    #[error("AGENT37_INSTANCE_URL_TEMPLATE must contain {{id}} and {{port}}")]
    InstanceUrlTemplatePlaceholders,
    /// A numeric setting does not parse.
    #[error("{setting} must be a whole number")]
    InvalidNumber {
        /// The setting that held the number.
        setting: &'static str,
    },
    /// A switch setting is not `true` or `false`.
    #[error("{setting} must be true or false")]
    InvalidSwitch {
        /// The setting that held the switch.
        setting: &'static str,
    },
}

/// The agent37 workspace key.
///
/// One key creates, deletes, runs commands as root and spends, so it never
/// prints: `Debug` is redacted and there is no `Display` or `Serialize`. Only
/// the client reads it, to stamp a request to an agent37 host.
#[derive(Clone)]
pub struct Agent37ApiKey(String);

impl Agent37ApiKey {
    /// Wrap the workspace key, refusing a blank or header-unsafe one.
    pub fn new(value: &str) -> Result<Self, Agent37ConfigError> {
        let value = value.trim();
        if value.is_empty() {
            return Err(Agent37ConfigError::MissingApiKey);
        }
        if !value.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err(Agent37ConfigError::InvalidApiKey);
        }
        Ok(Self(value.to_owned()))
    }

    pub(super) fn expose(&self) -> &str {
        &self.0
    }

    /// `text` with every copy of the key replaced, for anything that may be
    /// logged or returned in an error.
    pub(super) fn redact(&self, text: &str) -> String {
        text.replace(&self.0, REDACTED)
    }

    /// Whether `text` holds the key.
    pub(super) fn appears_in(&self, text: &str) -> bool {
        text.contains(&self.0)
    }
}

impl fmt::Debug for Agent37ApiKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Agent37ApiKey({REDACTED})")
    }
}

/// An agent37 instance id.
///
/// Checked to be lowercase letters and digits, because it is spliced into the
/// host name the workspace key is sent to.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct InstanceId(String);

impl InstanceId {
    /// Wrap an id from an agent37 response, or `None` if it is not one.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        let plain = !value.is_empty()
            && value.len() <= MAX_INSTANCE_ID_LENGTH
            && value
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
        plain.then(|| Self(value.to_owned()))
    }

    /// The id as agent37 wrote it.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for InstanceId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// A registered agent37 template, such as `amalgament-agent@3`.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct TemplateRef(String);

impl TemplateRef {
    /// Wrap a template name, refusing a blank one.
    pub fn new(value: &str) -> Result<Self, Agent37ConfigError> {
        let value = value.trim();
        if value.is_empty() {
            return Err(Agent37ConfigError::MissingTemplate);
        }
        Ok(Self(value.to_owned()))
    }

    /// The template name as configured.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Which kind of agent37 instance sandboxes run on.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, strum::Display, strum::EnumString,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum InstanceType {
    /// agent37's `default` type: a container on a kernel shared with others.
    #[serde(rename = "default")]
    #[strum(serialize = "default")]
    Shared,
    /// A virtual machine with its own kernel. What we use unless told
    /// otherwise.
    #[default]
    Vm,
    /// A virtual machine whose cores are held for it alone.
    Performance,
}

/// The agent37 region instances are created in.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct Region(String);

/// Marks the instances one deployment created.
///
/// One workspace key can serve several deployments. The sweeper deletes
/// instances whose session is gone, and a session from another deployment
/// always looks gone, so every instance carries this tag and the sweeper
/// leaves any instance with a different one alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeploymentTag(String);

impl DeploymentTag {
    /// Wrap a deployment tag, refusing anything but a short plain word.
    pub fn new(value: &str) -> Result<Self, Agent37ConfigError> {
        let value = value.trim();
        let plain = !value.is_empty()
            && value.len() <= MAX_DEPLOYMENT_TAG_LENGTH
            && value.bytes().all(|byte| {
                byte.is_ascii_lowercase()
                    || byte.is_ascii_digit()
                    || matches!(byte, b'-' | b'_' | b'.')
            });
        if !plain {
            return Err(Agent37ConfigError::InvalidDeployment(value.to_owned()));
        }
        Ok(Self(value.to_owned()))
    }

    /// The tag as written into instance metadata.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The egress host's addresses: the only places a sandbox may reach. Never
/// empty, and never a name.
///
/// Addresses only, because a domain on an agent37 allow list turns on name
/// lookups inside the sandbox, and a live check found those lookups reach
/// outside name servers and that public resolvers answer on port 53. With
/// only addresses on the list, names do not resolve at all; the sandbox finds
/// the egress host through a hosts-file entry the adapter writes at boot.
///
/// An address entry opens every port on that address, so each must belong
/// to a host that serves egress alone, with nothing else listening.
///
/// This is the only value a create request's network policy can be built
/// from, and it cannot be built without at least one address, so there is no
/// way to ask agent37 for an open sandbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EgressAddresses(Vec<Ipv4Addr>);

impl EgressAddresses {
    /// Read a comma or whitespace separated list of literal IPv4 addresses.
    ///
    /// A name, a range, a port, an IPv6 address, or an address a sandbox can
    /// never reach (private, loopback, link-local, multicast, broadcast,
    /// unspecified) is refused. Entries are sorted and deduplicated, so the
    /// list can be compared with what agent37 says it stored.
    pub fn parse(raw: &str) -> Result<Self, Agent37ConfigError> {
        let mut addresses = BTreeSet::new();
        for entry in raw.split(|character: char| character == ',' || character.is_whitespace()) {
            if entry.is_empty() {
                continue;
            }
            addresses.insert(egress_address(entry)?);
        }
        if addresses.is_empty() {
            return Err(Agent37ConfigError::EmptyEgressAddresses);
        }
        if addresses.len() > MAX_ALLOW_ENTRIES {
            return Err(Agent37ConfigError::TooManyEgressAddresses(addresses.len()));
        }
        Ok(Self(addresses.into_iter().collect()))
    }

    /// The addresses, sorted.
    #[must_use]
    pub fn addresses(&self) -> &[Ipv4Addr] {
        &self.0
    }

    /// Whether `address` is one of the egress addresses.
    #[must_use]
    pub fn contains(&self, address: Ipv4Addr) -> bool {
        self.0.contains(&address)
    }
}

fn egress_address(entry: &str) -> Result<Ipv4Addr, Agent37ConfigError> {
    let address = entry
        .parse::<Ipv4Addr>()
        .map_err(|_| Agent37ConfigError::InvalidEgressAddress(entry.to_owned()))?;
    let unreachable = address.is_private()
        || address.is_loopback()
        || address.is_link_local()
        || address.is_multicast()
        || address.is_broadcast()
        || address.is_unspecified();
    if unreachable {
        return Err(Agent37ConfigError::UnreachableEgressAddress(
            entry.to_owned(),
        ));
    }
    Ok(address)
}

fn is_provider_host(host: &str) -> bool {
    PROVIDER_DOMAINS
        .iter()
        .any(|domain| host == *domain || host.ends_with(&format!(".{domain}")))
}

/// Bounds on one sweep, so a bad answer about which sessions exist cannot
/// delete a whole fleet at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SweepLimits {
    /// The most instances one sweep deletes.
    pub max_deletes: u32,
    /// How old an instance must be before a sweep may delete it.
    pub min_age: Duration,
}

/// The agent37 settings as configuration holds them: text, each optional.
///
/// [`Agent37Settings::from_raw`] turns this into checked settings or a startup
/// error. It has no `Debug`, because it holds the workspace key as plain text.
#[derive(Default)]
pub struct RawAgent37Settings {
    /// `AGENT37_API_KEY`. Required.
    pub api_key: Option<String>,
    /// `AGENT37_API_URL`. Defaults to agent37's control API.
    pub api_url: Option<String>,
    /// `AGENT37_SANDBOX_URL`. Defaults to agent37's exec host.
    pub sandbox_url: Option<String>,
    /// `AGENT37_INSTANCE_URL_TEMPLATE`, with `{id}` and `{port}`.
    pub instance_url_template: Option<String>,
    /// `AGENT37_TEMPLATE`, the registered template to boot. Required.
    pub template: Option<String>,
    /// `AGENT37_INSTANCE_TYPE`. Defaults to `vm`.
    pub instance_type: Option<String>,
    /// `AGENT37_REGION`. Defaults to `us`.
    pub region: Option<String>,
    /// `AGENT37_EGRESS_ADDRESSES`: the egress host's IPv4 addresses.
    /// Required and never empty. Each must be dedicated to egress, because
    /// an address entry opens every port on it.
    pub egress_addresses: Option<String>,
    /// `AGENT37_DEPLOYMENT`. Required.
    pub deployment: Option<String>,
    /// `AGENT37_VCPU_MINUTE_NANOS`. Defaults to the list price for the type.
    pub vcpu_minute_nanos: Option<String>,
    /// `AGENT37_MEMORY_GB_MINUTE_NANOS`. Defaults to the list price.
    pub memory_gb_minute_nanos: Option<String>,
    /// `AGENT37_DISK_GB_MINUTE_NANOS`. Defaults to the list price.
    pub disk_gb_minute_nanos: Option<String>,
    /// `AGENT37_SWEEP_MAX_DELETES`. Defaults to 20.
    pub sweep_max_deletes: Option<String>,
    /// `AGENT37_SWEEP_MIN_AGE_SECS`. Defaults to 600.
    pub sweep_min_age_secs: Option<String>,
    /// `AGENT37_STOPPED_DISK_DELETE`: whether the stopped-disk sweep deletes
    /// (`true`, the default, owner decision 2026-11-19) or only alerts
    /// (`false`, the fallback).
    pub stopped_disk_delete: Option<String>,
    /// `AGENT37_POOL_RUNNING`: ready instances kept running for new coder
    /// sessions. Unset is 0.
    pub pool_running: Option<String>,
    /// `AGENT37_POOL_STOPPED`: ready instances kept stopped (disk billing
    /// only) for new coder sessions. Unset is 0.
    pub pool_stopped: Option<String>,
}

/// How many ready instances the warm pool keeps, by state. Both zero turns
/// the pool off. Their time is platform cost, never on a customer's bill: a
/// session's stretch starts only when it claims one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PoolDepth {
    /// Kept running.
    pub running: u8,
    /// Kept stopped.
    pub stopped: u8,
}

impl PoolDepth {
    /// Whether the pool keeps nothing.
    #[must_use]
    pub fn is_off(self) -> bool {
        self.running == 0 && self.stopped == 0
    }
}

/// The most instances the pool may keep in each state, so a typo cannot
/// start a fleet.
pub const MAX_POOL_DEPTH: u8 = 10;

/// Checked settings for agent37-backed containers.
#[derive(Debug, Clone)]
pub struct Agent37Settings {
    pub(super) api_url: String,
    pub(super) sandbox_url: String,
    pub(super) instance_url_template: String,
    pub(super) api_key: Agent37ApiKey,
    pub(super) template: TemplateRef,
    pub(super) instance_type: InstanceType,
    pub(super) region: Region,
    pub(super) allow_list: EgressAddresses,
    pub(super) deployment: DeploymentTag,
    pub(super) prices: Agent37Prices,
    pub(super) sweep: SweepLimits,
    pub(super) stopped_disks: StoppedDiskMode,
    pub(super) pool: PoolDepth,
    pub(super) request_timeout: Duration,
}

impl Agent37Settings {
    /// Check raw configuration.
    ///
    /// Fails, rather than falling back, when the key, the template, the
    /// deployment tag or the egress addresses are missing, and when any URL would
    /// carry the key to a host that is not agent37.
    pub fn from_raw(raw: RawAgent37Settings) -> Result<Self, Agent37ConfigError> {
        let RawAgent37Settings {
            api_key,
            api_url,
            sandbox_url,
            instance_url_template,
            template,
            instance_type,
            region,
            egress_addresses,
            deployment,
            vcpu_minute_nanos,
            memory_gb_minute_nanos,
            disk_gb_minute_nanos,
            sweep_max_deletes,
            sweep_min_age_secs,
            stopped_disk_delete,
            pool_running,
            pool_stopped,
        } = raw;

        let api_key = Agent37ApiKey::new(api_key.as_deref().unwrap_or_default())?;
        let template = TemplateRef::new(template.as_deref().unwrap_or_default())?;
        let deployment = DeploymentTag::new(deployment.as_deref().unwrap_or_default())?;
        let allow_list = EgressAddresses::parse(egress_addresses.as_deref().unwrap_or_default())?;

        let instance_type = match present(instance_type.as_deref()) {
            Some(value) => value
                .parse::<InstanceType>()
                .map_err(|_| Agent37ConfigError::InvalidInstanceType(value.to_owned()))?,
            None => InstanceType::default(),
        };
        let region = Region(
            present(region.as_deref())
                .unwrap_or(DEFAULT_REGION)
                .to_owned(),
        );

        let api_url = key_url(
            present(api_url.as_deref()).unwrap_or(DEFAULT_API_URL),
            "AGENT37_API_URL",
        )?;
        let sandbox_url = key_url(
            present(sandbox_url.as_deref()).unwrap_or(DEFAULT_SANDBOX_URL),
            "AGENT37_SANDBOX_URL",
        )?;
        let instance_url_template = instance_template(
            present(instance_url_template.as_deref()).unwrap_or(DEFAULT_INSTANCE_URL_TEMPLATE),
        )?;

        let list = Agent37Prices::list_price(instance_type);
        let prices = Agent37Prices {
            vcpu_minute_nanos: number(
                vcpu_minute_nanos.as_deref(),
                "AGENT37_VCPU_MINUTE_NANOS",
                list.vcpu_minute_nanos,
            )?,
            memory_gb_minute_nanos: number(
                memory_gb_minute_nanos.as_deref(),
                "AGENT37_MEMORY_GB_MINUTE_NANOS",
                list.memory_gb_minute_nanos,
            )?,
            disk_gb_minute_nanos: number(
                disk_gb_minute_nanos.as_deref(),
                "AGENT37_DISK_GB_MINUTE_NANOS",
                list.disk_gb_minute_nanos,
            )?,
        };
        let sweep = SweepLimits {
            max_deletes: number(
                sweep_max_deletes.as_deref(),
                "AGENT37_SWEEP_MAX_DELETES",
                DEFAULT_SWEEP_MAX_DELETES,
            )?,
            min_age: Duration::from_secs(number(
                sweep_min_age_secs.as_deref(),
                "AGENT37_SWEEP_MIN_AGE_SECS",
                DEFAULT_SWEEP_MIN_AGE.as_secs(),
            )?),
        };

        let stopped_disks = match present(stopped_disk_delete.as_deref()) {
            None | Some("true") => StoppedDiskMode::Delete,
            Some("false") => StoppedDiskMode::AlertOnly,
            Some(_) => {
                return Err(Agent37ConfigError::InvalidSwitch {
                    setting: "AGENT37_STOPPED_DISK_DELETE",
                });
            }
        };

        let pool = PoolDepth {
            running: pool_depth(pool_running.as_deref(), "AGENT37_POOL_RUNNING")?,
            stopped: pool_depth(pool_stopped.as_deref(), "AGENT37_POOL_STOPPED")?,
        };

        Ok(Self {
            api_url,
            sandbox_url,
            instance_url_template,
            api_key,
            template,
            instance_type,
            region,
            allow_list,
            deployment,
            prices,
            sweep,
            stopped_disks,
            pool,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
        })
    }

    /// The same settings for opencode runners: the same account, region,
    /// instance type, egress lock, prices and sweep, from `template` (the
    /// `agent_harness/runner` image), and no warm pool. A runner is claimed
    /// when its chat opens, so a create's few seconds are spent before the
    /// first message (spike E.1: create median 4.7 s to first token).
    pub fn for_runner(&self, template: &str) -> Result<Self, Agent37ConfigError> {
        Ok(Self {
            template: TemplateRef::new(template)?,
            pool: PoolDepth::default(),
            ..self.clone()
        })
    }

    /// The instance type sandboxes are created as.
    #[must_use]
    pub fn instance_type(&self) -> InstanceType {
        self.instance_type
    }

    /// The addresses every sandbox is locked to.
    #[must_use]
    pub fn allow_list(&self) -> &EgressAddresses {
        &self.allow_list
    }

    /// The provider prices metering will charge from.
    #[must_use]
    pub fn prices(&self) -> Agent37Prices {
        self.prices
    }

    /// The bounds one sweep works within.
    #[must_use]
    pub fn sweep(&self) -> SweepLimits {
        self.sweep
    }

    /// The same settings with a shorter request timeout, or other sweep
    /// bounds, for tests against the fake API.
    #[cfg(test)]
    pub(super) fn for_test(mut self, request_timeout: Duration, sweep: SweepLimits) -> Self {
        self.request_timeout = request_timeout;
        self.sweep = sweep;
        self
    }
}

fn present(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

/// One pool depth: unset is 0, and more than [`MAX_POOL_DEPTH`] is refused.
fn pool_depth(value: Option<&str>, setting: &'static str) -> Result<u8, Agent37ConfigError> {
    let depth: u8 = number(value, setting, 0)?;
    if depth > MAX_POOL_DEPTH {
        return Err(Agent37ConfigError::InvalidNumber { setting });
    }
    Ok(depth)
}

fn number<T: std::str::FromStr>(
    value: Option<&str>,
    setting: &'static str,
    default: T,
) -> Result<T, Agent37ConfigError> {
    match present(value) {
        Some(value) => value
            .parse()
            .map_err(|_| Agent37ConfigError::InvalidNumber { setting }),
        None => Ok(default),
    }
}

/// A base URL the workspace key is sent to: https, on an agent37 host. A
/// loopback address is let through for the fake API tests run against.
fn key_url(value: &str, setting: &'static str) -> Result<String, Agent37ConfigError> {
    let url = url::Url::parse(value).map_err(|_| Agent37ConfigError::InvalidUrl { setting })?;
    let host = url
        .host_str()
        .ok_or(Agent37ConfigError::InvalidUrl { setting })?;
    let loopback = matches!(host, "127.0.0.1" | "localhost");
    match url.scheme() {
        "https" => {}
        "http" if loopback => {}
        "http" => return Err(Agent37ConfigError::InsecureUrl { setting }),
        _ => return Err(Agent37ConfigError::InvalidUrl { setting }),
    }
    if !loopback && !is_provider_host(host) {
        return Err(Agent37ConfigError::KeyHostNotAllowed { setting });
    }
    Ok(value.trim_end_matches('/').to_owned())
}

fn instance_template(value: &str) -> Result<String, Agent37ConfigError> {
    if !value.contains(ID_PLACEHOLDER) || !value.contains(PORT_PLACEHOLDER) {
        return Err(Agent37ConfigError::InstanceUrlTemplatePlaceholders);
    }
    let sample = value
        .replace(ID_PLACEHOLDER, SAMPLE_INSTANCE_ID)
        .replace(PORT_PLACEHOLDER, SAMPLE_PORT);
    key_url(&sample, "AGENT37_INSTANCE_URL_TEMPLATE")?;
    Ok(value.trim_end_matches('/').to_owned())
}

/// The address of one port on one instance.
pub(super) fn instance_url(template: &str, id: &InstanceId, port: u16) -> String {
    template
        .replace(ID_PLACEHOLDER, id.as_str())
        .replace(PORT_PLACEHOLDER, &port.to_string())
}
