use std::collections::{BTreeMap, BTreeSet};
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use super::errors::{Agent37Error, Result};
use super::sizing::Shape;
use super::types::{
    Agent37ApiKey, Agent37Settings, EgressAddresses, InstanceId, InstanceType, Region, TemplateRef,
    instance_url,
};

#[cfg(test)]
mod test;

const POLL_INTERVAL: Duration = Duration::from_millis(250);
const RETRY_ATTEMPTS: u32 = 5;
const RETRY_BASE: Duration = Duration::from_millis(200);
const PING_REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
/// Added to a command's own timeout, so the HTTP call outlives the command.
const EXEC_MARGIN: Duration = Duration::from_secs(15);
/// A create answers only once the instance is running, so it gets this many
/// ordinary request timeouts.
const CREATE_TIMEOUT_FACTOR: u32 = 10;

/// The header agent37's sandbox hosts read the workspace key from
/// (`X-Agent37-Key`; header names are case-insensitive). The edge strips it
/// before a request reaches the sandbox.
const KEY_HEADER: &str = "x-agent37-key";
/// Where the instance disk mounts. agent37's default is the image user's home,
/// which would hide the opencode config the image ships in `/root`.
pub(super) const MOUNT_PATH: &str = "/workspace";
const EXEC_USER: &str = "root";
const BODY_LIMIT: usize = 2_000;
const COMMAND_LIMIT: usize = 200;

/// Which agent37 host a request goes to, and so how it carries the key.
#[derive(Clone, Copy)]
enum Auth {
    /// The control API: `Authorization: Bearer`.
    Control,
    /// The exec host and instance URLs: `X-Agent37-Key`.
    Sandbox,
}

/// An instance's state, as agent37 reports it.
#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InstanceStatus {
    /// Up and billing at the full rate.
    Running,
    /// Stopped: files kept, memory gone, disk still billed.
    Stopped,
    /// Asleep: memory kept, disk still billed.
    Sleeping,
    /// Failed.
    Error,
    /// Failed.
    Failed,
    /// Anything else, including the states in between.
    #[default]
    #[serde(other)]
    Other,
}

/// One instance, as the control API returns it. `env` is write-only and never
/// comes back.
///
/// Only `id` is required. Every other field is read leniently: a workspace
/// can hold instances this code did not create, and one of them with an odd
/// field must not make the whole list unreadable. A field that does not have
/// the expected shape reads as absent, and absent is always the safe reading:
/// no policy is a mismatch, no metadata is not ours, no age is not swept.
#[derive(Debug, Clone, Deserialize)]
pub struct Instance {
    /// The instance id, unchecked. See [`Self::instance_id`].
    pub id: String,
    /// Its state.
    #[serde(default, deserialize_with = "lenient")]
    pub status: InstanceStatus,
    /// Why it is in that state, when agent37 says.
    #[serde(default, deserialize_with = "lenient")]
    pub status_reason: Option<String>,
    /// The CPU, memory and disk it was given, which can differ from the ask.
    #[serde(default, deserialize_with = "lenient")]
    pub resources: Option<Shape>,
    /// The metadata it was created with, unread. See [`Self::metadata_str`].
    #[serde(default)]
    pub metadata: Option<serde_json::Value>,
    /// The network policy agent37 stored, unread. See [`Self::stored_policy`].
    #[serde(default)]
    pub network: Option<serde_json::Value>,
    /// Where its disk is mounted.
    #[serde(default, deserialize_with = "lenient")]
    pub mount_path: Option<String>,
    /// When it was created, in epoch seconds.
    #[serde(default, deserialize_with = "lenient")]
    pub created: Option<i64>,
    /// The template it booted from, with its revision (`name@6`).
    #[serde(default, deserialize_with = "lenient")]
    pub template: Option<String>,
}

/// Read a field, or its default when the value is not the expected shape.
fn lenient<'de, D, T>(deserializer: D) -> std::result::Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned + Default,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

