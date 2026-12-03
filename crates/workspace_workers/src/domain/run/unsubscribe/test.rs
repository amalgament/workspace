use serde_json::json;

use super::*;

fn link() -> UnsubscribeLink {
    UnsubscribeLink {
        url: "https://api.example.test/unsubscribe/mun_x".to_owned(),
    }
}

#[test]
fn the_one_person_a_known_send_reaches() {
    assert_eq!(
        footer_recipient(
            "gmail",
            "GMAIL_SEND_EMAIL",
            &json!({"recipient_email": "Pat@Example.com", "body": "Hi"})
        ),
        Some("pat@example.com".to_owned())
    );
    assert_eq!(
        footer_recipient(
            "gmail",
            "GMAIL_SEND_EMAIL",
            &json!({"to": "pat@example.com"})
        ),
        Some("pat@example.com".to_owned())
    );
    assert_eq!(
        footer_recipient(
            "gmail",
            "GMAIL_REPLY_TO_THREAD",
            &json!({"thread_id": "1", "recipient_email": "pat@example.com", "cc": []})
        ),
        Some("pat@example.com".to_owned())
    );
    assert_eq!(
        footer_recipient(
            "outlook",
            "OUTLOOK_SEND_EMAIL",
            &json!({"to": "pat@example.com", "subject": "s", "body": "b", "cc_emails": []})
        ),
        Some("pat@example.com".to_owned())
    );
}

#[test]
fn more_than_one_person_gets_no_link() {
    for arguments in [
        json!({"recipient_email": "a@example.com", "cc": ["b@example.com"]}),
        json!({"recipient_email": "a@example.com", "extra_recipients": ["b@example.com"]}),
        json!({"recipient_email": "a@example.com", "bcc": ["b@example.com"]}),
    ] {
        assert_eq!(
            footer_recipient("gmail", "GMAIL_SEND_EMAIL", &arguments),
            None,
            "{arguments}"
        );
    }
    assert_eq!(
        footer_recipient(
            "outlook",
            "OUTLOOK_SEND_EMAIL",
            &json!({"to": "a@example.com, b@example.com"})
        ),
        None
    );
    assert_eq!(
        footer_recipient(
            "outlook",
            "OUTLOOK_SEND_EMAIL",
            &json!({"to": "a@example.com", "bcc_emails": ["b@example.com"]})
        ),
        None
    );
}

#[test]
fn unknown_actions_and_shapes_get_no_link() {
    // A reply whose recipient the arguments do not name.
    assert_eq!(
        footer_recipient(
            "outlook",
            "OUTLOOK_REPLY_EMAIL",
            &json!({"message_id": "AAMk", "comment": "Thanks"})
        ),
        None
    );
    assert_eq!(
        footer_recipient(
            "gmail",
            "GMAIL_FETCH_EMAILS",
            &json!({"recipient_email": "a@b.co"})
        ),
        None
    );
    // The same action name on another app is not this send.
    assert_eq!(
        footer_recipient(
            "outlook",
            "GMAIL_SEND_EMAIL",
            &json!({"recipient_email": "a@b.co"})
        ),
        None
    );
    // An address that is not one, or a value of the wrong type.
    assert_eq!(
        footer_recipient(
            "gmail",
            "GMAIL_SEND_EMAIL",
            &json!({"recipient_email": "someone"})
        ),
        None
    );
    assert_eq!(
        footer_recipient(
            "gmail",
            "GMAIL_SEND_EMAIL",
            &json!({"recipient_email": ["a@b.co"]})
        ),
        None
    );
    assert_eq!(
        footer_recipient(
            "gmail",
            "GMAIL_SEND_EMAIL",
            &json!({"recipient_email": "a@b.co", "cc": [7]})
        ),
        None
    );
    assert_eq!(
        footer_recipient("gmail", "GMAIL_SEND_EMAIL", &json!({})),
        None
    );
}

#[test]
fn the_footer_goes_in_the_actions_own_body_field() {
    let mut gmail = json!({"recipient_email": "a@b.co", "body": "Hello"});
    add_footer("gmail", "GMAIL_SEND_EMAIL", &mut gmail, &link());
    assert!(gmail["body"].as_str().unwrap().starts_with("Hello\n\n--\n"));
    assert!(
        gmail["body"]
            .as_str()
            .unwrap()
            .contains("/unsubscribe/mun_x")
    );

    let mut reply =
        json!({"recipient_email": "a@b.co", "message_body": "<p>Hi</p>", "is_html": true});
    add_footer("gmail", "GMAIL_REPLY_TO_THREAD", &mut reply, &link());
    assert!(
        reply["message_body"]
            .as_str()
            .unwrap()
            .contains("<a href=\"https://api.example.test/unsubscribe/mun_x\">")
    );

    let mut outlook = json!({"to": "a@b.co", "subject": "s"});
    add_footer("outlook", "OUTLOOK_SEND_EMAIL", &mut outlook, &link());
    assert!(
        outlook["body"]
            .as_str()
            .unwrap()
            .contains("unsubscribe: https://")
    );
}

