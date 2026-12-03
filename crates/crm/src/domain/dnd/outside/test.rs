use super::*;

/// The tools that read are never sends; the tools that reach someone are,
/// whatever app they come from. This list is the contract: a new texting or
/// mailing tool must land on the send side.
#[test]
fn sends_and_reads_are_told_apart_by_name() {
    for send in [
        "GMAIL_SEND_EMAIL",
        "gmail:GMAIL_REPLY_TO_THREAD",
        "OUTLOOK_SEND_EMAIL",
        "TWILIO_SEND_SMS",
        "TWILIO_MAKE_CALL",
        "MAILCHIMP_SEND_CAMPAIGN",
        "SLACK_SEND_MESSAGE",
        "WHATSAPP_SEND_MESSAGE",
        "TELNYX_CREATE_TEXT_MESSAGE",
        "HIGHLEVEL_SEND_SMS",
        "GMAIL_SEND_DRAFT",
        "HUBSPOT_SEND_MARKETING_EMAIL",
        "GETRESPONSE_SEND_NEWSLETTER",
        "MAILCHIMP_SEND_READY_CAMPAIGN",
        "LISTENER_REPLY_MESSAGE",
        "COUNTRY_SMS_BROADCAST",
        "CALENDLY_INVITE_PERSON",
    ] {
        assert!(looks_like_send(send), "{send}");
    }
    for read in [
        "GMAIL_FETCH_EMAILS",
        "GMAIL_GET_MESSAGE",
        "GMAIL_LIST_THREADS",
        "OUTLOOK_SEARCH_MESSAGES",
        "GMAIL_CREATE_EMAIL_DRAFT",
        "HUBSPOT_LIST_CONTACTS",
        "NOTION_CREATE_PAGE",
        "TWILIO_LIST_CALLS",
        "SLACK_DELETE_MESSAGE",
        "GMAIL_MOVE_TO_TRASH",
    ] {
        assert!(!looks_like_send(read), "{read}");
    }
}

#[test]
fn recipients_are_read_from_the_arguments_where_they_can_be() {
    assert_eq!(
        classify(
            "GMAIL_SEND_EMAIL",
            &serde_json::json!({
                "recipient_email": "pat@example.com",
                "cc": ["a@example.com", "b@example.com"],
                "extra_recipients": [{ "email": "c@example.com" }],
                "body": "hello"
            })
        ),
        OutsideCall::Send {
            channel: ContactChannel::Email,
            recipients: vec![
                "pat@example.com".into(),
                "c@example.com".into(),
                "a@example.com".into(),
                "b@example.com".into()
            ],
        }
    );
    assert_eq!(
        classify(
            "TWILIO_SEND_SMS",
            &serde_json::json!({ "to_number": "+15550100001" })
        ),
        OutsideCall::Send {
            channel: ContactChannel::Sms,
            recipients: vec!["+15550100001".into()],
        }
    );
    assert_eq!(
        classify(
            "MAILCHIMP_SEND_CAMPAIGN",
            &serde_json::json!({ "campaign_id": "c1" })
        ),
        OutsideCall::UnreadableSend
    );
    assert_eq!(
        classify(
            "HIGHLEVEL_SEND_SMS",
            &serde_json::json!({ "phone": "+15550100001" })
        ),
        OutsideCall::HighLevel
    );
    assert_eq!(
        classify(
            "GMAIL_FETCH_EMAILS",
            &serde_json::json!({ "to": "x@example.com" })
        ),
        OutsideCall::NotASend
    );
}

/// Guests are emailed by the calendar, whatever the tool is called.
#[test]
fn a_call_naming_guests_is_an_email_send_to_them() {
    for tool in [
        "GOOGLECALENDAR_CREATE_EVENT",
        "OUTLOOK_CALENDAR_UPDATE_EVENT",
    ] {
        assert_eq!(
            classify(
                tool,
                &serde_json::json!({ "attendees": ["pat@example.com", { "email": "lee@example.com" }] })
            ),
            OutsideCall::Send {
                channel: ContactChannel::Email,
                recipients: vec!["pat@example.com".into(), "lee@example.com".into()],
            },
            "{tool}"
        );
    }
    assert_eq!(
        classify(
            "GOOGLECALENDAR_CREATE_EVENT",
            &serde_json::json!({ "summary": "x" })
        ),
        OutsideCall::NotASend
    );
}

/// Keys beyond the known ones that name recipients are read too.
#[test]
fn recipient_like_keys_are_read() {
    assert_eq!(
        classify(
            "GMAIL_SEND_EMAIL",
            &serde_json::json!({ "to": "a@example.com", "cc_list_emails": ["b@example.com"] })
        ),
        OutsideCall::Send {
            channel: ContactChannel::Email,
            recipients: vec!["a@example.com".into(), "b@example.com".into()],
        }
    );
}

