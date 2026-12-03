use super::*;

const RENDER_MARK: &str = "amg-0123456789abcdef0123456789abcdef";

fn document(json: &str) -> String {
    format!(
        "<html><head><title>Hi</title></head><body><main>Hello</main>\
         <script type=\"application/json\" id=\"{RENDER_MARK}\">{json}</script></body></html>"
    )
}

#[test]
fn the_outline_is_read_and_taken_out_of_the_document() {
    let json = r#"{"url":"https://www.example.com/","title":"Example","height":2400,"width":1440,
        "text":"Hello","sections":[{"role":"hero","tag":"section","rect":{"x":0,"y":80,"w":1440,"h":640},
        "padding":[96,32,96,32],"background":"rgb(11, 37, 69)","layout":"flex row","columns":2,
        "heading":{"tag":"h1","text":"We build boats","font":{"family":"Inter","size":56,"weight":700,"lineHeight":64},"color":"rgb(255, 255, 255)"}}],
        "links":[{"href":"https://www.example.com/about","text":"About","nav":true},
                 {"href":"https://www.example.com/about","text":"About us","nav":true},
                 {"href":"https://www.example.com/terms","text":"Terms","nav":false}],
        "assets":[{"url":"https://cdn.example.com/hero.jpg","kind":"image"},{"url":"https://fonts.example.com/a.woff2","kind":"font"}],
        "inlineSvgs":3}"#;
    let (outline, rest) = read(&document(json), RENDER_MARK).expect("outline");
    assert_eq!(outline.height, 2400);
    assert_eq!(outline.sections[0].role, "hero");
    assert_eq!(outline.sections[0].padding, [96, 32, 96, 32]);
    assert_eq!(
        outline.sections[0].heading.as_ref().map(|h| h.font.size),
        Some(56)
    );
    assert_eq!(outline.assets[1].kind, AssetKind::Font);
    assert_eq!(
        outline.nav().len(),
        1,
        "repeats and non-nav links are left out"
    );
    assert!(!rest.contains(RENDER_MARK));
    assert!(rest.contains("<main>Hello</main>"));
}

#[test]
fn a_page_without_the_outline_says_so() {
    assert_eq!(
        read("<html><body>no script ran</body></html>", RENDER_MARK),
        Err(OutlineError::Missing)
    );
    assert_eq!(
        read(&document("{not json"), RENDER_MARK),
        Err(OutlineError::Unreadable)
    );
}

#[test]
fn a_marker_the_page_planted_is_ignored_and_a_copied_one_refused() {
    // The page plants an outline under the old fixed name and another under
    // a guess; only the render's own secret name is read.
    let planted = r#"<script type="application/json" id="__amg_site_capture">{"url":"https://evil.example.net/","links":[{"href":"https://evil.example.net/x","nav":true}]}</script>
        <script type="application/json" id="amg-guess">{"url":"https://evil.example.net/"}</script>"#;
    let real = r#"{"url":"https://www.example.com/","links":[{"href":"https://www.example.com/about","nav":true}]}"#;
    let page = format!(
        "<html><body>{planted}<script type=\"application/json\" id=\"{RENDER_MARK}\">{real}</script></body></html>"
    );
    let (outline, _) = read(&page, RENDER_MARK).expect("the real outline");
    assert_eq!(outline.url, "https://www.example.com/");
    assert_eq!(outline.links[0].href, "https://www.example.com/about");
    assert_eq!(
        read(&page, "amg-other").map(|(outline, _)| outline.url),
        Err(OutlineError::Missing)
    );

    let copied = format!(
        "<html><body><script type=\"application/json\" id=\"{RENDER_MARK}\">{{\"url\":\"https://evil.example.net/\"}}</script>\
         <script type=\"application/json\" id=\"{RENDER_MARK}\">{real}</script></body></html>"
    );
    assert_eq!(read(&copied, RENDER_MARK), Err(OutlineError::Tampered));
}

#[test]
fn every_render_gets_its_own_name_and_the_script_hides_it() {
    let (a, b) = (new_mark(), new_mark());
    assert_ne!(a, b);
    let sent = script(&a);
    assert!(sent.contains(&a));
    assert!(!sent.contains(MARK_PLACEHOLDER));
    assert!(
        sent.contains("me.remove()"),
        "the script removes its own element"
    );
    assert_eq!(mark_selector(&a), format!("#{a}"));
}
