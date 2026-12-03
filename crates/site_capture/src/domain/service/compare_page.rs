//! ComparePage: draw a rebuild (a workspace app, or a published page) at
//! the original's widths and score it against the original capture.

use macro_user_id::user_id::MacroUserIdStr;
use serde::Serialize;
use uuid::Uuid;

use super::{CaptureError, ModelImage, SiteCaptures, checked_host, page_url};
use crate::domain::compare::{self, Side, WidthScore};
use crate::domain::imaging;
use crate::domain::limits::DEFAULT_PASS_SCORE;
use crate::domain::models::{CaptureId, Width};
use crate::domain::outline;
use crate::domain::ownership;
use crate::domain::ports::{AppPage, BrowserUse, RenderKind, RenderTarget};

/// What is compared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompareTarget {
    /// A workspace app's current version.
    App(Uuid),
    /// A live page on the business's own site (a published app).
    Url(String),
}

/// What ComparePage asks for.
#[derive(Debug, Clone, PartialEq)]
pub struct CompareRequest {
    /// The rebuild.
    pub target: CompareTarget,
    /// The original capture.
    pub capture: CaptureId,
    /// The captured page it rebuilds, from 1.
    pub page: usize,
    /// The overall score that passes; [`DEFAULT_PASS_SCORE`] when `None`.
    pub pass_score: Option<f64>,
}

/// The side-by-side files the person can open (original left, rebuild
/// right).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SideBySide {
    /// At desktop width.
    pub desktop_file_id: Option<String>,
    /// At phone width.
    pub phone_file_id: Option<String>,
}

/// A finished comparison.
#[derive(Debug, Clone, PartialEq)]
pub struct Comparison {
    /// 0 to 1: desktop 0.6, phone 0.4.
    pub overall: f64,
    /// The score that passes.
    pub pass_score: f64,
    /// Whether `overall` reaches it.
    pub passed: bool,
    /// Per width, per section.
    pub widths: Vec<WidthScore>,
    /// The worst differences, in words.
    pub worst: Vec<String>,
    /// The side-by-side files.
    pub side_by_side: SideBySide,
    /// The side-by-side sheets for the model.
    pub images: Vec<ModelImage>,
}

/// The hosts an app's document may load images from: its declared image
/// hosts that are public names, as `https://` origins.
pub fn allowed_origins(app: &AppPage) -> Vec<String> {
    app.image_hosts
        .iter()
        .filter_map(|host| ownership::public_host(host).ok())
        .collect()
}

/// An app's code as one document, with a stand-in `workspace` whose calls
/// reject, so a script that reads data shows its empty state instead of
/// stopping. A content policy, first in the head, shuts off the network:
/// inline script and style only, images from `data:` and the app's declared
/// image hosts, and no connections, frames, objects, workers, forms or base
/// changes. The browser also refuses every request type but images, fonts
/// and stylesheets, documents included, so the app cannot navigate.
pub fn app_document(app: &AppPage) -> String {
    let images: String = allowed_origins(app)
        .iter()
        .map(|host| format!(" https://{host}"))
        .collect();
    let policy = format!(
        "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline' data:; \
         img-src data:{images}; font-src data:; connect-src 'none'; frame-src 'none'; \
         child-src 'none'; worker-src 'none'; object-src 'none'; media-src 'none'; \
         manifest-src 'none'; form-action 'none'; base-uri 'none'"
    );
    format!(
        "<!doctype html><html><head>\
         <meta http-equiv=\"Content-Security-Policy\" content=\"{policy}\">\
         <meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <style>{}</style></head><body>{}\
         <script>window.workspace = new Proxy({{}}, {{ get: () => () => Promise.reject(Object.assign(new Error('not available'), {{ code: 'not_available' }})) }});</script>\
         <script>try {{ {} }} catch (error) {{ console.error(error); }}</script></body></html>",
        app.css, app.html, app.js
    )
}

