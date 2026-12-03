//! The bench on recorded pages, as CI runs it: no browser, no model.

use serde_json::json;

use super::*;
use crate::domain::fakes::{
    RecordedBrowser, RecordedPage, RecordedWeb, drawn_page, rendered_document,
};
use crate::domain::models::{Section, Width};

fn sections(width: u32, hero_height: i32) -> serde_json::Value {
    let w = i32::try_from(width).unwrap();
    json!([
        {"role":"header","tag":"header","rect":{"x":0,"y":0,"w":w,"h":96},"content":{"x":0,"y":0,"w":w,"h":96},"background":"rgb(255, 255, 255)","padding":[16,32,16,32]},
        {"role":"hero","tag":"section","rect":{"x":0,"y":96,"w":w,"h":hero_height},"content":{"x":0,"y":96,"w":w,"h":hero_height},"background":"rgb(11, 37, 69)","padding":[96,32,96,32]},
        {"role":"footer","tag":"footer","rect":{"x":0,"y":96 + hero_height,"w":w,"h":200},"content":{"x":0,"y":96 + hero_height,"w":w,"h":200},"background":"rgb(20, 20, 20)","padding":[48,32,48,32]}
    ])
}

fn page(width: Width, hero_height: i32) -> RecordedPage {
    let json = sections(width.pixels(), hero_height);
    let parsed: Vec<Section> = serde_json::from_value(json.clone()).unwrap();
    RecordedPage {
        png: drawn_page(&parsed, width.pixels()),
        html: rendered_document(
            "<header>Home</header>",
            &json!({"url": "https://www.example.com/", "title": "Example", "sections": json, "height": 96 + hero_height + 200}),
        ),
    }
}

/// A rebuild whose browser drawing is recorded under `html:`; this
/// rebuilder only has to answer some code.
struct Recorded;

#[async_trait::async_trait]
impl Rebuilder for Recorded {
    async fn rebuild(&self, page: &PageRead) -> Result<AppPage, String> {
        assert_eq!(page.images.len(), 2, "the rebuilder sees both widths");
        Ok(AppPage {
            name: "Rebuild".to_owned(),
            html: "<header>Home</header>".to_owned(),
            css: String::new(),
            js: String::new(),
            image_hosts: Vec::new(),
        })
    }
}

fn browser(rebuild_hero: i32) -> Arc<RecordedBrowser> {
    let browser = Arc::new(RecordedBrowser::default());
    for width in Width::ALL {
        browser.record("https://www.example.com/", width, page(width, 640));
        browser.record("html:", width, page(width, rebuild_hero));
    }
    browser
}

/// The site's page as the capture fetches it.
fn web() -> Arc<dyn PublicWeb> {
    let web = RecordedWeb::default();
    web.record(
        "https://www.example.com/",
        "text/html",
        b"<html><head></head><body><header>Home</header></body></html>",
    );
    Arc::new(web)
}

#[tokio::test]
async fn a_faithful_rebuild_scores_high_and_a_poor_one_lower() {
    let web = web();
    let faithful = run_site(browser(640), web.clone(), &Recorded, "www.example.com", 1).await;
    assert!(faithful.failure.is_none(), "{:?}", faithful.failure);
    assert!(faithful.passed, "{}", faithful.overall);
    assert_eq!(faithful.side_by_side.len(), 2);

    let poor = run_site(browser(260), web, &Recorded, "www.example.com", 1).await;
    assert!(poor.overall < faithful.overall);
    assert!(!poor.worst.is_empty());

    let text = report(&[faithful, poor], "recorded");
    assert!(text.contains("| www.example.com | 1 |"), "{text}");
    assert!(text.contains("![desktop](www.example.com-desktop.png)"));
    assert!(text.contains("Mean overall"));
}

#[tokio::test]
async fn a_site_that_does_not_load_is_reported_not_scored() {
    let web: Arc<dyn PublicWeb> = Arc::new(RecordedWeb::default());
    let result = run_site(
        Arc::new(RecordedBrowser::default()),
        web,
        &Recorded,
        "https://gone.example.com",
        1,
    )
    .await;
    assert!(result.failure.is_some());
    assert!(report(&[result], "recorded").contains("failed:"));
}
