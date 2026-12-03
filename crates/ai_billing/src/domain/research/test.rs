use super::*;

#[test]
fn a_batch_bills_what_treg_reported_but_at_least_a_tenth_of_a_cent_a_call() {
    assert_eq!(batch_cost_micros(0, 10), Some(10_000));
    assert_eq!(batch_cost_micros(4_000, 10), Some(10_000));
    assert_eq!(batch_cost_micros(25_000, 10), Some(25_000));
    assert_eq!(batch_cost_micros(0, 1), Some(MIN_CALL_COST_MICROS));
    assert_eq!(batch_cost_micros(u64::MAX, 2), Some(u64::MAX));
}
