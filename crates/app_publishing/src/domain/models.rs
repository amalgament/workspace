//! Publications, their visitors, and what each use case takes and answers.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use macro_user_id::user_id::MacroUserIdStr;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use workspace_apps::domain::models::{AppPage, AppSource};

use super::policy::{Audience, InsertGrant, PublicationPolicy, PublishError, Refusal};
use super::visitor_reach::VisitorGaps;

/// Characters in a publication's link name.
pub const SLUG_LEN: usize = 12;
/// The alphabet of a link name: lowercase base32.
pub const SLUG_ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
/// Longest email address accepted.
pub const MAX_EMAIL_CHARS: usize = 254;
/// How long a sign-in code works, in minutes.
pub const CODE_MINUTES: i64 = 10;
/// Most tries one sign-in code allows.
pub const MAX_CODE_TRIES: i32 = 5;
/// How long a visitor stays signed in, in hours.
pub const VISITOR_HOURS: i64 = 12;

/// A published app: one version, pinned, holding only what its owner
/// approved. A later version of the app changes nothing here until the
/// owner publishes again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Publication {
    /// The publication's id.
    pub id: Uuid,
    /// The app.
    pub app_id: Uuid,
    /// The link name.
    pub slug: String,
    /// The pinned version.
    pub version: i32,
    /// The app's owner, who published it.
    pub owner_id: MacroUserIdStr<'static>,
    /// The app's team, when it has one.
    pub team_id: Option<Uuid>,
    /// What visitors may do.
    pub policy: PublicationPolicy,
    /// Who may sign in, for an invite publication: lowercased addresses.
    pub invites: BTreeSet<String>,
    /// When it was last published.
    pub published_at: DateTime<Utc>,
    /// Whether it is its business's site, served at the root of the
    /// business's hostnames (`https://example.com/contact`) as well as under
    /// its link. A business has at most one.
    pub home: bool,
    /// Whether search engines may index its pages.
    pub indexed: bool,
}

/// The identity a publication's visitor calls run under. It is not a
/// person: it reaches only what the policy holds, and only while the owner
/// still has that access themselves, so it can never reach more than the
/// owner can and never more than the owner approved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Principal {
    /// The publication.
    pub publication_id: Uuid,
    /// The app.
    pub app_id: Uuid,
    /// Whose access bounds it.
    pub owner_id: MacroUserIdStr<'static>,
    /// The app's team.
    pub team_id: Option<Uuid>,
}

impl Principal {
    /// The principal of a publication.
    pub fn of(publication: &Publication) -> Self {
        Self {
            publication_id: publication.id,
            app_id: publication.app_id,
            owner_id: publication.owner_id.clone(),
            team_id: publication.team_id,
        }
    }
}

/// What the owner asks to publish, from the Publish card or the AI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "ai_tools", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct PublishApp {
    /// Who may open it. Only `public` is accepted: published apps are
    /// public only, and `invite` is refused.
    pub audience: Audience,
    /// The app's named queries visitors may run.
    #[serde(default)]
    pub queries: BTreeSet<String>,
    /// The tables visitors may add rows to, and the column ids they may fill.
    #[serde(default)]
    pub inserts: Vec<InsertGrant>,
    /// Must be empty: a public app takes no invites.
    #[serde(default)]
    pub invites: Vec<String>,
    /// Make it the business's site: served at the root of its hostnames
    /// (`https://example.com/` and each page path), in place of any other.
    #[serde(default)]
    pub home: bool,
    /// Let search engines index it. Absent, on for the business's site and
    /// off for anything else, such as an internal tool under its link.
    #[serde(default)]
    pub indexed: Option<bool>,
}

/// A version someone other than the owner saved, for the owner's notice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct VersionAuthor {
    /// The version.
    pub version: i32,
    /// Who saved it, by first and last name; `None` when they have no name,
    /// which reads as "a teammate". Never an email.
    pub name: Option<String>,
}

