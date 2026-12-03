//! The use cases: capture a site, read a captured page, compare a rebuild,
//! import a capture.

mod capture;
mod compare_page;
mod import_site;
#[cfg(test)]
mod test;

use std::sync::Arc;

use macro_user_id::user_id::MacroUserIdStr;
use serde::Serialize;
use url::Url;
use uuid::Uuid;

pub use capture::{CaptureRequest, Captured};
pub use compare_page::{
    CompareRequest, CompareTarget, Comparison, SideBySide, allowed_origins, app_document,
};
pub use import_site::{ImportTarget, Imported};

use super::document;
use super::imaging::{self, ImageError};
use super::import::ImportError;
use super::limits::{Limits, MAX_DOCUMENT_BYTES, MAX_REDIRECTS, RENDER_RESERVE_MS};
use super::models::{CaptureId, PageCapture, SiteCapture, Width};
use super::outline;
use super::ownership::{self, CheckError, NotOwned};
use super::ports::{
    Apps, Browser, BrowserError, BrowserUse, CaptureFiles, CaptureStore, OwnedHosts, PublicWeb,
    RenderTarget, Rendered, Reservation, SiteProjects, StoreError, Teams, WorkspaceError,
};

/// An image for the model: a PNG, as the tool media contract takes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModelImage {
    /// Always `image`.
    pub r#type: &'static str,
    /// Always `image/png`.
    pub media_type: &'static str,
    /// The PNG, base64.
    pub data: String,
}

impl ModelImage {
    /// A PNG for the model.
    pub fn png(bytes: &[u8]) -> Self {
        use base64::Engine;
        Self {
            r#type: "image",
            media_type: "image/png",
            data: base64::engine::general_purpose::STANDARD.encode(bytes),
        }
    }
}

/// Why a use case failed, in words safe to show.
#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    /// Not a public web address.
    #[error(
        "that is not a public web address. Give the site's address, like https://www.example.com"
    )]
    BadUrl,
    /// The page sends visitors to a site the business has not shown it
    /// controls.
    #[error(
        "{from} sends visitors to {to}, which this business has not shown it controls, so it \
         was not captured. Capture {to} itself, after connecting it or adding its DNS record."
    )]
    LeavesSite {
        /// The address asked for.
        from: String,
        /// Where it went.
        to: String,
    },
    /// The person is not on a business.
    #[error("the person is not on a business, so there is nowhere to keep a capture")]
    NoTeam,
    /// The site is not the business's.
    #[error(transparent)]
    NotOwned(#[from] NotOwned),
    /// The business used today's browser time.
    #[error(
        "this business has used today's browser time for capturing and comparing sites. It \
         resets at midnight UTC."
    )]
    DailyLimit,
    /// No browser in this deployment.
    #[error("capturing sites is not available here yet")]
    NotConfigured,
    /// No such capture for this business.
    #[error("no capture {0} exists for this business; run CaptureSite first")]
    NoCapture(CaptureId),
    /// No such page in the capture.
    #[error("the capture has no page {0}; ReadSiteCapture lists its pages")]
    NoPage(usize),
    /// The browser could not draw the page.
    #[error("the page could not be drawn: {0}")]
    Browser(String),
    /// The import could not be made.
    #[error(transparent)]
    Import(#[from] ImportError),
    /// The workspace refused.
    #[error("{0}")]
    Workspace(String),
    /// Site projects are off in this deployment.
    #[error("site projects are not available here; import as an app instead")]
    NoProjects,
    /// Anything else.
    #[error("the capture could not be finished; try again")]
    Internal(rootcause::Report),
}

impl From<StoreError> for CaptureError {
    fn from(error: StoreError) -> Self {
        Self::Internal(rootcause::Report::new(error).into_dynamic())
    }
}

impl From<WorkspaceError> for CaptureError {
    fn from(error: WorkspaceError) -> Self {
        match error {
            WorkspaceError::Refused(text) => Self::Workspace(text),
            WorkspaceError::Internal(report) => Self::Internal(report),
        }
    }
}

