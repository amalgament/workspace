//! What capturing needs: a browser, the public web, the person's workspace
//! (team, files, apps, site projects), the business's own hostnames and DNS,
//! and storage.
//!
//! Every port is object-safe (`#[async_trait]`) because the composition root
//! (`ai_tools`) supplies `Arc<dyn Port>`s built from crates this one does not
//! depend on.

use chrono::{DateTime, Utc};
use macro_user_id::user_id::MacroUserIdStr;
use url::Url;
use uuid::Uuid;

use super::models::{CaptureId, SiteCapture, StoredShot, Width};

/// How a document is drawn: the browser is always handed the document as
/// content and never navigates; the kind decides what it may still load.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderKind {
    /// A page of the person's site, fetched and checked by us: it may load
    /// its scripts, styles, fonts, images and data, but make no document
    /// request (no navigation, no frames).
    Page,
    /// A workspace app's code: it may load only images, fonts and
    /// stylesheets (bounded by its content policy to its image hosts).
    App,
}

/// What to draw: a whole HTML document, handed to the browser as content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderTarget {
    /// The document. A page's carries a `<base href>` of its checked address
    /// first in its head, so its own relative addresses resolve.
    pub document: String,
    /// What it may load.
    pub kind: RenderKind,
}

/// A page as the browser drew it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rendered {
    /// The full-page screenshot, PNG.
    pub png: Vec<u8>,
    /// The rendered document, with the outline the capture script left in it
    /// (see [`crate::domain::outline`]).
    pub html: String,
    /// Browser time the render used, in milliseconds, as the browser
    /// reported it; `None` when it did not say.
    pub browser_ms: Option<u64>,
    /// How long the whole call took, in milliseconds, from sending the
    /// request to reading the last of the answer: an upper bound on the
    /// browser time, charged when the browser did not say.
    pub wall_ms: u64,
}

impl Rendered {
    /// The browser time to charge for this render, given what was reserved:
    /// what the browser reported, or the call's whole time when it reported
    /// nothing, and never more than the reservation.
    pub fn charged_ms(&self, reserved: u64) -> u64 {
        self.browser_ms.unwrap_or(self.wall_ms).min(reserved)
    }
}

/// Why the browser could not draw a page.
#[derive(Debug, thiserror::Error)]
pub enum BrowserError {
    /// No browser is set up in this deployment.
    #[error("the browser is not set up here")]
    NotConfigured,
    /// The browser answered that it could not draw the page; safe to show.
    /// A refused render is charged what the browser reported, or the call's
    /// whole time when it reported nothing.
    #[error("{message}")]
    Failed {
        /// In plain words.
        message: String,
        /// Browser time it reported, or the call's whole time in
        /// milliseconds when it reported none.
        browser_ms: u64,
    },
    /// No answer: the render may have run in full, so it is charged in full.
    #[error("{0}")]
    Unanswered(String),
    /// Anything else, charged in full.
    #[error("the browser could not be reached")]
    Internal(rootcause::Report),
}

impl BrowserError {
    /// The browser time to charge for this failure, given what was reserved.
    pub fn charged_ms(&self, reserved: u64) -> u64 {
        match self {
            Self::NotConfigured => 0,
            Self::Failed { browser_ms, .. } => (*browser_ms).min(reserved),
            Self::Unanswered(_) | Self::Internal(_) => reserved,
        }
    }
}

/// A real browser that draws pages.
#[async_trait::async_trait]
pub trait Browser: Send + Sync {
    /// Draw `target` at `width`, run the capture script in it (which leaves
    /// its outline in the element named `mark`), and take a full-page
    /// screenshot.
    async fn render(
        &self,
        target: &RenderTarget,
        width: Width,
        mark: &str,
    ) -> Result<Rendered, BrowserError>;
}

/// A file read from the public web.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetched {
    /// Where it was read from, after redirects.
    pub url: Url,
    /// Its HTTP status.
    pub status: u16,
    /// Its media type, lower case, without parameters.
    pub content_type: Option<String>,
    /// Its bytes, up to the cap asked for.
    pub bytes: Vec<u8>,
    /// Whether the cap cut it short.
    pub truncated: bool,
}

/// Why a public fetch failed, in words safe to show.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct FetchError(pub String);

