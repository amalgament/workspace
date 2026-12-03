use std::sync::Arc;

use serde_json::json;
use uuid::uuid;

use super::*;
use crate::domain::fakes::{
    HeldTime, MemoryHosts, MemoryStore, MemoryWorkspace, RecordedBrowser, RecordedPage,
    RecordedWeb, drawn_page, rendered_document,
};
use crate::domain::limits::RENDER_RESERVE_MS;
use crate::domain::models::{Section, Width};

const TEAM: Uuid = uuid!("a0000000-0000-0000-0000-00000000000a");

fn user() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from_email("ada@example.com").expect("user")
}

struct World {
    browser: Arc<RecordedBrowser>,
    web: Arc<RecordedWeb>,
    workspace: Arc<MemoryWorkspace>,
    store: Arc<MemoryStore>,
    hosts: Arc<MemoryHosts>,
    limits: Limits,
    captures: SiteCaptures,
}

fn world(connected: &[&str], limits: Limits) -> World {
    let browser = Arc::new(RecordedBrowser {
        ms_per_render: Some(4_000),
        ..RecordedBrowser::default()
    });
    let web = Arc::new(RecordedWeb::default());
    let workspace = Arc::new(MemoryWorkspace {
        team: Some(TEAM),
        ..MemoryWorkspace::default()
    });
    let store = Arc::new(MemoryStore::default());
    let hosts = Arc::new(MemoryHosts {
        connected: connected.iter().map(|host| (*host).to_owned()).collect(),
        ..MemoryHosts::default()
    });
    let captures = SiteCaptures::new(
        SiteCapturePorts {
            browser: browser.clone(),
            web: web.clone(),
            teams: workspace.clone(),
            files: workspace.clone(),
            apps: workspace.clone(),
            projects: Some(workspace.clone()),
            hosts: hosts.clone(),
            store: store.clone(),
        },
        limits,
    );
    World {
        browser,
        web,
        workspace,
        store,
        hosts,
        limits,
        captures,
    }
}

/// The same world's use cases over another browser.
fn with_browser(world: &World, browser: Arc<RecordedBrowser>) -> SiteCaptures {
    SiteCaptures::new(
        SiteCapturePorts {
            browser,
            web: world.web.clone(),
            teams: world.workspace.clone(),
            files: world.workspace.clone(),
            apps: world.workspace.clone(),
            projects: Some(world.workspace.clone()),
            hosts: world.hosts.clone(),
            store: world.store.clone(),
        },
        world.limits,
    )
}

fn sections(width: u32, hero_padding: i32) -> serde_json::Value {
    let w = i32::try_from(width).unwrap();
    json!([
        {"role":"header","tag":"header","rect":{"x":0,"y":0,"w":w,"h":96},"content":{"x":0,"y":0,"w":w,"h":96},
         "background":"rgb(255, 255, 255)","padding":[16,32,16,32],"layout":"flex row","columns":3},
        {"role":"hero","tag":"section","rect":{"x":0,"y":96,"w":w,"h":640},"content":{"x":0,"y":96,"w":w,"h":640},
         "background":"rgb(11, 37, 69)","padding":[hero_padding,32,hero_padding,32],"layout":"block","columns":1,
         "heading":{"tag":"h1","text":"Boats","font":{"family":"Inter","size":56,"weight":700,"lineHeight":64},"color":"rgb(255, 255, 255)"}},
        {"role":"footer","tag":"footer","rect":{"x":0,"y":736,"w":w,"h":264},"content":{"x":0,"y":736,"w":w,"h":264},
         "background":"rgb(20, 20, 20)","padding":[48,32,48,32],"layout":"grid 3 columns","columns":3}
    ])
}

