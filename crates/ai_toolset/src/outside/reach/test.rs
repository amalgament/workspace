use serde_json::json;

use super::*;

#[test]
fn labeling_archiving_and_marking_read_are_self_only() {
    for label in ["INBOX", "UNREAD", "STARRED", "TRASH", "My label"] {
        assert_eq!(
            reach(
                "UpdateThreadLabels",
                &json!({"thread_id": "00000000-0000-0000-0000-000000000001", "label": label, "add": false}),
            ),
            Reach::SelfOnly,
            "{label}"
        );
    }
}

#[test]
fn an_event_with_no_guests_on_the_primary_calendar_is_self_only() {
    let event = json!({"title": "Focus", "time": {"start": "2026-11-23T09:00:00Z"}});
    for tool in ["CreateCalendarEvent", "CreateConfirmedCalendarEvent"] {
        assert_eq!(reach(tool, &event), Reach::SelfOnly, "{tool}");
        let mut empty = event.clone();
        empty["attendees"] = json!([]);
        assert_eq!(reach(tool, &empty), Reach::SelfOnly, "{tool}");
    }
}

#[test]
fn an_event_with_guests_or_off_the_primary_calendar_reaches_others() {
    let cases = [
        json!({"title": "Sync", "attendees": [{"email": "guest@example.com"}]}),
        json!({"title": "Sync", "calendarId": "00000000-0000-0000-0000-000000000002"}),
        json!({"title": "Away", "eventType": "out_of_office"}),
        json!({"title": "Away", "outOfOffice": {"autoDecline": "decline_all"}}),
    ];
    for case in cases {
        assert_eq!(reach("CreateCalendarEvent", &case), Reach::Others, "{case}");
    }
}

#[test]
fn only_a_reminder_change_to_an_existing_event_is_self_only() {
    let id = "00000000-0000-0000-0000-000000000003";
    assert_eq!(
        reach(
            "UpdateCalendarEvent",
            &json!({"eventId": id, "scope": "all", "reminders": {"useDefault": false, "overrides": [10]}, "addMacroCall": false}),
        ),
        Reach::SelfOnly
    );
    let others = [
        // Adding attendees to an existing event.
        json!({"eventId": id, "attendees": [{"email": "guest@example.com"}]}),
        // Any change to the meeting reaches whoever is on it.
        json!({"eventId": id, "title": "New title"}),
        json!({"eventId": id, "reminders": {"useDefault": true}, "time": {"start": "x"}}),
        json!({"eventId": id, "rsvp": "accepted"}),
        json!({"eventId": id, "reminders": {"useDefault": true}, "inbox": "other@example.com"}),
        // Nothing to change.
        json!({"eventId": id}),
    ];
    for case in others {
        assert_eq!(reach("UpdateCalendarEvent", &case), Reach::Others, "{case}");
    }
    // Deleting an event notifies its guests, and the call does not say
    // whether it has any.
    assert_eq!(
        reach("DeleteCalendarEvent", &json!({"eventId": id})),
        Reach::Others
    );
}

#[test]
fn sending_email_and_every_other_native_write_reaches_others() {
    for tool in [
        "SendEmail",
        "SendConfirmedEmail",
        "AddSharedCalendarEvent",
        "ChangeBooking",
        "DeleteCalendarEvent",
        "PostToSomeAppAddedLater",
    ] {
        assert_eq!(reach(tool, &json!({})), Reach::Others, "{tool}");
    }
    // Arguments that are not an object are never self-only.
    assert_eq!(reach("UpdateThreadLabels", &json!(null)), Reach::Others);
}

#[test]
fn listed_connected_app_tools_are_self_only() {
    let cases = [
        (
            "gmail:GMAIL_ADD_LABEL_TO_EMAIL",
            json!({"message_id": "m1", "remove_label_ids": ["INBOX"]}),
        ),
        (
            "gmail:GMAIL_MODIFY_THREAD_LABELS",
            json!({"thread_id": "t1", "remove_label_ids": ["UNREAD"], "user_id": "me"}),
        ),
        ("gmail:GMAIL_MOVE_TO_TRASH", json!({"message_id": "m1"})),
        (
            "googlecalendar:GOOGLECALENDAR_CREATE_EVENT",
            json!({"summary": "Focus", "start_datetime": "2026-11-23T09:00:00", "attendees": [], "calendar_id": "primary"}),
        ),
        (
            "googledrive:GOOGLEDRIVE_CREATE_FILE_FROM_TEXT",
            json!({"file_name": "notes.txt", "text_content": "hi"}),
        ),
        (
            "googledocs:GOOGLEDOCS_CREATE_DOCUMENT",
            json!({"title": "Notes"}),
        ),
    ];
    for (tool, arguments) in cases {
        assert_eq!(reach(tool, &arguments), Reach::SelfOnly, "{tool}");
    }
}

