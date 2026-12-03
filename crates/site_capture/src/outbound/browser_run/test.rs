use url::Url;
use wiremock::matchers::{bearer_token, body_partial_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;

/// A page we fetched from `url`, ready to hand the browser.
fn live(url: &str) -> RenderTarget {
    RenderTarget {
        document: crate::domain::document::with_base(
            "<html><head></head><body>Hi</body></html>",
            &Url::parse(url).unwrap(),
        ),
        kind: RenderKind::Page,
    }
}

fn adapter(server: &MockServer) -> BrowserRun {
    BrowserRun::new(BrowserRunSettings {
        api: server.uri(),
        account_id: "acct".to_owned(),
        token: "scoped-token".to_owned(),
    })
    .expect("adapter")
}

#[tokio::test]
async fn a_render_asks_for_the_width_the_script_and_a_full_page_shot() {
    let server = MockServer::start().await;
    let png = base64::engine::general_purpose::STANDARD.encode(b"\x89PNG-bytes");
    let target = live("https://www.example.com/");
    Mock::given(method("POST"))
        .and(path("/accounts/acct/browser-rendering/snapshot"))
        .and(bearer_token("scoped-token"))
        .and(body_partial_json(json!({
            "html": target.document,
            "rejectResourceTypes": ["document"],
            "viewport": {"width": 390, "height": 844},
            "waitForSelector": {"selector": "#amg-test"},
            "screenshotOptions": {"fullPage": true},
            "formats": ["content", "screenshot"]
        })))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("X-Browser-Ms-Used", "5321")
                .set_body_json(json!({
                    "success": true,
                    "result": {"screenshot": png, "content": "<html>done</html>"}
                })),
        )
        .expect(1)
        .mount(&server)
        .await;

    let rendered = adapter(&server)
        .render(&target, Width::Phone, "amg-test")
        .await
        .expect("rendered");
    assert_eq!(rendered.png, b"\x89PNG-bytes");
    assert_eq!(rendered.html, "<html>done</html>");
    assert_eq!(rendered.browser_ms, Some(5321));
    assert_eq!(rendered.charged_ms(120_000), 5321, "what was reported");
}

#[tokio::test]
async fn a_render_that_reports_no_time_is_charged_the_call_time_not_the_reservation() {
    let server = MockServer::start().await;
    let png = base64::engine::general_purpose::STANDARD.encode(b"\x89PNG-bytes");
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(Duration::from_millis(300))
                .set_body_json(json!({
                    "success": true,
                    "result": {"screenshot": png, "content": "<html>done</html>"}
                })),
        )
        .mount(&server)
        .await;
    let rendered = adapter(&server)
        .render(
            &live("https://www.example.com/"),
            Width::Desktop,
            "amg-test",
        )
        .await
        .expect("rendered");
    assert_eq!(rendered.browser_ms, None);
    assert!(rendered.wall_ms >= 300, "{}", rendered.wall_ms);
    let charged = rendered.charged_ms(120_000);
    assert_eq!(charged, rendered.wall_ms);
    assert!(charged < 120_000, "not the whole reservation: {charged}");
    assert_eq!(
        rendered.charged_ms(100),
        100,
        "never more than the reservation"
    );
}

#[tokio::test]
async fn a_reported_time_is_charged_even_when_the_call_took_longer() {
    let server = MockServer::start().await;
    let png = base64::engine::general_purpose::STANDARD.encode(b"\x89PNG-bytes");
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("X-Browser-Ms-Used", "215")
                .set_delay(Duration::from_millis(400))
                .set_body_json(json!({
                    "success": true,
                    "result": {"screenshot": png, "content": "<html>done</html>"}
                })),
        )
        .mount(&server)
        .await;
    let rendered = adapter(&server)
        .render(
            &live("https://www.example.com/"),
            Width::Desktop,
            "amg-test",
        )
        .await
        .expect("rendered");
    assert!(rendered.wall_ms >= 400);
    assert_eq!(rendered.charged_ms(120_000), 215);
}

#[tokio::test]
async fn a_refusal_that_reports_no_time_is_charged_the_call_time() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(422)
                .set_delay(Duration::from_millis(200))
                .set_body_json(json!({
                    "success": false,
                    "errors": [{"code": 2001, "message": "Could not inject the requested script"}]
                })),
        )
        .mount(&server)
        .await;
    let error = adapter(&server)
        .render(
            &live("https://www.example.com/"),
            Width::Desktop,
            "amg-test",
        )
        .await
        .unwrap_err();
    let BrowserError::Failed { browser_ms, .. } = &error else {
        panic!("{error:?}");
    };
    assert!(*browser_ms >= 200 && *browser_ms < 120_000, "{browser_ms}");
    assert_eq!(error.charged_ms(120_000), *browser_ms);
    assert_eq!(error.charged_ms(50), 50);
}

