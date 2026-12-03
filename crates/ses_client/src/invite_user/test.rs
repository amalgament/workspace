use super::{build_user_invite_message, invite_user_subject};
use brand::Brand;

#[test]
fn escapes_organization_html() {
    let org_name = "R&D <img src=x onerror=alert(1)> &lt;Partners&gt;";
    let result = build_user_invite_message(&Brand::default(), org_name);

    assert!(result.contains(
        "<strong>R&amp;D &lt;img src=x onerror=alert(1)&gt; &amp;lt;Partners&amp;gt;</strong>"
    ));
    assert!(!result.contains(org_name));
}

#[test]
fn logo_keeps_the_png_aspect_ratio() {
    let result = build_user_invite_message(&Brand::default(), "Acme");
    let result = result.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(result.contains(&format!(
        r#"src="{}" width="54" height="36""#,
        Brand::default().logo_url
    )));
}

#[test]
fn uses_the_brand_for_text_and_links() {
    let brand = Brand {
        name: "Acme Works".to_string(),
        web_origin: "https://app.acme.test".to_string(),
        ..Brand::default()
    };
    let result = build_user_invite_message(&brand, "Acme's \"Team\" – 東京");

    assert!(result.contains("<strong>Acme's \"Team\" – 東京</strong>"));
    assert!(result.contains("href=\"https://app.acme.test/app/?login=true\""));
    assert!(result.contains("Acme Works"));
    assert!(!result.contains("Macro"));
    assert!(!result.contains("{{BRAND_"));
    assert!(!result.contains("{ORG_NAME}"));
    assert_eq!(invite_user_subject(&brand), "Invitation to Acme Works");
}
