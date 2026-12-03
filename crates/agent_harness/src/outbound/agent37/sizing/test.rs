use super::*;

fn request(cpu: u32, memory_gib: u32, disk_gib: u32) -> SandboxResources {
    SandboxResources {
        cpu,
        memory_gib,
        disk_gib,
    }
}

fn shape(cpu: u32, memory: u32, disk: u32) -> Shape {
    Shape { cpu, memory, disk }
}

/// The product's three sizes, as `sandbox_sizes.json` has them today, on each
/// instance type.
#[test]
fn the_named_sizes_map_onto_fixed_shapes() {
    let table = [
        (
            SandboxSize::Small,
            InstanceType::Shared,
            Some(shape(2, 4, 12)),
        ),
        (SandboxSize::Small, InstanceType::Vm, Some(shape(2, 4, 12))),
        (
            SandboxSize::Small,
            InstanceType::Performance,
            Some(shape(2, 4, 12)),
        ),
        (
            SandboxSize::Default,
            InstanceType::Shared,
            Some(shape(4, 8, 20)),
        ),
        (
            SandboxSize::Default,
            InstanceType::Vm,
            Some(shape(4, 8, 20)),
        ),
        (
            SandboxSize::Default,
            InstanceType::Performance,
            Some(shape(4, 8, 20)),
        ),
        // 8 vCPU exists only as 8/64, and only on the machine types.
        (SandboxSize::Large, InstanceType::Shared, None),
        (
            SandboxSize::Large,
            InstanceType::Vm,
            Some(shape(8, 64, 100)),
        ),
        (
            SandboxSize::Large,
            InstanceType::Performance,
            Some(shape(8, 64, 100)),
        ),
    ];
    for (size, instance_type, expected) in table {
        assert_eq!(
            shape_for_size(size, instance_type).ok(),
            expected,
            "{size:?} on {instance_type}"
        );
    }
}

#[test]
fn a_request_gets_the_smallest_shape_that_covers_it() {
    let table = [
        (request(1, 1, 5), shape(2, 4, 5)),
        (request(2, 4, 12), shape(2, 4, 12)),
        (request(2, 5, 12), shape(4, 8, 12)),
        (request(3, 4, 12), shape(4, 8, 12)),
        (request(2, 16, 30), shape(4, 16, 30)),
        (request(4, 17, 30), shape(4, 32, 30)),
        (request(4, 33, 30), shape(8, 64, 30)),
        (request(5, 8, 30), shape(8, 64, 30)),
    ];
    for (requested, expected) in table {
        assert_eq!(
            shape_for(requested, InstanceType::Vm).ok(),
            Some(expected),
            "{requested:?}"
        );
    }
}

/// Never smaller than asked for, on any type, for any request a shape can
/// cover.
#[test]
fn a_shape_is_never_smaller_than_the_request() {
    for instance_type in [
        InstanceType::Shared,
        InstanceType::Vm,
        InstanceType::Performance,
    ] {
        for cpu in 1..=9 {
            for memory in 1..=70 {
                let requested = request(cpu, memory, 24);
                if let Ok(shape) = shape_for(requested, instance_type) {
                    assert!(shape.cpu >= cpu, "{requested:?} got {shape:?}");
                    assert!(shape.memory >= memory, "{requested:?} got {shape:?}");
                }
            }
        }
    }
}

#[test]
fn a_request_no_shape_covers_is_refused_not_rounded_down() {
    assert!(matches!(
        shape_for(request(8, 16, 128), InstanceType::Shared),
        Err(Agent37Error::NoShape {
            cpu: 8,
            memory_gib: 16,
            instance_type: InstanceType::Shared,
        })
    ));
    assert!(shape_for(request(4, 33, 10), InstanceType::Shared).is_err());
    assert!(shape_for(request(9, 8, 10), InstanceType::Vm).is_err());
    assert!(shape_for(request(8, 65, 10), InstanceType::Performance).is_err());
}

/// A disk request with no equivalent is capped to the shape's limit, floored
/// at agent37's minimum, and never refused.
#[test]
fn disk_is_capped_to_the_shape() {
    let table = [
        (request(2, 4, 24), 12),
        (request(4, 8, 96), 20),
        (request(4, 16, 96), 40),
        (request(4, 32, 500), 80),
        (request(8, 16, 128), 100),
        (request(2, 4, 0), 2),
        (request(2, 4, 1), 2),
        (request(2, 4, 8), 8),
    ];
    for (requested, disk) in table {
        let shape = shape_for(requested, InstanceType::Vm).expect("a vm shape should exist");
        assert_eq!(shape.disk, disk, "{requested:?}");
    }
}

#[test]
fn a_shapes_disk_cap_is_looked_up_by_cpu_and_memory() {
    assert_eq!(disk_cap(2, 4), Some(12));
    assert_eq!(disk_cap(8, 64), Some(100));
    assert_eq!(disk_cap(8, 16), None);
}
