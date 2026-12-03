use super::*;
use attachment::TextOrImage;

fn message(id: &str, role: Role, text: &str) -> ChatMessageWithAttachments {
    ChatMessageWithAttachments {
        id: id.to_owned(),
        content: ChatMessageContent::Text(text.to_owned()),
        role,
        attachments: Vec::new(),
    }
}

fn parts(text: &str) -> FormattedParts {
    FormattedParts::one(TextOrImage::Text(text.to_owned()))
}

fn attachment_text(message: &ChatMessage) -> Option<String> {
    message
        .attachments
        .as_ref()
        .map(|attachments| format!("{attachments:?}"))
}

/// Attachment `Debug` shows only each part's length, so the fixtures differ
/// in length: 11 characters for the first file, 22 for the second.
const FIRST: &str = "first-file!";
const SECOND: &str = "second-file-is-longer!";

#[test]
fn earlier_attachments_stay_on_the_message_that_sent_them() {
    let history = [
        message("m1", Role::User, "read this"),
        message("m2", Role::Assistant, "done"),
    ];
    let messages = place_messages(
        &history,
        "and this",
        vec![
            ("m1".to_owned(), parts(FIRST)),
            ("m3".to_owned(), parts(SECOND)),
        ],
    );

    assert_eq!(messages.len(), 3);
    let first = attachment_text(&messages[0]).expect("first message keeps its file");
    assert!(first.contains("[11 chars]"), "{first}");
    assert!(!first.contains("[22 chars]"), "{first}");
    assert!(attachment_text(&messages[1]).is_none());
    let newest = attachment_text(&messages[2]).expect("newest message keeps its own file");
    assert!(newest.contains("[22 chars]"), "{newest}");
    assert!(!newest.contains("[11 chars]"), "{newest}");
}

#[test]
fn the_prefix_is_identical_when_a_message_is_added() {
    let first = place_messages(
        &[message("m1", Role::User, "read this")],
        "next",
        vec![("m1".to_owned(), parts(FIRST))],
    );
    let second = place_messages(
        &[
            message("m1", Role::User, "read this"),
            message("m2", Role::Assistant, "done"),
            message("m3", Role::User, "next"),
        ],
        "again",
        vec![("m1".to_owned(), parts(FIRST))],
    );

    assert_eq!(format!("{:?}", first[0]), format!("{:?}", second[0]));
}

#[test]
fn a_chat_without_attachments_sends_none() {
    let messages = place_messages(&[message("m1", Role::User, "hi")], "hello", Vec::new());
    assert!(messages.iter().all(|message| message.attachments.is_none()));
}
