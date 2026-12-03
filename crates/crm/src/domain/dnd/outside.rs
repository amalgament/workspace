//! Do-not-contact for connected-app tools an agent calls (Composio or
//! Pipedream tools such as `GMAIL_SEND_EMAIL`). Their recipients are read
//! from the call's arguments where they can be; a tool that looks like a
//! send but whose recipients cannot be read is refused on any team that
//! holds imported contacts, so a new texting or mailing tool fails closed;
//! HighLevel's own send and call tools are always refused, since Amalgament
//! only imports from HighLevel.

use super::ContactChannel;

#[cfg(test)]
mod test;

/// What a connected-app tool call is, for do-not-contact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutsideCall {
    /// Not a send or a call.
    NotASend,
    /// A send to these recipients on this channel.
    Send {
        /// The channel.
        channel: ContactChannel,
        /// The recipients, as the arguments name them.
        recipients: Vec<String>,
    },
    /// Looks like a send, but its recipients cannot be read.
    UnreadableSend,
    /// A HighLevel send or call: never made by an agent.
    HighLevel,
}

/// Words in a tool's name that mark it as reaching a person, matched as
/// the start of a word, so a longer word (`SENDGRID`, `MESSAGES`) still
/// counts: that errs toward checking.
pub const SEND_WORDS: [&str; 17] = [
    "SEND",
    "MESSAGE",
    "SMS",
    "CALL",
    "MAIL",
    "TEXT",
    "REPLY",
    "INVITE",
    "FORWARD",
    "CAMPAIGN",
    "WORKFLOW",
    "SEQUENCE",
    "ENROLL",
    "BROADCAST",
    "NOTIFY",
    "DIAL",
    "VOICEMAIL",
];

/// Words in a tool's name that mark it as reading or managing what exists,
/// matched only as whole words (`GET`, never `GETRESPONSE`; `MARK`, never
/// `MARKETING`), so a send is never mistaken for a read.
pub const READ_WORDS: [&str; 14] = [
    "LIST", "GET", "FETCH", "SEARCH", "READ", "FIND", "RETRIEVE", "COUNT", "LABEL", "DELETE",
    "ARCHIVE", "REMOVE", "MARK", "MOVE",
];

/// Argument keys whose values are recipients.
pub const RECIPIENT_KEYS: [&str; 16] = [
    "to",
    "to_email",
    "to_emails",
    "recipient",
    "recipient_email",
    "recipients",
    "extra_recipients",
    "cc",
    "cc_emails",
    "bcc",
    "bcc_emails",
    "email",
    "phone",
    "phone_number",
    "to_number",
    "to_phone",
];

/// Argument keys naming guests: a calendar provider emails each of them an
/// invitation, whatever the tool is called.
pub const ATTENDEE_KEYS: [&str; 5] = [
    "attendees",
    "attendee_emails",
    "guests",
    "optional_attendees",
    "required_attendees",
];

/// Whether an argument key names recipients beyond the known ones.
fn recipient_like(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    ["_email", "_emails", "_phone", "_phones", "recipients"]
        .iter()
        .any(|end| key.ends_with(end))
}

/// Whether an argument key, in any letter case, names someone a message
/// could reach: a recipient key ([`RECIPIENT_KEYS`]), a guest key
/// ([`ATTENDEE_KEYS`]), or one shaped like a recipient key.
pub fn is_recipient_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    let squashed: String = lower.chars().filter(char::is_ascii_alphanumeric).collect();
    RECIPIENT_KEYS.contains(&lower.as_str())
        || ["contactid", "contactids", "recipientid", "recipientids"].contains(&squashed.as_str())
        || ATTENDEE_KEYS.contains(&lower.as_str())
        || recipient_like(&lower)
        || ["_email", "_emails", "_phone", "_phones", "_recipients"]
            .iter()
            .any(|end| lower.replace('-', "_").ends_with(end))
        || lower.ends_with("email")
        || lower.ends_with("phone")
        || lower.ends_with("phonenumber")
}

/// Whether `arguments` name, at any depth, a key [`is_recipient_key`]
/// accepts, whatever its value.
pub fn names_recipient(arguments: &serde_json::Value) -> bool {
    match arguments {
        serde_json::Value::Object(fields) => fields
            .iter()
            .any(|(key, value)| is_recipient_key(key) || names_recipient(value)),
        serde_json::Value::Array(items) => items.iter().any(names_recipient),
        _ => false,
    }
}

