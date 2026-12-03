use super::*;

fn home() -> Url {
    Url::parse("https://www.example.com/").unwrap()
}

/// The random value `ready` carries.
fn nonce_of(ready: &str) -> String {
    ours(ready).expect("our start").1.to_owned()
}

/// Our start for `ready` (whose random value it reads), the guard after it,
/// as [`with_base`] writes it.
fn guarded(ready: &str, href: &str) -> String {
    format!(
        "<!doctype html><html><head><base href=\"{href}\" data-amg-render=\"{}\">\
         <meta charset=\"utf-8\">\
         <meta http-equiv=\"Content-Security-Policy\" content=\"{GUARD_POLICY}\">\
         <script>{GUARD_SCRIPT}</script>",
        nonce_of(ready)
    )
}

#[test]
fn our_base_comes_before_anything_the_page_wrote() {
    let url = Url::parse("https://www.example.com/menu/?a=1&b=2").unwrap();
    let page = r#"<!doctype html><html lang="en"><head><base href="https://evil.example.net/"><title>T</title></head><body></body></html>"#;
    let ready = with_base(page, &url);
    assert!(ready.starts_with(
        r#"<!doctype html><html><head><base href="https://www.example.com/menu/?a=1&amp;b=2" data-amg-render=""#
    ));
    assert!(ready.contains(r#"</script><html lang="en">"#), "{ready}");
    assert_eq!(
        ready.matches("<!doctype").count(),
        1,
        "the page's doctype is taken off"
    );
    assert_eq!(
        base_of(&ready).as_deref(),
        Some("https://www.example.com/menu/?a=1&b=2"),
        "the first base is ours"
    );
}

#[test]
fn every_document_gets_its_own_random_value() {
    let one = with_base("<p>Hi</p>", &home());
    let two = with_base("<p>Hi</p>", &home());
    assert_eq!(nonce_of(&one).len(), 32);
    assert_ne!(nonce_of(&one), nonce_of(&two));
}

#[test]
fn heads_in_comments_templates_and_attributes_do_not_move_our_base() {
    let page = "\u{feff}  <!DOCTYPE html PUBLIC \"x\">\
        <!-- <head> --><html data-x=\"a>b\"><head data-y=\"<head>\">\
        <template><head><base href=\"https://evil.example.net/t\"></head></template>\
        <script>document.write('<head>')</script></head><body>Hi</body></html>";
    let ready = with_base(page, &home());
    let start = guarded(&ready, "https://www.example.com/");
    assert!(ready.starts_with(&start), "{ready}");
    assert_eq!(
        ready.get(start.len()..),
        Some(
            "<!-- <head> --><html data-x=\"a>b\"><head data-y=\"<head>\">\
            <template><head><base href=\"https://evil.example.net/t\"></head></template>\
            <script>document.write('<head>')</script></head><body>Hi</body></html>"
        ),
        "the page itself is kept untouched after our start"
    );
    assert_eq!(base_of(&ready).as_deref(), Some("https://www.example.com/"));
}

#[test]
fn a_fragment_gets_the_same_start() {
    let ready = with_base("<p>Hi</p>", &home());
    assert_eq!(
        ready,
        format!("{}<p>Hi</p>", guarded(&ready, "https://www.example.com/"))
    );
}

#[test]
fn only_our_own_start_names_the_base() {
    assert_eq!(
        base_of("<p>x</p><base href=\"https://www.example.com/\">"),
        None
    );
    assert_eq!(
        base_of("<!doctype html><html><head><base href=\"https://www.example.com/\">"),
        None,
        "a base without our value is not ours"
    );
}

#[test]
fn the_guard_runs_before_any_script_of_the_page() {
    let ready = with_base(
        "<html><head><script>location.href='https://example.com'</script></head></html>",
        &home(),
    );
    let guard = ready.find(GUARD_SCRIPT).expect("guard");
    let policy = ready.find("Content-Security-Policy").expect("policy");
    let page = ready.find("location.href").expect("page script");
    assert!(policy < guard && guard < page, "{ready}");
    for blocked in ["frame-src 'none'", "form-action 'none'"] {
        assert!(GUARD_POLICY.contains(blocked), "{blocked}");
    }
    assert!(
        !GUARD_POLICY.contains("script-src") && !GUARD_POLICY.contains("default-src"),
        "the page's own scripts and loads are left alone"
    );
    for neutralized in [
        "fix(window,\"open\"",
        "fix(D,\"open\"",
        "fix(D,\"write\"",
        "fix(D,\"writeln\"",
        "readyState===\"loading\"",
        "writable:false,configurable:false",
        "\"submit\"",
        "requestSubmit",
        "\"click\"",
        "\"navigate\"",
        "beforeunload",
    ] {
        assert!(GUARD_SCRIPT.contains(neutralized), "{neutralized}");
    }
    assert!(
        !GUARD_SCRIPT.contains("</script"),
        "the guard cannot end early"
    );
}

#[test]
fn refresh_tags_are_taken_out_and_nothing_else() {
    let page = "<head><META HTTP-EQUIV=\"Refresh\" CONTENT=\"0;url=https://example.com\">\
        <meta http-equiv='refresh' content='5'><meta http-equiv=refresh content=0>\
        <meta name=\"description\" content=\"refresh daily\"><meta http-equiv=\"content-type\" content=\"text/html\">\
        </head><body>Hi</body>";
    let ready = with_base(page, &home());
    assert!(
        !ready
            .to_ascii_lowercase()
            .contains("http-equiv=\"refresh\""),
        "{ready}"
    );
    assert!(!ready.contains("http-equiv='refresh'"), "{ready}");
    assert!(!ready.contains("http-equiv=refresh"), "{ready}");
    assert!(ready.contains("<meta name=\"description\" content=\"refresh daily\">"));
    assert!(ready.contains("<meta http-equiv=\"content-type\" content=\"text/html\">"));
    assert!(ready.ends_with("</head><body>Hi</body>"));
}

/// `sent` as Chrome serializes it after drawing it, with `body` as its body.
fn drawn(sent: &str, body: &str) -> String {
    format!(
        "<!DOCTYPE html><html><head><base href=\"https://www.example.com/\" data-amg-render=\"{}\">\
         <meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"{GUARD_POLICY}\">\
         <script>{GUARD_SCRIPT}</script><title>T</title></head><body>{body}</body></html>",
        nonce_of(sent)
    )
}

#[test]
fn the_guard_policies_and_our_value_are_taken_out_of_what_is_kept() {
    let sent = with_base("<p>Hi</p>", &home());
    // The page stripped any mark it could see, and wrote a policy of its
    // own; both policies and the guard go by what they are.
    let rendered = drawn(
        &sent,
        "<meta http-equiv=\" content-security-policy \" content=\"img-src 'self'\">\
         <script>keep()</script><p>Hi</p>",
    );
    let kept = kept_document(&rendered, &sent);
    assert!(!kept.contains(GUARD_SCRIPT), "{kept}");
    assert!(
        !kept
            .to_ascii_lowercase()
            .contains("content-security-policy"),
        "{kept}"
    );
    assert!(!kept.contains(&nonce_of(&sent)), "{kept}");
    assert!(!kept.contains(NONCE_ATTRIBUTE), "{kept}");
    assert!(
        kept.contains("<base href=\"https://www.example.com/\">"),
        "{kept}"
    );
    assert!(kept.contains("<meta charset=\"utf-8\">"), "{kept}");
    assert!(
        kept.contains("<script>keep()</script>"),
        "the page's own scripts stay"
    );
    assert!(
        kept.contains("<title>T</title>") && kept.contains("<p>Hi</p>"),
        "{kept}"
    );
}

/// The start of Chrome's error page for a navigation it refused, as Browser
/// Run handed it back on staging (2026-11-28) for a page that set
/// `location.href`.
const CHROME_ERROR_PAGE: &str = "<!DOCTYPE html><html dir=\"ltr\" lang=\"en\"><head>   <meta charset=\"utf-8\">\
    <meta name=\"color-scheme\" content=\"light dark\"></head>\
    <body class=\"neterror\" style=\"font-family: &quot;sans&quot;, Arial, sans-serif; font-size: 75%\">\
    <div id=\"main-frame-error\" class=\"interstitial-wrapper\"><h1>This site can't be reached</h1>\
    <div class=\"error-code\">ERR_FAILED</div></div></body></html>";

#[test]
fn a_render_of_our_document_is_the_page() {
    let sent = with_base("<h1>Mine</h1>", &home());
    assert!(!left_page(&drawn(&sent, "<h1>Mine</h1>"), &sent));
    // Scripts put things ahead of our base in the head; the first base is
    // still ours, so it is still our document.
    let moved = drawn(&sent, "<h1>Mine</h1>").replace(
        "<head>",
        "<head><style>.a{}</style><link rel=\"preload\" href=\"/x.js\">",
    );
    assert!(!left_page(&moved, &sent), "{moved}");
    let words = drawn(&sent, "<p>main-frame-error and neterror</p>");
    assert!(
        !left_page(&words, &sent),
        "words in the page are only words"
    );
    let with_query = with_base(
        "<p>x</p>",
        &Url::parse("https://www.example.com/a?b=1&c=2").unwrap(),
    );
    let drawn_query = format!(
        "<html><head><base href=\"https://www.example.com/a?b=1&amp;c=2\" data-amg-render=\"{}\"></head></html>",
        nonce_of(&with_query)
    );
    assert!(!left_page(&drawn_query, &with_query));
}

#[test]
fn a_render_of_some_other_document_is_not_the_page() {
    let sent = with_base("<h1>Mine</h1>", &home());
    let nonce = nonce_of(&sent);
    assert!(left_page(CHROME_ERROR_PAGE, &sent), "the error page");
    assert!(
        left_page(
            "<html><head></head><body>Example Domain</body></html>",
            &sent
        ),
        "another page"
    );
    let ours = drawn(&sent, "<h1>Mine</h1>");
    assert!(
        left_page(
            &ours.replace(&nonce, "0123456789abcdef0123456789abcdef"),
            &sent
        ),
        "another document's value"
    );
    assert!(
        left_page(
            &ours.replace("https://www.example.com/", "https://www.example.org/"),
            &sent
        ),
        "another address"
    );
    let inside = drawn(&sent, "<div id=\"main-frame-error\"></div>");
    assert!(
        left_page(&inside, &sent),
        "the error page's frame inside ours"
    );
    // A document that only quotes our base, in a comment, a script, text or
    // a template, or puts it after a base of its own, is not ours.
    let base = format!("<base href=\"https://www.example.com/\" data-amg-render=\"{nonce}\">");
    for replaced in [
        format!("<html><head><!-- {base} --></head><body>Elsewhere</body></html>"),
        format!("<html><head><script>'{base}'</script></head><body>Elsewhere</body></html>"),
        format!("<html><head><title>{base}</title></head><body>Elsewhere</body></html>"),
        format!("<html><head><template>{base}</template></head><body>Elsewhere</body></html>"),
        format!(
            "<html><head><base href=\"https://elsewhere.example.net/\">{base}</head><body></body></html>"
        ),
        format!("<html><head></head><body><div>{base}</div></body></html>"),
    ] {
        assert!(left_page(&replaced, &sent), "{replaced}");
    }
    assert!(left_page(&ours, "<p>not a document we made</p>"));
}
