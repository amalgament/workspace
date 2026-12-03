use super::*;

const PAGE: &str = r##"<!doctype html>
<html><head>
<title> Example Lending | Home </title>
<meta name="theme-color" content="#0a3d62">
<meta property="og:image" content="/og.png">
<link rel="icon" href="/favicon.ico">
<link rel="stylesheet" href="/site.css">
<link rel="stylesheet" href="https://fonts.googleapis.com/css2?family=Inter:wght@400;700&display=swap">
<style>h2 { color: #0a3d62; font-weight: 700 }</style>
</head><body>
<header><a href="/"><img class="site-logo" src="/img/brand.svg" alt="Example Lending"></a>
<nav><a href="/rates">Rates</a><a href="/apply">Apply now</a><a href="/about">About us</a></nav></header>
<main><p style="color: #333333">Hello</p></main>
<footer><a href="/privacy">Privacy</a><a href="https://www.example.com/licensing">Licensing</a><p>NMLS 0000. Equal Housing Opportunity.</p></footer>
</body></html>"##;

const SITE_CSS: &str = r#"
:root { --brand-primary: #0a3d62; --brand-accent: #f39c12; --font-heading: "Playfair Display", serif; --space: 8px }
body { background-color: #ffffff; color: #333333; font-family: Inter, Arial, sans-serif }
a { color: #f39c12 }
h1, h2 { font-family: "Playfair Display", serif; font-size: 2.5rem; letter-spacing: -0.01em; margin: 0 }
.btn-primary { background-color: #f39c12; color: #fff; border-radius: 999px; padding: 12px 24px; display: inline-block }
.btn-primary:hover { background-color: #e67e22 }
"#;

fn read() -> SiteStyle {
    let page = Url::parse("https://www.example.com/").expect("url");
    let css = (page.join("/site.css").expect("css"), SITE_CSS.to_owned());
    extract(&page, PAGE, &[css])
}

#[test]
fn the_page_names_its_logo_icon_and_title() {
    let style = read();
    assert_eq!(style.title.as_deref(), Some("Example Lending | Home"));
    assert_eq!(
        style.logo_url.as_deref(),
        Some("https://www.example.com/img/brand.svg")
    );
    assert_eq!(
        style.icon_url.as_deref(),
        Some("https://www.example.com/favicon.ico")
    );
    assert_eq!(
        style.preview_image_url.as_deref(),
        Some("https://www.example.com/og.png")
    );
    assert_eq!(style.theme_color.as_deref(), Some("#0a3d62"));
}

#[test]
fn colors_are_counted_and_given_roles() {
    let style = read();
    let top: Vec<&str> = style
        .colors
        .iter()
        .take(2)
        .map(|color| color.value.as_str())
        .collect();
    assert!(top.contains(&"#f39c12"), "{top:?}");
    let role = |name: &str| {
        style
            .roles
            .iter()
            .find(|role| role.role == name)
            .map(|role| role.value.as_str())
    };
    assert_eq!(role("page background"), Some("#ffffff"));
    assert_eq!(role("text"), Some("#333333"));
    assert_eq!(role("links"), Some("#f39c12"));
    // The hover rule does not replace the button's own color.
    assert_eq!(role("button background"), Some("#f39c12"));
    assert_eq!(role("headings"), Some("#0a3d62"));
    let names: Vec<&str> = style
        .variables
        .iter()
        .map(|variable| variable.name.as_str())
        .collect();
    assert_eq!(
        names,
        vec!["--brand-primary", "--brand-accent", "--font-heading"]
    );
}

#[test]
fn fonts_buttons_headings_and_structure_are_read() {
    let style = read();
    let families: Vec<&str> = style
        .fonts
        .iter()
        .map(|font| font.family.as_str())
        .collect();
    assert!(
        families.contains(&"Inter, Arial, sans-serif"),
        "{families:?}"
    );
    assert!(
        families.contains(&"\"Playfair Display\", serif"),
        "{families:?}"
    );
    assert_eq!(
        style.font_links,
        vec!["https://fonts.googleapis.com/css2?family=Inter:wght@400;700&display=swap".to_owned()]
    );
    assert_eq!(style.buttons.len(), 1);
    assert!(
        style.buttons[0]
            .declarations
            .contains(&"border-radius: 999px".to_owned())
    );
    assert!(
        !style.buttons[0]
            .declarations
            .iter()
            .any(|line| line.starts_with("display"))
    );
    assert!(
        style
            .headings
            .iter()
            .any(|heading| heading.selector == "h1, h2")
    );
    let nav: Vec<&str> = style.nav.iter().map(|link| link.text.as_str()).collect();
    assert_eq!(nav, vec!["Rates", "Apply now", "About us"]);
    assert_eq!(style.nav[1].href, "https://www.example.com/apply");
    assert_eq!(style.footer.len(), 2);
    assert!(
        style
            .footer_text
            .as_deref()
            .is_some_and(|text| text.contains("Equal Housing"))
    );
}

#[test]
fn a_bare_page_still_reads() {
    let page = Url::parse("https://example.com/").expect("url");
    let style = extract(&page, "<html><body>Hi</body></html>", &[]);
    assert!(style.colors.is_empty());
    assert_eq!(style.notes.len(), 1);
    assert!(
        stylesheet_links(&page, PAGE)
            .iter()
            .any(|url| url.path() == "/site.css")
    );
}
