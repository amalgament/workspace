use super::*;
use crate::email::ReadEmailParts;
use crate::user_id::MacroUserIdStr;

fn domain_of(email: &str) -> String {
    MacroUserIdStr::try_from_email(email)
        .expect(email)
        .email_part()
        .domain_part()
        .to_owned()
}

#[test]
fn unset_empty_or_blank_setting_means_no_staff_domain() {
    assert_eq!(normalize(None), None);
    assert_eq!(normalize(Some("")), None);
    assert_eq!(normalize(Some("   ")), None);
    assert_eq!(normalize(Some(" Macro.COM ")), Some("macro.com".to_owned()));
}

#[test]
fn with_no_setting_nobody_is_staff() {
    for email in ["teo@macro.com", "teo+notify@macro.com", "ada@example.com"] {
        assert!(
            !domain_is_staff(&domain_of(email), None),
            "admitted {email}"
        );
    }
}

#[test]
fn with_a_setting_only_that_exact_domain_is_staff() {
    let configured = normalize(Some("macro.com"));
    let configured = configured.as_deref();

    for email in ["teo@macro.com", "teo+notify@macro.com", "TEO@MACRO.COM"] {
        assert!(
            domain_is_staff(&domain_of(email), configured),
            "refused {email}"
        );
    }
    for email in [
        "x@evilmacro.com",
        "x@macro.com.evil.io",
        "x@sub.macro.com",
        "x@macro.org",
        "x@example.com",
    ] {
        assert!(
            !domain_is_staff(&domain_of(email), configured),
            "admitted {email}"
        );
    }
}

#[test]
fn a_setting_that_is_not_a_bare_domain_matches_nobody() {
    for raw in ["@macro.com", "*", "*.macro.com", ".com", "com"] {
        let configured = normalize(Some(raw));
        assert!(
            !domain_is_staff(&domain_of("teo@macro.com"), configured.as_deref()),
            "{raw} admitted teo@macro.com"
        );
    }
}
