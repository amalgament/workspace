//! Capturing a site: models, ports, the page outline, ownership, crawling,
//! images, comparison, import, and the use cases.

pub mod color;
pub mod compare;
pub mod crawl;
pub mod document;
#[cfg(any(test, feature = "fixtures"))]
pub mod fakes;
pub mod imaging;
pub mod import;
pub mod limits;
pub mod models;
pub mod outline;
pub mod ownership;
pub mod ports;
pub mod service;