/// A publication as its owner sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PublicationView {
    /// The link visitors open, on the business's primary hostname; empty
    /// when the business has no live domain now.
    pub url: String,
    /// The link name.
    pub slug: String,
    /// The pinned version.
    pub version: i32,
    /// Who may open it.
    pub audience: Audience,
    /// The named queries visitors may run.
    pub queries: BTreeSet<String>,
    /// The tables visitors may add rows to.
    pub inserts: Vec<InsertGrant>,
    /// Who may sign in, for an invite publication.
    pub invites: BTreeSet<String>,
    /// Whether it is the business's site, served at the root of its
    /// hostnames; `url` is then the root.
    pub home: bool,
    /// Whether search engines may index its pages.
    pub indexed: bool,
    /// What the pinned code reaches for that visitors won't get.
    pub visitor_gaps: VisitorGaps,
    /// Versions someone other than the owner saved since the last publish,
    /// oldest first: on publish, those the publish put live; on a read, those
    /// after the live version that publishing again would put live. A
    /// notice, never a block.
    pub changed_by: Vec<VersionAuthor>,
    /// When it was last published.
    pub published_at: DateTime<Utc>,
}

/// The path every link starts with, after the business's hostname.
pub const LINK_PATH: &str = "/a/";

/// The request facts every visitor call carries from the runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisitorContext {
    /// The hostname the visitor opened; it must be one of the business's.
    pub host: String,
    /// The visitor's address, as Cloudflare saw it.
    pub ip: String,
    /// The visitor's sign-in token, for an invite publication.
    pub visitor: Option<String>,
}

/// A published page: the pinned version's code and what it may call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublishedPage {
    /// The app's name.
    pub name: String,
    /// Who may open it.
    pub audience: Audience,
    /// The code.
    pub source: AppSource,
    /// The named queries it may run.
    pub queries: Vec<String>,
    /// The tables it may add rows to.
    pub inserts: Vec<InsertGrant>,
    /// The app's named actions visitors may run: each only adds a row to a
    /// table and columns `inserts` grants (`visitor_actions`).
    pub actions: Vec<String>,
    /// The pages of a site, with their titles, from the pinned version's
    /// manifest; the runtime gives each its own address.
    pub pages: Vec<AppPage>,
    /// The hosts its `<img>` may load from over https, exactly as the pinned
    /// version's manifest declares them (checked again here); the runtime
    /// adds them to the frame's `img-src`.
    pub image_hosts: Vec<String>,
}

/// What the runtime needs to serve one address of a published site before
/// any script runs: which publication, and the page's own title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SitePage {
    /// The publication's link name; the page's calls go to it.
    pub slug: String,
    /// The page's path, as the app names it (`/`, `/contact`).
    pub path: String,
    /// The page's title: the page's own, else the app's name.
    pub title: String,
    /// The page's description for search results; empty when it has none.
    pub description: String,
    /// Whether search engines may index this page: the owner let them, the
    /// app declares the page, and anyone may open it.
    pub indexed: bool,
    /// The page's one address search engines should use, on the business's
    /// primary hostname; empty when it has no live one.
    pub canonical: String,
    /// Every declared page's canonical address, for the site's sitemap;
    /// empty unless it is indexed.
    pub sitemap: Vec<String>,
    /// Whether the app declares this page; another path still opens the
    /// app, which shows what it does for it.
    pub known: bool,
}

/// A row a visitor's page adds.
#[derive(Debug, Clone, PartialEq)]
pub struct VisitorRow {
    /// The database.
    pub database_id: Uuid,
    /// The table.
    pub table_id: Uuid,
    /// The cells, by column id.
    pub cells: Vec<models_databases::CellWrite>,
    /// Whether the runtime checked a Turnstile challenge for this add.
    pub turnstile: bool,
}

/// The input a visitor's page passes to a named action.
#[derive(Debug, Clone, PartialEq)]
pub struct VisitorInput {
    /// The values, keyed by the action's input names.
    pub values: serde_json::Map<String, serde_json::Value>,
    /// Whether the runtime checked a Turnstile challenge for this call.
    pub turnstile: bool,
}

