//! Reading a bounce: a delivery failure report (NDR) that arrived in the
//! mailbox that sent the message, by Gmail's mailer-daemon, an Exchange or
//! Microsoft 365 postmaster, or any server's `multipart/report`.
//!
//! Only what sync stores is read: the top-level headers, the subject, the
//! sender and the human-readable body (sync keeps neither the
//! `message/delivery-status` part nor the returned message). So a report is
//! believed only when it comes from a report sender or carries a report
//! header, says the failure is permanent (a 5.x.x status, or the providers'
//! own wording for one) and is not a delay; and it can only ever name
//! someone the matched sent message went to ([`bounced`]), so a forged
//! report cannot block an address the mailbox never wrote to.

use std::future::Future;

use macro_user_id::user_id::MacroUserIdStr;
use serde_json::Value;
use uuid::Uuid;

#[cfg(test)]
mod test;

/// A synced message, as the bounce reader needs it.
#[derive(Debug, Clone, Copy, Default)]
pub struct ReportMessage<'a> {
    /// The sender's address.
    pub from: Option<&'a str>,
    /// The subject.
    pub subject: Option<&'a str>,
    /// The stored top-level headers (`[{"name": .., "value": ..}]`).
    pub headers: Option<&'a Value>,
    /// The plain-text body.
    pub body_text: Option<&'a str>,
    /// The sanitized HTML body.
    pub body_html: Option<&'a str>,
}

/// A permanent delivery failure report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bounce {
    /// The `Message-ID`s it answers (`In-Reply-To`, then `References`),
    /// without angle brackets.
    pub answers: Vec<String>,
    /// Addresses the report names, lowercased: its `X-Failed-Recipients`
    /// and every address in its body. Only those the sent message went to
    /// count.
    pub named: Vec<String>,
    /// The first enhanced status code it gives (`5.1.1`), if any.
    pub status: Option<String>,
}

/// Local parts that only ever send delivery reports.
const REPORT_SENDERS: [&str; 3] = ["mailer-daemon", "postmaster", "mail-delivery-subsystem"];

/// Words a delay report uses; a delay is not a bounce.
const DELAY_WORDS: [&str; 4] = ["delayed", "delivery has delayed", "(delay)", "will retry"];

/// The providers' wording for a permanent failure, read when no status
/// code is given.
const PERMANENT_WORDS: [&str; 11] = [
    "couldn't be delivered",
    "could not be delivered",
    "wasn't delivered",
    "was not delivered",
    "address not found",
    "address couldn't be found",
    "does not exist",
    "user unknown",
    "recipient not found",
    "mailbox unavailable",
    "recipient address rejected",
];

/// The report in `message`, when it is a permanent delivery failure.
pub fn read(message: ReportMessage<'_>) -> Option<Bounce> {
    let header = |name: &str| stored_header(message.headers, name);
    let from_reporter = message.from.is_some_and(is_report_sender);
    let report_header = header("X-Failed-Recipients").is_some()
        || header("X-MS-Exchange-Message-Is-Ndr").is_some()
        || header("Content-Type").is_some_and(|value| {
            let value = value.to_ascii_lowercase();
            value.contains("multipart/report") && value.contains("delivery-status")
        });
    if !from_reporter && !report_header {
        return None;
    }
    let words = body_words(message);
    let body = report_part(&words);
    let subject = message.subject.unwrap_or_default().to_ascii_lowercase();
    if DELAY_WORDS
        .iter()
        .any(|word| subject.contains(word) || body.contains(word))
    {
        return None;
    }
    let codes = status_codes(body);
    let status = codes.iter().find(|code| code.starts_with('5')).cloned();
    let permanent = status.is_some()
        || (codes.is_empty() && PERMANENT_WORDS.iter().any(|words| body.contains(words)));
    if !permanent {
        return None;
    }
    // The header names the failed recipients exactly; without it, the
    // report's own words do, read only above the returned message.
    let mut named: Vec<String> = header("X-Failed-Recipients")
        .map(|value| value.split(',').filter_map(address).collect())
        .unwrap_or_default();
    if named.is_empty() {
        named = addresses_in(body);
    }
    named.sort();
    named.dedup();
    let mut answers: Vec<String> = Vec::new();
    for name in ["In-Reply-To", "References"] {
        if let Some(value) = header(name) {
            answers.extend(message_ids(&value));
        }
    }
    answers.dedup();
    Some(Bounce {
        answers,
        named,
        status,
    })
}

