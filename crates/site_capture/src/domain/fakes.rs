//! In-memory ports, for tests, CI and the bench: no network, no database.
//! The browser draws recorded pages ([`RecordedBrowser`]).

use std::collections::BTreeMap;
use std::sync::Mutex;

use macro_user_id::user_id::MacroUserIdStr;
use url::Url;
use uuid::Uuid;

use super::models::{CaptureId, SiteCapture, StoredShot, Width};
use super::ports::{
    AppPage, Apps, Browser, BrowserError, BrowserUse, CaptureFiles, CaptureStore, Created,
    FetchError, Fetched, Hop, NewSiteApp, OwnedHosts, OwnershipLog, OwnershipLookupError,
    ProjectFile, PublicWeb, RenderKind, RenderTarget, Rendered, Reservation, SiteProjects,
    StoreError, Teams, WorkspaceError,
};

/// A page the recorded browser draws: its screenshot and its rendered
/// document with the outline in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedPage {
    /// PNG.
    pub png: Vec<u8>,
    /// The rendered document.
    pub html: String,
}

/// A browser that draws recorded pages, keyed by address (or `html:` for
/// HTML targets) and width. A recorded document names its outline element
/// [`super::outline::MARK_PLACEHOLDER`]; the browser gives it the render's
/// own name, as the real capture script does.
#[derive(Debug, Default)]
pub struct RecordedBrowser {
    /// The pages it can draw.
    pub pages: Mutex<BTreeMap<(String, Width), RecordedPage>>,
    /// What it was asked to draw, in order.
    pub drawn: Mutex<Vec<(String, Width)>>,
    /// Every document it was handed, with its kind, in order.
    pub documents: Mutex<Vec<(RenderKind, String)>>,
    /// Browser time it reports per render; `None` reports none.
    pub ms_per_render: Option<u64>,
    /// How long each call takes, in milliseconds.
    pub wall_ms_per_render: u64,
}

impl RecordedBrowser {
    /// Record `page` for `key` at `width`.
    pub fn record(&self, key: &str, width: Width, page: RecordedPage) {
        if let Ok(mut pages) = self.pages.lock() {
            pages.insert((key.to_owned(), width), page);
        }
    }

    /// A recorded page as a real browser hands it back: a page recorded the
    /// way [`rendered_document`] writes it is drawn inside the document it
    /// was sent (behind its base and guard); anything else (another
    /// document, such as the browser's error page) comes back as it is.
    pub fn drawn_in(sent: &str, recorded: &str) -> String {
        const START: &str = "<!doctype html><html><head>";
        let Some(rest) = recorded.strip_prefix(START) else {
            return recorded.to_owned();
        };
        let start = sent
            .find("</script>")
            .and_then(|end| sent.get(..end + "</script>".len()))
            .unwrap_or(START);
        format!("{start}{rest}")
    }

    /// The key a target is recorded under: a page's checked address (its
    /// `<base>`), or `html:` for an app.
    pub fn key(target: &RenderTarget) -> String {
        match target.kind {
            RenderKind::Page => {
                super::document::base_of(&target.document).unwrap_or_else(|| "page:".to_owned())
            }
            RenderKind::App => "html:".to_owned(),
        }
    }
}

#[async_trait::async_trait]
impl Browser for RecordedBrowser {
    async fn render(
        &self,
        target: &RenderTarget,
        width: Width,
        mark: &str,
    ) -> Result<Rendered, BrowserError> {
        let key = Self::key(target);
        if let Ok(mut drawn) = self.drawn.lock() {
            drawn.push((key.clone(), width));
        }
        if let Ok(mut documents) = self.documents.lock() {
            documents.push((target.kind, target.document.clone()));
        }
        let page = self
            .pages
            .lock()
            .ok()
            .and_then(|pages| pages.get(&(key.clone(), width)).cloned())
            .ok_or_else(|| BrowserError::Failed {
                message: format!("{key} did not load"),
                browser_ms: 0,
            })?;
        let html = page.html.replace(super::outline::MARK_PLACEHOLDER, mark);
        Ok(Rendered {
            png: page.png,
            html: match target.kind {
                RenderKind::Page => Self::drawn_in(&target.document, &html),
                RenderKind::App => html,
            },
            browser_ms: self.ms_per_render,
            wall_ms: self.wall_ms_per_render,
        })
    }
}

/// Public files by address; anything else is not found (404).
#[derive(Debug, Default)]
pub struct RecordedWeb {
    /// Files by address: media type and bytes.
    pub files: Mutex<BTreeMap<String, (String, Vec<u8>)>>,
    /// Addresses that redirect (one hop each), to where.
    pub redirects: Mutex<BTreeMap<String, String>>,
    /// Addresses that redirect only when their body is fetched (after their
    /// hop was checked), to where.
    pub bounces: Mutex<BTreeMap<String, String>>,
    /// Hops checked, in order.
    pub hops: Mutex<Vec<String>>,
    /// What was asked for, in order.
    pub asked: Mutex<Vec<String>>,
}

