use super::*;

fn seconds(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

/// agent37 bills whole minutes; a started minute counts.
#[test]
fn running_time_rounds_up_to_whole_minutes() {
    let table = [
        (Duration::ZERO, 0),
        (Duration::from_millis(1), 1),
        (seconds(1), 1),
        (seconds(59), 1),
        (seconds(60), 1),
        (Duration::from_millis(60_001), 2),
        (seconds(61), 2),
        (seconds(600), 10),
        (seconds(601), 11),
        (seconds(3_600), 60),
    ];
    for (elapsed, minutes) in table {
        assert_eq!(billed_minutes(elapsed), minutes, "{elapsed:?}");
    }
}

/// The scope's worked example: a 10-minute build on a 2 vCPU / 4 GB virtual
/// machine with a 10 GB disk costs $0.0027.
#[test]
fn a_ten_minute_vm_build_costs_what_the_price_list_says() {
    let prices = Agent37Prices::list_price(InstanceType::Vm);
    let shape = Shape {
        cpu: 2,
        memory: 4,
        disk: 10,
    };
    let nanos = prices.running_cost_nanos(shape, billed_minutes(seconds(600)));
    assert_eq!(nanos, 2_716_900);
    // And on the shared type, $0.0012.
    let shared = Agent37Prices::list_price(InstanceType::Shared);
    assert_eq!(shared.running_cost_nanos(shape, 10), 1_210_080);
}

/// A stopped instance bills its disk alone: 12 GB for a 730-hour month is
/// $1.08.
#[test]
fn a_stopped_instance_bills_its_disk() {
    let prices = Agent37Prices::list_price(InstanceType::Vm);
    let shape = Shape {
        cpu: 2,
        memory: 4,
        disk: 12,
    };
    let month_minutes = 730 * 60;
    let nanos = prices.stopped_cost_nanos(shape, month_minutes);
    assert_eq!(nanos, 12 * 2_055 * month_minutes);
    assert!((1_079_000_000..=1_081_000_000).contains(&nanos));
}

#[test]
fn the_virtual_machine_types_cost_more_than_the_shared_one() {
    let shared = Agent37Prices::list_price(InstanceType::Shared);
    let vm = Agent37Prices::list_price(InstanceType::Vm);
    let performance = Agent37Prices::list_price(InstanceType::Performance);
    assert!(shared.vcpu_minute_nanos < vm.vcpu_minute_nanos);
    assert!(vm.vcpu_minute_nanos < performance.vcpu_minute_nanos);
    assert_eq!(
        shared.disk_gb_minute_nanos,
        performance.disk_gb_minute_nanos
    );
}
