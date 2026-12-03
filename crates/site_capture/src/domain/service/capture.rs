//! CaptureSite: every page the site's navigation reaches (same host, as
//! robots.txt allows, at most the pages asked for), each drawn at desktop
//! and phone width, then its assets copied into the person's files.

use std::collections::BTreeMap;
use std::time::Instant;

use futures::StreamExt;
use macro_user_id::user_id::MacroUserIdStr;
use url::Url;
use uuid::Uuid;

use super::{CaptureError, ModelImage, SiteCaptures, checked_host, page_url};
use crate::domain::crawl::{Robots, next_pages, normalized};
use crate::domain::document;
use crate::domain::imaging;
use crate::domain::limits::{
    CAPTURE_DEADLINE, DEFAULT_PAGES, MAX_ASSET_BYTES, MAX_ASSETS, MAX_CAPTURE_BYTES,
    MAX_DOCUMENT_BYTES, MAX_PAGES, MAX_ROBOTS_BYTES, MAX_STYLESHEET_BYTES, MIN_PAGE_INTERVAL,
};
use crate::domain::models::{Asset, AssetKind, PageCapture, SiteCapture, StoredShot, View, Width};
use crate::domain::outline::{self, Outline};
use crate::domain::ownership;
use crate::domain::ports::{BrowserUse, RenderKind, RenderTarget, StoredCapture};

/// How many asset downloads run at once.
const ASSET_DOWNLOADS: usize = 4;

/// What CaptureSite asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureRequest {
    /// The site's address.
    pub url: String,
    /// Most pages, 1 to [`MAX_PAGES`]; [`DEFAULT_PAGES`] when `None`.
    pub max_pages: Option<u8>,
    /// The person says they own the site.
    pub confirm_owner: bool,
}

/// A finished capture and the first page's screenshots for the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Captured {
    /// The capture.
    pub capture: SiteCapture,
    /// The first page's desktop and phone sheets.
    pub images: Vec<ModelImage>,
}

/// One page drawn at both widths.
struct DrawnPage {
    page: PageCapture,
    document: String,
    outlines: [Outline; 2],
    shots: [Vec<u8>; 2],
}