impl From<ImageError> for CaptureError {
    fn from(error: ImageError) -> Self {
        Self::Internal(rootcause::Report::new(error).into_dynamic())
    }
}

impl From<BrowserError> for CaptureError {
    fn from(error: BrowserError) -> Self {
        match error {
            BrowserError::NotConfigured => Self::NotConfigured,
            BrowserError::Failed { message, .. } => Self::Browser(message),
            BrowserError::Unanswered(message) => Self::Browser(message),
            BrowserError::Internal(report) => Self::Internal(report),
        }
    }
}

impl From<CheckError> for CaptureError {
    fn from(error: CheckError) -> Self {
        match error {
            CheckError::NotOwned(refusal) => Self::NotOwned(refusal),
            CheckError::Internal(report) => Self::Internal(report),
        }
    }
}

/// What the use cases run on.
#[derive(Clone)]
pub struct SiteCapturePorts {
    /// The browser.
    pub browser: Arc<dyn Browser>,
    /// The public web, for robots.txt, stylesheets and assets.
    pub web: Arc<dyn PublicWeb>,
    /// The person's business.
    pub teams: Arc<dyn Teams>,
    /// The person's files.
    pub files: Arc<dyn CaptureFiles>,
    /// The person's apps.
    pub apps: Arc<dyn Apps>,
    /// Site projects, where code projects are on.
    pub projects: Option<Arc<dyn SiteProjects>>,
    /// The business's hostnames and public DNS.
    pub hosts: Arc<dyn OwnedHosts>,
    /// Storage.
    pub store: Arc<dyn CaptureStore>,
}

/// The site capture use cases.
#[derive(Clone)]
pub struct SiteCaptures {
    ports: SiteCapturePorts,
    limits: Limits,
}

/// One captured page with its screenshots for the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageRead {
    /// The page.
    pub page: PageCapture,
    /// Its place in the capture, from 1.
    pub number: usize,
    /// How many pages the capture holds.
    pub of: usize,
    /// Its desktop and phone screenshots as sheets.
    pub images: Vec<ModelImage>,
}

impl SiteCaptures {
    /// The use cases over `ports` with `limits`.
    pub fn new(ports: SiteCapturePorts, limits: Limits) -> Self {
        Self { ports, limits }
    }

    async fn team(&self, user: &MacroUserIdStr<'static>) -> Result<Uuid, CaptureError> {
        self.ports
            .teams
            .team_of(user)
            .await?
            .ok_or(CaptureError::NoTeam)
    }

    /// Follow `url`'s redirects ourselves, one hop at a time with
    /// redirects off, and answer the final address once every hop is on a
    /// proven domain. Nothing the page can write takes part. With
    /// `may_prove`, a hop to a new host is checked on its own (and logged)
    /// and joins `proven` when the business controls it too; without it, a
    /// hop off the proven domains is refused.
    async fn checked_route(
        &self,
        team: Uuid,
        user: &MacroUserIdStr<'static>,
        url: &Url,
        confirmed: bool,
        may_prove: bool,
        proven: &mut Vec<ownership::Proven>,
    ) -> Result<Url, CaptureError> {
        let mut current = url.clone();
        for _ in 0..=MAX_REDIRECTS {
            self.cover(team, user, url, &current, confirmed, may_prove, proven)
                .await?;
            let hop = self.ports.web.hop(&current).await.map_err(|_| {
                CaptureError::Browser(format!(
                    "{current} could not be reached to check where it leads"
                ))
            })?;
            let next = match (hop.status, hop.location) {
                (300..=399, Some(location)) => {
                    current
                        .join(&location)
                        .map_err(|_| CaptureError::LeavesSite {
                            from: url.to_string(),
                            to: location.clone(),
                        })?
                }
                _ => return Ok(current),
            };
            current = next;
        }
        Err(CaptureError::Browser(format!(
            "{url} redirects more than {MAX_REDIRECTS} times"
        )))
    }

