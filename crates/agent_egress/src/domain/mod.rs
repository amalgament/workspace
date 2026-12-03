//! The domain: what a session may reach, and with whose credentials.

/// Holding an MCP tool call until the session's owner approves it.
pub mod approval;
/// The direct tool surface for an opencode chat runner: a starter set and
/// meta-tools that search, describe and call the rest (experiment).
pub mod direct_tools;
/// Failures a proxied call can end in.
pub mod error;
/// Vocabulary: grants, slugs, targets, and the transport-neutral request and
/// response the service passes through.
pub mod model;
/// Every failed model call as one Anthropic error envelope.
pub mod model_error;
/// A response body that logs how long it lived and how it ended.
pub mod observed_body;
/// The capabilities the service needs from the outside.
pub mod ports;
/// The Macro tools a managed sandbox's coder is listed.
pub mod sandbox_tools;
/// The service itself.
pub mod service;
