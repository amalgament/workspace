use super::Brand;

#[test]
fn unset_and_blank_variables_fall_back_to_defaults() {
    let brand = Brand::from_lookup(|key| match key {
        "BRAND_NAME" => Some("Acme".to_string()),
        "BRAND_AI_NAME" => Some("   ".to_string()),
        "BRAND_WEB_ORIGIN" => Some("https://app.acme.test/".to_string()),
        _ => None,
    });

    assert_eq!(brand.name, "Acme");
    assert_eq!(brand.ai_name, "Amalgament AI");
    assert_eq!(brand.web_origin, "https://app.acme.test");
    assert_eq!(brand.support_email, "support@amalgament.com");
}

#[test]
fn fill_html_escapes_brand_values() {
    let brand = Brand {
        name: "A & B <Co>".to_string(),
        ..Brand::default()
    };

    let html = brand.fill_html("<title>{{BRAND_NAME}}</title><img src=\"{{BRAND_LOGO_URL}}\">");

    assert_eq!(
        html,
        "<title>A &amp; B &lt;Co&gt;</title><img src=\"https://console.amalgament.com/app/brand/logo-email.png\">"
    );
}

#[test]
fn fill_text_keeps_values_unescaped() {
    let brand = Brand {
        name: "A & B".to_string(),
        ..Brand::default()
    };

    assert_eq!(
        brand.fill_text("You are {{BRAND_AI_NAME}} in {{BRAND_NAME}}."),
        "You are Amalgament AI in A & B."
    );
}

#[test]
fn mail_domain_is_the_auth_senders_domain() {
    assert_eq!(Brand::default().mail_domain(), "amalgament.com");
    let brand = Brand::from_lookup(|key| match key {
        "BRAND_AUTH_SENDER" => Some("no-reply@mail.acme.test".to_string()),
        _ => None,
    });
    assert_eq!(brand.mail_domain(), "mail.acme.test");
}
