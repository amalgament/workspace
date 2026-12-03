use super::*;

#[test]
fn rules_read_through_media_and_skip_comments() {
    let css = r#"
        /* brand */
        :root { --brand: #0a3d62; --accent: #f39c12 }
        @import url("https://fonts.googleapis.com/css2?family=Inter");
        @media (min-width: 600px) { h1 { font-size: 3rem; font-family: "Playfair Display", serif } }
        .btn, button { background: url(data:image/png;base64,AAA); color: #fff !important; }
        @font-face { font-family: Brand; src: url(/brand.woff2) }
        @keyframes spin { from { opacity: 0 } to { opacity: 1 } }
    "#;
    let found = rules(css);
    let selectors: Vec<&str> = found.iter().map(|rule| rule.selector.as_str()).collect();
    assert_eq!(selectors, vec![":root", "h1", ".btn, button", "@font-face"]);
    assert_eq!(
        found[0].declarations,
        vec![
            ("--brand".to_owned(), "#0a3d62".to_owned()),
            ("--accent".to_owned(), "#f39c12".to_owned())
        ]
    );
    assert_eq!(
        found[2].declarations,
        vec![
            (
                "background".to_owned(),
                "url(data:image/png;base64,AAA)".to_owned()
            ),
            ("color".to_owned(), "#fff".to_owned())
        ]
    );
    assert_eq!(
        imports(css),
        vec!["https://fonts.googleapis.com/css2?family=Inter".to_owned()]
    );
}

#[test]
fn broken_css_reads_what_it_can() {
    let found = rules("a { color: red } b { color: ");
    assert_eq!(found.len(), 1);
    assert!(rules("").is_empty());
    assert!(rules("/* never closed").is_empty());
    assert_eq!(rules("p { : nope; color: blue }")[0].declarations.len(), 1);
}
