//! Driven adapters: Postgres for webhooks, the databases service for their
//! tables, and the event broker for their deliveries.

pub mod broker_delivery_events;
pub mod databases_tables;
pub mod pg_webhooks_repo;
