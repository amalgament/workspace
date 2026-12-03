//! Site style: reads a live website's look (logo, colors, fonts, button and
//! heading styles, navigation and footer) from its public page, so the AI
//! can build a workspace app in the style of the person's own site.
//! See `AGENTS.md`.
#![deny(missing_docs)]

pub mod domain;
pub mod inbound;
pub mod outbound;
