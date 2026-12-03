//! The rebuild benchmark; see `crates/site_capture/bench/README.md`.
//!
//! Live (by hand, never in CI): captures each site with Browser Run, asks
//! the model to rebuild its first page from the screenshots and outline
//! through the AI gateway, compares, and writes `report.md`,
//! `report.json` and the side-by-side images to `--out`.
//!
//! Fixtures (`--fixtures <dir>`): replays recorded pages instead of the
//! browser and the model, so the whole pipeline runs offline.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use clap::Parser;
use site_capture::bench::{Rebuilder, SiteResult, report, run_site, slug};
use site_capture::domain::fakes::{RecordedBrowser, RecordedPage, RecordedWeb};
use site_capture::domain::models::Width;
use site_capture::domain::ports::{AppPage, Browser, PublicWeb};
use site_capture::domain::service::PageRead;

/// The AI gateway's base, Anthropic Messages API shape.
const GATEWAY: &str = "https://ai-gateway.vercel.sh";

#[derive(Parser)]
#[command(about = "Capture sites, have a model rebuild them, and score the rebuilds.")]
struct Args {
    /// A file with one site address per line (`#` starts a comment).
    #[arg(long)]
    sites: PathBuf,
    /// Where the report and images go.
    #[arg(long)]
    out: PathBuf,
    /// The model that rebuilds, as the gateway names it
    /// (e.g. anthropic/claude-sonnet-4.5).
    #[arg(long, default_value = "recorded")]
    model: String,
    /// Replay recorded pages from this folder instead of calling the browser
    /// and the model: `<slug>/{desktop,phone}.{png,html}` for the site and
    /// `<slug>/rebuild-{desktop,phone}.{png,html}` for its rebuild.
    #[arg(long)]
    fixtures: Option<PathBuf>,
    /// Pages to capture per site.
    #[arg(long, default_value_t = 3)]
    max_pages: u8,
}

/// Asks a model for the rebuild through the gateway.
struct GatewayRebuilder {
    client: reqwest::Client,
    key: String,
    model: String,
}

const PROMPT: &str = include_str!("../../bench/prompt.md");

