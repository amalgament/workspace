//! Outbound adapters: Postgres (including operator credit grants), Stripe, the roles + teams entitlement resolver,
//! the internal settlement trigger and platform credit check and subscription-period reader, the
//! sweep's candidate finder, and the settling usage recorder.

pub mod entitlement;
pub mod http_payment_gateway;
pub mod http_platform_credits;
pub mod http_settlement_trigger;
pub mod own_billing_gateway;
pub mod pg_billing_repo;
pub mod pg_credit_grant_repo;
pub mod pg_funding_repo;
pub mod pg_platform_funding;
pub mod pg_research_funding;
pub mod pg_sandbox_funding;
pub mod pg_settlement_candidates;
pub mod pg_skipped_work_log;
pub mod pg_usage_reader;
pub mod prepaid_run;
pub mod settling_recorder;
pub mod stripe_gateway;

pub use entitlement::RolesTeamsEntitlementSource;
pub use http_payment_gateway::HttpPaymentGateway;
pub use http_platform_credits::HttpPlatformCredits;
pub use http_settlement_trigger::HttpSettlementTrigger;
pub use own_billing_gateway::OwnBillingPaymentGateway;
pub use pg_billing_repo::PgBillingRepo;
pub use pg_credit_grant_repo::PgCreditGrantRepo;
pub use pg_funding_repo::PgFundingRepo;
pub use pg_platform_funding::PgPlatformFunding;
pub use pg_sandbox_funding::PgSandboxFunding;
pub use pg_settlement_candidates::PgSettlementCandidates;
pub use pg_skipped_work_log::PgSkippedWorkLog;
pub use pg_usage_reader::PgUsageReader;
pub use settling_recorder::SettlingUsageRecorder;
pub use stripe_gateway::{NoOpPaymentGateway, StripePaymentGateway};
