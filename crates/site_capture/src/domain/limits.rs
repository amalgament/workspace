//! The only place capture limits live.

use std::time::Duration;

/// Pages a capture renders when the caller does not say.
pub const DEFAULT_PAGES: u8 = 10;
/// Most pages one capture renders.
pub const MAX_PAGES: u8 = 10;
/// Largest asset saved; bigger ones are listed with a note.
pub const MAX_ASSET_BYTES: usize = 10 * 1024 * 1024;
/// Most assets one capture downloads.
pub const MAX_ASSETS: usize = 150;
/// Most bytes one capture downloads, assets and stylesheets together.
pub const MAX_CAPTURE_BYTES: u64 = 80 * 1024 * 1024;
/// Largest stylesheet kept for an import.
pub const MAX_STYLESHEET_BYTES: usize = 2 * 1024 * 1024;
/// Largest robots.txt read.
pub const MAX_ROBOTS_BYTES: usize = 512 * 1024;
/// Longest rendered document kept per page.
pub const MAX_DOCUMENT_BYTES: usize = 3 * 1024 * 1024;
/// Shortest wait between two page loads on one site.
pub const MIN_PAGE_INTERVAL: Duration = Duration::from_secs(1);
/// Longest `Crawl-delay` honored; a longer one is cut to this.
pub const MAX_CRAWL_DELAY: Duration = Duration::from_secs(10);
/// Longest a whole capture runs; pages left are skipped with a note.
pub const CAPTURE_DEADLINE: Duration = Duration::from_secs(6 * 60);
/// Browser time set aside before each render: the longest a render may run
/// (the browser adapter's call timeout). Settled at the browser's own report.
pub const RENDER_RESERVE_MS: u64 = 120_000;
/// A reservation never settled after this long is charged in full and
/// closed.
pub const RESERVATION_EXPIRY: Duration = Duration::from_secs(10 * 60);
/// Most redirects followed, each checked, before a capture gives up.
pub const MAX_REDIRECTS: u8 = 10;
/// Visible text kept per page.
pub const MAX_PAGE_TEXT_CHARS: usize = 12_000;
/// Sections kept per view.
pub const MAX_SECTIONS: usize = 40;
/// Navigation links kept per page.
pub const MAX_NAV_LINKS: usize = 40;
/// The score a rebuild must reach to pass, unless the caller asks for
/// another.
pub const DEFAULT_PASS_SCORE: f64 = 0.9;
/// Edit-and-compare rounds the guidance allows before showing the person.
pub const MAX_COMPARE_ROUNDS: u8 = 5;
/// Worst differences a comparison names.
pub const MAX_DIFFERENCES: usize = 8;

/// Limits a deployment can set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Browser milliseconds a business may use per UTC day, captures and
    /// comparisons together.
    pub daily_browser_ms: u64,
}

impl Default for Limits {
    /// One browser hour per business per day.
    fn default() -> Self {
        Self {
            daily_browser_ms: 60 * 60 * 1000,
        }
    }
}