/// One answer to a request made without following redirects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hop {
    /// Its HTTP status.
    pub status: u16,
    /// Where it redirects, as the server wrote it, for a 3xx answer.
    pub location: Option<String>,
}

/// Fetches from public internet addresses only: no cookies, no credentials.
#[async_trait::async_trait]
pub trait PublicWeb: Send + Sync {
    /// GET `url`, reading at most `max_bytes`.
    async fn get(&self, url: &Url, max_bytes: usize) -> Result<Fetched, FetchError>;

    /// GET `url`, reading at most `max_bytes`, following no redirect: a 3xx
    /// comes back as it is, with no body.
    async fn get_direct(&self, url: &Url, max_bytes: usize) -> Result<Fetched, FetchError>;

    /// GET `url` without following a redirect, so the caller checks every
    /// hop itself.
    async fn hop(&self, url: &Url) -> Result<Hop, FetchError>;
}

/// Why the workspace refused or failed, in words safe to show.
#[derive(Debug, thiserror::Error)]
pub enum WorkspaceError {
    /// The person may not do this, or it does not exist; safe to show.
    #[error("{0}")]
    Refused(String),
    /// Anything else.
    #[error("the workspace could not be reached")]
    Internal(rootcause::Report),
}

/// The person's business.
#[async_trait::async_trait]
pub trait Teams: Send + Sync {
    /// The business `user` belongs to, if any.
    async fn team_of(&self, user: &MacroUserIdStr<'static>)
    -> Result<Option<Uuid>, WorkspaceError>;
}

/// Files in the person's own workspace.
#[async_trait::async_trait]
pub trait CaptureFiles: Send + Sync {
    /// Make a folder owned by `user`; answers its id.
    async fn create_folder(
        &self,
        user: &MacroUserIdStr<'static>,
        name: &str,
    ) -> Result<String, WorkspaceError>;

    /// Save `bytes` as a file owned by `user` in `folder`; answers its id.
    async fn save(
        &self,
        user: &MacroUserIdStr<'static>,
        folder: Option<&str>,
        name: &str,
        bytes: Vec<u8>,
    ) -> Result<String, WorkspaceError>;
}

/// A workspace app's current code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPage {
    /// Its name.
    pub name: String,
    /// Markup inside `<body>`.
    pub html: String,
    /// Its stylesheet.
    pub css: String,
    /// Its script.
    pub js: String,
    /// The image hosts its manifest declares.
    pub image_hosts: Vec<String>,
}

/// A new app made from an imported page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSiteApp {
    /// Its name.
    pub name: String,
    /// Markup inside `<body>`.
    pub html: String,
    /// Its stylesheet.
    pub css: String,
    /// The hosts its images load from.
    pub image_hosts: Vec<String>,
}

/// A file of a new site project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectFile {
    /// Its path in the project.
    pub path: String,
    /// Its bytes.
    pub bytes: Vec<u8>,
}

/// Something the import made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Created {
    /// Its id.
    pub id: Uuid,
    /// The tag that links it in a reply, for an app.
    pub mention: Option<String>,
}

/// Workspace apps, as the person.
#[async_trait::async_trait]
pub trait Apps: Send + Sync {
    /// The app's current code, when `user` may open it.
    async fn page(
        &self,
        user: &MacroUserIdStr<'static>,
        app: Uuid,
    ) -> Result<AppPage, WorkspaceError>;

    /// Create an app owned by `user`.
    async fn create(
        &self,
        user: &MacroUserIdStr<'static>,
        app: NewSiteApp,
    ) -> Result<Created, WorkspaceError>;
}

/// Code projects of kind site, as the person.
#[async_trait::async_trait]
pub trait SiteProjects: Send + Sync {
    /// Create a site project on `team` holding `files`.
    async fn create(
        &self,
        user: &MacroUserIdStr<'static>,
        team: Uuid,
        name: &str,
        files: Vec<ProjectFile>,
    ) -> Result<Created, WorkspaceError>;
}

/// Why a lookup of the business's hostnames or of public DNS failed.
#[derive(Debug, thiserror::Error)]
#[error("the domain check could not be finished")]
pub struct OwnershipLookupError(pub rootcause::Report);

