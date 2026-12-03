use super::*;

#[test]
fn only_listed_draft_actions_pass() {
    assert!(is_draft_action("outlook", "OUTLOOK_CREATE_DRAFT"));
    assert!(is_draft_action("outlook", "OUTLOOK_CREATE_DRAFT_REPLY"));
    assert!(is_draft_action("gmail", "GMAIL_CREATE_EMAIL_DRAFT"));
}

#[test]
fn sends_and_unlisted_actions_never_pass() {
    for (app, action) in [
        ("outlook", "OUTLOOK_SEND_EMAIL"),
        ("outlook", "OUTLOOK_SEND_DRAFT"),
        ("outlook", "OUTLOOK_REPLY_EMAIL"),
        ("gmail", "GMAIL_SEND_EMAIL"),
        ("gmail", "GMAIL_SEND_DRAFT"),
        // A listed action under another app is not a draft there.
        ("gmail", "OUTLOOK_CREATE_DRAFT"),
        ("slack", "SLACK_CREATE_DRAFT"),
    ] {
        assert!(!is_draft_action(app, action), "{app}:{action}");
    }
}

#[test]
fn apps_with_drafts_are_the_listed_mailboxes() {
    assert!(app_has_drafts("outlook"));
    assert!(app_has_drafts("gmail"));
    assert!(!app_has_drafts("hubspot"));
    assert!(draft_actions("hubspot").is_empty());
    assert!(draft_actions("gmail").contains(&"GMAIL_CREATE_EMAIL_DRAFT"));
}