#[test]
fn a_page_is_sent_as_content_and_may_make_no_document_request() {
    let body = request_body(
        &live("https://www.example.com/"),
        Width::Desktop,
        "amg-test",
    );
    let object = body.as_object().unwrap();
    assert!(
        object.get("url").is_none(),
        "the browser is never given an address"
    );
    assert_eq!(body["rejectResourceTypes"], json!(["document"]));
    for absent in [
        "rejectRequestPattern",
        "allowRequestPattern",
        "allowResourceTypes",
    ] {
        assert!(object.get(absent).is_none(), "{absent}");
    }
    assert_eq!(body["viewport"]["width"], 1440);
    assert!(body.get("userAgent").is_none());
    assert!(
        body["addScriptTag"][0]["content"]
            .as_str()
            .is_some_and(|script| script.contains("amg-test"))
    );
    let phone = request_body(&live("https://www.example.com/"), Width::Phone, "amg-test");
    assert!(
        phone["userAgent"]
            .as_str()
            .is_some_and(|agent| agent.contains("iPhone"))
    );
}

#[test]
fn an_app_render_sends_only_type_rules() {
    let body = request_body(
        &RenderTarget {
            document: "<p>x</p>".to_owned(),
            kind: RenderKind::App,
        },
        Width::Desktop,
        "amg-test",
    );
    let object = body.as_object().unwrap();
    assert_eq!(body["html"], "<p>x</p>");
    assert_eq!(body["rejectResourceTypes"], json!(APP_REFUSED_TYPES));
    for kind in ["document", "script", "xhr", "fetch", "websocket", "other"] {
        assert!(APP_REFUSED_TYPES.contains(&kind), "{kind}");
    }
    for kept in ["image", "font", "stylesheet"] {
        assert!(!APP_REFUSED_TYPES.contains(&kept), "{kept}");
    }
    for absent in [
        "url",
        "rejectRequestPattern",
        "allowRequestPattern",
        "allowResourceTypes",
    ] {
        assert!(object.get(absent).is_none(), "{absent}");
    }
}

#[tokio::test]
async fn refusals_say_what_happened_without_the_token() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(422).set_body_json(json!({
            "success": false,
            "errors": [{"code": 2001, "message": "Navigation timeout of 45000 ms exceeded"}]
        })))
        .mount(&server)
        .await;
    let target = live("https://slow.example.com/");
    let error = adapter(&server)
        .render(&target, Width::Desktop, "amg-test")
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "Navigation timeout of 45000 ms exceeded");

    let busy = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(429))
        .mount(&busy)
        .await;
    let error = adapter(&busy)
        .render(&target, Width::Desktop, "amg-test")
        .await
        .unwrap_err();
    assert!(error.to_string().contains("busy"));
    assert!(!format!("{:?}", adapter(&busy)).contains("scoped-token"));
}

/// Log lines go to a buffer the test reads.
#[derive(Clone, Default)]
struct Captured(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if let Ok(mut buffer) = self.0.lock() {
            buffer.extend_from_slice(bytes);
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn a_call_that_gets_no_answer_logs_its_kind_never_the_account() {
    let logs = Captured::default();
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    // Nothing listens on port 9 of the local machine.
    let browser = BrowserRun::new(BrowserRunSettings {
        api: "http://127.0.0.1:9".to_owned(),
        account_id: "acct-0123456789abcdef".to_owned(),
        token: "scoped-token".to_owned(),
    })
    .expect("adapter");
    let target = live("https://www.example.com/");
    let error = browser
        .render(&target, Width::Desktop, "amg-test")
        .await
        .unwrap_err();
    assert!(matches!(error, BrowserError::Unanswered(_)));
    assert_eq!(
        error.charged_ms(120_000),
        120_000,
        "no answer is charged in full"
    );

    let written = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    assert!(written.contains("browser run did not answer"), "{written}");
    assert!(
        written.contains("kind=\"connect\"") || written.contains("kind=connect"),
        "{written}"
    );
    assert!(!written.contains("acct-0123456789abcdef"), "{written}");
    assert!(!written.contains("scoped-token"), "{written}");
}

#[tokio::test]
async fn a_body_cut_off_after_a_reported_time_is_charged_that_time() {
    use std::io::{Read, Write};

    // Headers with a reported time, then the connection closes partway
    // through the promised body.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        // Read the whole request (headers, then the body they announce).
        let mut request = Vec::new();
        let mut chunk = [0_u8; 8192];
        loop {
            let read = socket.read(&mut chunk).unwrap();
            request.extend_from_slice(&chunk[..read]);
            let text = String::from_utf8_lossy(&request).to_ascii_lowercase();
            if let Some(end) = text.find("\r\n\r\n") {
                let length = text[..end]
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .and_then(|value| value.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                if request.len() >= end + 4 + length {
                    break;
                }
            }
            if read == 0 {
                break;
            }
        }
        let _ = socket.write_all(
            b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\
              x-browser-ms-used: 500\r\ncontent-length: 1000\r\n\r\n{\"success\":tr",
        );
        let _ = socket.shutdown(std::net::Shutdown::Both);
    });

    let browser = BrowserRun::new(BrowserRunSettings {
        api: format!("http://{address}"),
        account_id: "acct".to_owned(),
        token: "scoped-token".to_owned(),
    })
    .expect("adapter");
    let error = browser
        .render(
            &live("https://www.example.com/"),
            Width::Desktop,
            "amg-test",
        )
        .await
        .unwrap_err();
    server.join().unwrap();
    assert!(
        matches!(
            error,
            BrowserError::Failed {
                browser_ms: 500,
                ..
            }
        ),
        "{error:?}"
    );
    assert_eq!(error.charged_ms(120_000), 500);
}
