#![deny(missing_docs)]
//! A client for treg (<https://treg.to>), the data-tool gateway research
//! calls go through: one key, thousands of provider endpoints, each call
//! billed to the key's team wallet and reported back in response headers.
//!
//! The client only calls endpoints and reports what treg says each call
//! cost. Which endpoints may be called, at what ceiling, and who pays are
//! decided by the caller (`crates/prospecting`).

mod client;

pub use client::{
    Charge, TregAnswer, TregApiKey, TregCall, TregClient, TregEndpoint, TregError, key_configured,
};
