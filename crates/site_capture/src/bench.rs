//! The rebuild benchmark: for each site, capture it, have a model rebuild
//! its first page, compare the rebuild with the original, and report the
//! scores with the side-by-side images.
//!
//! The pipeline runs the real use cases over in-memory ports; only the
//! browser, the public web and the rebuild are supplied. CI runs it on
//! recorded pages ([`crate::domain::fakes::RecordedBrowser`]); the
//! `site_capture_bench` binary runs it live by hand (see `bench/README.md`).

#[cfg(test)]
mod test;

use std::sync::Arc;

use macro_user_id::user_id::MacroUserIdStr;
use serde::Serialize;
use uuid::Uuid;

use crate::domain::fakes::{MemoryHosts, MemoryStore, MemoryWorkspace};
use crate::domain::limits::Limits;
use crate::domain::ports::{AppPage, Browser, PublicWeb};
use crate::domain::service::{
    CaptureError, CaptureRequest, CompareRequest, CompareTarget, ModelImage, PageRead,
    SiteCapturePorts, SiteCaptures,
};

/// Rebuilds a captured page: given the first page with its screenshots,
/// answers the rebuild as an app's code.
#[async_trait::async_trait]
pub trait Rebuilder: Send + Sync {
    /// The rebuild of `page`, or why there is none.
    async fn rebuild(&self, page: &PageRead) -> Result<AppPage, String>;
}

/// One site's result.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SiteResult {
    /// The site asked for.
    pub site: String,
    /// Pages captured.
    pub pages: usize,
    /// The overall score, 0 to 1.
    pub overall: f64,
    /// The desktop score.
    pub desktop: f64,
    /// The phone score.
    pub phone: f64,
    /// Whether it reached the pass score.
    pub passed: bool,
    /// The worst differences.
    pub worst: Vec<String>,
    /// The side-by-side images (desktop, phone) as PNG.
    #[serde(skip)]
    pub side_by_side: Vec<Vec<u8>>,
    /// Why the site has no score, when it has none.
    pub failure: Option<String>,
}

/// A team every bench run is on.
const BENCH_TEAM: Uuid = Uuid::from_u128(0x0b_e7c4_0000_0000_0000_0000_0000_0001);

/// Capture `site` (up to `max_pages`), rebuild its first page with
/// `rebuilder`, and compare. The site counts as the bench team's own.
pub async fn run_site(
    browser: Arc<dyn Browser>,
    web: Arc<dyn PublicWeb>,
    rebuilder: &dyn Rebuilder,
    site: &str,
    max_pages: u8,
) -> SiteResult {
    let mut result = SiteResult {
        site: site.to_owned(),
        pages: 0,
        overall: 0.0,
        desktop: 0.0,
        phone: 0.0,
        passed: false,
        worst: Vec::new(),
        side_by_side: Vec::new(),
        failure: None,
    };
    if let Err(failure) = run(browser, web, rebuilder, site, max_pages, &mut result).await {
        result.failure = Some(failure);
    }
    result
}

async fn run(
    browser: Arc<dyn Browser>,
    web: Arc<dyn PublicWeb>,
    rebuilder: &dyn Rebuilder,
    site: &str,
    max_pages: u8,
    result: &mut SiteResult,
) -> Result<(), String> {
    let host = crate::domain::service::page_url(site)
        .map_err(|error| error.to_string())?
        .host_str()
        .unwrap_or_default()
        .to_owned();
    let workspace = Arc::new(MemoryWorkspace {
        team: Some(BENCH_TEAM),
        ..MemoryWorkspace::default()
    });
    let captures = SiteCaptures::new(
        SiteCapturePorts {
            browser,
            web,
            teams: workspace.clone(),
            files: workspace.clone(),
            apps: workspace.clone(),
            projects: Some(workspace.clone()),
            // The bench is run by staff on sites they may benchmark; the
            // site stands in as the bench team's own.
            hosts: Arc::new(MemoryHosts {
                connected: vec![host],
                ..MemoryHosts::default()
            }),
            store: Arc::new(MemoryStore::default()),
        },
        Limits {
            daily_browser_ms: u64::MAX,
        },
    );
    let user =
        MacroUserIdStr::try_from_email("bench@example.com").map_err(|error| error.to_string())?;
    let shown = |error: CaptureError| error.to_string();

    let captured = captures
        .capture(
            &user,
            CaptureRequest {
                url: site.to_owned(),
                max_pages: Some(max_pages),
                confirm_owner: false,
            },
        )
        .await
        .map_err(shown)?;
    result.pages = captured.capture.pages.len();
    let first = captures
        .read(&user, captured.capture.id, 1)
        .await
        .map_err(shown)?;

    let app = Uuid::now_v7();
    let rebuild = rebuilder.rebuild(&first).await?;
    workspace
        .apps
        .lock()
        .map_err(|_| "the bench workspace failed".to_owned())?
        .insert(app, rebuild);

    let comparison = captures
        .compare(
            &user,
            CompareRequest {
                target: CompareTarget::App(app),
                capture: captured.capture.id,
                page: 1,
                pass_score: None,
            },
        )
        .await
        .map_err(shown)?;
    let score = |width| {
        comparison
            .widths
            .iter()
            .find(|score| score.width == width)
            .map_or(0.0, |score| score.score)
    };
    result.overall = comparison.overall;
    result.desktop = score(crate::domain::models::Width::Desktop);
    result.phone = score(crate::domain::models::Width::Phone);
    result.passed = comparison.passed;
    result.worst = comparison.worst;
    result.side_by_side = comparison.images.iter().filter_map(png_of).collect();
    Ok(())
}

fn png_of(image: &ModelImage) -> Option<Vec<u8>> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD
        .decode(&image.data)
        .ok()
}

/// The report: a table of every site, then each site's worst differences.
pub fn report(results: &[SiteResult], model: &str) -> String {
    let mut out = format!(
        "# Site rebuild bench\n\nModel: {model}. Overall is desktop 0.6 and phone 0.4; a rebuild \
         passes at 0.90.\n\n| Site | Pages | Overall | Desktop | Phone | Passed |\n| --- | --- | --- | --- | --- | --- |\n"
    );
    for result in results {
        match &result.failure {
            Some(failure) => out.push_str(&format!(
                "| {} | {} | - | - | - | failed: {} |\n",
                result.site,
                result.pages,
                failure.replace('|', "/")
            )),
            None => out.push_str(&format!(
                "| {} | {} | {:.2} | {:.2} | {:.2} | {} |\n",
                result.site,
                result.pages,
                result.overall,
                result.desktop,
                result.phone,
                if result.passed { "yes" } else { "no" }
            )),
        }
    }
    let scored: Vec<&SiteResult> = results.iter().filter(|r| r.failure.is_none()).collect();
    if !scored.is_empty() {
        let mean = scored.iter().map(|r| r.overall).sum::<f64>() / scored.len() as f64;
        out.push_str(&format!(
            "\nMean overall: {mean:.2} over {} site(s); {} passed.\n",
            scored.len(),
            scored.iter().filter(|r| r.passed).count()
        ));
    }
    for result in results.iter().filter(|r| r.failure.is_none()) {
        out.push_str(&format!(
            "\n## {}\n\n![desktop]({}-desktop.png) ![phone]({}-phone.png)\n\n",
            result.site,
            slug(&result.site),
            slug(&result.site)
        ));
        for line in &result.worst {
            out.push_str(&format!("- {line}\n"));
        }
    }
    out
}

/// A file-safe name for a site.
pub fn slug(site: &str) -> String {
    site.trim_start_matches("https://")
        .trim_start_matches("http://")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' {
                c
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_owned()
}
