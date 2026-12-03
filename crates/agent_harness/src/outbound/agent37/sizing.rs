//! Mapping the product's sandbox sizes onto agent37's fixed shapes.
//!
//! agent37 does not take an arbitrary CPU, memory and disk mix. It has four
//! shapes on every instance type and a fifth on the virtual machine types:
//!
//! | vCPU | GB RAM | disk cap, GB | types |
//! |---|---|---|---|
//! | 2 | 4 | 12 | all |
//! | 4 | 8 | 20 | all |
//! | 4 | 16 | 40 | all |
//! | 4 | 32 | 80 | all |
//! | 8 | 64 | 100 | vm, performance |
//!
//! The rule:
//!
//! - **CPU and memory are never smaller than asked for.** A request gets the
//!   first shape, in the order above, with at least its vCPU and at least its
//!   memory. A request no shape on the instance type can cover is refused; it
//!   is never rounded down.
//! - **Disk is capped, not refused.** The product's disks (24, 96 and 128 GiB)
//!   have no equivalent, so a request gets its own disk or the shape's cap,
//!   whichever is smaller, and never less than agent37's 2 GB floor. The caps
//!   are the default type's limits and are applied on every type, so a session
//!   costs the same disk whichever type it runs on.
//! - **A shape is chosen at create and changed only by a rebuild.** agent37
//!   recreates the container on resize, so a size change is always reported as
//!   a restart, and disk only grows.

use agent_session::domain::model::SandboxSize;
use serde::{Deserialize, Serialize};

use super::errors::Agent37Error;
use super::types::InstanceType;
use crate::domain::sandbox::{SandboxResources, resources};

#[cfg(test)]
mod test;

/// agent37's smallest disk.
const MIN_DISK_GB: u32 = 2;

/// The CPU, memory and disk of one agent37 instance, in agent37's units.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shape {
    /// vCPU cores.
    pub cpu: u32,
    /// RAM in GB.
    pub memory: u32,
    /// Disk in GB.
    pub disk: u32,
}

struct FixedShape {
    cpu: u32,
    memory: u32,
    disk_cap: u32,
    /// Offered only on types that boot their own kernel.
    machine_only: bool,
}

/// Cheapest first, so the first match is the smallest that fits.
const SHAPES: [FixedShape; 5] = [
    FixedShape {
        cpu: 2,
        memory: 4,
        disk_cap: 12,
        machine_only: false,
    },
    FixedShape {
        cpu: 4,
        memory: 8,
        disk_cap: 20,
        machine_only: false,
    },
    FixedShape {
        cpu: 4,
        memory: 16,
        disk_cap: 40,
        machine_only: false,
    },
    FixedShape {
        cpu: 4,
        memory: 32,
        disk_cap: 80,
        machine_only: false,
    },
    FixedShape {
        cpu: 8,
        memory: 64,
        disk_cap: 100,
        machine_only: true,
    },
];

/// The agent37 shape for a resource request, by the rule in the module docs.
pub fn shape_for(
    requested: SandboxResources,
    instance_type: InstanceType,
) -> Result<Shape, Agent37Error> {
    let machine = !matches!(instance_type, InstanceType::Shared);
    SHAPES
        .iter()
        .find(|shape| {
            shape.cpu >= requested.cpu
                && shape.memory >= requested.memory_gib
                && (machine || !shape.machine_only)
        })
        .map(|shape| Shape {
            cpu: shape.cpu,
            memory: shape.memory,
            disk: requested.disk_gib.clamp(MIN_DISK_GB, shape.disk_cap),
        })
        .ok_or(Agent37Error::NoShape {
            cpu: requested.cpu,
            memory_gib: requested.memory_gib,
            instance_type,
        })
}

/// The agent37 shape for a named product size.
pub fn shape_for_size(
    size: SandboxSize,
    instance_type: InstanceType,
) -> Result<Shape, Agent37Error> {
    shape_for(resources(size), instance_type)
}

/// The largest disk agent37 offers for a shape's CPU and memory, or `None`
/// when the pair is not one of its shapes.
pub(super) fn disk_cap(cpu: u32, memory: u32) -> Option<u32> {
    SHAPES
        .iter()
        .find(|shape| shape.cpu == cpu && shape.memory == memory)
        .map(|shape| shape.disk_cap)
}
