use super::*;

/// A stretch shorter than its slices is charged its own minutes, in order.
#[test]
fn used_minutes_fill_slices_in_order() {
    assert_eq!(cover(0, &[10, 10]), vec![0, 0]);
    assert_eq!(cover(7, &[10, 10]), vec![7, 0]);
    assert_eq!(cover(10, &[10, 10]), vec![10, 0]);
    assert_eq!(cover(13, &[10, 10]), vec![10, 3]);
    assert_eq!(cover(13, &[5, 10, 10]), vec![5, 8, 0]);
}

/// Time past what the slices hold is never charged: the hold bounds the bill.
#[test]
fn the_charge_never_passes_the_holds() {
    assert_eq!(cover(45, &[10, 10]), vec![10, 10]);
    assert_eq!(cover(45, &[]), Vec::<u64>::new());
}

/// A 2 vCPU / 4 GB / 12 GB agent37 VM costs 275,800 nano-dollars a minute,
/// so ten minutes hold 2,758 micro-dollars; a part of a micro rounds up.
#[test]
fn cost_rounds_up_to_whole_micros() {
    assert_eq!(cost_micros(10, 275_800), Some(2_758));
    assert_eq!(cost_micros(1, 1_001), Some(2));
    assert_eq!(cost_micros(0, 275_800), Some(0));
    assert_eq!(cost_micros(u64::MAX, 2), None);
}
