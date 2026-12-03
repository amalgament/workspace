//! agent37 sandbox provider and REST client.
//!
//! Laid out like the Daytona provider so the two read side by side. What
//! differs is listed in `LIVE_CHECKS.md` next to this file, with the steps
//! that need a real account.

mod billing;
mod client;
mod errors;
#[cfg(test)]
mod fake;
mod manager;
mod metering;
mod pool;
mod sizing;
mod stops;
mod sweeper;
mod types;
mod workspace_archive;

pub use client::{
    Agent37Client, Instance, InstanceStatus, NewInstance, PolicyChange, StoredPolicy,
};
pub use errors::Agent37Error;
pub use manager::{
    Agent37Container, Agent37ContainerManager, DEFAULT_RUNNER_SHAPE, OPENCODE_CONFIG_VARIABLE,
    RUNNER_SHAPES, RunnerProfile, SandboxUsage,
};
pub use metering::{Agent37Prices, BILLING_GRANULARITY, billed_minutes};
pub use sizing::{Shape, shape_for, shape_for_size};
pub use types::{
    Agent37ApiKey, Agent37ConfigError, Agent37Settings, DeploymentTag, EgressAddresses, InstanceId,
    InstanceType, MAX_POOL_DEPTH, PoolDepth, RawAgent37Settings, Region, SweepLimits, TemplateRef,
};
pub use workspace_archive::{ArchiveError, WorkspaceArchives};