/// Of `sent_to` (the matched sent message's recipients), those the report
/// says failed: the ones it names, or, when it names none of them, the one
/// recipient a message to one person had. Never anyone else.
pub fn bounced(bounce: &Bounce, sent_to: &[String]) -> Vec<String> {
    let mut recipients: Vec<String> = sent_to.iter().filter_map(|raw| address(raw)).collect();
    recipients.sort();
    recipients.dedup();
    let named: Vec<String> = recipients
        .iter()
        .filter(|recipient| bounce.named.contains(recipient))
        .cloned()
        .collect();
    if !named.is_empty() {
        return named;
    }
    if recipients.len() == 1 && bounce.named.is_empty() {
        return recipients;
    }
    Vec::new()
}

fn stored_header(headers: Option<&Value>, name: &str) -> Option<String> {
    headers?.as_array()?.iter().find_map(|entry| {
        entry
            .get("name")
            .and_then(Value::as_str)
            .is_some_and(|stored| stored.eq_ignore_ascii_case(name))
            .then(|| {
                entry
                    .get("value")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .flatten()
    })
}

fn is_report_sender(from: &str) -> bool {
    let Some(address) = address(from) else {
        return false;
    };
    let local = address.split('@').next().unwrap_or_default();
    REPORT_SENDERS.contains(&local)
        // Exchange's system mailbox: MicrosoftExchange + 32 hex digits.
        || local
            .strip_prefix("microsoftexchange")
            .is_some_and(|rest| rest.len() == 32 && rest.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The body as lowercase words: the text, or the HTML with its tags gone.
fn body_words(message: ReportMessage<'_>) -> String {
    let mut words = message.body_text.unwrap_or_default().to_owned();
    if let Some(html) = message.body_html {
        words.push('\n');
        let mut in_tag = false;
        for character in html.chars() {
            match character {
                '<' => {
                    in_tag = true;
                    words.push(' ');
                }
                '>' => in_tag = false,
                _ if !in_tag => words.push(character),
                _ => {}
            }
        }
    }
    words
        .replace("&#39;", "'")
        .replace("&rsquo;", "'")
        .replace('\u{2019}', "'")
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
        .to_ascii_lowercase()
}

/// Where the returned message starts in a report body: everything from
/// here on is the original's, whose headers list all its recipients.
const ORIGINAL_MARKERS: [&str; 4] = [
    "original message headers",
    "----- original message",
    "-----original message",
    "message headers:",
];

/// The report's own words: `body` up to the returned message.
fn report_part(body: &str) -> &str {
    let end = ORIGINAL_MARKERS
        .iter()
        .filter_map(|marker| body.find(marker))
        .min()
        .unwrap_or(body.len());
    &body[..end]
}

/// Every enhanced status code (`5.1.1`, `4.4.7`) in `text`.
fn status_codes(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut codes = Vec::new();
    for (start, &first) in bytes.iter().enumerate() {
        if !matches!(first, b'4' | b'5')
            || (start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'.'))
        {
            continue;
        }
        let rest = &text[start..];
        let code: String = rest
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        let parts: Vec<&str> = code.trim_end_matches('.').split('.').collect();
        if parts.len() == 3
            && parts[0].len() == 1
            && (1..=3).contains(&parts[1].len())
            && (1..=3).contains(&parts[2].len())
        {
            codes.push(parts.join("."));
        }
    }
    codes
}

/// Every email address in `text`, lowercased.
fn addresses_in(text: &str) -> Vec<String> {
    text.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '<' | '>' | '(' | ')' | '[' | ']' | '"' | '\'' | ';' | ',' | ':'
            )
    })
    .filter(|word| word.contains('@'))
    .filter_map(address)
    .collect()
}

/// `raw` as a lowercased address, without `mailto:` or a trailing dot.
fn address(raw: &str) -> Option<String> {
    // `Name <a@b.com>`: the address inside the brackets.
    let raw = match (raw.rfind('<'), raw.rfind('>')) {
        (Some(open), Some(close)) if open < close => &raw[open + 1..close],
        _ => raw,
    };
    let trimmed = raw
        .trim()
        .trim_start_matches("mailto:")
        .trim_end_matches(['.', ','])
        .trim_matches(['<', '>']);
    let (local, domain) = trimmed.split_once('@')?;
    (!local.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && !trimmed.contains(char::is_whitespace)
        && trimmed.bytes().all(|b| b.is_ascii_graphic()))
    .then(|| trimmed.to_ascii_lowercase())
}

/// The ids in an `In-Reply-To` or `References` value, without brackets.
fn message_ids(value: &str) -> Vec<String> {
    value
        .split_whitespace()
        .map(|id| id.trim_matches(['<', '>']).to_owned())
        .filter(|id| id.contains('@'))
        .collect()
}