#[async_trait::async_trait]
impl Rebuilder for GatewayRebuilder {
    async fn rebuild(&self, page: &PageRead) -> Result<AppPage, String> {
        let outline = serde_json::to_string(&page.page).map_err(|error| error.to_string())?;
        let mut content: Vec<serde_json::Value> = page
            .images
            .iter()
            .map(|image| {
                serde_json::json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": image.data}})
            })
            .collect();
        content.push(
            serde_json::json!({"type": "text", "text": format!("{PROMPT}\n\nOutline:\n{outline}")}),
        );
        let response = self
            .client
            .post(format!("{GATEWAY}/v1/messages"))
            .header("x-api-key", &self.key)
            .header("anthropic-version", "2023-06-01")
            .json(&serde_json::json!({
                "model": self.model,
                "max_tokens": 32000,
                "messages": [{"role": "user", "content": content}]
            }))
            .send()
            .await
            .map_err(|error| format!("the model did not answer: {error}"))?;
        let status = response.status();
        let body: serde_json::Value = response.json().await.map_err(|error| error.to_string())?;
        if !status.is_success() {
            return Err(format!("the model answered {status}: {body}"));
        }
        let text: String = body["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|part| part["text"].as_str())
            .collect();
        let html = text
            .split_once("```html")
            .and_then(|(_, rest)| rest.split_once("```"))
            .map_or(text.as_str(), |(code, _)| code)
            .trim()
            .to_owned();
        Ok(AppPage {
            name: "Rebuild".to_owned(),
            html,
            css: String::new(),
            js: String::new(),
            image_hosts: Vec::new(),
        })
    }
}

/// The recorded rebuild: its drawing is already recorded under `html:`.
struct RecordedRebuilder;

#[async_trait::async_trait]
impl Rebuilder for RecordedRebuilder {
    async fn rebuild(&self, _: &PageRead) -> Result<AppPage, String> {
        Ok(AppPage {
            name: "Rebuild".to_owned(),
            html: String::new(),
            css: String::new(),
            js: String::new(),
            image_hosts: Vec::new(),
        })
    }
}

fn recorded(dir: &Path, prefix: &str, width: Width) -> Result<RecordedPage, String> {
    let name = format!("{prefix}{}", width.label().to_ascii_lowercase());
    let read = |ext: &str| {
        std::fs::read(dir.join(format!("{name}.{ext}")))
            .map_err(|error| format!("{}: {error}", dir.join(format!("{name}.{ext}")).display()))
    };
    Ok(RecordedPage {
        png: read("png")?,
        html: String::from_utf8_lossy(&read("html")?).into_owned(),
    })
}

fn fixture_browser(dir: &Path, site: &str) -> Result<Arc<RecordedBrowser>, String> {
    let browser = Arc::new(RecordedBrowser::default());
    let url = site_capture::domain::service::page_url(site).map_err(|error| error.to_string())?;
    let folder = dir.join(slug(site));
    for width in Width::ALL {
        browser.record(url.as_str(), width, recorded(&folder, "", width)?);
        browser.record("html:", width, recorded(&folder, "rebuild-", width)?);
    }
    Ok(browser)
}

fn write_site(out: &Path, result: &SiteResult) -> std::io::Result<()> {
    for (image, width) in result.side_by_side.iter().zip(["desktop", "phone"]) {
        std::fs::write(
            out.join(format!("{}-{width}.png", slug(&result.site))),
            image,
        )?;
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), rootcause::Report> {
    let args = Args::parse();
    let sites: Vec<String> = std::fs::read_to_string(&args.sites)?
        .lines()
        .map(|line| line.split('#').next().unwrap_or_default().trim().to_owned())
        .filter(|line| !line.is_empty())
        .collect();
    std::fs::create_dir_all(&args.out)?;

    let mut results = Vec::new();
    for site in &sites {
        eprintln!("bench: {site}");
        let result = match &args.fixtures {
            Some(dir) => match fixture_browser(dir, site) {
                Ok(browser) => {
                    // The recorded page stands in for the site's own HTML.
                    let recorded = RecordedWeb::default();
                    if let (Ok(url), Ok(html)) = (
                        site_capture::domain::service::page_url(site),
                        std::fs::read(dir.join(slug(site)).join("desktop.html")),
                    ) {
                        recorded.record(url.as_str(), "text/html", &html);
                    }
                    let web: Arc<dyn PublicWeb> = Arc::new(recorded);
                    run_site(browser, web, &RecordedRebuilder, site, args.max_pages).await
                }
                Err(failure) => SiteResult {
                    site: site.clone(),
                    pages: 0,
                    overall: 0.0,
                    desktop: 0.0,
                    phone: 0.0,
                    passed: false,
                    worst: Vec::new(),
                    side_by_side: Vec::new(),
                    failure: Some(failure),
                },
            },
            None => {
                let settings = site_capture::outbound::browser_run::BrowserRunSettings::from_env()
                    .ok_or_else(|| {
                        rootcause::report!("set BROWSER_RUN_ACCOUNT_ID and BROWSER_RUN_API_TOKEN")
                    })?;
                let key = macro_env_var::maybe_read_env("AI_GATEWAY_API_KEY")
                    .ok_or_else(|| rootcause::report!("set AI_GATEWAY_API_KEY"))?;
                let browser: Arc<dyn Browser> = Arc::new(
                    site_capture::outbound::browser_run::BrowserRun::new(settings)?,
                );
                let web: Arc<dyn PublicWeb> =
                    Arc::new(site_capture::outbound::public_web::PublicWebFetch::new()?);
                let rebuilder = GatewayRebuilder {
                    client: reqwest::Client::builder()
                        .timeout(Duration::from_secs(600))
                        .build()?,
                    key,
                    model: args.model.clone(),
                };
                run_site(browser, web, &rebuilder, site, args.max_pages).await
            }
        };
        write_site(&args.out, &result)?;
        results.push(result);
    }

    std::fs::write(args.out.join("report.md"), report(&results, &args.model))?;
    std::fs::write(
        args.out.join("report.json"),
        serde_json::to_string_pretty(&results)?,
    )?;
    eprintln!("bench: report at {}", args.out.join("report.md").display());
    Ok(())
}