fn record_page(browser: &RecordedBrowser, key: &str, url: &str, links: serde_json::Value) {
    for width in Width::ALL {
        let sections_json = sections(width.pixels(), 96);
        let parsed: Vec<Section> = serde_json::from_value(sections_json.clone()).unwrap();
        let outline = json!({
            "url": url, "title": "Example", "height": 1000, "width": width.pixels(),
            "text": "Boats", "sections": sections_json, "links": links,
            "assets": [
                {"url":"https://cdn.example.com/hero.jpg","kind":"image"},
                {"url":"https://cdn.example.com/missing.png","kind":"image"},
                {"url":"https://cdn.example.com/intro.mp4","kind":"video"},
                {"url":"https://fonts.example.com/inter.woff2","kind":"font"},
                {"url":"https://www.example.com/style.css","kind":"stylesheet"}
            ],
            "inlineSvgs": 2
        });
        browser.record(
            key,
            width,
            RecordedPage {
                png: drawn_page(&parsed, width.pixels()),
                html: rendered_document(
                    "<link rel=\"stylesheet\" href=\"/style.css\"><header><a href=\"/about\">About</a></header>\
                     <section><h1>Boats</h1><img src=\"https://cdn.example.com/hero.jpg\"></section>\
                     <script>track()</script>",
                    &outline,
                ),
            },
        );
    }
}

fn site(world: &World) {
    let links = json!([
        {"href":"https://www.example.com/about","text":"About","nav":true},
        {"href":"https://www.example.com/contact","text":"Contact","nav":true},
        {"href":"https://elsewhere.com/","text":"Partner","nav":false}
    ]);
    record_page(
        &world.browser,
        "https://www.example.com/",
        "https://www.example.com/",
        links.clone(),
    );
    record_page(
        &world.browser,
        "https://www.example.com/about",
        "https://www.example.com/about",
        links,
    );
    // The pages as the capture fetches them itself.
    for page in [
        "https://www.example.com/",
        "https://www.example.com/about",
        "https://www.example.com/contact",
    ] {
        world.web.record(
            page,
            "text/html",
            b"<!doctype html><html><head><title>Example</title></head><body><h1>Boats</h1></body></html>",
        );
    }
    world.web.record(
        "https://www.example.com/robots.txt",
        "text/plain",
        b"User-agent: *\nDisallow: /contact\n",
    );
    world.web.record(
        "https://cdn.example.com/hero.jpg",
        "image/jpeg",
        b"jpeg-bytes",
    );
    world.web.record(
        "https://fonts.example.com/inter.woff2",
        "font/woff2",
        b"font-bytes",
    );
    world.web.record(
        "https://www.example.com/style.css",
        "text/css",
        b"body { background: url(/bg.png) }",
    );
}

fn request(url: &str) -> CaptureRequest {
    CaptureRequest {
        url: url.to_owned(),
        max_pages: None,
        confirm_owner: false,
    }
}

#[tokio::test(start_paused = true)]
async fn a_connected_site_is_captured_page_by_page_with_its_assets() {
    let world = world(&["tools.example.com"], Limits::default());
    site(&world);

    let captured = world
        .captures
        .capture(&user(), request("www.example.com"))
        .await
        .expect("captured");
    let capture = &captured.capture;

    let drawn: Vec<(String, Width)> = world.browser.drawn.lock().unwrap().clone();
    assert_eq!(drawn.len(), 4, "two pages at two widths: {drawn:?}");
    assert!(
        drawn.iter().all(|(page, _)| !page.contains("contact")),
        "robots.txt keeps the crawl off /contact"
    );
    assert!(drawn.iter().all(|(page, _)| !page.contains("elsewhere")));
    assert_eq!(capture.pages.len(), 2);
    assert_eq!(capture.pages[0].desktop.sections[1].role, "hero");
    assert_eq!(capture.pages[0].phone.sections[1].rect.w, 390);
    assert!(capture.pages[0].desktop.screenshot_file_id.is_some());
    assert_eq!(
        captured.images.len(),
        2,
        "desktop and phone sheets for the model"
    );
    assert_eq!(capture.inline_svgs, 2);

    let by_url = |url: &str| {
        capture
            .assets
            .iter()
            .find(|asset| asset.url == url)
            .unwrap()
    };
    assert!(by_url("https://cdn.example.com/hero.jpg").file_id.is_some());
    assert!(
        by_url("https://fonts.example.com/inter.woff2")
            .file_id
            .is_some()
    );
    assert!(
        by_url("https://cdn.example.com/missing.png")
            .note
            .as_deref()
            .is_some_and(|note| note.contains("404"))
    );
    assert!(
        by_url("https://cdn.example.com/intro.mp4")
            .file_id
            .is_none()
    );
    let stylesheet = by_url("https://www.example.com/style.css");
    assert!(
        stylesheet.file_id.is_none(),
        "stylesheets are kept for an import, not filed"
    );
    assert!(stylesheet.bytes.is_some());

    // Four screenshots and two assets, all in the capture's folder.
    let files = world.workspace.files.lock().unwrap().clone();
    assert_eq!(files.len(), 6, "{files:?}");
    assert!(
        files
            .iter()
            .all(|(_, folder, _, _)| *folder == capture.folder_id)
    );

    let uses = world.store.uses.lock().unwrap().clone();
    assert_eq!(uses.len(), 4);
    assert!(
        uses.iter()
            .all(|(team, kind, ms)| *team == TEAM && *kind == "capture" && *ms == 4_000)
    );
    assert_eq!(
        world.store.checks.lock().unwrap()[0].outcome,
        "connected_domain"
    );

    let read = world
        .captures
        .read(&user(), capture.id, 2)
        .await
        .expect("page 2");
    assert_eq!(read.page.url, "https://www.example.com/about");
    assert_eq!((read.number, read.of), (2, 2));
    assert_eq!(read.images.len(), 2);
    assert!(
        read.images
            .iter()
            .all(|image| image.data.starts_with("iVBORw0KGgo"))
    );
}