impl Instance {
    /// The id, checked to be safe to splice into a host name.
    pub fn instance_id(&self) -> Result<InstanceId> {
        InstanceId::parse(&self.id).ok_or_else(|| Agent37Error::InvalidInstanceId {
            value: truncate(&self.id, COMMAND_LIMIT),
        })
    }

    /// A metadata value, when it is text.
    #[must_use]
    pub fn metadata_str(&self, key: &str) -> Option<&str> {
        self.metadata.as_ref()?.get(key)?.as_str()
    }

    /// The network policy agent37 says this instance holds.
    #[must_use]
    pub fn stored_policy(&self) -> StoredPolicy {
        let Some(network) = &self.network else {
            return StoredPolicy::Missing;
        };
        if let Some(named) = network.as_str() {
            return StoredPolicy::Named(named.to_owned());
        }
        let Some(allow) = network.get("allow").and_then(serde_json::Value::as_array) else {
            return StoredPolicy::Unreadable;
        };
        let mut entries = Vec::with_capacity(allow.len());
        for entry in allow {
            let Some(entry) = entry.as_str() else {
                return StoredPolicy::Unreadable;
            };
            entries.push(entry.trim().to_ascii_lowercase());
        }
        entries.sort();
        entries.dedup();
        StoredPolicy::Allow(entries)
    }
}

/// What agent37 says an instance's network policy is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoredPolicy {
    /// An allow list, lowercased and sorted.
    Allow(Vec<String>),
    /// One of agent37's named policies. Never what we sent.
    Named(String),
    /// The response carried no policy.
    Missing,
    /// The response carried something that is not a policy.
    Unreadable,
}

impl StoredPolicy {
    /// Whether this is exactly the address list that was sent. agent37 stores
    /// an address as a `/32` range, which is the same thing. Anything else,
    /// including a list with one more or one fewer entry, any name, or any
    /// wider range, is not.
    #[must_use]
    pub fn matches(&self, sent: &EgressAddresses) -> bool {
        let Self::Allow(entries) = self else {
            return false;
        };
        let mut stored = BTreeSet::new();
        for entry in entries {
            let address = entry.strip_suffix(SINGLE_ADDRESS_SUFFIX).unwrap_or(entry);
            let Ok(address) = address.parse::<Ipv4Addr>() else {
                return false;
            };
            stored.insert(address);
        }
        stored.into_iter().eq(sent.addresses().iter().copied())
    }
}

/// How agent37 writes back a single address it stored.
const SINGLE_ADDRESS_SUFFIX: &str = "/32";

/// Whether a changed network policy is in force yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyChange {
    /// agent37 applied it.
    InForce,
    /// agent37 saved it and says it is in force within two minutes.
    Pending,
}

/// What the caller chooses about a new instance. The template, type, region,
/// mount path and network policy are not the caller's to choose.
pub struct NewInstance {
    /// The instance's display name.
    pub name: String,
    /// Tags the instance is found again by.
    pub metadata: BTreeMap<String, String>,
    /// The sandbox's environment. Must not hold the workspace key.
    pub env: BTreeMap<String, String>,
    /// CPU, memory and disk.
    pub shape: Shape,
}

/// The egress rule sent with every create.
///
/// There is one shape and it borrows [`EgressAddresses`], which is never
/// empty and holds only literal addresses, so a name (which would turn on
/// DNS inside the sandbox) can never be written into a create request.
#[derive(Serialize)]
struct NetworkPolicyBody<'a> {
    allow: &'a [Ipv4Addr],
}

/// The body of `POST /v1/instances`.
///
/// `network` is a plain field: not optional and never skipped. The one place
/// this struct is built is [`Agent37Client::create_body`].
#[derive(Serialize)]
struct CreateInstanceRequest<'a> {
    template: &'a TemplateRef,
    #[serde(rename = "type")]
    instance_type: InstanceType,
    region: &'a Region,
    resources: Shape,
    name: String,
    metadata: BTreeMap<String, String>,
    env: BTreeMap<String, String>,
    network: NetworkPolicyBody<'a>,
    mount_path: &'static str,
    auto_sleep: bool,
}

#[derive(Serialize)]
struct NetworkPatchRequest<'a> {
    network: NetworkPolicyBody<'a>,
}

