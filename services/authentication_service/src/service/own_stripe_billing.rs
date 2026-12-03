//! Amalgament: the one startup decision for everything upstream bills
//! through this deployment's own Stripe account.
//!
//! True only where the deployment uses its own Stripe billing
//! (`STRIPE_ENABLED` not off) and AI is not prepaid on the platform's
//! ledger. Where it is false, nothing upstream built to charge, change or
//! read a Stripe subscription is served or started: the `/user/stripe`
//! routes, credit purchase, auto-reload, overage, referral and team computer
//! routes, the Stripe webhook, the Stripe inbox and computer billing
//! workers, and the team service's seat billing and invite rewards.
//!
//! Prepaid alone turns it off, so a `STRIPE_ENABLED` set by mistake on a
//! prepaid deployment cannot bring any of it back.

use macro_env_var::optional_read_env_var;

use crate::service::user::create_user::stripe_billing_off;

/// The decision for a `STRIPE_ENABLED` value and whether AI is prepaid.
pub(crate) fn decide(stripe_enabled: Option<&str>, prepaid_required: bool) -> bool {
    !stripe_billing_off(stripe_enabled) && !prepaid_required
}

/// The decision for this process, read from its environment.
pub(crate) fn enabled() -> bool {
    let stripe_enabled = optional_read_env_var("STRIPE_ENABLED").ok().flatten();
    decide(
        stripe_enabled.as_deref(),
        ai_usage::config::requires_prepaid_financial_scope(),
    )
}
