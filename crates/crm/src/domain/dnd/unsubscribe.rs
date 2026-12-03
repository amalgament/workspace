//! Unsubscribe links on messages a team sends to one outside person.
//!
//! A send that reaches exactly one person gets a link of its own: a random
//! token, stored only as its SHA-256 beside the teams that sent it and the
//! address it went to. Following the link (a person's click on the footer,
//! or a mail client's one-click `List-Unsubscribe-Post`, RFC 8058) marks
//! that address do not contact on email for those teams, the way an import
//! would: only ever stricter, audited as `unsubscribe_link`. Using a link
//! again changes nothing, and the page shown is the same for every token,
//! known or not, so a link says nothing about who it was for.

use std::future::Future;

use base64::Engine as _;
use macro_user_id::user_id::MacroUserIdStr;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{AddressKind, DndError, normalize};

#[cfg(test)]
mod test;

/// The source and audit name an unsubscribe is recorded under.
pub const UNSUBSCRIBE_SOURCE: &str = "unsubscribe";
/// Who the audit says made the change.
pub const UNSUBSCRIBE_CHANGED_BY: &str = "unsubscribe_link";
/// The route a link points at, below the host's public URL.
pub const UNSUBSCRIBE_PATH: &str = "/unsubscribe";
/// Every token starts with this, so a malformed one is told apart early.
pub const TOKEN_PREFIX: &str = "mun_";
/// The setting naming the public https base `/unsubscribe/{token}` is
/// served below (the edge's route to the agent harness, such as
/// `https://<site>/agent-harness`). The harness's in-network address is
/// never one: a recipient's mail client must reach it.
pub const PUBLIC_URL_VAR: &str = "AGENT_HARNESS_PUBLIC_URL";

/// `raw` as a link base: https, printable, no trailing slash; `None` for
/// anything else, so a missing or wrong setting makes no links.
pub fn public_base(raw: Option<&str>) -> Option<String> {
    let base = raw?.trim().trim_end_matches('/');
    let host = base.strip_prefix("https://")?;
    (!host.is_empty()
        && !host.starts_with('/')
        && base.bytes().all(|byte| byte.is_ascii_graphic())
        && !base.contains(['?', '#', '"', '<', '>']))
    .then(|| base.to_owned())
}

/// Random bytes in a token.
const TOKEN_BYTES: usize = 32;
/// The `List-Unsubscribe-Post` value RFC 8058 asks for.
pub const ONE_CLICK_POST: &str = "List-Unsubscribe=One-Click";

/// Storage for issued links.
pub trait UnsubscribeStore: Send + Sync + 'static {
    /// Keep a link: its token's hash, the teams that sent it and the
    /// address (normalized) it went to.
    fn save(
        &self,
        token_sha256: [u8; 32],
        teams: &[Uuid],
        address: &str,
    ) -> impl Future<Output = Result<(), DndError>> + Send;

    /// Mark the link's address do not contact on email for each of its
    /// teams (stricter only, audited), in one transaction. `false` when no
    /// link has that hash; a link used before applies again, changing
    /// nothing.
    fn apply(&self, token_sha256: [u8; 32]) -> impl Future<Output = Result<bool, DndError>> + Send;
}

/// Links for a person's own sends to one of their team's CRM contacts
/// (an AI send they approved). Object-safe, for hosts.
pub trait ContactLinks: Send + Sync + 'static {
    /// A link when `recipient` is a CRM contact of a team `sender` is on,
    /// recorded for those teams; `None` for anyone else.
    fn link<'a>(
        &'a self,
        sender: &'a MacroUserIdStr<'_>,
        recipient: &'a str,
    ) -> futures::future::BoxFuture<'a, Result<Option<UnsubscribeLink>, DndError>>;
}

/// A link made for one send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsubscribeLink {
    /// The full https URL: the footer's link and the `List-Unsubscribe`
    /// target.
    pub url: String,
}

impl UnsubscribeLink {
    /// The `List-Unsubscribe` header value.
    pub fn header(&self) -> String {
        format!("<{}>", self.url)
    }
}

/// The one recipient a send may carry a link for: exactly one readable
/// email address across To, Cc and Bcc. A message to several people gets
/// none, since one person's click must never stop mail to another.
pub fn single_recipient<'a>(recipients: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let mut found: Option<String> = None;
    for raw in recipients {
        let address = normalize(AddressKind::Email, raw)?;
        match &found {
            Some(existing) if *existing == address => {}
            Some(_) => return None,
            None => found = Some(address),
        }
    }
    found
}

/// The SHA-256 a token is stored under.
fn token_hash(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

/// A fresh token.
fn new_token() -> String {
    let mut bytes = [0u8; TOKEN_BYTES];
    rand::fill(&mut bytes);
    format!(
        "{TOKEN_PREFIX}{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
    )
}

/// Whether `token` has a token's shape: the prefix and 43 URL-safe
/// characters. Anything else is never looked up.
pub fn well_formed(token: &str) -> bool {
    token.strip_prefix(TOKEN_PREFIX).is_some_and(|rest| {
        rest.len() == 43
            && rest
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    })
}

/// Issue a link for a send from `teams` to `recipient`, served below
/// `public_base` (the host's public https URL). `None` when there is no
/// team to record it for, the recipient is not an email address, or the
/// base is not https.
pub async fn issue<S: UnsubscribeStore>(
    store: &S,
    public_base: &str,
    teams: &[Uuid],
    recipient: &str,
) -> Result<Option<UnsubscribeLink>, DndError> {
    let base = public_base.trim_end_matches('/');
    if teams.is_empty() || !base.starts_with("https://") {
        return Ok(None);
    }
    let Some(address) = normalize(AddressKind::Email, recipient) else {
        return Ok(None);
    };
    let token = new_token();
    store.save(token_hash(&token), teams, &address).await?;
    Ok(Some(UnsubscribeLink {
        url: format!("{base}{UNSUBSCRIBE_PATH}/{token}"),
    }))
}

/// Use a link. Unknown and malformed tokens do nothing and are not told
/// apart from known ones; only a storage failure is an error, so the
/// sender's mail client may try again.
pub async fn redeem<S: UnsubscribeStore>(store: &S, token: &str) -> Result<(), DndError> {
    if !well_formed(token) {
        return Ok(());
    }
    let applied = store.apply(token_hash(token)).await?;
    tracing::info!(applied, "unsubscribe link used");
    Ok(())
}

/// The footer line for a plain-text body.
pub fn text_footer(link: &UnsubscribeLink) -> String {
    format!(
        "\n\n--\nTo stop receiving these emails, unsubscribe: {}\n",
        link.url
    )
}

/// The footer for an HTML body.
pub fn html_footer(link: &UnsubscribeLink) -> String {
    format!(
        "<p style=\"margin-top:24px;font-size:12px;color:#6b7280\">To stop receiving these emails, <a href=\"{}\">unsubscribe</a>.</p>",
        escape_attribute(&link.url)
    )
}

/// `body` with the footer added: inside `</body>` when an HTML body has
/// one, else at the end.
pub fn with_footer(body: &str, is_html: bool, link: &UnsubscribeLink) -> String {
    if !is_html {
        return format!("{}{}", body.trim_end(), text_footer(link));
    }
    let footer = html_footer(link);
    match body.to_ascii_lowercase().rfind("</body>") {
        Some(at) => format!("{}{footer}{}", &body[..at], &body[at..]),
        None => format!("{body}{footer}"),
    }
}

fn escape_attribute(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
