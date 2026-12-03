//! Adapters: Postgres publications, the apps and data a principal reaches,
//! visitor limits, sign-in email, randomness and the clock.

pub mod no_visitors;
pub mod owner_bound_data;
#[cfg(feature = "postgres")]
pub mod pg_publication_repo;
#[cfg(feature = "ses")]
pub mod ses_code_mailer;
#[cfg(feature = "rate_limit")]
pub mod shared_visitor_limits;
pub mod stored_apps;
pub mod system;