fn words(tool: &str) -> Vec<String> {
    tool.to_ascii_uppercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Whether a tool's name says it reaches a person: the word `SEND`
/// anywhere, or another send word with no read word
/// (`GMAIL_FETCH_EMAILS` reads; `HUBSPOT_SEND_MARKETING_EMAIL` sends).
/// Saving a draft reaches no one; sending one does.
pub fn looks_like_send(tool: &str) -> bool {
    let words = words(tool);
    let whole = |mark: &str| words.iter().any(|word| word == mark);
    if whole("SEND") {
        return true;
    }
    let sends = words
        .iter()
        .any(|word| SEND_WORDS.iter().any(|mark| word.starts_with(mark)));
    let reads = READ_WORDS.iter().any(|mark| whole(mark));
    sends && !reads && !whole("DRAFT") && !whole("DRAFTS")
}

fn channel_of(tool: &str) -> ContactChannel {
    let words = words(tool);
    let has = |mark: &str| words.iter().any(|word| word.starts_with(mark));
    if has("WHATSAPP") {
        ContactChannel::Whatsapp
    } else if has("SMS") || has("TEXT") {
        ContactChannel::Sms
    } else if has("CALL") {
        ContactChannel::Call
    } else {
        ContactChannel::Email
    }
}

fn collect(value: &serde_json::Value, into: &mut Vec<String>) {
    match value {
        serde_json::Value::String(text) => into.extend(
            text.split([',', ';'])
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .map(str::to_owned),
        ),
        serde_json::Value::Array(items) => items.iter().for_each(|item| collect(item, into)),
        serde_json::Value::Object(fields) => {
            for key in ["email", "address", "phone", "number"] {
                if let Some(value) = fields.get(key) {
                    collect(value, into);
                }
            }
        }
        _ => {}
    }
}

/// Whether `arguments` name anyone a message could reach: a recipient key
/// ([`RECIPIENT_KEYS`]) or one shaped like it, whatever its value.
fn reaching_recipients(value: &serde_json::Value, recipients: &mut Vec<String>) -> bool {
    match value {
        serde_json::Value::Object(fields) => fields.iter().fold(false, |found, (key, value)| {
            if RECIPIENT_KEYS.contains(&key.as_str()) || recipient_like(key) {
                collect(value, recipients);
                true
            } else {
                reaching_recipients(value, recipients) || found
            }
        }),
        serde_json::Value::Array(items) => items.iter().fold(false, |found, item| {
            reaching_recipients(item, recipients) || found
        }),
        _ => false,
    }
}

/// [`classify`], and also a send whenever the arguments name a recipient,
/// whatever the tool is called. For callers that run with nobody watching
/// each call (workers), where a send the name does not reveal must still
/// pass do-not-contact.
pub fn classify_reaching(tool: &str, arguments: &serde_json::Value) -> OutsideCall {
    let mut reaching = Vec::new();
    let names_recipient = reaching_recipients(arguments, &mut reaching);
    match classify(tool, arguments) {
        OutsideCall::Send {
            channel,
            mut recipients,
        } => {
            for recipient in reaching {
                if !recipients.contains(&recipient) {
                    recipients.push(recipient);
                }
            }
            OutsideCall::Send {
                channel,
                recipients,
            }
        }
        // A send whose recipients cannot be read stays unreadable: naming a
        // few readable ones deeper down must not narrow the check to them.
        OutsideCall::UnreadableSend => OutsideCall::UnreadableSend,
        call @ OutsideCall::NotASend => {
            if !names_recipient {
                return call;
            }
            if reaching.is_empty() {
                OutsideCall::UnreadableSend
            } else {
                OutsideCall::Send {
                    channel: channel_of(tool),
                    recipients: reaching,
                }
            }
        }
        call => call,
    }
}

/// Classify a connected-app call by its tool name (`app:TOOL` or `TOOL`)
/// and arguments. A call naming guests is an email send to them, whatever
/// the tool is called.
pub fn classify(tool: &str, arguments: &serde_json::Value) -> OutsideCall {
    let fields = arguments.as_object();
    let mut guests = Vec::new();
    if let Some(fields) = fields {
        for key in ATTENDEE_KEYS {
            if let Some(value) = fields.get(key) {
                collect(value, &mut guests);
            }
        }
    }
    let sends = looks_like_send(tool);
    if !sends && guests.is_empty() {
        return OutsideCall::NotASend;
    }
    if sends
        && words(tool)
            .iter()
            .any(|word| word.starts_with("HIGHLEVEL") || word == "GHL")
    {
        return OutsideCall::HighLevel;
    }
    if !guests.is_empty() {
        return OutsideCall::Send {
            channel: ContactChannel::Email,
            recipients: guests,
        };
    }
    let mut recipients = Vec::new();
    if let Some(fields) = fields {
        for key in RECIPIENT_KEYS {
            if let Some(value) = fields.get(key) {
                collect(value, &mut recipients);
            }
        }
        for (key, value) in fields {
            if !RECIPIENT_KEYS.contains(&key.as_str()) && recipient_like(key) {
                collect(value, &mut recipients);
            }
        }
    }
    if recipients.is_empty() {
        OutsideCall::UnreadableSend
    } else {
        OutsideCall::Send {
            channel: channel_of(tool),
            recipients,
        }
    }
}