impl SiteCaptures {
    /// Capture the site at `request.url` for `user`.
    #[tracing::instrument(name = "site_capture.capture", skip_all, fields(capture_id = tracing::field::Empty, pages = tracing::field::Empty), err)]
    pub async fn capture(
        &self,
        user: &MacroUserIdStr<'static>,
        request: CaptureRequest,
    ) -> Result<Captured, CaptureError> {
        let start = page_url(&request.url)?;
        let host = checked_host(&start)?;
        let team = self.team(user).await?;
        let first_proof = ownership::check(
            self.ports.hosts.as_ref(),
            self.ports.store.as_ref(),
            team,
            user,
            &host,
            request.confirm_owner,
        )
        .await?;
        let proof = first_proof.proof.clone();
        let site = first_proof.domain.clone();
        let mut proven = vec![first_proof];

        // Where the address leads, hop by hop over HTTP before any browser
        // runs: a hop to a host no proof covers is checked on its own and
        // refused unless the business controls it too.
        let landed = self
            .checked_route(team, user, &start, request.confirm_owner, true, &mut proven)
            .await?;
        let robots = self.robots(&landed).await;
        let id = Uuid::now_v7();
        tracing::Span::current().record("capture_id", tracing::field::display(id));

        let folder = self
            .ports
            .files
            .create_folder(user, &format!("Site capture of {site}"))
            .await?;
        let wanted = usize::from(
            request
                .max_pages
                .unwrap_or(DEFAULT_PAGES)
                .clamp(1, MAX_PAGES),
        );
        let deadline = Instant::now() + CAPTURE_DEADLINE;
        let pause = robots
            .delay()
            .unwrap_or(MIN_PAGE_INTERVAL)
            .max(MIN_PAGE_INTERVAL);

        let mut notes = Vec::new();
        let mut queue = vec![normalized(&landed)];
        let mut drawn: Vec<DrawnPage> = Vec::new();
        let mut index = 0usize;
        while let Some(target) = queue.get(index).cloned() {
            index += 1;
            if drawn.len() >= wanted {
                break;
            }
            if Instant::now() >= deadline {
                notes.push(format!(
                    "Stopped after {} page(s): a capture runs at most {} minutes.",
                    drawn.len(),
                    CAPTURE_DEADLINE.as_secs() / 60
                ));
                break;
            }
            // Every page is checked the same way before it is drawn: its
            // own redirects followed hop by hop, each on a proven domain. A
            // link the page listed is only a hint; it is drawn at the checked
            // address or not at all.
            let target = if drawn.is_empty() {
                target
            } else {
                match self
                    .checked_route(
                        team,
                        user,
                        &target,
                        request.confirm_owner,
                        false,
                        &mut proven,
                    )
                    .await
                {
                    Ok(checked) => checked,
                    Err(error) => {
                        notes.push(format!("{target} was skipped: {error}"));
                        continue;
                    }
                }
            };
            // The browser is handed the page we fetched from the checked
            // address, never the address: it cannot navigate anywhere.
            let document = match self.fetch_page(&target).await {
                Ok(document) => document,
                Err(error) if drawn.is_empty() => return Err(error),
                Err(error) => {
                    notes.push(format!("{target} was skipped: {error}"));
                    continue;
                }
            };
            if !drawn.is_empty() {
                tokio::time::sleep(pause).await;
            }

            let page = match self
                .draw(user, team, &folder, &site, &target, document)
                .await
            {
                Ok(page) => page,
                Err(error) if drawn.is_empty() => return Err(error),
                Err(CaptureError::DailyLimit) => {
                    notes.push(format!(
                        "Stopped after {} page(s): the business used today's browser time.",
                        drawn.len()
                    ));
                    break;
                }
                Err(error) => {
                    notes.push(format!("{target} was skipped: {error}"));
                    continue;
                }
            };

            if drawn.is_empty() {
                let [desktop, _] = &page.outlines;
                queue.extend(next_pages(
                    &target,
                    &desktop.links,
                    &robots,
                    wanted.saturating_sub(1),
                ));
            }
            drawn.push(page);
        }
        if matches!(robots, Robots::DisallowAll) {
            notes.push(format!(
                "{site}/robots.txt could not be read, so only the page asked for was captured."
            ));
        }

        let mut seen = BTreeMap::new();
        let mut inline_svgs = 0;
        for page in &drawn {
            for outline in &page.outlines {
                inline_svgs = inline_svgs.max(outline.inline_svgs);
                for asset in &outline.assets {
                    seen.entry(asset.url.clone()).or_insert(asset.kind);
                }
            }
        }
        let (assets, stylesheets, asset_notes) = self.copy_assets(user, &folder, seen).await;
        notes.extend(asset_notes);
        if inline_svgs > 0 {
            notes.push(format!(
                "{inline_svgs} drawing(s) are inline SVG in the pages themselves; they are in the \
                 rendered page, not separate files."
            ));
        }

        let mut images = Vec::new();
        if let Some(first) = drawn.first() {
            for png in &first.shots {
                images.push(ModelImage::png(&imaging::sheet_png(&imaging::decode(
                    png,
                )?)?));
            }
        }
        let mut shots = Vec::new();
        let mut documents = Vec::new();
        let mut pages = Vec::new();
        for (number, page) in drawn.into_iter().enumerate() {
            for (width, png) in Width::ALL.into_iter().zip(&page.shots) {
                shots.push(StoredShot {
                    page: number,
                    width,
                    jpeg: imaging::stored_copy(png, width)?,
                });
            }
            documents.push(page.document);
            pages.push(page.page);
        }
        tracing::Span::current().record("pages", pages.len());

        let capture = SiteCapture {
            id,
            url: start.to_string(),
            site,
            folder_id: Some(folder),
            proof,
            pages,
            assets,
            inline_svgs,
            notes,
        };
        self.ports
            .store
            .save(&StoredCapture {
                team_id: team,
                user_id: user.as_ref().to_owned(),
                created_at: chrono::Utc::now(),
                capture: capture.clone(),
                documents,
                shots,
                stylesheets,
            })
            .await?;
        Ok(Captured { capture, images })
    }