/// Subject words of a delivery report, for a cheap look before reading the
/// message: [`may_be_report`].
const REPORT_SUBJECT_WORDS: [&str; 6] = [
    "undeliver",
    "delivery status notification",
    "returned mail",
    "failure notice",
    "delivery failure",
    "mail delivery failed",
];

/// Whether a received message could be a delivery report, from its sender
/// and subject alone; only these are read in full.
pub fn may_be_report(from: Option<&str>, subject: Option<&str>) -> bool {
    from.is_some_and(is_report_sender)
        || subject.is_some_and(|subject| {
            let subject = subject.to_ascii_lowercase();
            REPORT_SUBJECT_WORDS
                .iter()
                .any(|word| subject.contains(word))
        })
}

/// A synced received message, as stored.
#[derive(Debug, Clone, Default)]
pub struct StoredReport {
    /// Its thread.
    pub thread_id: Uuid,
    /// The sender's address.
    pub from: Option<String>,
    /// The subject.
    pub subject: Option<String>,
    /// The stored top-level headers.
    pub headers: Option<Value>,
    /// The plain-text body.
    pub body_text: Option<String>,
    /// The sanitized HTML body.
    pub body_html: Option<String>,
}

/// A sent message a report answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnsweredSend {
    /// The sent message's row.
    pub message_id: Uuid,
    /// Everyone it went to (To, Cc, Bcc).
    pub recipients: Vec<String>,
}

/// What bounce handling reads and writes.
pub trait BounceStore: Send + Sync + 'static {
    /// The received message `message` of inbox `link`; `None` when it is
    /// gone, is not in that inbox, or is a sent message or a draft.
    fn report(
        &self,
        link: Uuid,
        message: Uuid,
    ) -> impl Future<Output = anyhow::Result<Option<StoredReport>>> + Send;

    /// The message `link` sent that a report answers: the one whose
    /// `Message-ID` is among `answers`; only when `answers` is empty, the
    /// newest sent message of `thread` (the report's thread) other than
    /// `report`. A report naming ids this inbox never sent answers nothing.
    fn answered_send(
        &self,
        link: Uuid,
        thread: Uuid,
        report: Uuid,
        answers: &[String],
    ) -> impl Future<Output = anyhow::Result<Option<AnsweredSend>>> + Send;

    /// Hold `addresses` do not contact on email (source `bounce`, stricter
    /// only) for every team `owner` is on, and record each in
    /// `email_bounces` once. Returns the teams held for.
    fn record(
        &self,
        link: Uuid,
        owner: &MacroUserIdStr<'_>,
        report: Uuid,
        sent: Uuid,
        status: Option<&str>,
        addresses: &[String],
    ) -> impl Future<Output = anyhow::Result<Vec<Uuid>>> + Send;
}

/// Handle a message `link` received: when it is a permanent delivery
/// failure answering a message `link` sent, hold the recipients it failed
/// for. Returns the addresses held; empty for any other message.
#[tracing::instrument(name = "email.bounce", skip_all, fields(%link, %message, held = tracing::field::Empty), err)]
pub async fn handle_received<S: BounceStore>(
    store: &S,
    link: Uuid,
    owner: &MacroUserIdStr<'_>,
    message: Uuid,
) -> anyhow::Result<Vec<String>> {
    let Some(report) = store.report(link, message).await? else {
        tracing::info!("no synced received message for a possible bounce; nothing done");
        return Ok(Vec::new());
    };
    let Some(bounce) = read(ReportMessage {
        from: report.from.as_deref(),
        subject: report.subject.as_deref(),
        headers: report.headers.as_ref(),
        body_text: report.body_text.as_deref(),
        body_html: report.body_html.as_deref(),
    }) else {
        return Ok(Vec::new());
    };
    let Some(sent) = store
        .answered_send(link, report.thread_id, message, &bounce.answers)
        .await?
    else {
        tracing::info!("a bounce answers no message this inbox sent; nothing done");
        return Ok(Vec::new());
    };
    // A report never holds its own sender, even one the message went to:
    // a real delivery report never comes from the person it is about.
    let sender = report.from.as_deref().and_then(address).unwrap_or_default();
    let addresses: Vec<String> = bounced(&bounce, &sent.recipients)
        .into_iter()
        .filter(|address| *address != sender)
        .collect();
    if addresses.is_empty() {
        tracing::info!("a bounce names none of its message's recipients; nothing done");
        return Ok(Vec::new());
    }
    store
        .record(
            link,
            owner,
            message,
            sent.message_id,
            bounce.status.as_deref(),
            &addresses,
        )
        .await?;
    tracing::Span::current().record("held", addresses.len());
    Ok(addresses)
}
