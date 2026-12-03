//! How a provider request is authorized.

use std::fmt;
use std::str::FromStr;

use uuid::Uuid;

/// The authority a provider API request runs under.
///
/// A bearer token is attached to the request as `Authorization: Bearer`. A
/// Composio connected account never yields a token: the request is rewritten
/// into a call to Composio's proxy, which injects the account's credentials.
#[derive(Clone, PartialEq, Eq)]
pub enum Credential {
    /// An OAuth access token this process holds.
    Bearer(BearerToken),
    /// A connected account whose credentials only Composio holds.
    Composio(ComposioAccount),
}

impl Credential {
    /// A bearer credential, the behavior every provider call had before
    /// Composio links existed.
    pub fn new(token: impl Into<String>) -> Self {
        Self::Bearer(BearerToken(token.into()))
    }

    /// The bearer secret, or `None` for a Composio account, which has none.
    pub fn bearer_secret(&self) -> Option<&str> {
        match self {
            Self::Bearer(token) => Some(token.expose_secret()),
            Self::Composio(_) => None,
        }
    }

    /// Whether requests under this credential go through Composio's proxy.
    pub fn is_composio(&self) -> bool {
        matches!(self, Self::Composio(_))
    }
}

impl fmt::Debug for Credential {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bearer(token) => token.fmt(formatter),
            Self::Composio(account) => formatter
                .debug_tuple("Composio")
                .field(&account.connected_account_id)
                .finish(),
        }
    }
}

impl From<String> for Credential {
    fn from(token: String) -> Self {
        Self::new(token)
    }
}

impl From<ComposioAccount> for Credential {
    fn from(account: ComposioAccount) -> Self {
        Self::Composio(account)
    }
}

/// An opaque OAuth access token. Its `Debug` output is redacted.
#[derive(Clone, PartialEq, Eq)]
pub struct BearerToken(String);

impl BearerToken {
    /// Borrows the token for the `Authorization` header.
    pub fn expose_secret(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for BearerToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("AccessToken([REDACTED])")
    }
}

/// A Composio connected account bound to a Macro email link.
///
/// The ids are opaque and safe to log; they grant nothing without the
/// project's Composio API key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposioAccount {
    /// Composio's id for the connected account (`ca_...`).
    pub connected_account_id: String,
    /// The user id the account was created under in Composio.
    pub composio_user_id: String,
    /// The Composio toolkit the account belongs to.
    pub toolkit: ComposioToolkit,
    /// The email link the account serves, for usage accounting.
    pub link_id: Option<Uuid>,
}

/// The Composio toolkits mail and calendar connect through. The string forms
/// are Composio's toolkit slugs and the `toolkit` column values of
/// `email_link_composio_accounts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ComposioToolkit {
    /// Gmail mail, labels, filters and send-as (`gmail`).
    Gmail,
    /// Google Calendar (`googlecalendar`).
    GoogleCalendar,
    /// Outlook mail, calendar and contacts on Microsoft Graph (`outlook`).
    Outlook,
}

impl ComposioToolkit {
    /// The Composio toolkit slug.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gmail => "gmail",
            Self::GoogleCalendar => "googlecalendar",
            Self::Outlook => "outlook",
        }
    }
}

impl fmt::Display for ComposioToolkit {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A toolkit slug outside [`ComposioToolkit`].
#[derive(Debug, thiserror::Error)]
#[error("unknown Composio toolkit {0:?}")]
pub struct UnknownToolkit(pub String);

impl FromStr for ComposioToolkit {
    type Err = UnknownToolkit;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "gmail" => Ok(Self::Gmail),
            "googlecalendar" => Ok(Self::GoogleCalendar),
            "outlook" => Ok(Self::Outlook),
            other => Err(UnknownToolkit(other.to_owned())),
        }
    }
}