impl RecordedWeb {
    /// Record a file.
    pub fn record(&self, url: &str, content_type: &str, bytes: &[u8]) {
        if let Ok(mut files) = self.files.lock() {
            files.insert(url.to_owned(), (content_type.to_owned(), bytes.to_vec()));
        }
    }
}

#[async_trait::async_trait]
impl PublicWeb for RecordedWeb {
    async fn get(&self, url: &Url, max_bytes: usize) -> Result<Fetched, FetchError> {
        if let Ok(mut asked) = self.asked.lock() {
            asked.push(url.to_string());
        }
        let file = self
            .files
            .lock()
            .map_err(|_| FetchError("unavailable".to_owned()))?
            .get(url.as_str())
            .cloned();
        Ok(match file {
            Some((content_type, bytes)) => Fetched {
                url: url.clone(),
                status: 200,
                content_type: Some(content_type),
                truncated: bytes.len() > max_bytes,
                bytes: bytes.into_iter().take(max_bytes).collect(),
            },
            None => Fetched {
                url: url.clone(),
                status: 404,
                content_type: None,
                bytes: Vec::new(),
                truncated: false,
            },
        })
    }

    async fn get_direct(&self, url: &Url, max_bytes: usize) -> Result<Fetched, FetchError> {
        let bounce = self
            .bounces
            .lock()
            .map_err(|_| FetchError("unavailable".to_owned()))?
            .contains_key(url.as_str())
            || self
                .redirects
                .lock()
                .map_err(|_| FetchError("unavailable".to_owned()))?
                .contains_key(url.as_str());
        if bounce {
            if let Ok(mut asked) = self.asked.lock() {
                asked.push(url.to_string());
            }
            return Ok(Fetched {
                url: url.clone(),
                status: 302,
                content_type: None,
                bytes: Vec::new(),
                truncated: false,
            });
        }
        self.get(url, max_bytes).await
    }

    async fn hop(&self, url: &Url) -> Result<Hop, FetchError> {
        if let Ok(mut hops) = self.hops.lock() {
            hops.push(url.to_string());
        }
        let location = self
            .redirects
            .lock()
            .map_err(|_| FetchError("unavailable".to_owned()))?
            .get(url.as_str())
            .cloned();
        Ok(match location {
            Some(location) => Hop {
                status: 302,
                location: Some(location),
            },
            None => Hop {
                status: 200,
                location: None,
            },
        })
    }
}

/// A file the workspace saved: its id, folder, name and size.
pub type SavedFile = (String, Option<String>, String, usize);

/// A workspace in memory: one team for everyone, files, apps and projects.
#[derive(Debug, Default)]
pub struct MemoryWorkspace {
    /// The team everyone is on; `None` for no team.
    pub team: Option<Uuid>,
    /// Saved files: id, folder, name, size.
    pub files: Mutex<Vec<SavedFile>>,
    /// Folders made: id, name.
    pub folders: Mutex<Vec<(String, String)>>,
    /// Apps by id.
    pub apps: Mutex<BTreeMap<Uuid, AppPage>>,
    /// Apps made by an import.
    pub created_apps: Mutex<Vec<NewSiteApp>>,
    /// Site projects made by an import: name and files.
    pub projects: Mutex<Vec<(String, Vec<ProjectFile>)>>,
}

#[async_trait::async_trait]
impl Teams for MemoryWorkspace {
    async fn team_of(&self, _: &MacroUserIdStr<'static>) -> Result<Option<Uuid>, WorkspaceError> {
        Ok(self.team)
    }
}

#[async_trait::async_trait]
impl CaptureFiles for MemoryWorkspace {
    async fn create_folder(
        &self,
        _: &MacroUserIdStr<'static>,
        name: &str,
    ) -> Result<String, WorkspaceError> {
        let id = Uuid::now_v7().to_string();
        if let Ok(mut folders) = self.folders.lock() {
            folders.push((id.clone(), name.to_owned()));
        }
        Ok(id)
    }

    async fn save(
        &self,
        _: &MacroUserIdStr<'static>,
        folder: Option<&str>,
        name: &str,
        bytes: Vec<u8>,
    ) -> Result<String, WorkspaceError> {
        let id = Uuid::now_v7().to_string();
        if let Ok(mut files) = self.files.lock() {
            files.push((
                id.clone(),
                folder.map(str::to_owned),
                name.to_owned(),
                bytes.len(),
            ));
        }
        Ok(id)
    }
}

