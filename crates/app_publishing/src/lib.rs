//! Publishing a workspace app at a link for people outside the workspace.
//!
//! A published app runs apart from the workspace and acts as its
//! publication, never as a person: it holds exactly what its owner approved
//! and nothing else. This crate decides what that is, stores it, and judges
//! each call a visitor's page makes. See `AGENTS.md`.
#![deny(missing_docs)]

pub mod domain;
pub mod inbound;
pub mod outbound;