    /// The page at `url` (an address `checked_route` answered) as a
    /// document to hand the browser: fetched by us, only HTML, within the
    /// size cap, from exactly that address (a redirect now is refused), with
    /// a `<base>` of it first in its head.
    async fn fetch_page(&self, url: &Url) -> Result<String, CaptureError> {
        let fetched = self
            .ports
            .web
            .get_direct(url, MAX_DOCUMENT_BYTES)
            .await
            .map_err(|error| CaptureError::Browser(format!("{url} could not be read: {error}")))?;
        // `checked_route` already followed every hop, so the address must
        // answer itself now; a redirect at this step is refused, never
        // followed.
        if (300..400).contains(&fetched.status) || fetched.url != *url {
            return Err(CaptureError::LeavesSite {
                from: url.to_string(),
                to: "a redirect when the page was read".to_owned(),
            });
        }
        if !(200..300).contains(&fetched.status) {
            return Err(CaptureError::Browser(format!(
                "{url} answered {}",
                fetched.status
            )));
        }
        let html = fetched
            .content_type
            .as_deref()
            .is_some_and(|kind| kind == "text/html" || kind == "application/xhtml+xml");
        if !html {
            return Err(CaptureError::Browser(format!("{url} is not a web page")));
        }
        if fetched.truncated {
            return Err(CaptureError::Browser(format!(
                "{url} is larger than {} MB",
                MAX_DOCUMENT_BYTES / (1024 * 1024)
            )));
        }
        Ok(document::with_base(
            &String::from_utf8_lossy(&fetched.bytes),
            url,
        ))
    }

    /// Make sure `reached` is a public name covered by a proof; check a new
    /// host on its own only when `may_prove`. Refuse otherwise.
    #[expect(clippy::too_many_arguments, reason = "one use case's own state")]
    async fn cover(
        &self,
        team: Uuid,
        user: &MacroUserIdStr<'static>,
        start: &Url,
        reached: &Url,
        confirmed: bool,
        may_prove: bool,
        proven: &mut Vec<ownership::Proven>,
    ) -> Result<(), CaptureError> {
        let leaves = || CaptureError::LeavesSite {
            from: start.to_string(),
            to: reached.to_string(),
        };
        if !matches!(reached.scheme(), "http" | "https")
            || !reached.username().is_empty()
            || reached.password().is_some()
        {
            return Err(leaves());
        }
        let host = checked_host(reached).map_err(|_| leaves())?;
        if proven.iter().any(|proof| proof.covers(&host)) {
            return Ok(());
        }
        if !may_prove {
            return Err(leaves());
        }
        let proof = ownership::check(
            self.ports.hosts.as_ref(),
            self.ports.store.as_ref(),
            team,
            user,
            &host,
            confirmed,
        )
        .await
        .map_err(|error| match error {
            CheckError::NotOwned(_) => leaves(),
            CheckError::Internal(report) => CaptureError::Internal(report),
        })?;
        proven.push(proof);
        Ok(())
    }

    /// Draw `target` at both widths at once, each render paid for from the
    /// business's daily browser time: the worst case is set aside first (one
    /// atomic step against the cap, refused when it would pass it), and
    /// settled at what the browser reported afterwards. A render the browser
    /// reported no time for is charged the call's whole time (an upper bound
    /// on its browser time); one that got no answer keeps its whole
    /// reservation. Nothing is charged more than its reservation. A storage
    /// error refuses the render.
    async fn render_both(
        &self,
        team: Uuid,
        user: &MacroUserIdStr<'static>,
        kind: BrowserUse,
        target: &RenderTarget,
    ) -> Result<[Result<(Rendered, String), BrowserError>; 2], CaptureError> {
        let reserve = |ms| {
            self.ports
                .store
                .reserve_browser_time(team, ms, self.limits.daily_browser_ms)
        };
        let Some(desktop_hold) = reserve(RENDER_RESERVE_MS).await? else {
            return Err(CaptureError::DailyLimit);
        };
        let Some(phone_hold) = reserve(RENDER_RESERVE_MS).await? else {
            self.settle(team, user, kind, &desktop_hold, 0).await;
            return Err(CaptureError::DailyLimit);
        };

        let (desktop_mark, phone_mark) = (outline::new_mark(), outline::new_mark());
        let (desktop, phone) = futures::join!(
            self.ports
                .browser
                .render(target, Width::Desktop, &desktop_mark),
            self.ports.browser.render(target, Width::Phone, &phone_mark),
        );
        for (result, hold) in [(&desktop, &desktop_hold), (&phone, &phone_hold)] {
            let used = match result {
                Ok(rendered) => rendered.charged_ms(hold.ms),
                Err(error) => error.charged_ms(hold.ms),
            };
            self.settle(team, user, kind, hold, used).await;
        }
        Ok([
            desktop.map(|rendered| (rendered, desktop_mark)),
            phone.map(|rendered| (rendered, phone_mark)),
        ])
    }