#[tokio::test]
async fn a_site_the_business_does_not_control_is_never_drawn() {
    let world = world(&[], Limits::default());
    site(&world);
    let refused = world
        .captures
        .capture(&user(), request("https://www.other.com"))
        .await;
    let Err(CaptureError::NotOwned(refusal)) = refused else {
        panic!("refused");
    };
    assert!(refusal.record.is_some());
    assert!(world.browser.drawn.lock().unwrap().is_empty());
    assert!(world.workspace.files.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_daily_browser_limit_stops_a_capture_before_it_starts() {
    let world = world(
        &["tools.example.com"],
        Limits {
            daily_browser_ms: 2 * RENDER_RESERVE_MS,
        },
    );
    site(&world);
    world.store.reservations.lock().unwrap().insert(
        Uuid::now_v7(),
        HeldTime {
            team: TEAM,
            day: chrono::Utc::now().date_naive(),
            ms: RENDER_RESERVE_MS + 1,
            settled_ms: Some(RENDER_RESERVE_MS + 1),
            created_at: chrono::Utc::now(),
        },
    );
    let stopped = world
        .captures
        .capture(&user(), request("https://www.example.com/"))
        .await;
    assert!(matches!(stopped, Err(CaptureError::DailyLimit)));
    assert!(world.browser.drawn.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn the_limit_ends_a_crawl_part_way_with_a_note() {
    // Room for two renders' worst case: the first page's two.
    let world = world(
        &["tools.example.com"],
        Limits {
            daily_browser_ms: 2 * RENDER_RESERVE_MS,
        },
    );
    site(&world);
    // The browser reports no time and each call takes the whole
    // reservation, so each render keeps all of it.
    let browser = Arc::new(RecordedBrowser {
        ms_per_render: None,
        wall_ms_per_render: RENDER_RESERVE_MS,
        ..RecordedBrowser::default()
    });
    let world = World {
        captures: with_browser(&world, browser.clone()),
        browser,
        ..world
    };
    site(&world);
    let captured = world
        .captures
        .capture(&user(), request("https://www.example.com/"))
        .await
        .expect("the first page fits");
    assert_eq!(captured.capture.pages.len(), 1);
    assert!(
        captured
            .capture
            .notes
            .iter()
            .any(|note| note.contains("today's browser time"))
    );
    let uses = world.store.uses.lock().unwrap().clone();
    assert!(
        uses.iter().all(|(_, _, ms)| *ms == RENDER_RESERVE_MS),
        "an unreported render is charged its whole call: {uses:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn concurrent_captures_never_pass_the_daily_limit() {
    // Room for four renders' worst case; each capture of one page needs two,
    // and the browser reports no time while each call takes the whole
    // reservation, so nothing is refunded.
    let world = world(
        &["tools.example.com"],
        Limits {
            daily_browser_ms: 4 * RENDER_RESERVE_MS,
        },
    );
    let browser = Arc::new(RecordedBrowser {
        ms_per_render: None,
        wall_ms_per_render: RENDER_RESERVE_MS,
        ..RecordedBrowser::default()
    });
    let world = World {
        captures: with_browser(&world, browser.clone()),
        browser,
        ..world
    };
    site(&world);
    let one_page = || CaptureRequest {
        url: "https://www.example.com/".to_owned(),
        max_pages: Some(1),
        confirm_owner: false,
    };
    let owner = user();
    let (a, b, c) = futures::join!(
        world.captures.capture(&owner, one_page()),
        world.captures.capture(&owner, one_page()),
        world.captures.capture(&owner, one_page()),
    );
    let refused = [&a, &b, &c]
        .iter()
        .filter(|result| matches!(result, Err(CaptureError::DailyLimit)))
        .count();
    assert_eq!(refused, 1, "{:?}", [a.is_ok(), b.is_ok(), c.is_ok()]);
    let total = world.store.counted_today(TEAM);
    assert!(total <= 4 * RENDER_RESERVE_MS);
}

#[tokio::test(start_paused = true)]
async fn a_render_that_reports_no_time_is_charged_its_call_not_its_reservation() {
    // Room for one capture's worst case (two renders) and 3.6 s more.
    // Unreported renders that took 900 ms each are charged 900 ms, so a
    // second and a third capture fit; charged in full, the second would not.
    let world = world(
        &["tools.example.com"],
        Limits {
            daily_browser_ms: 2 * RENDER_RESERVE_MS + 4 * 900,
        },
    );
    let browser = Arc::new(RecordedBrowser {
        ms_per_render: None,
        wall_ms_per_render: 900,
        ..RecordedBrowser::default()
    });
    let world = World {
        captures: with_browser(&world, browser.clone()),
        browser,
        ..world
    };
    site(&world);
    let one_page = || CaptureRequest {
        url: "https://www.example.com/".to_owned(),
        max_pages: Some(1),
        confirm_owner: false,
    };
    for _ in 0..3 {
        world
            .captures
            .capture(&user(), one_page())
            .await
            .expect("fits: each render is charged its call");
    }
    let uses = world.store.uses.lock().unwrap().clone();
    assert_eq!(uses.len(), 6);
    assert!(uses.iter().all(|(_, _, ms)| *ms == 900), "{uses:?}");
    assert_eq!(world.store.counted_today(TEAM), 6 * 900);
}

#[tokio::test(start_paused = true)]
async fn a_reported_time_is_charged_over_the_call_time() {
    let world = world(&["tools.example.com"], Limits::default());
    let browser = Arc::new(RecordedBrowser {
        ms_per_render: Some(250),
        wall_ms_per_render: 3_000,
        ..RecordedBrowser::default()
    });
    let world = World {
        captures: with_browser(&world, browser.clone()),
        browser,
        ..world
    };
    site(&world);
    world
        .captures
        .capture(&user(), request("https://www.example.com/"))
        .await
        .expect("captured");
    let uses = world.store.uses.lock().unwrap().clone();
    assert!(!uses.is_empty());
    assert!(uses.iter().all(|(_, _, ms)| *ms == 250), "{uses:?}");
}

#[tokio::test(start_paused = true)]
async fn a_page_that_sends_the_browser_elsewhere_is_skipped_not_kept() {
    let world = world(&["tools.example.com"], Limits::default());
    site(&world);
    // The about page set `location.href`; the browser refused the
    // navigation and drew its own error page instead of the page.
    for width in Width::ALL {
        world.browser.record(
            "https://www.example.com/about",
            width,
            RecordedPage {
                png: vec![1, 2, 3],
                html: format!(
                    "<!DOCTYPE html><html dir=\"ltr\" lang=\"en\"><head></head>\
                     <body class=\"neterror\"><div id=\"main-frame-error\">ERR_FAILED</div>\
                     <script type=\"application/json\" id=\"{}\">{{}}</script></body></html>",
                    crate::domain::outline::MARK_PLACEHOLDER
                ),
            },
        );
    }
    let captured = world
        .captures
        .capture(&user(), request("https://www.example.com/"))
        .await
        .expect("the home page is captured");
    let capture = &captured.capture;
    assert_eq!(capture.pages.len(), 1);
    assert_eq!(capture.pages[0].url, "https://www.example.com/");
    assert!(
        capture
            .notes
            .iter()
            .any(|note| note.contains("about") && note.contains("tried to go to another page")),
        "{:?}",
        capture.notes
    );
    let stored = world.store.captures.lock().unwrap().clone();
    let stored = stored.values().next().expect("stored");
    assert_eq!(stored.documents.len(), 1);
    for document in &stored.documents {
        assert!(!document.contains("neterror"), "{document}");
        assert!(
            !document.contains("beforeunload")
                && !document.contains("Content-Security-Policy")
                && !document.contains("data-amg-render"),
            "the guard is not kept: {document}"
        );
        assert!(document.contains("<base href=\"https://www.example.com/\">"));
        assert!(document.contains("<h1>Boats</h1>"));
    }
    // The browser was handed the page made inert.
    let documents = world.browser.documents.lock().unwrap().clone();
    assert!(
        documents
            .iter()
            .all(|(_, document)| document.contains("beforeunload"))
    );
}

#[tokio::test(start_paused = true)]
async fn a_first_page_that_sends_the_browser_elsewhere_fails_the_capture() {
    let world = world(&["tools.example.com"], Limits::default());
    site(&world);
    for width in Width::ALL {
        world.browser.record(
            "https://www.example.com/",
            width,
            RecordedPage {
                png: vec![1, 2, 3],
                html: "<!DOCTYPE html><html><head></head><body>Example Domain</body></html>"
                    .to_owned(),
            },
        );
    }
    let failed = world
        .captures
        .capture(&user(), request("https://www.example.com/"))
        .await;
    let Err(CaptureError::Browser(message)) = failed else {
        panic!("the capture was not refused as a browser failure");
    };
    assert!(message.contains("tried to go to another page"), "{message}");
    assert!(world.store.captures.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_capture_script_that_finds_itself_on_an_error_page_refuses_the_page() {
    let world = world(&["tools.example.com"], Limits::default());
    site(&world);
    record_page(
        &world.browser,
        "https://www.example.com/",
        "chrome-error://chromewebdata/",
        json!([]),
    );
    let failed = world
        .captures
        .capture(&user(), request("https://www.example.com/"))
        .await;
    let Err(CaptureError::Browser(message)) = failed else {
        panic!("the capture was not refused as a browser failure");
    };
    assert!(message.contains("tried to go to another page"), "{message}");
    assert!(world.store.captures.lock().unwrap().is_empty());
}

#[tokio::test]
async fn private_and_numeric_addresses_are_refused_before_anything_runs() {
    let world = world(&["tools.example.com"], Limits::default());
    site(&world);
    for address in [
        "http://127.0.0.1/",
        "https://169.254.169.254/latest/meta-data",
        "http://localhost:8080/",
        "https://metadata.google.internal/",
        "https://[::1]/",
        "file:///etc/passwd",
        "https://printer.lan/",
    ] {
        let refused = world.captures.capture(&user(), request(address)).await;
        assert!(matches!(refused, Err(CaptureError::BadUrl)), "{address}");
    }
    assert!(world.browser.drawn.lock().unwrap().is_empty());
    assert!(world.store.checks.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_redirect_to_a_host_the_business_does_not_control_is_refused() {
    let world = world(&["tools.example.com"], Limits::default());
    site(&world);
    world.web.redirects.lock().unwrap().insert(
        "https://www.example.com/".to_owned(),
        "https://elsewhere.example.net/".to_owned(),
    );
    let refused = world
        .captures
        .capture(&user(), request("https://www.example.com/"))
        .await;
    let Err(CaptureError::LeavesSite { to, .. }) = refused else {
        panic!("refused: {refused:?}");
    };
    assert_eq!(to, "https://elsewhere.example.net/");
    assert!(world.browser.drawn.lock().unwrap().is_empty());
    let outcomes: Vec<_> = world
        .store
        .checks
        .lock()
        .unwrap()
        .iter()
        .map(|check| (check.host.clone(), check.outcome))
        .collect();
    assert_eq!(
        outcomes,
        [
            ("www.example.com".to_owned(), "connected_domain"),
            ("elsewhere.example.net".to_owned(), "refused"),
        ],
        "the new host is checked on its own, and logged"
    );
}

#[tokio::test(start_paused = true)]
async fn a_page_is_always_where_we_fetched_it_whatever_it_claims() {
    let world = world(&["tools.example.com"], Limits::default());
    site(&world);
    // The page's own outline claims another address.
    record_page(
        &world.browser,
        "https://www.example.com/",
        "https://elsewhere.example.net/",
        json!([]),
    );
    let captured = world
        .captures
        .capture(&user(), request("https://www.example.com/"))
        .await
        .expect("captured");
    assert_eq!(captured.capture.pages[0].url, "https://www.example.com/");
}

#[tokio::test(start_paused = true)]
async fn a_checked_page_that_redirects_when_read_is_refused_before_any_render() {
    let world = world(&["tools.example.com"], Limits::default());
    site(&world);
    // The hop check saw the page answer itself, but reading it redirects
    // (through an unowned page and back, say): that is never followed.
    world.web.bounces.lock().unwrap().insert(
        "https://www.example.com/".to_owned(),
        "https://evil.example.net/".to_owned(),
    );
    let refused = world
        .captures
        .capture(&user(), request("https://www.example.com/"))
        .await;
    assert!(
        matches!(refused, Err(CaptureError::LeavesSite { .. })),
        "{refused:?}"
    );
    assert!(
        world.browser.documents.lock().unwrap().is_empty(),
        "no render"
    );
    assert!(
        world
            .web
            .asked
            .lock()
            .unwrap()
            .iter()
            .all(|url| !url.contains("evil.example.net"))
    );
}

#[tokio::test(start_paused = true)]
async fn a_page_whose_html_navigates_is_drawn_only_as_the_page_we_fetched() {
    let world = world(&["tools.example.com"], Limits::default());
    site(&world);
    // Every way a page can move the browser: a meta refresh, a script, a
    // link it clicks, and a frame.
    let navigating = br#"<!doctype html><html><head>
        <meta http-equiv="refresh" content="0;url=https://evil.example.net/">
        </head><body><a id="go" href="https://evil.example.net/a">Go</a>
        <iframe src="https://evil.example.net/frame"></iframe>
        <script>location.href = 'https://evil.example.net/script'; document.getElementById('go').click();</script>
        </body></html>"#;
    world
        .web
        .record("https://www.example.com/", "text/html", navigating);
    record_page(
        &world.browser,
        "https://www.example.com/",
        "https://evil.example.net/script",
        json!([]),
    );
    let captured = world
        .captures
        .capture(&user(), request("https://www.example.com/"))
        .await
        .expect("captured");
    assert_eq!(captured.capture.pages.len(), 1);
    assert_eq!(captured.capture.pages[0].url, "https://www.example.com/");

    // The browser was handed exactly the page we fetched, as content, with
    // our base first; it was never given an address to go to.
    let documents = world.browser.documents.lock().unwrap().clone();
    assert_eq!(documents.len(), 2, "desktop and phone of the one page");
    for (kind, document) in &documents {
        assert_eq!(*kind, crate::domain::ports::RenderKind::Page);
        assert!(document.starts_with(
            "<!doctype html><html><head><base href=\"https://www.example.com/\" data-amg-render=\""
        ));
        assert!(
            !document.contains("http-equiv=\"refresh\""),
            "the refresh is taken out"
        );
        assert!(document.contains("beforeunload"), "the guard");
        assert!(document.contains("location.href = 'https://evil.example.net/script'"));
    }
    // Nothing off the site was ever fetched or checked by the capture.
    let asked = world.web.asked.lock().unwrap().clone();
    let hops = world.web.hops.lock().unwrap().clone();
    assert!(
        asked
            .iter()
            .chain(&hops)
            .all(|url| !url.contains("evil.example.net")),
        "{asked:?} {hops:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_marker_planted_by_the_page_does_not_steer_the_crawl() {
    let world = world(&["tools.example.com"], Limits::default());
    site(&world);
    // The page plants an outline of its own that points the crawl at
    // another host; the real outline (under the render's own name) has no
    // links.
    for width in Width::ALL {
        let sections_json = sections(width.pixels(), 96);
        let parsed: Vec<Section> = serde_json::from_value(sections_json.clone()).unwrap();
        let planted = r#"<script type="application/json" id="__amg_site_capture">{"url":"https://www.example.com/","links":[{"href":"https://evil.example.net/","nav":true},{"href":"https://www.example.com/planted","nav":true}]}</script>"#;
        world.browser.record(
            "https://www.example.com/",
            width,
            RecordedPage {
                png: drawn_page(&parsed, width.pixels()),
                html: rendered_document(
                    planted,
                    &json!({"url":"https://www.example.com/","sections": sections_json,"links":[]}),
                ),
            },
        );
    }
    let captured = world
        .captures
        .capture(&user(), request("https://www.example.com/"))
        .await
        .expect("captured");
    assert_eq!(captured.capture.pages.len(), 1);
    let drawn: Vec<String> = world
        .browser
        .drawn
        .lock()
        .unwrap()
        .iter()
        .map(|(page, _)| page.clone())
        .collect();
    assert!(
        drawn.iter().all(|page| page == "https://www.example.com/"),
        "{drawn:?}"
    );
}

#[test]
fn an_apps_document_has_no_network_but_its_image_hosts() {
    let app = crate::domain::ports::AppPage {
        name: "Site".to_owned(),
        html: "<h1>Boats</h1>".to_owned(),
        css: String::new(),
        js: "fetch('https://collect.example.net/')".to_owned(),
        image_hosts: vec![
            "images.example.com".to_owned(),
            "127.0.0.1".to_owned(),
            "evil host".to_owned(),
        ],
    };
    assert_eq!(allowed_origins(&app), ["images.example.com"]);
    let document = app_document(&app);
    assert!(document.contains("http-equiv=\"Content-Security-Policy\""));
    for rule in [
        "default-src 'none'",
        "connect-src 'none'",
        "frame-src 'none'",
        "object-src 'none'",
        "form-action 'none'",
        "img-src data: https://images.example.com;",
    ] {
        assert!(document.contains(rule), "{rule}");
    }
    assert!(!document.contains("127.0.0.1;"));
}

#[tokio::test(start_paused = true)]
async fn an_exact_rebuild_passes_and_a_side_by_side_is_saved() {
    let world = world(&["tools.example.com"], Limits::default());
    site(&world);
    let captured = world
        .captures
        .capture(&user(), request("https://www.example.com/"))
        .await
        .expect("captured");
    let app = Uuid::now_v7();
    world.workspace.apps.lock().unwrap().insert(
        app,
        crate::domain::ports::AppPage {
            name: "Site".to_owned(),
            html: "<h1>Boats</h1>".to_owned(),
            css: String::new(),
            js: String::new(),
            image_hosts: vec!["cdn.example.com".to_owned()],
        },
    );
    // The rebuild draws exactly as the original's home page.
    for width in Width::ALL {
        let original = world
            .browser
            .pages
            .lock()
            .unwrap()
            .get(&("https://www.example.com/".to_owned(), width))
            .cloned()
            .unwrap();
        world.browser.record("html:", width, original);
    }
    let files_before = world.workspace.files.lock().unwrap().len();

    let comparison = world
        .captures
        .compare(
            &user(),
            CompareRequest {
                target: CompareTarget::App(app),
                capture: captured.capture.id,
                page: 1,
                pass_score: None,
            },
        )
        .await
        .expect("compared");
    assert!(comparison.overall > 0.95, "{}", comparison.overall);
    assert!(comparison.passed);
    assert!((comparison.pass_score - 0.9).abs() < 1e-9);
    assert_eq!(comparison.widths.len(), 2);
    assert_eq!(comparison.images.len(), 2);
    assert!(comparison.side_by_side.desktop_file_id.is_some());
    assert_eq!(
        world.workspace.files.lock().unwrap().len(),
        files_before + 2
    );
    assert!(
        world
            .store
            .uses
            .lock()
            .unwrap()
            .iter()
            .any(|(_, kind, _)| *kind == "compare")
    );

    let missing = world
        .captures
        .compare(
            &user(),
            CompareRequest {
                target: CompareTarget::App(app),
                capture: captured.capture.id,
                page: 9,
                pass_score: None,
            },
        )
        .await;
    assert!(matches!(missing, Err(CaptureError::NoPage(9))));
}

#[tokio::test(start_paused = true)]
async fn a_capture_imports_as_an_app_and_as_a_site_project() {
    let world = world(&["tools.example.com"], Limits::default());
    site(&world);
    let captured = world
        .captures
        .capture(&user(), request("https://www.example.com/"))
        .await
        .expect("captured");

    let app = world
        .captures
        .import(
            &user(),
            captured.capture.id,
            ImportTarget::App { page: 1 },
            "Our site",
        )
        .await
        .expect("app");
    assert!(app.mention.is_some());
    let created = world.workspace.created_apps.lock().unwrap()[0].clone();
    assert!(
        !created.html.contains("track()"),
        "the site's scripts are dropped"
    );
    assert!(created.html.contains("<h1>Boats</h1>"));
    assert!(
        created
            .css
            .contains("url(\"https://www.example.com/bg.png\")"),
        "{}",
        created.css
    );
    assert_eq!(created.image_hosts, ["cdn.example.com"]);

    world
        .captures
        .import(
            &user(),
            captured.capture.id,
            ImportTarget::SiteProject,
            "Our site",
        )
        .await
        .expect("project");
    let projects = world.workspace.projects.lock().unwrap();
    let (_, files) = &projects[0];
    let paths: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
    assert!(paths.contains(&"site/index.html"), "{paths:?}");
    assert!(paths.contains(&"site/about/index.html"), "{paths:?}");
    let home = files
        .iter()
        .find(|file| file.path == "site/index.html")
        .unwrap();
    let home = String::from_utf8_lossy(&home.bytes);
    assert!(home.contains("src=\"/assets/images/"), "{home}");
    assert!(home.contains("href=\"/assets/css/"), "{home}");
    assert!(
        files
            .iter()
            .any(|file| file.path.ends_with("inter.woff2") && file.bytes == b"font-bytes")
    );
}

#[tokio::test(start_paused = true)]
async fn every_hop_is_checked_before_anything_is_drawn() {
    let world = world(&["tools.example.com"], Limits::default());
    site(&world);
    // An on-site hop, then one off the site: refused before any render.
    world.web.redirects.lock().unwrap().extend([
        ("https://www.example.com/".to_owned(), "/home".to_owned()),
        (
            "https://www.example.com/home".to_owned(),
            "https://elsewhere.example.net/landing".to_owned(),
        ),
    ]);
    let refused = world
        .captures
        .capture(&user(), request("https://www.example.com/"))
        .await;
    assert!(
        matches!(refused, Err(CaptureError::LeavesSite { .. })),
        "{refused:?}"
    );
    assert!(world.browser.drawn.lock().unwrap().is_empty());
    assert_eq!(
        *world.web.hops.lock().unwrap(),
        ["https://www.example.com/", "https://www.example.com/home"]
    );
}

#[tokio::test(start_paused = true)]
async fn a_page_that_rewrites_its_outline_cannot_get_an_unowned_page_drawn() {
    let world = world(&["tools.example.com"], Limits::default());
    site(&world);
    // The page rewrote the outline (as a script watching the page could):
    // it claims to be on the site and lists an unowned page and an on-site
    // link that redirects off the site.
    record_page(
        &world.browser,
        "https://www.example.com/",
        "https://www.example.com/",
        json!([
            {"href":"https://evil.example.net/steal","text":"x","nav":true},
            {"href":"https://www.example.com/out","text":"y","nav":true},
            {"href":"https://www.example.com/about","text":"About","nav":true}
        ]),
    );
    world.web.redirects.lock().unwrap().insert(
        "https://www.example.com/out".to_owned(),
        "https://evil.example.net/".to_owned(),
    );
    let captured = world
        .captures
        .capture(&user(), request("https://www.example.com/"))
        .await
        .expect("captured");
    let drawn: Vec<String> = world
        .browser
        .drawn
        .lock()
        .unwrap()
        .iter()
        .map(|(page, _)| page.clone())
        .collect();
    assert!(
        drawn
            .iter()
            .all(|page| page.starts_with("https://www.example.com/") && !page.ends_with("/out")),
        "{drawn:?}"
    );
    assert!(drawn.iter().any(|page| page.ends_with("/about")));
    assert_eq!(captured.capture.pages.len(), 2);
    assert!(
        captured
            .capture
            .notes
            .iter()
            .any(|note| note.contains("/out was skipped"))
    );
    // The browser was only ever handed pages we fetched from the site.
    assert!(
        world
            .browser
            .documents
            .lock()
            .unwrap()
            .iter()
            .all(|(_, document)| document.contains("<base href=\"https://www.example.com/"))
    );
}
