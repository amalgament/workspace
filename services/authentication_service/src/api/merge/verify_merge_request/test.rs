use super::stripe_customer_to_delete;
use crate::service::own_stripe_billing::decide;

/// The Stripe delete is the merge handler's last optional step, after the
/// local merge is committed; this decides whether it is attempted at all.
#[test]
fn without_own_stripe_billing_a_merge_deletes_no_stripe_customer() {
    // Stripe off; prepaid; and Stripe switched on by mistake under prepaid.
    for own in [
        decide(Some("false"), false),
        decide(Some("false"), true),
        decide(Some("true"), true),
        decide(None, true),
    ] {
        assert_eq!(stripe_customer_to_delete(own, Some("cus_merged123")), None);
        assert_eq!(stripe_customer_to_delete(own, None), None);
    }
}

#[test]
fn with_own_stripe_billing_a_merge_deletes_the_merged_accounts_customer() {
    let own = decide(Some("true"), false);

    assert_eq!(
        stripe_customer_to_delete(own, Some("cus_merged123")).map(|id| id.to_string()),
        Some("cus_merged123".to_owned())
    );
    assert_eq!(stripe_customer_to_delete(own, None), None);
    // An id that is not a Stripe customer id was never sent.
    assert_eq!(stripe_customer_to_delete(own, Some("not-a-customer")), None);
}
