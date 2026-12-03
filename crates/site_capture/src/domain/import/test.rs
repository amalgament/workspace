use super::*;

#[test]
fn addresses_become_absolute_and_scripts_go() {
    let base = Url::parse("https://www.example.com/menu/").unwrap();
    let html = r##"<img src="lunch.jpg" srcset="a.jpg 1x, /b.jpg 2x"><a href="#top">Top</a>
        <a href="mailto:hi@example.com">Mail</a><div style="background:url('../bg.png')"></div>
        <a href="/book?x=1&amp;y=2">Book</a><script src="/app.js"></script><noscript>x</noscript>"##;
    let out = absolute_html(&without_scripts(html), &base);
    assert!(
        out.contains(r#"src="https://www.example.com/menu/lunch.jpg""#),
        "{out}"
    );
    assert!(
        out.contains(
            r#"srcset="https://www.example.com/menu/a.jpg 1x, https://www.example.com/b.jpg 2x""#
        ),
        "{out}"
    );
    assert!(out.contains(r##"href="#top""##));
    assert!(out.contains("mailto:hi@example.com"));
    assert!(
        out.contains(r#"url("https://www.example.com/bg.png")"#),
        "{out}"
    );
    assert!(
        out.contains(r#"href="https://www.example.com/book?x=1&amp;y=2""#),
        "{out}"
    );
    assert!(!out.contains("app.js"));
    assert!(!out.contains("noscript"));
}

#[test]
fn pages_are_served_from_their_own_paths() {
    let page = |url: &str| page_path(&Url::parse(url).unwrap());
    assert_eq!(page("https://www.example.com/"), "site/index.html");
    assert_eq!(
        page("https://www.example.com/about/team"),
        "site/about/team/index.html"
    );
    assert_eq!(page("https://www.example.com/a b"), "site/a-20b/index.html");
}

#[test]
fn copied_assets_are_linked_locally() {
    let plan = ProjectPlan {
        texts: vec![(
            "site/index.html".to_owned(),
            r#"<img src="https://cdn.example.com/a.jpg?w=1&amp;h=2"><link href="https://www.example.com/s.css">"#
                .to_owned(),
        )],
        assets: Vec::new(),
        stylesheets: vec![(
            "https://www.example.com/s.css".to_owned(),
            "site/assets/css/000-s.css".to_owned(),
        )],
    };
    let files = project_files(
        plan,
        vec![(
            "https://cdn.example.com/a.jpg?w=1&h=2".to_owned(),
            "site/assets/images/001-a.jpg".to_owned(),
            b"jpg".to_vec(),
        )],
    );
    let home = String::from_utf8(files[0].bytes.clone()).unwrap();
    assert_eq!(
        home,
        r#"<img src="/assets/images/001-a.jpg"><link href="/assets/css/000-s.css">"#
    );
    assert_eq!(files[1].path, "site/assets/images/001-a.jpg");
}

#[test]
fn nothing_that_runs_code_survives_an_import() {
    let base = Url::parse("https://www.example.com/").unwrap();
    let html = "<html><head><meta http-equiv=\"Refresh\" content=\"0;url=/x\">\
        <script>a()</script></head><body onload=\"b()\">\
        <img src=\"x.png\" onerror=\"document.body.dataset.executed='yes'\" alt=\"Logo\">\
        <a href=\" java\tscript:c()\">Go</a><a href=\"/menu\" ONCLICK=\"d()\">Menu</a>\
        <form action=\"javascript:e()\"><button formaction=\"vbscript:f\">Send</button></form>\
        <iframe srcdoc=\"<script>g()</script>\"></iframe><object data=\"h.swf\"></object>\
        <embed src=\"i.swf\"><noscript>no</noscript>\
        <svg onload=\"j()\"><script>k()</script><a href=\"data:text/html,<script>l()</script>\">s</a>\
        <animate attributeName=\"href\" to=\"javascript:m()\"/></svg>\
        <template><img src=y onerror=\"n()\"></template><p>Kept</p></body></html>";
    let out = absolute_html(&without_scripts(html), &base);
    for gone in [
        "a()", "b()", "executed", "c()", "d()", "e()", "vbscript", "g()", "h.swf", "i.swf",
        "<iframe", "noscript", "j()", "k()", "l()", "m()", "n()", "efresh",
    ] {
        assert!(!out.contains(gone), "{gone} survived: {out}");
    }
    assert!(out.contains("<p>Kept</p>"), "{out}");
    assert!(out.contains(r#"alt="Logo""#), "{out}");
    assert!(
        out.contains(r#"href="https://www.example.com/menu""#),
        "{out}"
    );
    assert!(
        out.contains(r#"src="https://www.example.com/x.png""#),
        "{out}"
    );
}
