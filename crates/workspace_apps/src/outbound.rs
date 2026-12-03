//! Postgres persistence, the shared rate limit and the declared data for
//! apps.

#[cfg(feature = "test_runner")]
pub mod chromium_test_runner;
#[cfg(feature = "databases")]
pub mod databases_app_data;
#[cfg(feature = "tasks")]
pub mod document_tasks;
#[cfg(feature = "notifications")]
pub mod notify_owners;
#[cfg(feature = "postgres")]
pub mod pg_app_repo;
#[cfg(feature = "rate_limit")]
pub mod query_rate_limit;
