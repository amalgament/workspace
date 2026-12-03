//! What an agent37 sandbox costs, as numbers metering can charge from.
//!
//! It holds the provider's prices as configuration and turns running time
//! into the minutes agent37 bills. The `billing` module charges session
//! owners from these numbers.
//!
//! Prices are in nano-dollars (billionths of a dollar) per minute, because a
//! vCPU-minute costs a few hundred-thousandths of a dollar and whole micros
//! would round a third of it away.

use std::time::Duration;

use super::sizing::Shape;
use super::types::InstanceType;

#[cfg(test)]
mod test;

/// agent37 meters in whole minutes.
pub const BILLING_GRANULARITY: Duration = Duration::from_secs(60);

/// The minutes agent37 bills for a stretch of running or stopped time.
///
/// Rounded up: agent37's docs say whole minutes and not which way, and
/// charging the started minute means we never recover less than we are
/// billed. Zero time is zero minutes.
#[must_use]
pub fn billed_minutes(elapsed: Duration) -> u64 {
    crate::domain::sandbox_billing::billed_minutes(elapsed)
}

/// agent37's price for one minute of each resource, in nano-dollars.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Agent37Prices {
    /// One vCPU for one minute, while running.
    pub vcpu_minute_nanos: u64,
    /// One GB of RAM for one minute, while running.
    pub memory_gb_minute_nanos: u64,
    /// One GB of disk for one minute, running or stopped.
    pub disk_gb_minute_nanos: u64,
}

impl Agent37Prices {
    /// agent37's published prices for an instance type, as of 2026-11-17.
    ///
    /// The monthly price divided by the 43,800 minutes in a 730-hour month,
    /// per type (shared, vm, performance): vCPU $0.80, $2.00 and $3.20; RAM
    /// $0.70, $1.75 and $2.80 per GB; disk $0.09 per GB on every type. The
    /// default `vm` type's 2 vCPU / 4 GB / 12 GB shape is 275,800
    /// nano-dollars a minute. Configuration overrides each figure.
    #[must_use]
    pub const fn list_price(instance_type: InstanceType) -> Self {
        let (vcpu_minute_nanos, memory_gb_minute_nanos) = match instance_type {
            InstanceType::Shared => (18_265, 15_982),
            InstanceType::Vm => (45_662, 39_954),
            InstanceType::Performance => (73_059, 63_927),
        };
        Self {
            vcpu_minute_nanos,
            memory_gb_minute_nanos,
            disk_gb_minute_nanos: 2_055,
        }
    }

    /// The provider cost of `minutes` billed minutes of a running instance.
    #[must_use]
    pub fn running_cost_nanos(&self, shape: Shape, minutes: u64) -> u64 {
        let per_minute = u64::from(shape.cpu)
            .saturating_mul(self.vcpu_minute_nanos)
            .saturating_add(u64::from(shape.memory).saturating_mul(self.memory_gb_minute_nanos))
            .saturating_add(u64::from(shape.disk).saturating_mul(self.disk_gb_minute_nanos));
        per_minute.saturating_mul(minutes)
    }

    /// The provider cost of `minutes` billed minutes of a stopped instance,
    /// which is billed for its disk alone.
    #[must_use]
    pub fn stopped_cost_nanos(&self, shape: Shape, minutes: u64) -> u64 {
        u64::from(shape.disk)
            .saturating_mul(self.disk_gb_minute_nanos)
            .saturating_mul(minutes)
    }
}