/// The body of `PATCH /v1/instances/{id}` that hands a pooled instance to a
/// session. agent37 replaces `metadata` whole and sets the `env` keys sent,
/// leaving the others.
#[derive(Serialize)]
struct EditInstanceRequest<'a> {
    name: &'a str,
    metadata: &'a BTreeMap<String, String>,
    env: &'a BTreeMap<String, String>,
}

#[derive(Serialize)]
struct ExecRequest<'a> {
    command: &'a str,
    user: &'static str,
}

#[derive(Deserialize)]
struct ExecResponse {
    exit_code: Option<i32>,
    #[serde(default)]
    stdout: String,
    #[serde(default)]
    stderr: String,
    /// agent37 cuts standard output at about 512 KB and says so here.
    #[serde(default)]
    truncated: bool,
}

#[derive(Deserialize)]
struct InstanceList {
    data: Vec<Instance>,
}

/// Thin client for the agent37 REST endpoints used by the harness.
///
/// The workspace key lives here and in [`Agent37Settings`] and nowhere else.
/// It is added to a request in one place, [`Self::send`], and every address
/// that function is given is built from one of the three hosts settings
/// checked at startup.
#[derive(Clone)]
pub struct Agent37Client {
    http: reqwest::Client,
    api: String,
    sandbox: String,
    instance_url_template: String,
    api_key: Agent37ApiKey,
    template: TemplateRef,
    instance_type: InstanceType,
    region: Region,
    allow_list: EgressAddresses,
    request_timeout: Duration,
}

impl Agent37Client {
    /// Build a client from checked settings.
    ///
    /// Redirects are refused: the key rides in a custom header, which a
    /// redirect to another host would carry along.
    pub fn new(settings: &Agent37Settings) -> Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(settings.request_timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(Agent37Error::BuildClient)?;
        Ok(Self {
            http,
            api: settings.api_url.clone(),
            sandbox: settings.sandbox_url.clone(),
            instance_url_template: settings.instance_url_template.clone(),
            api_key: settings.api_key.clone(),
            template: settings.template.clone(),
            instance_type: settings.instance_type,
            region: settings.region.clone(),
            allow_list: settings.allow_list.clone(),
            request_timeout: settings.request_timeout,
        })
    }