#[test]
fn a_connected_app_send_post_invite_or_unknown_write_reaches_others() {
    let cases = [
        (
            "gmail:GMAIL_SEND_EMAIL",
            json!({"recipient_email": "a@example.com"}),
        ),
        ("gmail:GMAIL_REPLY_TO_THREAD", json!({"thread_id": "t1"})),
        ("gmail:GMAIL_FORWARD_MESSAGE", json!({"message_id": "m1"})),
        ("gmail:GMAIL_SEND_DRAFT", json!({"draft_id": "d1"})),
        // Someone else's mailbox.
        (
            "gmail:GMAIL_ADD_LABEL_TO_EMAIL",
            json!({"message_id": "m1", "user_id": "boss@example.com"}),
        ),
        (
            "googlecalendar:GOOGLECALENDAR_CREATE_EVENT",
            json!({"summary": "Sync", "attendees": ["guest@example.com"]}),
        ),
        (
            "googlecalendar:GOOGLECALENDAR_CREATE_EVENT",
            json!({"summary": "Sync", "calendar_id": "team@group.calendar.google.com"}),
        ),
        (
            "googlecalendar:GOOGLECALENDAR_CREATE_EVENT",
            json!({"summary": "Away", "eventType": "outOfOffice"}),
        ),
        (
            "googlecalendar:GOOGLECALENDAR_UPDATE_EVENT",
            json!({"event_id": "e1"}),
        ),
        (
            "googlecalendar:GOOGLECALENDAR_DELETE_EVENT",
            json!({"event_id": "e1"}),
        ),
        (
            "googledrive:GOOGLEDRIVE_ADD_FILE_SHARING_PREFERENCE",
            json!({"file_id": "f1"}),
        ),
        (
            "googledrive:GOOGLEDRIVE_CREATE_FILE",
            json!({"name": "x", "share_with": ["a@example.com"]}),
        ),
        (
            "slack:SLACK_SEND_MESSAGE",
            json!({"channel": "c1", "text": "hi"}),
        ),
        ("microsoft_teams:TEAMS_POST_MESSAGE", json!({"text": "hi"})),
        ("linkedin:LINKEDIN_CREATE_POST", json!({"text": "hi"})),
        ("typeform:TYPEFORM_SUBMIT", json!({})),
        ("someapp:SOMEAPP_DO_THING", json!({})),
        // A listed tool name under another app, or no app we could name.
        (
            "slack:GMAIL_ADD_LABEL_TO_EMAIL",
            json!({"message_id": "m1"}),
        ),
        ("?:GMAIL_ADD_LABEL_TO_EMAIL", json!({"message_id": "m1"})),
        // A Pipedream-style name is never matched.
        ("gmail:gmail-add-label-to-email", json!({})),
        ("gmail:GMAIL_ADD_LABEL_TO_EMAIL", json!("not an object")),
    ];
    for (tool, arguments) in cases {
        assert_eq!(reach(tool, &arguments), Reach::Others, "{tool} {arguments}");
    }
}

#[test]
fn a_person_or_share_nested_at_any_depth_reaches_others() {
    assert_eq!(
        reach(
            "googlecalendar:GOOGLECALENDAR_CREATE_EVENT",
            &json!({"summary": "Sync", "body": {"attendees": [{"email": "a@example.com"}]}}),
        ),
        Reach::Others
    );
    assert_eq!(
        reach(
            "googledrive:GOOGLEDRIVE_CREATE_FILE",
            &json!({"name": "x", "metadata": {"permissions": [{"type": "anyone"}]}}),
        ),
        Reach::Others
    );
    // Inside an array of objects too.
    assert_eq!(
        reach(
            "googledrive:GOOGLEDRIVE_CREATE_FILE",
            &json!({"name": "x", "parts": [{"inner": {"to": "a@example.com"}}]}),
        ),
        Reach::Others
    );
    // Nested but empty asks for nothing.
    assert_eq!(
        reach(
            "googlecalendar:GOOGLECALENDAR_CREATE_EVENT",
            &json!({"summary": "Focus", "body": {"attendees": []}}),
        ),
        Reach::SelfOnly
    );
}

#[test]
fn each_person_or_share_key_reaches_others() {
    let keys = [
        // Parts, matched anywhere in the name.
        "share_with",
        "shared",
        "sharing",
        "members",
        "participants",
        "collaborators",
        "people",
        "owner",
        "transfer_ownership",
        "role",
        "domain",
        "anyone_can_view",
        // Exact names.
        "to",
        "cc",
        "bcc",
        "CC",
    ];
    for key in keys {
        let mut arguments = json!({"name": "notes.txt"});
        arguments[key] = json!("someone@example.com");
        assert_eq!(
            reach("googledrive:GOOGLEDRIVE_CREATE_FILE", &arguments),
            Reach::Others,
            "{key}"
        );
    }
    // The exact names match only whole names, not parts of others.
    assert_eq!(
        reach(
            "googledrive:GOOGLEDRIVE_CREATE_FILE",
            &json!({"name": "x", "total": 3, "accent": "blue"}),
        ),
        Reach::SelfOnly
    );
}

#[test]
fn a_native_event_with_an_unlisted_field_reaches_others() {
    let listed = json!({
        "title": "Focus",
        "time": {"start": "2026-11-23T09:00:00Z"},
        "description": "Heads down",
        "location": "Desk",
        "recurrenceLines": ["RRULE:FREQ=WEEKLY"],
        "reminders": {"useDefault": true},
        "addMacroCall": true,
        "addConference": true,
        "eventType": "default",
    });
    assert_eq!(reach("CreateCalendarEvent", &listed), Reach::SelfOnly);
    for (key, value) in [
        ("guestPolicy", json!({"canModify": true})),
        ("someFieldAddedLater", json!("x")),
        ("userConfirmation", json!("yes")),
    ] {
        let mut arguments = listed.clone();
        arguments[key] = value;
        assert_eq!(
            reach("CreateCalendarEvent", &arguments),
            Reach::Others,
            "{key}"
        );
    }
    // The confirmation is the confirmed tool's own field.
    let mut confirmed = listed.clone();
    confirmed["userConfirmation"] = json!("yes, go ahead");
    assert_eq!(
        reach("CreateConfirmedCalendarEvent", &confirmed),
        Reach::SelfOnly
    );
}
