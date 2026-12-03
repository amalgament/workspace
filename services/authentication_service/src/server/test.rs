use crate::service::own_stripe_billing::decide;

// The Stripe inbox worker (with its wake listener and audit) and computer
// billing start by the one own-Stripe-billing decision.

#[test]
fn upstream_stripe_workers_do_not_start_where_another_system_owns_billing() {
    // The Amalgament host sets `STRIPE_ENABLED=false`.
    for off in ["false", "FALSE", " off ", "0"] {
        assert!(!decide(Some(off), false), "{off}");
        assert!(!decide(Some(off), true), "{off}");
    }
}

/// A `STRIPE_ENABLED` turned on by mistake cannot start them on a prepaid
/// deployment.
#[test]
fn upstream_stripe_workers_do_not_start_under_prepaid_whatever_the_stripe_switch() {
    for on in [None, Some("true"), Some("1"), Some("")] {
        assert!(!decide(on, true), "{on:?}");
    }
}

#[test]
fn upstream_stripe_workers_start_as_upstream_runs_them() {
    for on in [None, Some("true"), Some("1"), Some("")] {
        assert!(decide(on, false), "{on:?}");
    }
}

#[test]
fn the_invite_reminder_sweep_does_not_start_where_accounts_come_only_from_the_bridge() {
    use crate::service::signup_policy::SignupPolicy;

    assert!(!super::invite_reminders_start(&SignupPolicy::bridge_only()));
    // Upstream's deployments keep it.
    assert!(super::invite_reminders_start(&SignupPolicy::allow_all()));
    assert!(super::invite_reminders_start(
        &SignupPolicy::from_allowlist_json(r#"["allowed@example.com"]"#).unwrap()
    ));
}