    /// The site's robots.txt rules.
    async fn robots(&self, start: &Url) -> Robots {
        let Ok(url) = start.join("/robots.txt") else {
            return Robots::DisallowAll;
        };
        match self.ports.web.get(&url, MAX_ROBOTS_BYTES).await {
            Ok(answer) => {
                Robots::from_answer(Some(answer.status), &String::from_utf8_lossy(&answer.bytes))
            }
            Err(_) => Robots::from_answer(None, ""),
        }
    }

    /// Draw `document`, the page we fetched from the checked address
    /// `target`, at both widths, and save its screenshots.
    async fn draw(
        &self,
        user: &MacroUserIdStr<'static>,
        team: Uuid,
        folder: &str,
        site: &str,
        target: &Url,
        document: String,
    ) -> Result<DrawnPage, CaptureError> {
        let sent = RenderTarget {
            document,
            kind: RenderKind::Page,
        };
        let [desktop, phone] = self
            .render_both(team, user, BrowserUse::Capture, &sent)
            .await?;
        {
            let ((desktop, desktop_mark), (phone, phone_mark)) = (desktop?, phone?);
            // A page that sent the browser elsewhere is not kept as whatever
            // the browser showed instead (Chrome's error page, most often).
            let left = || {
                CaptureError::Browser(format!(
                    "{target} tried to go to another page while it was drawn, so it was not captured"
                ))
            };
            if [&desktop, &phone]
                .iter()
                .any(|rendered| document::left_page(&rendered.html, &sent.document))
            {
                return Err(left());
            }
            let (desktop_outline, document) = outline::read(&desktop.html, &desktop_mark)
                .map_err(|error| CaptureError::Browser(error.to_string()))?;
            let (phone_outline, _) = outline::read(&phone.html, &phone_mark)
                .map_err(|error| CaptureError::Browser(error.to_string()))?;
            // Where the capture script found itself: Chrome's error page has
            // an address of its own.
            if [&desktop_outline, &phone_outline].iter().any(|outline| {
                outline
                    .url
                    .trim_start()
                    .to_ascii_lowercase()
                    .starts_with("chrome-error:")
            }) {
                return Err(left());
            }
            let document = document::kept_document(&document, &sent.document);

            let name = file_stem(site, target);
            let desktop_file = self
                .ports
                .files
                .save(
                    user,
                    Some(folder),
                    &format!("{name} desktop.png"),
                    desktop.png.clone(),
                )
                .await?;
            let phone_file = self
                .ports
                .files
                .save(
                    user,
                    Some(folder),
                    &format!("{name} phone.png"),
                    phone.png.clone(),
                )
                .await?;

            // The page is always where we fetched it from; what the page
            // says its address is plays no part.
            let url = target.to_string();
            let document = if document.len() <= MAX_DOCUMENT_BYTES {
                document
            } else {
                String::new()
            };
            Ok(DrawnPage {
                page: PageCapture {
                    url,
                    title: desktop_outline.title.clone(),
                    description: desktop_outline.description.clone(),
                    desktop: View {
                        page_height: desktop_outline.height,
                        screenshot_file_id: Some(desktop_file),
                        sections: desktop_outline.sections.clone(),
                    },
                    phone: View {
                        page_height: phone_outline.height,
                        screenshot_file_id: Some(phone_file),
                        sections: phone_outline.sections.clone(),
                    },
                    text: desktop_outline.short_text(),
                    nav: desktop_outline.nav(),
                },
                document,
                outlines: [desktop_outline, phone_outline],
                shots: [desktop.png, phone.png],
            })
        }
    }

