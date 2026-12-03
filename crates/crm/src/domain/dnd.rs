//! Do-not-contact for a team's CRM contacts, per channel, and the one gate
//! every send and call checks before it reaches a person.
//!
//! An address held for a team as blocked or unknown on a channel is not
//! contacted on it; an address the team does not hold passes. The gate
//! fails closed: when it cannot answer, the send is refused. Imports may
//! only make a state stricter or known (never allowed from blocked, never
//! unknown from allowed); a person may set any state, and every change is
//! audited.

use std::future::Future;

use chrono::{DateTime, Utc};
use macro_user_id::user_id::MacroUserIdStr;
use uuid::Uuid;

/// Connected-app tool calls, classified for do-not-contact.
pub mod outside;
/// Unsubscribe links on sends to one person.
#[cfg(feature = "dnd")]
pub mod unsubscribe;

#[cfg(test)]
mod test;

/// A way of reaching a person that do-not-contact is kept for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum::AsRefStr, strum::EnumString)]
#[strum(serialize_all = "snake_case")]
pub enum ContactChannel {
    /// Email, checked by email address.
    Email,
    /// Text messages, checked by phone.
    Sms,
    /// Phone calls, checked by phone.
    Call,
    /// WhatsApp, checked by phone.
    Whatsapp,
}

impl ContactChannel {
    /// Every channel.
    pub const ALL: [ContactChannel; 4] = [
        ContactChannel::Email,
        ContactChannel::Sms,
        ContactChannel::Call,
        ContactChannel::Whatsapp,
    ];

    /// The kind of address this channel reaches.
    pub fn address_kind(self) -> AddressKind {
        match self {
            ContactChannel::Email => AddressKind::Email,
            ContactChannel::Sms | ContactChannel::Call | ContactChannel::Whatsapp => {
                AddressKind::Phone
            }
        }
    }
}

/// Email addresses or phone numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum::AsRefStr, strum::EnumString)]
#[strum(serialize_all = "snake_case")]
pub enum AddressKind {
    /// Lowercased, trimmed email addresses.
    Email,
    /// E.164 phone numbers.
    Phone,
}

/// Whether a person may be contacted on a channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum::AsRefStr, strum::EnumString)]
#[strum(serialize_all = "snake_case")]
pub enum DndState {
    /// Do not contact.
    Blocked,
    /// May be contacted.
    Allowed,
    /// Not known; treated as do not contact.
    Unknown,
}

impl DndState {
    /// Whether this state holds a send back: blocked and unknown do.
    pub fn holds(self) -> bool {
        self != DndState::Allowed
    }

    /// What an import reading `read` may make of a state now `self`: only
    /// stricter or known. Unknown becomes what was read; allowed becomes
    /// blocked if read so; blocked never changes.
    pub fn after_import(self, read: DndState) -> DndState {
        match (self, read) {
            (DndState::Unknown, read) => read,
            (DndState::Allowed, DndState::Blocked) => DndState::Blocked,
            (current, _) => current,
        }
    }
}

/// An email address, lowercased and trimmed, or `None` when it is not one.
pub fn normalize_email(raw: &str) -> Option<String> {
    let mut email = raw.trim().to_lowercase();
    // `Name <a@b.com>` and `<a@b.com>`: the address inside the brackets.
    if let (Some(open), Some(close)) = (email.rfind('<'), email.rfind('>'))
        && open < close
    {
        email = email[open + 1..close].trim().to_owned();
    }
    if let Some(rest) = email.strip_prefix("mailto:") {
        email = rest.trim().to_owned();
    }
    let (local, domain) = email.split_once('@')?;
    (!local.is_empty() && domain.contains('.') && !email.contains(char::is_whitespace))
        .then_some(email)
}

