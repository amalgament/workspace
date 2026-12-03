//! Site capture: renders a website the person controls in a real browser at
//! desktop and phone widths, so the AI can rebuild it faithfully (layout,
//! spacing, section order, imagery), check its rebuild against the original,
//! or import the original as the starting point of an app or a site project.
//! See `AGENTS.md`.
#![deny(missing_docs)]

#[cfg(any(test, feature = "fixtures"))]
pub mod bench;
pub mod domain;
pub mod inbound;
pub mod outbound;
