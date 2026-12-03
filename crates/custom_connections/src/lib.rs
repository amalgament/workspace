#![deny(missing_docs)]
//! Custom connections: a team's stored login to an outside REST API the
//! workspace has no built-in app for, and the one call path (`worker.fetch`)
//! that uses it. The login is sealed at rest, entered only in a person's own
//! session, and added to a call by the server; it never reaches the sandbox,
//! an API or tool response, or a log.

pub mod domain;
pub mod inbound;
pub mod outbound;
#[cfg(test)]
mod test_support;