    /// The one place a create body is built. The network policy comes from
    /// the client's allow list, which settings refuse to build empty.
    fn create_body(&self, new: NewInstance) -> CreateInstanceRequest<'_> {
        let NewInstance {
            name,
            metadata,
            env,
            shape,
        } = new;
        CreateInstanceRequest {
            template: &self.template,
            instance_type: self.instance_type,
            region: &self.region,
            resources: shape,
            name,
            metadata,
            env,
            network: NetworkPolicyBody {
                allow: self.allow_list.addresses(),
            },
            mount_path: MOUNT_PATH,
            auto_sleep: false,
        }
    }

    /// Create an instance from the registered template, locked to the allow
    /// list, and return it once agent37 says it is running.
    ///
    /// Not retried: a second create would be a second instance.
    #[tracing::instrument(name = "agent37.instance.create", err, skip_all)]
    pub async fn create(&self, new: NewInstance) -> Result<Instance> {
        if new
            .env
            .iter()
            .any(|(name, value)| self.api_key.appears_in(name) || self.api_key.appears_in(value))
        {
            return Err(Agent37Error::KeyInEnvironment);
        }
        let body = self.create_body(new);
        self.json(
            self.http
                .post(format!("{}/instances", self.api))
                .timeout(self.request_timeout.saturating_mul(CREATE_TIMEOUT_FACTOR))
                .json(&body),
            Auth::Control,
            "create instance",
        )
        .await
    }

    /// One instance, or `None` when agent37 does not know the id.
    #[tracing::instrument(name = "agent37.instance.get", err, skip(self))]
    pub async fn get(&self, id: &InstanceId) -> Result<Option<Instance>> {
        let operation = "get instance";
        let (status, body) = self
            .send(
                self.http.get(format!("{}/instances/{id}", self.api)),
                Auth::Control,
                operation,
            )
            .await?;
        if status == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        decode(operation, status, body).map(Some)
    }

    /// Every instance in the workspace, newest first. agent37 documents no
    /// filter and no paging.
    #[tracing::instrument(name = "agent37.instance.list", err, skip(self))]
    pub async fn list(&self) -> Result<Vec<Instance>> {
        let list: InstanceList = self
            .json(
                self.http.get(format!("{}/instances", self.api)),
                Auth::Control,
                "list instances",
            )
            .await?;
        Ok(list.data)
    }

    /// Start a stopped instance. agent37 may still be moving it when this
    /// returns; follow with [`Self::wait_for_running`].
    #[tracing::instrument(name = "agent37.instance.start", err, skip(self))]
    pub async fn start(&self, id: &InstanceId) -> Result<()> {
        self.with_retry(|| self.action(id, "start", "start instance", false))
            .await
    }

    /// Stop a running instance without deleting it. Its disk keeps billing.
    ///
    /// An instance agent37 no longer knows (404) counts as stopped, for the
    /// reason Daytona's client gives: it is already what the caller asked for.
    #[tracing::instrument(name = "agent37.instance.stop", err, skip(self))]
    pub async fn stop(&self, id: &InstanceId) -> Result<()> {
        self.with_retry(|| self.action(id, "stop", "stop instance", true))
            .await
    }

    /// Delete an instance, ending its billing. A repeat delete (404) counts
    /// as done.
    #[tracing::instrument(name = "agent37.instance.delete", err, skip(self))]
    pub async fn delete(&self, id: &InstanceId) -> Result<()> {
        self.with_retry(|| self.delete_once(id)).await
    }

    /// Rebuild an instance at another shape. agent37 recreates the container,
    /// so in-memory state is lost; follow with [`Self::wait_for_running`].
    #[tracing::instrument(name = "agent37.instance.resize", err, skip(self))]
    pub async fn resize(&self, id: &InstanceId, shape: Shape) -> Result<()> {
        self.with_retry(|| self.resize_once(id, shape)).await
    }

    /// Replace an instance's network policy with an address list.
    ///
    /// Takes [`EgressAddresses`], so it can tighten or swap a list and can
    /// never open an instance up or turn DNS on.
    #[tracing::instrument(name = "agent37.instance.set_network", err, skip(self, allow))]
    pub async fn set_network_policy(
        &self,
        id: &InstanceId,
        allow: &EgressAddresses,
    ) -> Result<PolicyChange> {
        let operation = "set network policy";
        let (status, body) = self
            .send(
                self.http
                    .patch(format!("{}/instances/{id}", self.api))
                    .json(&NetworkPatchRequest {
                        network: NetworkPolicyBody {
                            allow: allow.addresses(),
                        },
                    }),
                Auth::Control,
                operation,
            )
            .await?;
        if status.is_success() {
            return Ok(PolicyChange::InForce);
        }
        let error = api_error(operation, status, body);
        if status == reqwest::StatusCode::SERVICE_UNAVAILABLE && error.is_try_again() {
            return Ok(PolicyChange::Pending);
        }
        Err(error)
    }

    /// Replace an instance's name and metadata and set environment variables.
    ///
    /// agent37 stores the environment and applies it on the instance's next
    /// start, never to a running container, so a caller that needs it in
    /// force starts (or stops and starts) the instance afterwards. The same
    /// key check as [`Self::create`] applies.
    #[tracing::instrument(name = "agent37.instance.edit", err, skip_all, fields(instance_id = %id))]
    pub async fn edit(
        &self,
        id: &InstanceId,
        name: &str,
        metadata: &BTreeMap<String, String>,
        env: &BTreeMap<String, String>,
    ) -> Result<()> {
        if env
            .iter()
            .any(|(name, value)| self.api_key.appears_in(name) || self.api_key.appears_in(value))
        {
            return Err(Agent37Error::KeyInEnvironment);
        }
        let operation = "edit instance";
        let (status, body) = self
            .send(
                self.http
                    .patch(format!("{}/instances/{id}", self.api))
                    .json(&EditInstanceRequest {
                        name,
                        metadata,
                        env,
                    }),
                Auth::Control,
                operation,
            )
            .await?;
        if status.is_success() {
            return Ok(());
        }
        Err(api_error(operation, status, body))
    }

    /// Run one command in an instance as root and return its standard output.
    #[tracing::instrument(name = "agent37.command.execute", err, skip(self, command))]
    pub async fn exec(&self, id: &InstanceId, command: &str, timeout: Duration) -> Result<String> {
        self.exec_response(id, command, timeout)
            .await
            .map(|(stdout, _)| stdout)
    }

    /// As [`Self::exec`], for a command or output that carries data (a
    /// workspace archive): a cut answer is an error, never part of the data,
    /// and an error names the command only by `label`, so the data never
    /// reaches a log.
    #[tracing::instrument(name = "agent37.command.execute_data", err, skip(self, command))]
    pub async fn exec_data(
        &self,
        id: &InstanceId,
        command: &str,
        label: &'static str,
        timeout: Duration,
    ) -> Result<String> {
        let failed = |code: i32, output: String| Agent37Error::Command {
            code,
            instance_id: id.to_string(),
            command: label.to_owned(),
            output,
        };
        match self.exec_response(id, command, timeout).await {
            Ok((stdout, false)) => Ok(stdout),
            Ok((stdout, true)) => Err(failed(
                0,
                format!("standard output cut by agent37 after {} bytes", stdout.len()),
            )),
            Err(Agent37Error::Command { code, .. }) => {
                Err(failed(code, "output withheld: it may hold workspace data".to_owned()))
            }
            Err(error) => Err(error),
        }
    }

    async fn exec_response(
        &self,
        id: &InstanceId,
        command: &str,
        timeout: Duration,
    ) -> Result<(String, bool)> {
        let response: ExecResponse = self
            .json(
                self.http
                    .post(format!("{}/v1/instances/{id}/exec", self.sandbox))
                    .timeout(timeout.saturating_add(EXEC_MARGIN))
                    .json(&ExecRequest {
                        command,
                        user: EXEC_USER,
                    }),
                Auth::Sandbox,
                "execute command",
            )
            .await?;

        match response.exit_code {
            Some(0) | None => Ok((response.stdout, response.truncated)),
            Some(code) => Err(Agent37Error::Command {
                code,
                instance_id: id.to_string(),
                command: truncate(command, COMMAND_LIMIT),
                output: truncate(
                    &format!("{}{}", response.stdout, response.stderr),
                    BODY_LIMIT,
                ),
            }),
        }
    }

    /// Poll an instance until it is running or the deadline passes.
    #[tracing::instrument(name = "agent37.instance.wait_running", err, skip(self))]
    pub async fn wait_for_running(&self, id: &InstanceId, timeout: Duration) -> Result<Instance> {
        let deadline = Instant::now() + timeout;
        loop {
            let Some(instance) = self.get(id).await? else {
                return Err(Agent37Error::InstanceMissing {
                    instance_id: id.to_string(),
                });
            };
            match instance.status {
                InstanceStatus::Running => return Ok(instance),
                InstanceStatus::Error | InstanceStatus::Failed => {
                    return Err(Agent37Error::InstanceStart {
                        instance_id: id.to_string(),
                        state: format!("{:?}", instance.status),
                        reason: instance
                            .status_reason
                            .unwrap_or_else(|| "no reason given".to_owned()),
                    });
                }
                InstanceStatus::Stopped | InstanceStatus::Sleeping | InstanceStatus::Other => {}
            }

            if Instant::now() >= deadline {
                return Err(Agent37Error::InstanceStartTimeout {
                    instance_id: id.to_string(),
                    timeout,
                });
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }

    /// Poll until an instance is stopped. A pooled instance a session claims
    /// while it runs is stopped first, because agent37 applies a new
    /// environment only on a start.
    pub async fn wait_for_stopped(&self, id: &InstanceId, timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        loop {
            let Some(instance) = self.get(id).await? else {
                return Err(Agent37Error::InstanceMissing {
                    instance_id: id.to_string(),
                });
            };
            if instance.status == InstanceStatus::Stopped {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(Agent37Error::InstanceStopTimeout {
                    instance_id: id.to_string(),
                    timeout,
                });
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }

    /// The address of one port on one instance, with no trailing slash.
    ///
    /// Built from the checked template and a checked id, never taken from a
    /// response, so the key cannot be steered to another host.
    #[must_use]
    pub fn port_url(&self, id: &InstanceId, port: u16) -> String {
        instance_url(&self.instance_url_template, id, port)
            .trim_end_matches('/')
            .to_owned()
    }

    /// Poll the sidecar readiness endpoint until it succeeds.
    #[tracing::instrument(name = "agent37.sidecar.wait_ready", err, skip(self))]
    pub async fn wait_for_ping(&self, id: &InstanceId, port: u16, timeout: Duration) -> Result<()> {
        let ping_url = format!("{}/ping", self.port_url(id, port));
        let deadline = Instant::now() + timeout;
        loop {
            let request = self
                .http
                .get(&ping_url)
                .timeout(PING_REQUEST_TIMEOUT.min(self.request_timeout));
            if let Ok((status, _)) = self.send(request, Auth::Sandbox, "ping sidecar").await
                && status.is_success()
            {
                return Ok(());
            }

            if Instant::now() >= deadline {
                return Err(Agent37Error::PingTimeout { ping_url, timeout });
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }

    /// Open the sidecar WebSocket on an instance port.
    ///
    /// agent37 guards every instance URL with the workspace key, so the key
    /// rides on this dial. It goes to the instance's own agent37 address and
    /// the edge strips it before the sandbox sees the request.
    #[tracing::instrument(name = "agent37.sidecar.dial", err, skip(self))]
    pub async fn dial_sidecar(
        &self,
        id: &InstanceId,
        port: u16,
    ) -> Result<
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    > {
        let address = self.port_url(id, port);
        let mut ws_url =
            url::Url::parse(&address).map_err(|source| Agent37Error::InvalidInstanceUrl {
                url: address.clone(),
                source,
            })?;
        let websocket_scheme = match ws_url.scheme() {
            "http" => "ws",
            "https" => "wss",
            scheme => {
                return Err(Agent37Error::UnsupportedInstanceScheme {
                    scheme: scheme.to_owned(),
                });
            }
        };
        ws_url.set_scheme(websocket_scheme).map_err(|()| {
            Agent37Error::UnsupportedInstanceScheme {
                scheme: websocket_scheme.to_owned(),
            }
        })?;
        let mut request = ws_url
            .as_str()
            .into_client_request()
            .map_err(Agent37Error::WebSocketRequest)?;
        request.headers_mut().insert(
            KEY_HEADER,
            self.api_key
                .expose()
                .parse()
                .map_err(Agent37Error::InvalidKeyHeader)?,
        );

        // Bounded: a dial that never finishes would hang the resume, and with
        // it the prompt waiting on it.
        let timeout = self.request_timeout;
        let (socket, _) = tokio::time::timeout(timeout, tokio_tungstenite::connect_async(request))
            .await
            .map_err(|_| Agent37Error::WebSocketConnectTimeout { timeout })?
            .map_err(Agent37Error::WebSocketConnect)?;
        Ok(socket)
    }

    async fn delete_once(&self, id: &InstanceId) -> Result<()> {
        let operation = "delete instance";
        let (status, body) = self
            .send(
                self.http.delete(format!("{}/instances/{id}", self.api)),
                Auth::Control,
                operation,
            )
            .await?;
        if status.is_success() || status == reqwest::StatusCode::NOT_FOUND {
            return Ok(());
        }
        Err(api_error(operation, status, body))
    }

    async fn resize_once(&self, id: &InstanceId, shape: Shape) -> Result<()> {
        let operation = "resize instance";
        let (status, body) = self
            .send(
                self.http
                    .post(format!("{}/instances/{id}/resize", self.api))
                    .json(&shape),
                Auth::Control,
                operation,
            )
            .await?;
        if status.is_success() {
            return Ok(());
        }
        Err(api_error(operation, status, body))
    }

    /// `POST /v1/instances/{id}/{verb}` with no body.
    async fn action(
        &self,
        id: &InstanceId,
        verb: &'static str,
        operation: &'static str,
        missing_is_done: bool,
    ) -> Result<()> {
        let (status, body) = self
            .send(
                self.http
                    .post(format!("{}/instances/{id}/{verb}", self.api)),
                Auth::Control,
                operation,
            )
            .await?;
        if status.is_success() || (missing_is_done && status == reqwest::StatusCode::NOT_FOUND) {
            return Ok(());
        }
        Err(api_error(operation, status, body))
    }

    /// Repeat a call while agent37 answers `try_again`, backing off, a
    /// bounded number of times.
    async fn with_retry<T, Call, Attempt>(&self, mut call: Call) -> Result<T>
    where
        Call: FnMut() -> Attempt,
        Attempt: Future<Output = Result<T>>,
    {
        let mut delay = RETRY_BASE;
        let mut attempt = 1;
        loop {
            match call().await {
                Err(error) if error.is_try_again() && attempt < RETRY_ATTEMPTS => {
                    tracing::warn!(attempt, "agent37 asked for the call again");
                    tokio::time::sleep(delay).await;
                    delay = delay.saturating_mul(2);
                    attempt += 1;
                }
                outcome => return outcome,
            }
        }
    }

    async fn json<T: serde::de::DeserializeOwned>(
        &self,
        request: reqwest::RequestBuilder,
        auth: Auth,
        operation: &'static str,
    ) -> Result<T> {
        let (status, body) = self.send(request, auth, operation).await?;
        decode(operation, status, body)
    }

    /// Send one request with the workspace key and return its status and
    /// body. The body is redacted here, before any caller can log it or put
    /// it in an error.
    async fn send(
        &self,
        request: reqwest::RequestBuilder,
        auth: Auth,
        operation: &'static str,
    ) -> Result<(reqwest::StatusCode, String)> {
        let mut trace_headers = reqwest::header::HeaderMap::new();
        macro_tower_layers::inject_trace_headers(&mut trace_headers);
        let request = request.headers(trace_headers);
        let request = match auth {
            Auth::Control => request.bearer_auth(self.api_key.expose()),
            Auth::Sandbox => request.header(KEY_HEADER, self.api_key.expose()),
        };
        let response = request
            .send()
            .await
            .map_err(|source| Agent37Error::Request { operation, source })?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|source| Agent37Error::ReadResponse { operation, source })?;
        Ok((status, self.api_key.redact(&body)))
    }
}

fn decode<T: serde::de::DeserializeOwned>(
    operation: &'static str,
    status: reqwest::StatusCode,
    body: String,
) -> Result<T> {
    if !status.is_success() {
        return Err(api_error(operation, status, body));
    }
    serde_json::from_str(&body).map_err(|source| Agent37Error::Decode {
        operation,
        source,
        body: truncate(&body, BODY_LIMIT),
    })
}

/// Turn an unsuccessful response into an error.
///
/// agent37 has two error shapes: `{"error": {"code": ...}}` from the API and a
/// flat `{"error": "not_found"}` from the edge in front of an instance.
fn api_error(operation: &'static str, status: reqwest::StatusCode, body: String) -> Agent37Error {
    let code = error_code(&body);
    match (status.as_u16(), code.as_deref()) {
        (402, _) => Agent37Error::InsufficientBalance { operation },
        (409, Some("instance_limit_reached")) => Agent37Error::InstanceLimit { operation },
        (503, Some("no_capacity")) => Agent37Error::NoCapacity { operation },
        _ => Agent37Error::Api {
            operation,
            status,
            code,
            body: truncate(&body, BODY_LIMIT),
        },
    }
}

fn error_code(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let error = value.get("error")?;
    match error {
        serde_json::Value::String(code) => Some(code.clone()),
        serde_json::Value::Object(fields) => fields.get("code")?.as_str().map(str::to_owned),
        _ => None,
    }
}

fn truncate(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}
