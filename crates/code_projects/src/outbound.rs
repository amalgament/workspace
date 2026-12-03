//! Infrastructure adapters for code projects.

pub mod artifacts_rest;
pub mod git_writer;
#[cfg(feature = "postgres")]
pub mod pg_code_repo;
pub mod secret_scanner;
