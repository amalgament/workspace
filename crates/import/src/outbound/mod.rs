//! Outbound adapters for import persistence, notifications, and entity enrichment.

pub mod composio_records;
pub mod counted_proxy;
pub mod document_properties;
pub mod gateway_notifier;
pub mod mcp_slack_source;
pub mod pg_crm_checkpoints;
pub mod pg_import_repo;