#[async_trait::async_trait]
impl Apps for MemoryWorkspace {
    async fn page(
        &self,
        _: &MacroUserIdStr<'static>,
        app: Uuid,
    ) -> Result<AppPage, WorkspaceError> {
        self.apps
            .lock()
            .ok()
            .and_then(|apps| apps.get(&app).cloned())
            .ok_or_else(|| WorkspaceError::Refused(format!("No app with id {app} exists.")))
    }

    async fn create(
        &self,
        _: &MacroUserIdStr<'static>,
        app: NewSiteApp,
    ) -> Result<Created, WorkspaceError> {
        if let Ok(mut created) = self.created_apps.lock() {
            created.push(app);
        }
        Ok(Created {
            id: Uuid::now_v7(),
            mention: Some("<m-document-mention>app</m-document-mention>".to_owned()),
        })
    }
}

#[async_trait::async_trait]
impl SiteProjects for MemoryWorkspace {
    async fn create(
        &self,
        _: &MacroUserIdStr<'static>,
        _: Uuid,
        name: &str,
        files: Vec<ProjectFile>,
    ) -> Result<Created, WorkspaceError> {
        if let Ok(mut projects) = self.projects.lock() {
            projects.push((name.to_owned(), files));
        }
        Ok(Created {
            id: Uuid::now_v7(),
            mention: None,
        })
    }
}

/// The business's hostnames and public DNS in memory.
#[derive(Debug, Default)]
pub struct MemoryHosts {
    /// Live connected hostnames.
    pub connected: Vec<String>,
    /// TXT values by name.
    pub txt: Mutex<BTreeMap<String, Vec<String>>>,
}

#[async_trait::async_trait]
impl OwnedHosts for MemoryHosts {
    async fn live_hostnames(&self, _: Uuid) -> Result<Vec<String>, OwnershipLookupError> {
        Ok(self.connected.clone())
    }

    async fn txt(&self, name: &str) -> Result<Vec<String>, OwnershipLookupError> {
        Ok(self
            .txt
            .lock()
            .ok()
            .and_then(|txt| txt.get(name).cloned())
            .unwrap_or_default())
    }
}

/// Storage in memory.
#[derive(Debug, Default)]
pub struct MemoryStore {
    /// Tokens by team and site.
    pub tokens: Mutex<BTreeMap<(Uuid, String), String>>,
    /// Every ownership check.
    pub checks: Mutex<Vec<OwnershipLog>>,
    /// Browser use: team, kind, ms.
    pub uses: Mutex<Vec<(Uuid, &'static str, u64)>>,
    /// Every reservation by id.
    pub reservations: Mutex<BTreeMap<Uuid, HeldTime>>,
    /// Captures by id.
    pub captures: Mutex<BTreeMap<CaptureId, super::ports::StoredCapture>>,
}

/// One reservation of browser time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldTime {
    /// The business.
    pub team: Uuid,
    /// The UTC day.
    pub day: chrono::NaiveDate,
    /// What was set aside.
    pub ms: u64,
    /// What it was settled at; `None` while open.
    pub settled_ms: Option<u64>,
    /// When it was made.
    pub created_at: chrono::DateTime<chrono::Utc>,
}

impl MemoryStore {
    /// Browser time counted against `team` today: settled time plus every
    /// open reservation in full.
    pub fn counted_today(&self, team: Uuid) -> u64 {
        let day = chrono::Utc::now().date_naive();
        self.reservations
            .lock()
            .map(|held| {
                held.values()
                    .filter(|held| held.team == team && held.day == day)
                    .map(|held| held.settled_ms.unwrap_or(held.ms))
                    .sum()
            })
            .unwrap_or_default()
    }
}

fn poisoned() -> StoreError {
    StoreError(rootcause::report!("memory store lock poisoned").into_dynamic())
}

#[async_trait::async_trait]
impl CaptureStore for MemoryStore {
    async fn ownership_token(&self, team: Uuid, site: &str) -> Result<String, StoreError> {
        let mut tokens = self.tokens.lock().map_err(|_| poisoned())?;
        Ok(tokens
            .entry((team, site.to_owned()))
            .or_insert_with(|| Uuid::now_v7().simple().to_string())
            .clone())
    }

    async fn log_ownership(&self, entry: &OwnershipLog) -> Result<(), StoreError> {
        self.checks
            .lock()
            .map_err(|_| poisoned())?
            .push(entry.clone());
        Ok(())
    }