/// The business's own hostnames and public DNS.
#[async_trait::async_trait]
pub trait OwnedHosts: Send + Sync {
    /// The business's live connected hostnames (Domains).
    async fn live_hostnames(&self, team: Uuid) -> Result<Vec<String>, OwnershipLookupError>;

    /// The TXT values at `name`.
    async fn txt(&self, name: &str) -> Result<Vec<String>, OwnershipLookupError>;
}

/// One ownership check, kept as a record of who captured what and why it
/// was allowed or refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnershipLog {
    /// The business.
    pub team_id: Uuid,
    /// The person.
    pub user_id: String,
    /// The hostname asked for.
    pub host: String,
    /// `connected_domain`, `dns_record`, `email_domain` or `refused`.
    pub outcome: &'static str,
    /// The connected hostname or the reason, in words.
    pub detail: String,
}

/// Browser time set aside for one render.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reservation {
    /// Its id; settling it twice is a no-op.
    pub id: Uuid,
    /// The UTC day it counts against.
    pub day: chrono::NaiveDate,
    /// How much was set aside.
    pub ms: u64,
}

/// What kind of browser use a row records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserUse {
    /// CaptureSite.
    Capture,
    /// ComparePage.
    Compare,
}

impl BrowserUse {
    /// Its stored name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Capture => "capture",
            Self::Compare => "compare",
        }
    }
}

/// A capture as stored: the report, each page's rendered document for an
/// import, and the screenshots comparisons are scored against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCapture {
    /// The business.
    pub team_id: Uuid,
    /// The person who captured it.
    pub user_id: String,
    /// When.
    pub created_at: DateTime<Utc>,
    /// The report the tools return.
    pub capture: SiteCapture,
    /// Each page's rendered desktop document, in page order.
    pub documents: Vec<String>,
    /// The scaled screenshots.
    pub shots: Vec<StoredShot>,
    /// Downloaded stylesheet texts by their address, for an import.
    pub stylesheets: Vec<(String, String)>,
}

/// Why storage failed.
#[derive(Debug, thiserror::Error)]
#[error("capture storage failed")]
pub struct StoreError(pub rootcause::Report);

/// Captures, browser use and ownership checks.
#[async_trait::async_trait]
pub trait CaptureStore: Send + Sync {
    /// The TXT token the business adds for `site`; made on first ask.
    async fn ownership_token(&self, team: Uuid, site: &str) -> Result<String, StoreError>;

    /// Keep a record of one ownership check.
    async fn log_ownership(&self, entry: &OwnershipLog) -> Result<(), StoreError>;

    /// Set aside `ms` of the business's browser time for today (UTC), only
    /// when today's total (settled time plus every unsettled reservation at
    /// its full amount) stays within `cap`; `None` when it would not. The
    /// check and the addition are one atomic step, so concurrent renders
    /// cannot pass the cap together. Reservations older than
    /// [`crate::domain::limits::RESERVATION_EXPIRY`] that were never settled
    /// (a crashed render) are first charged in full and closed.
    async fn reserve_browser_time(
        &self,
        team: Uuid,
        ms: u64,
        cap: u64,
    ) -> Result<Option<Reservation>, StoreError>;

    /// Settle a reservation at what the render used (at most what was
    /// reserved), and record the use, once: settling a settled one (or one
    /// already charged in full for being too old) changes nothing.
    async fn settle_browser_time(
        &self,
        team: Uuid,
        user: &str,
        kind: BrowserUse,
        reservation: &Reservation,
        used_ms: u64,
    ) -> Result<(), StoreError>;

    /// Store a finished capture.
    async fn save(&self, capture: &StoredCapture) -> Result<(), StoreError>;

    /// A capture of `team`'s, without its documents and shots.
    async fn report(&self, team: Uuid, id: CaptureId) -> Result<Option<SiteCapture>, StoreError>;

    /// One page's stored screenshot at one width.
    async fn shot(
        &self,
        team: Uuid,
        id: CaptureId,
        page: usize,
        width: Width,
    ) -> Result<Option<StoredShot>, StoreError>;

    /// A whole capture of `team`'s, for an import.
    async fn full(&self, team: Uuid, id: CaptureId) -> Result<Option<StoredCapture>, StoreError>;
}
