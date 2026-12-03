#![cfg_attr(test, recursion_limit = "256")]
#![deny(missing_docs)]
//! Dashboards: workspace items whose widgets each store a query over
//! workspace records and how to show its answer.
//!
//! A dashboard stores questions, never answers. Reading one runs every
//! widget's query as the viewer through `workspace_query`, so a viewer sees
//! only records they may open, and only inside the dashboard's team.

pub mod domain;
#[cfg(any(feature = "inbound", feature = "ai_tools"))]
pub mod inbound;
#[cfg(feature = "postgres")]
pub mod outbound;