#[test]
fn a_nested_recipient_still_reaches_a_person() {
    assert_eq!(
        classify_reaching(
            "custom_connection:write",
            &serde_json::json!({"payload": {"recipient_email": "held@example.com"}})
        ),
        OutsideCall::Send {
            channel: ContactChannel::Email,
            recipients: vec!["held@example.com".into()],
        }
    );
    assert_eq!(
        classify_reaching(
            "custom_connection:SEND",
            &serde_json::json!({
                "to": "allowed@example.com",
                "payload": {"recipient_email": "held@example.com"}
            })
        ),
        OutsideCall::Send {
            channel: ContactChannel::Email,
            recipients: vec!["allowed@example.com".into(), "held@example.com".into()],
        }
    );
}

/// Actions that reach people without a classic send word: forwarding,
/// campaigns, workflows and sequences, broadcasts, notifications, dialing
/// and voicemail. Reads of the same things stay reads.
#[test]
fn reaching_words_are_sends_and_their_reads_stay_reads() {
    for send in [
        "GMAIL_FORWARD_EMAIL",
        "HIGHLEVEL_ADD_CONTACT_TO_CAMPAIGN",
        "HUBSPOT_ENROLL_CONTACT_IN_SEQUENCE",
        "ACTIVECAMPAIGN_ADD_CONTACT_TO_WORKFLOW",
        "ONESIGNAL_CREATE_BROADCAST",
        "PUSHOVER_NOTIFY_USER",
        "AIRCALL_DIAL_NUMBER",
        "SLYBROADCAST_DROP_VOICEMAIL",
    ] {
        assert!(looks_like_send(send), "{send}");
    }
    for read in [
        "MAILCHIMP_LIST_CAMPAIGNS",
        "HIGHLEVEL_GET_WORKFLOW",
        "HUBSPOT_FETCH_SEQUENCES",
        "SLACK_LIST_NOTIFICATIONS",
        "GMAIL_GET_MESSAGE",
    ] {
        assert!(!looks_like_send(read), "{read}");
    }
}

/// For workers, a call whose arguments name a recipient is a send whatever
/// the tool is called; one naming no one is not.
#[test]
fn a_recipient_in_the_arguments_makes_a_reaching_send() {
    let note = serde_json::json!({"email": "lead@example.test", "body": "hello"});
    assert_eq!(
        classify("HUBSPOT_CREATE_NOTE", &note),
        OutsideCall::NotASend
    );
    assert_eq!(
        classify_reaching("HUBSPOT_CREATE_NOTE", &note),
        OutsideCall::Send {
            channel: ContactChannel::Email,
            recipients: vec!["lead@example.test".to_owned()],
        }
    );
    assert_eq!(
        classify_reaching("NOTION_CREATE_PAGE", &serde_json::json!({"title": "x"})),
        OutsideCall::NotASend
    );
    assert_eq!(
        classify_reaching("SOMEAPP_DO_THING", &serde_json::json!({"to": []})),
        OutsideCall::UnreadableSend
    );
}

#[test]
fn recipient_keys_are_found_in_any_case_and_at_any_depth() {
    for key in [
        "to",
        "Phone",
        "EMAIL",
        "borrowerEmail",
        "borrower_phone",
        "mobilePhone",
        "attendees",
        "cc",
        "extra-recipients",
        "contactId",
        "contact_id",
        "to_number",
        "phone_number",
    ] {
        assert!(is_recipient_key(key), "{key}");
    }
    for key in ["loan_id", "status", "conditions", "note"] {
        assert!(!is_recipient_key(key), "{key}");
    }
    assert!(names_recipient(
        &serde_json::json!({"loan": {"parties": [{"contactEmail": "x"}]}})
    ));
    assert!(!names_recipient(
        &serde_json::json!({"loan": {"status": "approved", "notes": ["a"]}})
    ));
}

/// A call that looks like a send but whose recipients cannot be read stays
/// unreadable, even when a readable recipient sits deeper in its arguments;
/// it is never narrowed to that one.
#[test]
fn an_unreadable_send_is_never_narrowed_to_nested_recipients() {
    let arguments = serde_json::json!({"payload": {"to": "free@example.com"}, "list": "all"});
    assert_eq!(
        classify_reaching("mailer:SEND_CAMPAIGN", &arguments),
        OutsideCall::UnreadableSend
    );
    assert_eq!(
        classify("mailer:SEND_CAMPAIGN", &arguments),
        OutsideCall::UnreadableSend
    );
    // A call that is not a send by name but names someone deeper is one.
    assert!(matches!(
        classify_reaching(
            "crm:CREATE_NOTE",
            &serde_json::json!({"payload": {"to": "a@example.com"}})
        ),
        OutsideCall::Send { .. }
    ));
}
