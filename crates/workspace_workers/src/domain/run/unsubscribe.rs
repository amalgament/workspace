//! The unsubscribe footer on email a worker sends through a connected app.
//!
//! The provider's send actions take no message headers, so a worker's send
//! carries the link in its body only (the one-click headers go on sends
//! that build their own message). Every email a worker sends goes to one
//! person and carries their link, or is not sent: an email action whose
//! recipient and body are not known here, or a send to several people
//! (one person's click must never stop mail to another), is refused. An
//! Outlook reply names no recipient, so the host reads the original
//! message for it first ([`EmailSend::Reply`]).

use crm::domain::dnd::unsubscribe::{UnsubscribeLink, single_recipient, with_footer};
use serde_json::Value;

#[cfg(test)]
mod test;

/// Where a known send action keeps its recipients and body.
struct SendShape {
    /// Keys holding one address, or a comma-separated list.
    single: &'static [&'static str],
    /// Keys holding a list of addresses.
    lists: &'static [&'static str],
    /// The body's key.
    body: &'static str,
}

/// The send actions a footer is added to, by app and action.
fn shape(app: &str, action: &str) -> Option<SendShape> {
    match (app, action) {
        ("gmail", "GMAIL_SEND_EMAIL") => Some(SendShape {
            single: &["recipient_email", "to"],
            lists: &["extra_recipients", "cc", "bcc"],
            body: "body",
        }),
        ("gmail", "GMAIL_REPLY_TO_THREAD") => Some(SendShape {
            single: &["recipient_email"],
            lists: &["extra_recipients", "cc", "bcc"],
            body: "message_body",
        }),
        ("outlook", "OUTLOOK_SEND_EMAIL") => Some(SendShape {
            single: &["to"],
            lists: &["cc_emails", "bcc_emails"],
            body: "body",
        }),
        // The reply goes to the original's sender, read by the host; only
        // its copies are named here.
        ("outlook", "OUTLOOK_REPLY_EMAIL") => Some(SendShape {
            single: &[],
            lists: &["cc_emails", "bcc_emails"],
            body: "comment",
        }),
        _ => None,
    }
}

/// The one person a send of `action` on `app` reaches, when it is a send
/// that gets a footer; `None` otherwise.
pub fn footer_recipient(app: &str, action: &str, arguments: &Value) -> Option<String> {
    let shape = shape(app, action)?;
    let mut recipients: Vec<String> = Vec::new();
    for key in shape.single {
        match arguments.get(*key) {
            None | Some(Value::Null) => {}
            Some(Value::String(value)) => recipients.extend(
                value
                    .split(',')
                    .map(str::trim)
                    .filter(|part| !part.is_empty())
                    .map(str::to_owned),
            ),
            // Not a shape the provider takes: unknown, so no link.
            Some(_) => return None,
        }
    }
    for key in shape.lists {
        match arguments.get(*key) {
            None | Some(Value::Null) => {}
            Some(Value::Array(values)) => {
                for value in values {
                    recipients.push(value.as_str()?.to_owned());
                }
            }
            Some(_) => return None,
        }
    }
    single_recipient(recipients.iter().map(String::as_str))
}

/// `arguments` with the footer added to the send's body.
pub fn add_footer(app: &str, action: &str, arguments: &mut Value, link: &UnsubscribeLink) {
    let (Some(shape), Some(object)) = (shape(app, action), arguments.as_object_mut()) else {
        return;
    };
    let is_html = object
        .get("is_html")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let body = object
        .get(shape.body)
        .and_then(Value::as_str)
        .unwrap_or_default();
    let footed = with_footer(body, is_html, link);
    object.insert(shape.body.to_owned(), Value::String(footed));
}

/// Told to the program for an email action that cannot carry a link.
pub const UNSUPPORTED_EMAIL: &str = "Nothing was sent. Apps that run on their own send email only with GMAIL_SEND_EMAIL, GMAIL_REPLY_TO_THREAD, OUTLOOK_SEND_EMAIL or OUTLOOK_REPLY_EMAIL, so each email carries its unsubscribe link.";
/// Told to the program for an email to more than one person, or none.
pub const ONE_PERSON: &str = "Nothing was sent. Apps that run on their own send each email to exactly one person, named in the call, so it carries that person's unsubscribe link.";
/// The action that reads the message an Outlook reply answers.
pub const OUTLOOK_GET_MESSAGE: &str = "OUTLOOK_GET_MESSAGE";

/// What an email call needs before it is sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmailSend {
    /// Not an email send.
    NotEmail,
    /// An email to this one person.
    To(String),
    /// An Outlook reply to the sender of the message with this id.
    Reply {
        /// The original message's id.
        message_id: String,
    },
    /// Not sendable; the text says why.
    Refused(&'static str),
}

/// Which email the call `action` on `app` sends, from its arguments.
pub fn classify(app: &str, action: &str, arguments: &Value) -> EmailSend {
    if !matches!(app, "gmail" | "outlook") {
        return EmailSend::NotEmail;
    }
    if (app, action) == ("outlook", "OUTLOOK_REPLY_EMAIL") {
        let copies = ["cc_emails", "bcc_emails"]
            .iter()
            .any(|key| match arguments.get(*key) {
                None | Some(Value::Null) => false,
                Some(Value::Array(values)) => !values.is_empty(),
                Some(_) => true,
            });
        return match arguments.get("message_id").and_then(Value::as_str) {
            Some(id) if !copies && !id.trim().is_empty() => EmailSend::Reply {
                message_id: id.to_owned(),
            },
            _ => EmailSend::Refused(ONE_PERSON),
        };
    }
    if shape(app, action).is_some() {
        return match footer_recipient(app, action, arguments) {
            Some(recipient) => EmailSend::To(recipient),
            None => EmailSend::Refused(ONE_PERSON),
        };
    }
    if crm::domain::dnd::outside::looks_like_send(&format!("{app}:{action}")) {
        return EmailSend::Refused(UNSUPPORTED_EMAIL);
    }
    EmailSend::NotEmail
}

/// The person an Outlook reply goes to, from the original message as
/// `OUTLOOK_GET_MESSAGE` answers it: its `replyTo`, else its sender, when
/// that is one address.
pub fn reply_recipient(message: &Value) -> Option<String> {
    let message = message.get("data").unwrap_or(message);
    let address = |recipient: &Value| {
        recipient
            .get("emailAddress")?
            .get("address")?
            .as_str()
            .map(str::to_owned)
    };
    let reply_to: Vec<String> = message
        .get("replyTo")
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(address).collect())
        .unwrap_or_default();
    if !reply_to.is_empty() {
        return single_recipient(reply_to.iter().map(String::as_str));
    }
    let from = message.get("from").and_then(address)?;
    single_recipient([from.as_str()])
}