/// A signed-in visitor of an invite publication.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VisitorSession {
    /// The bearer token the visitor's page sends.
    pub visitor: String,
    /// When it stops working.
    pub expires_at: DateTime<Utc>,
}

/// A stored sign-in code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCode {
    /// SHA-256 of the code with its publication and address.
    pub code_hash: Vec<u8>,
    /// When it stops working.
    pub expires_at: DateTime<Utc>,
    /// Tries so far, counting this one.
    pub tries: i32,
}

/// A stored visitor session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredVisitor {
    /// The publication it signs in to.
    pub publication_id: Uuid,
    /// The visitor's address.
    pub email: String,
    /// When it stops working.
    pub expires_at: DateTime<Utc>,
}

/// A counter a visitor call is checked against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    /// Query runs of one publication.
    QueriesPerPublication,
    /// Query runs from one address.
    QueriesPerIp,
    /// Rows added to one publication, per minute.
    RowsPerPublication,
    /// Rows added from one address.
    RowsPerIp,
    /// Rows added to one publication, per day.
    RowsPerPublicationDaily,
    /// Codes sent to one address of one publication.
    CodesPerEmail,
    /// Codes asked for from one address.
    CodesPerIp,
}

impl Limit {
    /// The most calls one window allows, and the window in seconds.
    pub fn allowance(self) -> (u64, u64) {
        match self {
            Self::QueriesPerPublication => (600, 60),
            Self::QueriesPerIp => (60, 60),
            Self::RowsPerPublication => (30, 60),
            Self::RowsPerIp => (5, 60),
            Self::RowsPerPublicationDaily => (1_000, 86_400),
            Self::CodesPerEmail => (3, 600),
            Self::CodesPerIp => (20, 3_600),
        }
    }

    /// The counter's name in keys.
    pub fn name(self) -> &'static str {
        match self {
            Self::QueriesPerPublication => "pubapp-q-pub",
            Self::QueriesPerIp => "pubapp-q-ip",
            Self::RowsPerPublication => "pubapp-r-pub",
            Self::RowsPerIp => "pubapp-r-ip",
            Self::RowsPerPublicationDaily => "pubapp-r-day",
            Self::CodesPerEmail => "pubapp-c-email",
            Self::CodesPerIp => "pubapp-c-ip",
        }
    }
}

/// Why a publishing request was refused or failed.
#[derive(Debug, thiserror::Error)]
pub enum PublishingError {
    /// Publishing is switched off on this server.
    #[error("publishing apps isn't available yet")]
    Disabled,
    /// The app or its version does not exist.
    #[error("app not found")]
    NotFound,
    /// The app's business has no live domain to publish on.
    #[error("connect a domain in Settings, Domains before publishing")]
    NoDomain,
    /// The caller is not the app's owner.
    #[error("only the app's owner can publish it")]
    Forbidden,
    /// The owner neither wrote the app's current version nor allowed it.
    #[error("open the app and allow its latest changes before publishing")]
    NotApproved,
    /// The version cannot be published as asked.
    #[error(transparent)]
    Policy(#[from] PublishError),
    /// The request is malformed.
    #[error("{0}")]
    Invalid(String),
    /// No live publication has this link.
    #[error("this app is not published")]
    NotPublished,
    /// An invite publication needs a signed-in visitor.
    #[error("sign in to open this app")]
    SignIn,
    /// The publication does not allow this call.
    #[error(transparent)]
    Refused(#[from] Refusal),
    /// Visitors can't use this part of the app; the page catches it by its
    /// code and hides that part.
    #[error("visitors can't use this part of the app")]
    NotAvailable,
    /// The data layer refused, with a message safe to show.
    #[error("{0}")]
    Data(String),
    /// Too many calls.
    #[error("too many requests, try again in a minute")]
    SlowDown,
    /// Something else failed.
    #[error("publishing failed: {0:?}")]
    Internal(rootcause::Report),
}

/// An internal failure from any error.
pub fn internal<E: std::error::Error + Send + Sync + 'static>(error: E) -> PublishingError {
    PublishingError::Internal(rootcause::Report::new(error).into_dynamic())
}