    async fn reserve_browser_time(
        &self,
        team: Uuid,
        ms: u64,
        cap: u64,
    ) -> Result<Option<Reservation>, StoreError> {
        let now = chrono::Utc::now();
        let day = now.date_naive();
        let mut reservations = self.reservations.lock().map_err(|_| poisoned())?;
        // A reservation never settled in time is charged in full and closed.
        let expiry = chrono::Duration::from_std(super::limits::RESERVATION_EXPIRY)
            .unwrap_or_else(|_| chrono::Duration::minutes(10));
        for held in reservations.values_mut() {
            if held.settled_ms.is_none() && now - held.created_at > expiry {
                held.settled_ms = Some(held.ms);
            }
        }
        let used: u64 = reservations
            .values()
            .filter(|held| held.team == team && held.day == day)
            .map(|held| held.settled_ms.unwrap_or(held.ms))
            .sum();
        if used + ms > cap {
            return Ok(None);
        }
        let id = Uuid::now_v7();
        reservations.insert(
            id,
            HeldTime {
                team,
                day,
                ms,
                settled_ms: None,
                created_at: now,
            },
        );
        Ok(Some(Reservation { id, day, ms }))
    }

    async fn settle_browser_time(
        &self,
        _: Uuid,
        _: &str,
        kind: BrowserUse,
        reservation: &Reservation,
        used_ms: u64,
    ) -> Result<(), StoreError> {
        let mut reservations = self.reservations.lock().map_err(|_| poisoned())?;
        let Some(held) = reservations.get_mut(&reservation.id) else {
            return Ok(());
        };
        if held.settled_ms.is_some() {
            return Ok(());
        }
        let used_ms = used_ms.min(held.ms);
        held.settled_ms = Some(used_ms);
        let team = held.team;
        drop(reservations);
        self.uses
            .lock()
            .map_err(|_| poisoned())?
            .push((team, kind.as_str(), used_ms));
        Ok(())
    }

    async fn save(&self, capture: &super::ports::StoredCapture) -> Result<(), StoreError> {
        self.captures
            .lock()
            .map_err(|_| poisoned())?
            .insert(capture.capture.id, capture.clone());
        Ok(())
    }

    async fn report(&self, team: Uuid, id: CaptureId) -> Result<Option<SiteCapture>, StoreError> {
        Ok(self
            .captures
            .lock()
            .map_err(|_| poisoned())?
            .get(&id)
            .filter(|stored| stored.team_id == team)
            .map(|stored| stored.capture.clone()))
    }

    async fn shot(
        &self,
        team: Uuid,
        id: CaptureId,
        page: usize,
        width: Width,
    ) -> Result<Option<StoredShot>, StoreError> {
        Ok(self
            .captures
            .lock()
            .map_err(|_| poisoned())?
            .get(&id)
            .filter(|stored| stored.team_id == team)
            .and_then(|stored| {
                stored
                    .shots
                    .iter()
                    .find(|shot| shot.page == page && shot.width == width)
                    .cloned()
            }))
    }

    async fn full(
        &self,
        team: Uuid,
        id: CaptureId,
    ) -> Result<Option<super::ports::StoredCapture>, StoreError> {
        Ok(self
            .captures
            .lock()
            .map_err(|_| poisoned())?
            .get(&id)
            .filter(|stored| stored.team_id == team)
            .cloned())
    }
}

/// A synthetic screenshot of `sections` on a page `width` pixels wide: each
/// band filled with its background, with a dark stripe pattern so it has
/// structure.
pub fn drawn_page(sections: &[super::models::Section], width: u32) -> Vec<u8> {
    let height = sections
        .iter()
        .map(|section| section.rect.y + section.rect.h)
        .max()
        .unwrap_or(1)
        .max(1);
    let height = u32::try_from(height).unwrap_or(1);
    let mut image = image::RgbImage::from_pixel(width, height, image::Rgb([255, 255, 255]));
    for section in sections {
        let fill = super::color::parse(&section.background).unwrap_or(super::color::Rgba {
            r: 255,
            g: 255,
            b: 255,
            a: 1.0,
        });
        let top = u32::try_from(section.rect.y.max(0)).unwrap_or(0);
        let bottom = u32::try_from((section.rect.y + section.rect.h).max(0)).unwrap_or(0);
        for y in top..bottom.min(height) {
            for x in 0..width {
                let stripe = x % 180 < 20 && y % 80 < 40;
                let pixel = if stripe {
                    image::Rgb([30, 30, 30])
                } else {
                    image::Rgb([fill.r, fill.g, fill.b])
                };
                image.put_pixel(x, y, pixel);
            }
        }
    }
    super::imaging::file_png(&image).unwrap_or_default()
}

/// A rendered document holding `body` and the outline `outline` (the JSON
/// the capture script leaves).
pub fn rendered_document(body: &str, outline: &serde_json::Value) -> String {
    format!(
        "<!doctype html><html><head><title>Page</title></head><body>{body}\
         <script type=\"application/json\" id=\"{}\">{}</script></body></html>",
        super::outline::MARK_PLACEHOLDER,
        outline.to_string().replace('<', "\\u003c")
    )
}