#[test]
fn every_email_send_is_one_person_a_reply_or_refused() {
    assert_eq!(
        classify("gmail", "GMAIL_SEND_EMAIL", &json!({"to": "a@example.com"})),
        EmailSend::To("a@example.com".to_owned())
    );
    assert_eq!(
        classify(
            "outlook",
            "OUTLOOK_REPLY_EMAIL",
            &json!({"message_id": "AAMk1", "comment": "Hi"})
        ),
        EmailSend::Reply {
            message_id: "AAMk1".to_owned()
        }
    );
    for (app, action, arguments, refusal) in [
        (
            "gmail",
            "GMAIL_SEND_EMAIL",
            json!({"to": "a@example.com", "cc": ["b@example.com"]}),
            ONE_PERSON,
        ),
        (
            "gmail",
            "GMAIL_REPLY_TO_THREAD",
            json!({"thread_id": "1"}),
            ONE_PERSON,
        ),
        (
            "outlook",
            "OUTLOOK_REPLY_EMAIL",
            json!({"comment": "Hi"}),
            ONE_PERSON,
        ),
        (
            "outlook",
            "OUTLOOK_REPLY_EMAIL",
            json!({"message_id": "AAMk1", "bcc_emails": ["b@example.com"]}),
            ONE_PERSON,
        ),
        (
            "gmail",
            "GMAIL_SEND_DRAFT",
            json!({"draft_id": "r1"}),
            UNSUPPORTED_EMAIL,
        ),
        (
            "gmail",
            "GMAIL_FORWARD_MESSAGE",
            json!({"message_id": "1", "recipients": ["a@example.com"]}),
            UNSUPPORTED_EMAIL,
        ),
        (
            "outlook",
            "OUTLOOK_SEND_DRAFT",
            json!({"message_id": "AAMk1"}),
            UNSUPPORTED_EMAIL,
        ),
        (
            "outlook",
            "OUTLOOK_FORWARD_MESSAGE",
            json!({"message_id": "AAMk1", "to_recipients": ["a@example.com"]}),
            UNSUPPORTED_EMAIL,
        ),
    ] {
        assert_eq!(
            classify(app, action, &arguments),
            EmailSend::Refused(refusal),
            "{action} {arguments}"
        );
    }
    // Reading mail, and other apps, are not email sends here.
    assert_eq!(
        classify("gmail", "GMAIL_FETCH_EMAILS", &json!({})),
        EmailSend::NotEmail
    );
    assert_eq!(
        classify(
            "outlook",
            "OUTLOOK_GET_MESSAGE",
            &json!({"message_id": "1"})
        ),
        EmailSend::NotEmail
    );
    assert_eq!(
        classify("slack", "SLACK_SEND_MESSAGE", &json!({"channel": "c"})),
        EmailSend::NotEmail
    );
}

#[test]
fn an_outlook_reply_goes_to_reply_to_else_the_sender() {
    assert_eq!(
        reply_recipient(
            &json!({"data": {"from": {"emailAddress": {"address": "Lead@Example.com"}}}})
        ),
        Some("lead@example.com".to_owned())
    );
    assert_eq!(
        reply_recipient(&json!({
            "from": {"emailAddress": {"address": "noreply@example.com"}},
            "replyTo": [{"emailAddress": {"address": "lead@example.com"}}]
        })),
        Some("lead@example.com".to_owned())
    );
    // Several reply-to addresses, or none readable: no one person.
    assert_eq!(
        reply_recipient(&json!({"replyTo": [
            {"emailAddress": {"address": "a@example.com"}},
            {"emailAddress": {"address": "b@example.com"}}
        ]})),
        None
    );
    assert_eq!(reply_recipient(&json!({"subject": "Hi"})), None);
}

#[test]
fn an_outlook_reply_is_footed_in_its_comment() {
    let mut reply = json!({"message_id": "AAMk1", "comment": "Thanks"});
    add_footer("outlook", "OUTLOOK_REPLY_EMAIL", &mut reply, &link());
    assert!(
        reply["comment"]
            .as_str()
            .unwrap()
            .contains("unsubscribe: https://")
    );
}