/// A phone number in E.164, or `None` when it cannot be read as one. A
/// number with a leading `+` keeps its country code; ten digits, or eleven
/// starting with 1, are read as North American.
pub fn normalize_phone(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let digits: String = trimmed.chars().filter(char::is_ascii_digit).collect();
    let international = trimmed.starts_with('+') || trimmed.starts_with("00");
    let digits = match (international, digits.len()) {
        (true, _) if trimmed.starts_with("00") => digits[2..].to_owned(),
        (true, _) => digits,
        (false, 10) => format!("1{digits}"),
        (false, 11) if digits.starts_with('1') => digits,
        _ => return None,
    };
    (8..=15)
        .contains(&digits.len())
        .then(|| format!("+{digits}"))
}

/// The normalized address for `kind`, or `None` when it cannot be read.
pub fn normalize(kind: AddressKind, raw: &str) -> Option<String> {
    match kind {
        AddressKind::Email => normalize_email(raw),
        AddressKind::Phone => normalize_phone(raw),
    }
}

/// One address's state on one channel, as an import read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedDnd {
    /// The address as the source spelled it; normalized before storing.
    pub address: String,
    /// The channel.
    pub channel: ContactChannel,
    /// What the source said.
    pub state: DndState,
}

/// One address's state on one channel, as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredDnd {
    /// The normalized address.
    pub address: String,
    /// Email or phone.
    pub kind: AddressKind,
    /// The channel.
    pub channel: ContactChannel,
    /// The state.
    pub state: DndState,
    /// `person`, or the import's source.
    pub source: String,
    /// The contact it belongs to, when known.
    pub contact_id: Option<Uuid>,
    /// When it last changed.
    pub updated_at: DateTime<Utc>,
}

/// Why the gate refused a send.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    /// Recipients held on the channel: do not contact, or not known.
    #[error("{} cannot be contacted by {}: they are marked do not contact, or not known to allow it", .addresses.join(", "), .channel.as_ref())]
    Held {
        /// The channel.
        channel: ContactChannel,
        /// The recipients held, as the caller gave them.
        addresses: Vec<String>,
    },
    /// The gate could not answer, so the send is refused.
    #[error("Do-not-contact could not be checked, so nothing was sent. Try again.")]
    Unchecked,
}

/// Errors from the do-not-contact store.
#[derive(Debug, thiserror::Error)]
pub enum DndError {
    /// The store failed.
    #[error(transparent)]
    Storage(#[from] anyhow::Error),
    /// The person is not on that team.
    #[error("not a member of that team")]
    NotAMember,
    /// A send needs an unsubscribe link, and this server has no public
    /// https address to serve one from (`AGENT_HARNESS_PUBLIC_URL`).
    #[error(
        "Nothing was sent: this server has no public address for unsubscribe links (AGENT_HARNESS_PUBLIC_URL is not set up). Tell your admin."
    )]
    NoPublicUrl,
    /// Lifting a do-not-contact block takes the team's owner or an admin.
    #[error("Only a team owner or admin can mark someone blocked from contact as OK to contact.")]
    NeedsAdmin,
    /// The address cannot be read as an email or phone.
    #[error("not a valid {}", .0.as_ref())]
    BadAddress(AddressKind),
}

/// Storage for do-not-contact states and their audit.
pub trait DndRepo: Send + Sync + 'static {
    /// The teams `user` belongs to.
    fn teams_of(
        &self,
        user: &MacroUserIdStr<'_>,
    ) -> impl Future<Output = Result<Vec<Uuid>, DndError>> + Send;

    /// Of `addresses` (normalized, of `channel`'s kind), those any of
    /// `teams` holds as blocked or unknown on `channel`.
    fn held(
        &self,
        teams: &[Uuid],
        channel: ContactChannel,
        addresses: &[String],
    ) -> impl Future<Output = Result<Vec<String>, DndError>> + Send;

    /// Whether any of `teams` holds any address at all.
    fn holds_any(&self, teams: &[Uuid]) -> impl Future<Output = Result<bool, DndError>> + Send;

    /// Record what an import read for `team` (addresses normalized), each
    /// state only made stricter or known, and audited as `changed_by`.
    /// Returns how many states changed.
    fn record_import(
        &self,
        team: Uuid,
        contact_id: Option<Uuid>,
        source: &str,
        states: &[(AddressKind, String, ContactChannel, DndState)],
        changed_by: &str,
    ) -> impl Future<Output = Result<u64, DndError>> + Send;

    /// A person sets one state for `team`, audited with their id.
    fn set_by_person(
        &self,
        team: Uuid,
        person: &MacroUserIdStr<'_>,
        kind: AddressKind,
        address: &str,
        channel: ContactChannel,
        state: DndState,
    ) -> impl Future<Output = Result<(), DndError>> + Send;

    /// Every state `team` holds for `addresses` (normalized), all channels.
    fn states(
        &self,
        team: Uuid,
        addresses: &[(AddressKind, String)],
    ) -> impl Future<Output = Result<Vec<StoredDnd>, DndError>> + Send;
}

