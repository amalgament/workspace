use std::time::Duration;

use super::types::InstanceType;

/// Failures returned by the agent37 HTTP client.
///
/// Response bodies are redacted and cut short before they are stored here, so
/// no variant can carry the workspace key.
#[derive(Debug, thiserror::Error)]
pub enum Agent37Error {
    /// The HTTP client could not be built.
    #[error("could not build the agent37 HTTP client")]
    BuildClient(#[source] reqwest::Error),
    /// An HTTP request could not be sent, or timed out.
    #[error("failed to {operation}")]
    Request {
        /// What the client was doing.
        operation: &'static str,
        /// The transport failure.
        #[source]
        source: reqwest::Error,
    },
    /// An HTTP response body could not be read.
    #[error("failed to read the {operation} response")]
    ReadResponse {
        /// What the client was doing.
        operation: &'static str,
        /// The transport failure.
        #[source]
        source: reqwest::Error,
    },
    /// agent37 returned an unsuccessful HTTP response.
    #[error("failed to {operation}: agent37 returned {status} ({code:?}): {body}")]
    Api {
        /// What the client was doing.
        operation: &'static str,
        /// The HTTP status.
        status: reqwest::StatusCode,
        /// agent37's error code, from either of its two error shapes.
        code: Option<String>,
        /// The response body, redacted and cut short.
        body: String,
    },
    /// The wallet holds less than a day of this instance's rate (402).
    #[error("failed to {operation}: the agent37 wallet balance is too low")]
    InsufficientBalance {
        /// What the client was doing.
        operation: &'static str,
    },
    /// The workspace's limit on memory awake at once is reached (409).
    #[error("failed to {operation}: the agent37 instance limit is reached")]
    InstanceLimit {
        /// What the client was doing.
        operation: &'static str,
    },
    /// The region has no room; agent37 has no fallback (503).
    #[error("failed to {operation}: agent37 has no capacity in the region")]
    NoCapacity {
        /// What the client was doing.
        operation: &'static str,
    },
    /// A successful response did not match agent37's documented shape.
    #[error("failed to parse the {operation} response: {source}: {body}")]
    Decode {
        /// What the client was doing.
        operation: &'static str,
        /// The parse failure.
        #[source]
        source: serde_json::Error,
        /// The response body, redacted and cut short.
        body: String,
    },
    /// agent37 returned an instance id that is not lowercase letters and
    /// digits. It is refused because the id becomes part of a host name.
    #[error("agent37 returned an instance id that is not an id: {value:?}")]
    InvalidInstanceId {
        /// The value agent37 returned, cut short.
        value: String,
    },
    /// The environment for a new sandbox held the workspace key.
    #[error("refusing to create an instance: its environment holds the agent37 workspace key")]
    KeyInEnvironment,
    /// No agent37 shape on this instance type is as large as the request.
    #[error(
        "agent37 has no {instance_type} shape with at least {cpu} vCPU and {memory_gib} GB of memory"
    )]
    NoShape {
        /// vCPU asked for.
        cpu: u32,
        /// Memory asked for, in GiB.
        memory_gib: u32,
        /// The configured instance type.
        instance_type: InstanceType,
    },
    /// A resize would need a smaller disk than the instance has.
    #[error(
        "instance {instance_id} has a {disk} GB disk and the new shape allows {cap} GB; agent37 disks only grow"
    )]
    DiskCannotShrink {
        /// The instance.
        instance_id: String,
        /// Its current disk, in GB.
        disk: u32,
        /// The largest disk the new shape allows, in GB.
        cap: u32,
    },
    /// The egress host a sandbox was told to use is not on the allow list.
    #[error(
        "the egress host {host} is not on the agent37 allow list; the sandbox could not reach it"
    )]
    EgressHostNotAllowed {
        /// The host in the session's egress URL.
        host: String,
    },
    /// agent37 stored a different network policy than the one sent.
    #[error(
        "instance {instance_id} does not hold the network policy that was sent (sent [{sent}], stored {stored}); refusing to use it"
    )]
    PolicyMismatch {
        /// The instance.
        instance_id: String,
        /// The allow list that was sent.
        sent: String,
        /// What agent37 says it stored.
        stored: String,
    },
    /// An instance agent37 had a moment ago is gone.
    #[error("instance {instance_id} no longer exists")]
    InstanceMissing {
        /// The instance.
        instance_id: String,
    },
    /// A pooled instance was claimed for another session at the same moment:
    /// its stored metadata names that session, not ours.
    #[error("pooled instance {instance_id} was claimed by another session")]
    PoolClaimLost {
        /// The instance.
        instance_id: String,
    },
    /// An instance did not reach `stopped` in time.
    #[error("instance {instance_id} did not stop within {timeout:?}")]
    InstanceStopTimeout {
        /// The instance.
        instance_id: String,
        /// How long the client waited.
        timeout: Duration,
    },
    /// An instance reached a failed state while starting.
    #[error("instance {instance_id} failed to start ({state}): {reason}")]
    InstanceStart {
        /// The instance.
        instance_id: String,
        /// The state agent37 reported.
        state: String,
        /// The reason agent37 gave.
        reason: String,
    },
    /// An instance was not running before its deadline.
    #[error("instance {instance_id} was not running within {timeout:?}")]
    InstanceStartTimeout {
        /// The instance.
        instance_id: String,
        /// How long the client waited.
        timeout: Duration,
    },
    /// A sandbox command returned a non-zero exit code.
    #[error("command exited {code} in instance {instance_id}: {command}\n{output}")]
    Command {
        /// The exit code.
        code: i32,
        /// The instance.
        instance_id: String,
        /// The start of the command.
        command: String,
        /// Its output, redacted and cut short.
        output: String,
    },
    /// The sidecar readiness probe did not succeed before its deadline.
    #[error("sidecar did not answer {ping_url} within {timeout:?}")]
    PingTimeout {
        /// The address probed.
        ping_url: String,
        /// How long the client waited.
        timeout: Duration,
    },
    /// The address built for an instance port could not be parsed.
    #[error("invalid sidecar URL {url}")]
    InvalidInstanceUrl {
        /// The address.
        url: String,
        /// The parse failure.
        #[source]
        source: url::ParseError,
    },
    /// The instance address has a scheme WebSocket cannot map.
    #[error("unsupported sidecar URL scheme {scheme}")]
    UnsupportedInstanceScheme {
        /// The scheme.
        scheme: String,
    },
    /// The instance address could not become a WebSocket request.
    #[error("the sidecar URL is not a valid WebSocket request")]
    WebSocketRequest(#[source] tokio_tungstenite::tungstenite::Error),
    /// The workspace key was not valid as an HTTP header value.
    #[error("the agent37 workspace key is not header-safe")]
    InvalidKeyHeader(#[source] tokio_tungstenite::tungstenite::http::header::InvalidHeaderValue),
    /// The sidecar WebSocket connection could not be established.
    #[error("dialing the sidecar WebSocket failed")]
    WebSocketConnect(#[source] tokio_tungstenite::tungstenite::Error),

    /// The sidecar WebSocket did not connect before its deadline.
    #[error("dialing the sidecar WebSocket did not finish within {timeout:?}")]
    WebSocketConnectTimeout {
        /// How long the client waited.
        timeout: Duration,
    },
}

impl Agent37Error {
    /// Whether agent37 asked for the same call again shortly: `try_again` on
    /// a 409 (a sleep checkpoint is being written) or a 503.
    pub(super) fn is_try_again(&self) -> bool {
        matches!(
            self,
            Self::Api { status, code: Some(code), .. }
                if (*status == reqwest::StatusCode::CONFLICT
                    || *status == reqwest::StatusCode::SERVICE_UNAVAILABLE)
                    && code == TRY_AGAIN
        )
    }
}

/// agent37's code for "the same call will work shortly".
pub(super) const TRY_AGAIN: &str = "try_again";

/// Result returned by the agent37 client.
pub type Result<T> = std::result::Result<T, Agent37Error>;