    /// Download what the pages load, save images, icons and fonts to the
    /// person's files and keep stylesheets for an import. Answers the asset
    /// list, the stylesheets and what was not saved.
    async fn copy_assets(
        &self,
        user: &MacroUserIdStr<'static>,
        folder: &str,
        seen: BTreeMap<String, AssetKind>,
    ) -> (Vec<Asset>, Vec<(String, String)>, Vec<String>) {
        let mut notes = Vec::new();
        let total = seen.len();
        let mut fetched_bytes = 0u64;
        let downloads = futures::stream::iter(seen.into_iter().enumerate())
            .map(|(index, (url, kind))| async move {
                if !kind.is_downloaded() || index >= MAX_ASSETS {
                    return (url, kind, None);
                }
                let Ok(parsed) = Url::parse(&url) else {
                    return (url, kind, None);
                };
                let cap = if kind == AssetKind::Stylesheet {
                    MAX_STYLESHEET_BYTES
                } else {
                    MAX_ASSET_BYTES
                };
                let answer = self.ports.web.get(&parsed, cap).await;
                (url, kind, Some(answer))
            })
            .buffered(ASSET_DOWNLOADS)
            .collect::<Vec<_>>()
            .await;

        let mut assets = Vec::with_capacity(downloads.len());
        let mut stylesheets = Vec::new();
        for (index, (url, kind, answer)) in downloads.into_iter().enumerate() {
            let mut asset = Asset {
                url: url.clone(),
                kind,
                file_id: None,
                bytes: None,
                note: None,
            };
            match answer {
                None if !kind.is_downloaded() => {
                    asset.note = Some("listed only; videos are not copied".to_owned());
                }
                None => {
                    asset.note = Some("not copied: the capture's file limit was reached".to_owned())
                }
                Some(Err(error)) => asset.note = Some(format!("not copied: {error}")),
                Some(Ok(file)) if !(200..300).contains(&file.status) => {
                    asset.note = Some(format!("not copied: it answered {}", file.status));
                }
                Some(Ok(file)) if file.truncated => {
                    asset.note = Some(format!(
                        "not copied: larger than {} MB",
                        if kind == AssetKind::Stylesheet {
                            MAX_STYLESHEET_BYTES
                        } else {
                            MAX_ASSET_BYTES
                        } / (1024 * 1024)
                    ));
                }
                Some(Ok(file)) if fetched_bytes + file.bytes.len() as u64 > MAX_CAPTURE_BYTES => {
                    asset.note =
                        Some("not copied: the capture's size limit was reached".to_owned());
                }
                Some(Ok(file)) => {
                    fetched_bytes += file.bytes.len() as u64;
                    asset.bytes = Some(file.bytes.len() as u64);
                    if kind == AssetKind::Stylesheet {
                        stylesheets.push((
                            url.clone(),
                            String::from_utf8_lossy(&file.bytes).into_owned(),
                        ));
                    } else {
                        let name = asset_name(index, &file.url);
                        match self
                            .ports
                            .files
                            .save(user, Some(folder), &name, file.bytes)
                            .await
                        {
                            Ok(id) => asset.file_id = Some(id),
                            Err(error) => asset.note = Some(format!("not saved: {error}")),
                        }
                    }
                }
            }
            assets.push(asset);
        }
        if total > MAX_ASSETS {
            notes.push(format!(
                "The pages load {total} files; the first {MAX_ASSETS} were copied, the rest are listed."
            ));
        }
        (assets, stylesheets, notes)
    }
}

/// A short file name for a page's screenshots.
fn file_stem(site: &str, page: &Url) -> String {
    let path = page.path().trim_matches('/').replace('/', " ");
    if path.is_empty() {
        format!("{site} home")
    } else {
        format!("{site} {}", path.chars().take(60).collect::<String>())
    }
}

/// A file name for a copied asset: its own name, numbered.
fn asset_name(index: usize, url: &Url) -> String {
    let last = url
        .path_segments()
        .and_then(|mut segments| segments.next_back())
        .filter(|segment| !segment.is_empty())
        .unwrap_or("asset");
    format!(
        "{:03} {}",
        index + 1,
        last.chars().take(80).collect::<String>()
    )
}