/// The one check every send and call makes before reaching a person.
pub trait ContactGate: Send + Sync + 'static {
    /// Refuse when any of `recipients` (as the caller has them) is held on
    /// `channel` by a team `sender` belongs to; fails closed. A recipient
    /// that cannot be read as an address of the channel's kind is held
    /// only when a team holds anyone at all; it passes otherwise.
    fn check<'a>(
        &'a self,
        sender: &'a MacroUserIdStr<'_>,
        channel: ContactChannel,
        recipients: &'a [String],
    ) -> futures::future::BoxFuture<'a, Result<(), Refusal>>;
}

/// The gate over a [`DndRepo`].
pub struct DndGate<R> {
    repo: R,
}

impl<R> DndGate<R> {
    /// Over `repo`.
    pub fn new(repo: R) -> Self {
        Self { repo }
    }
}

impl<R: DndRepo> DndGate<R> {
    async fn held(
        &self,
        sender: &MacroUserIdStr<'_>,
        channel: ContactChannel,
        recipients: &[String],
    ) -> Result<Vec<String>, DndError> {
        if recipients.is_empty() {
            return Ok(Vec::new());
        }
        let teams = self.repo.teams_of(sender).await?;
        if teams.is_empty() {
            return Ok(Vec::new());
        }
        let kind = channel.address_kind();
        let normalized: Vec<(String, Option<String>)> = recipients
            .iter()
            .map(|raw| (raw.clone(), normalize(kind, raw)))
            .collect();
        let mut addresses: Vec<String> = normalized
            .iter()
            .filter_map(|(_, address)| address.clone())
            .collect();
        addresses.sort();
        addresses.dedup();
        let held = self.repo.held(&teams, channel, &addresses).await?;
        // An address that cannot be read cannot be checked: held only when
        // a team holds anyone, so a team without imported contacts is never
        // blocked by a malformed address.
        let unreadable_held = normalized.iter().any(|(_, address)| address.is_none())
            && self.repo.holds_any(&teams).await?;
        Ok(normalized
            .into_iter()
            .filter(|(_, address)| match address {
                Some(address) => held.contains(address),
                None => unreadable_held,
            })
            .map(|(raw, _)| raw)
            .collect())
    }
}

impl<R: DndRepo> ContactGate for DndGate<R> {
    fn check<'a>(
        &'a self,
        sender: &'a MacroUserIdStr<'_>,
        channel: ContactChannel,
        recipients: &'a [String],
    ) -> futures::future::BoxFuture<'a, Result<(), Refusal>> {
        Box::pin(async move {
            match self.held(sender, channel, recipients).await {
                Ok(held) if held.is_empty() => Ok(()),
                Ok(addresses) => {
                    tracing::info!(
                        channel = channel.as_ref(),
                        held = addresses.len(),
                        "send refused: do not contact"
                    );
                    Err(Refusal::Held { channel, addresses })
                }
                Err(error) => {
                    tracing::warn!(error = ?error, channel = channel.as_ref(), "do-not-contact check failed; refusing the send");
                    Err(Refusal::Unchecked)
                }
            }
        })
    }
}

