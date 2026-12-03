use std::collections::BTreeMap;
use std::sync::Mutex;

use super::*;
use crate::domain::ports::{FetchError, Fetched};

/// Pages by URL; anything else fails.
#[derive(Default)]
struct Pages {
    pages: BTreeMap<String, (&'static str, &'static str)>,
    asked: Mutex<Vec<String>>,
}

impl PageFetcher for Pages {
    async fn fetch(&self, url: &Url) -> Result<Fetched, FetchError> {
        self.asked.lock().expect("lock").push(url.to_string());
        let (kind, body) = self
            .pages
            .get(url.as_str())
            .ok_or_else(|| FetchError("it did not answer".to_owned()))?;
        Ok(Fetched {
            url: url.clone(),
            content_type: Some((*kind).to_owned()),
            body: (*body).to_owned(),
        })
    }
}

#[tokio::test]
async fn a_page_and_its_stylesheets_are_read() {
    let mut pages = Pages::default();
    pages.pages.insert(
        "https://www.example.com/".to_owned(),
        (
            "text/html",
            r#"<link rel="stylesheet" href="/a.css"><link rel="stylesheet" href="/gone.css"><body>Hi</body>"#,
        ),
    );
    pages.pages.insert(
        "https://www.example.com/a.css".to_owned(),
        ("text/css", "body { color: #112233 }"),
    );
    let style = read_site_style(&pages, "www.example.com")
        .await
        .expect("read");
    assert_eq!(style.url, "https://www.example.com/");
    assert_eq!(style.colors[0].value, "#112233");
    assert!(
        style
            .notes
            .iter()
            .any(|note| note.contains("1 linked stylesheet"))
    );
}

#[tokio::test]
async fn only_public_web_pages_are_read() {
    let pages = Pages::default();
    for bad in [
        "ftp://example.com",
        "https://user:pass@example.com",
        "https://",
    ] {
        assert!(
            matches!(read_site_style(&pages, bad).await, Err(StyleError::BadUrl)),
            "{bad}"
        );
    }
    assert!(pages.asked.lock().expect("lock").is_empty());

    let mut pdf = Pages::default();
    pdf.pages.insert(
        "https://example.com/".to_owned(),
        ("application/pdf", "%PDF"),
    );
    assert!(matches!(
        read_site_style(&pdf, "https://example.com/").await,
        Err(StyleError::NotAPage)
    ));
    assert!(matches!(
        read_site_style(&Pages::default(), "https://example.com/").await,
        Err(StyleError::Unreachable(_))
    ));
}
