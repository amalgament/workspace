//! Notification service library.
//!
//! This crate provides a hexagonal architecture-based notification system
//! for sending notifications via multiple channels (WebSocket, email).

#![deny(missing_docs)]

/// Domain layer containing core business logic, models, and port definitions.
pub mod domain;
/// Inbound adapters (HTTP handlers, queue worker).
pub mod inbound;
/// Outbound adapters (database, queue, Redis, WebSocket gateway, SES).
pub mod outbound;