/// The check every connected-app tool call an agent makes passes first.
/// Object safe, so meters can hold the host's gate.
pub trait OutsideSendGate: Send + Sync + 'static {
    /// `Ok` when `tool` with `arguments` (by `sender`) may run; otherwise
    /// the agent-facing reason. Fails closed.
    fn check_call<'a>(
        &'a self,
        sender: &'a MacroUserIdStr<'_>,
        tool: &'a str,
        arguments: &'a serde_json::Value,
    ) -> futures::future::BoxFuture<'a, Result<(), String>>;

    /// [`Self::check_call`], also treating any call whose arguments name a
    /// recipient as a send ([`outside::classify_reaching`]). For callers
    /// with nobody watching each call. Defaults to `check_call`.
    fn check_reaching_call<'a>(
        &'a self,
        sender: &'a MacroUserIdStr<'_>,
        tool: &'a str,
        arguments: &'a serde_json::Value,
    ) -> futures::future::BoxFuture<'a, Result<(), String>> {
        self.check_call(sender, tool, arguments)
    }
}

/// A refusal that says how many people are held, never who.
pub fn held_count_text(held: usize) -> String {
    match held {
        1 => "Nothing was sent. 1 person on this change can't be contacted.".to_owned(),
        count => format!("Nothing was sent. {count} people on this change can't be contacted."),
    }
}

impl<R: DndRepo> DndGate<R> {
    /// Decide a classified call: allowed, or the agent-facing reason. A
    /// `redacted` reason never names who is held, only how many (for run
    /// output that people other than the sender may read).
    async fn decide(
        &self,
        sender: &MacroUserIdStr<'_>,
        tool: &str,
        call: outside::OutsideCall,
        redacted: bool,
    ) -> Result<(), String> {
        match call {
            outside::OutsideCall::NotASend => Ok(()),
            outside::OutsideCall::HighLevel => Err(format!(
                "{tool} would message or call someone through HighLevel; agents never send through HighLevel here. Nothing was sent."
            )),
            outside::OutsideCall::Send {
                channel,
                recipients,
            } => self
                .check(sender, channel, &recipients)
                .await
                .map_err(|refusal| match refusal {
                    Refusal::Held { addresses, .. } if redacted => held_count_text(addresses.len()),
                    refusal => format!("{refusal} Nothing was sent."),
                }),
            outside::OutsideCall::UnreadableSend => {
                let held = match self.repo.teams_of(sender).await {
                    Ok(teams) if teams.is_empty() => Ok(false),
                    Ok(teams) => self.repo.holds_any(&teams).await,
                    Err(error) => Err(error),
                };
                match held {
                    Ok(false) => Ok(()),
                    Ok(true) => Err(format!(
                        "{tool} looks like it sends a message, but who it reaches cannot be checked for do-not-contact, so agents cannot use it on this team. Nothing was sent."
                    )),
                    Err(error) => {
                        tracing::warn!(error = ?error, "do-not-contact check failed; refusing the tool");
                        Err(
                            "Do-not-contact could not be checked, so nothing was sent. Try again."
                                .into(),
                        )
                    }
                }
            }
        }
    }
}

impl<R: DndRepo> OutsideSendGate for DndGate<R> {
    fn check_call<'a>(
        &'a self,
        sender: &'a MacroUserIdStr<'_>,
        tool: &'a str,
        arguments: &'a serde_json::Value,
    ) -> futures::future::BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            self.decide(sender, tool, outside::classify(tool, arguments), false)
                .await
        })
    }

    fn check_reaching_call<'a>(
        &'a self,
        sender: &'a MacroUserIdStr<'_>,
        tool: &'a str,
        arguments: &'a serde_json::Value,
    ) -> futures::future::BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            self.decide(
                sender,
                tool,
                outside::classify_reaching(tool, arguments),
                true,
            )
            .await
        })
    }
}