impl SiteCaptures {
    /// Compare `request.target` with the captured page.
    #[tracing::instrument(name = "site_capture.compare", skip_all, fields(capture_id = %request.capture, overall = tracing::field::Empty), err)]
    pub async fn compare(
        &self,
        user: &MacroUserIdStr<'static>,
        request: CompareRequest,
    ) -> Result<Comparison, CaptureError> {
        let team = self.team(user).await?;
        let capture = self
            .ports
            .store
            .report(team, request.capture)
            .await?
            .ok_or(CaptureError::NoCapture(request.capture))?;
        let index = request
            .page
            .checked_sub(1)
            .ok_or(CaptureError::NoPage(request.page))?;
        let page = capture
            .pages
            .get(index)
            .ok_or(CaptureError::NoPage(request.page))?;

        // Either way the browser is handed a document as content and never
        // navigates: an app's own code, or the published page we fetched
        // from its checked address.
        let target = match &request.target {
            CompareTarget::App(app) => {
                let app = self.ports.apps.page(user, *app).await?;
                RenderTarget {
                    document: app_document(&app),
                    kind: RenderKind::App,
                }
            }
            CompareTarget::Url(input) => {
                let url = page_url(input)?;
                let host = checked_host(&url)?;
                let proof = ownership::check(
                    self.ports.hosts.as_ref(),
                    self.ports.store.as_ref(),
                    team,
                    user,
                    &host,
                    false,
                )
                .await?;
                let mut proofs = vec![proof];
                let checked = self
                    .checked_route(team, user, &url, false, false, &mut proofs)
                    .await?;
                RenderTarget {
                    document: self.fetch_page(&checked).await?,
                    kind: RenderKind::Page,
                }
            }
        };

        let [desktop, phone] = self
            .render_both(team, user, BrowserUse::Compare, &target)
            .await?;
        let (desktop, phone) = (desktop?, phone?);

        let name = format!(
            "{} compare {}",
            capture.site,
            chrono::Utc::now().format("%Y-%m-%d %H%M%S")
        );
        let mut widths = Vec::new();
        let mut images = Vec::new();
        let mut side_by_side = SideBySide {
            desktop_file_id: None,
            phone_file_id: None,
        };
        for (width, (rendered, mark)) in Width::ALL.into_iter().zip([desktop, phone]) {
            let (built, _) = outline::read(&rendered.html, &mark)
                .map_err(|error| CaptureError::Browser(error.to_string()))?;
            let built_image = imaging::scaled_to_width(
                &imaging::decode(&rendered.png)?,
                imaging::stored_width(width),
            );
            let shot = self
                .ports
                .store
                .shot(team, request.capture, index, width)
                .await?
                .ok_or(CaptureError::NoPage(request.page))?;
            let original_image = imaging::decode(&shot.jpeg)?;
            let original_sections = &page.view(width).sections;
            widths.push(compare::score_width(
                width,
                &Side {
                    sections: original_sections,
                    image: &original_image,
                },
                &Side {
                    sections: &built.sections,
                    image: &built_image,
                },
            ));

            let joined = imaging::side_by_side(&original_image, &built_image);
            images.push(ModelImage::png(&imaging::sheet_png(&joined)?));
            let file = self
                .ports
                .files
                .save(
                    user,
                    capture.folder_id.as_deref(),
                    &format!("{name} {}.png", width.label().to_ascii_lowercase()),
                    imaging::file_png(&joined)?,
                )
                .await?;
            match width {
                Width::Desktop => side_by_side.desktop_file_id = Some(file),
                Width::Phone => side_by_side.phone_file_id = Some(file),
            }
        }

        let score_of = |width: Width| {
            widths
                .iter()
                .find(|score| score.width == width)
                .map_or(0.0, |score| score.score)
        };
        let overall = compare::overall(score_of(Width::Desktop), score_of(Width::Phone));
        tracing::Span::current().record("overall", overall);
        let pass_score = request
            .pass_score
            .filter(|score| (0.0..=1.0).contains(score))
            .unwrap_or(DEFAULT_PASS_SCORE);
        Ok(Comparison {
            overall,
            pass_score,
            passed: overall >= pass_score,
            worst: compare::worst(&widths),
            widths,
            side_by_side,
            images,
        })
    }
}
