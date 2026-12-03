//! Runs in its own process, where nothing sets a staff domain: proves the
//! default of the real, process-wide setting.

use macro_user_id::{
    staff::{STAFF_EMAIL_DOMAIN_ENV, staff_domain_configured, staff_email_domain},
    user_id::MacroUserIdStr,
};

#[test]
fn with_the_setting_unset_a_macro_com_account_is_not_staff() {
    assert!(
        std::env::var_os(STAFF_EMAIL_DOMAIN_ENV).is_none(),
        "run this test with {STAFF_EMAIL_DOMAIN_ENV} unset"
    );

    assert_eq!(staff_email_domain(), None);
    assert!(!staff_domain_configured());
    for id in ["macro|teo@macro.com", "macro|teo+notify@macro.com"] {
        let id = MacroUserIdStr::parse_from_str(id).unwrap();
        assert!(!id.is_macro_staff(), "admitted {id:?}");
    }
}
