#![deny(missing_docs)]
//! The built-in Prospecting app: research lists of companies and people,
//! found through treg's data providers on curated recipes, saved as
//! workspace databases, refreshed, enriched and sent on to the CRM, email,
//! channels and routines. Data calls are paid from the workspace's prepaid
//! credits at cost, within fixed run and daily limits (`domain::limits`).

pub mod domain;
pub mod inbound;
pub mod outbound;