    async fn settle(
        &self,
        team: Uuid,
        user: &MacroUserIdStr<'static>,
        kind: BrowserUse,
        hold: &Reservation,
        used: u64,
    ) {
        // A settle that fails leaves the whole reservation counted: the cap
        // errs toward refusing, never toward more browser time, and the
        // reservation is charged in full when it expires.
        let _ = self
            .ports
            .store
            .settle_browser_time(team, user.as_ref(), kind, hold, used)
            .await
            .inspect_err(|error| {
                tracing::warn!(
                    error = ?error,
                    reservation_id = %hold.id,
                    reserved_ms = hold.ms,
                    used_ms = used,
                    "browser time was not settled; it stays reserved in full"
                );
            });
    }

    /// Page `number` (from 1) of capture `id`, with its screenshots.
    #[tracing::instrument(name = "site_capture.read", skip_all, fields(capture_id = %id), err)]
    pub async fn read(
        &self,
        user: &MacroUserIdStr<'static>,
        id: CaptureId,
        number: usize,
    ) -> Result<PageRead, CaptureError> {
        let team = self.team(user).await?;
        let capture = self
            .ports
            .store
            .report(team, id)
            .await?
            .ok_or(CaptureError::NoCapture(id))?;
        let index = number.checked_sub(1).ok_or(CaptureError::NoPage(number))?;
        let page = capture
            .pages
            .get(index)
            .cloned()
            .ok_or(CaptureError::NoPage(number))?;
        let mut images = Vec::new();
        for width in Width::ALL {
            if let Some(shot) = self.ports.store.shot(team, id, index, width).await? {
                images.push(ModelImage::png(&imaging::sheet_png(&imaging::decode(
                    &shot.jpeg,
                )?)?));
            }
        }
        Ok(PageRead {
            page,
            number,
            of: capture.pages.len(),
            images,
        })
    }

    /// The capture's report.
    pub async fn report(
        &self,
        user: &MacroUserIdStr<'static>,
        id: CaptureId,
    ) -> Result<SiteCapture, CaptureError> {
        let team = self.team(user).await?;
        self.ports
            .store
            .report(team, id)
            .await?
            .ok_or(CaptureError::NoCapture(id))
    }
}

/// The page's address as given, or with `https://` added to a bare name.
pub fn page_url(input: &str) -> Result<Url, CaptureError> {
    let input = input.trim();
    let with_scheme = if input.contains("://") {
        input.to_owned()
    } else {
        format!("https://{input}")
    };
    let url = Url::parse(&with_scheme).map_err(|_| CaptureError::BadUrl)?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(CaptureError::BadUrl);
    }
    checked_host(&url)?;
    Ok(url)
}

/// The host of `url` when it is a public website's name: never an IP
/// address, a local, private or metadata name, or a name outside the
/// Public Suffix List.
pub fn checked_host(url: &Url) -> Result<String, CaptureError> {
    match url.host() {
        Some(url::Host::Domain(host)) => {
            ownership::public_host(host).map_err(|_| CaptureError::BadUrl)
        }
        _ => Err(CaptureError::BadUrl),
    }
}
