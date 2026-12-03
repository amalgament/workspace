//! Limits on the connected-app calls imports make (owner decision
//! 2026-11-10). Imports are free and the limits are internal: sized well
//! above real use, they stop runaway work (an agent re-running imports, a
//! loop of page imports, throwaway accounts), and each one that trips is
//! recorded for us ([`LimitKind`]) rather than shown as a price.
//!
//! Basis: what Composio charges us per call, priced by app
//! ([`call_price_micros`]), so every limit is in dollars and an expensive app
//! reaches it in fewer calls. Prices are assumed at the per-app pricing until
//! our account is proven otherwise (review, 2026-11-10).
//!
//! A run without a saved cursor reads from the start each time, so a daily
//! call cap would stop a large source at the same point every day and it
//! would never finish. Instead a run may spend enough for a real full import,
//! and the number of runs per app per day is what is capped.
//!
//! An organization that has never bought credits imports up to a free
//! allowance over its lifetime ([`FREE_IMPORT_MICROS`]); after that, buying
//! any credits lets its imports go on.

use super::ImportSource;

#[cfg(test)]
mod test;

/// Millionths of a US dollar.
pub const MICROS_PER_DOLLAR: u64 = 1_000_000;

/// The most import runs one person may start per app per UTC day, one-click
/// or reviewed. A later run adds only what is new, so a legitimate import
/// rarely needs more than one.
pub const RUN_STARTS_PER_DAY: u64 = 3;

// The ceilings: high enough that real use never meets them, low enough to
// stop runaway work (owner decision 2026-11-10). Change them here; `calls/test.rs` pins them so a change is
// deliberate.

/// The most one import run spends on connected-app calls: $10. That is about
/// 14,000 calls on most apps (the largest Notions, about 25,000 calls, reach
/// "contact us"), 4,500 on HubSpot, Jira or Trello, and 980 on Salesforce or
/// QuickBooks (about 196,000 Salesforce records at 200 a call).
pub const RUN_MICROS: u64 = 10 * MICROS_PER_DOLLAR;

/// The most one person's imports from one app spend outside a run per UTC
/// day: single page imports and connection checks. $0.50.
pub const OUTSIDE_RUN_MICROS_PER_DAY: u64 = 500_000;

/// The most all of one organization's imports spend per UTC day, across every
/// app and person (the team; the person when they have no team): per-person
/// limits alone grow with apps and teammates. $10, one full run.
pub const ORG_MICROS_PER_DAY: u64 = 10 * MICROS_PER_DOLLAR;

/// What an organization that has never bought credits may spend over its
/// lifetime: a first move-in, then the buy-credits pause. $5: about 7,000
/// calls on most apps, 2,270 on HubSpot, 490 on Salesforce.
pub const FREE_IMPORT_MICROS: u64 = 5 * MICROS_PER_DOLLAR;

/// What all imports across every organization spend in a UTC day past which
/// we are emailed: $100 (owner decision, 2026-11-10). A tripwire only, never a stop:
/// nothing stops imports on total traffic across organizations; only the
/// per-run, per-organization-day and free-lifetime limits stop anything. It catches what
/// per-organization limits cannot, such as many throwaway accounts, or prices
/// drifting above this table.
pub const ALL_ORGS_MICROS_PER_DAY: u64 = 100 * MICROS_PER_DOLLAR;

/// Composio's per-call prices, by toolkit slug, in micro-dollars: the app's
/// managed-app price plus "Proxy execute" (+$0.0002), which every import call
/// is. The month's 20K free managed-app calls are account-wide, so they are
/// not counted.
///
/// Source: <https://composio.dev/pricing.md>, read 2026-11-10 ("Tool call
/// rates by app", for signups on or after 2026-11-03; which pricing our
/// account is on is unconfirmed, so the per-app prices are assumed). Re-read
/// it monthly; the all-organizations tripwire catches drift.
///
/// $0.01 a call: Salesforce, YouTube, Reddit, Google Ads, QuickBooks,
/// LinkedIn, Zoho Books, Gong, Zoho Inventory, Google Photos, Zoho Invoice,
/// Moneybird, Blackbaud. $0.002 a call: Gmail, Google Calendar, Google Super,
/// Microsoft Teams, Google Drive, HubSpot, Slack, Google Sheets, Jira,
/// Trello, Discord Bot, TikTok Ads, Confluence, Stack Exchange. $0.0005 a
/// call: all other Composio-managed apps; our own import sources on neither
/// list are listed at that price. A slug not in this table (a new source, or
/// a mapped import from an app not listed) is priced at the highest tier
/// ([`UNLISTED_PRICE_MICROS`]), so a misspelled or new expensive app is never
/// undercounted.
pub const CALL_PRICES_MICROS: &[(&str, u64)] = &[
    // $0.01 + $0.0002
    ("salesforce", 10_200),
    ("youtube", 10_200),
    ("reddit", 10_200),
    ("googleads", 10_200),
    ("quickbooks", 10_200),
    ("linkedin", 10_200),
    ("zoho_books", 10_200),
    ("gong", 10_200),
    ("zoho_inventory", 10_200),
    ("googlephotos", 10_200),
    ("zoho_invoice", 10_200),
    ("moneybird", 10_200),
    ("blackbaud", 10_200),
    // $0.002 + $0.0002
    ("gmail", 2_200),
    ("googlecalendar", 2_200),
    ("googlesuper", 2_200),
    ("microsoft_teams", 2_200),
    ("googledrive", 2_200),
    ("hubspot", 2_200),
    ("slack", 2_200),
    ("slack_v2", 2_200),
    ("googlesheets", 2_200),
    ("jira", 2_200),
    ("trello", 2_200),
    ("discordbot", 2_200),
    ("tiktok_ads", 2_200),
    ("confluence", 2_200),
    ("stackexchange", 2_200),
    // $0.0005 + $0.0002: our own import sources on neither list.
    ("asana", 700),
    ("attio", 700),
    ("clickup", 700),
    ("close", 700),
    ("github", 700),
    ("gohighlevel", 700),
    // GoHighLevel's Composio toolkit, as a mapped import names it.
    ("highlevel_mcp", 700),
    ("linear", 700),
    ("monday", 700),
    ("notion", 700),
    ("outlook", 700),
    ("pipedrive", 700),
    ("todoist", 700),
];

/// The price at and above which a call is to an app in Composio's most
/// expensive tier: outside actions on those apps cost more and are never
/// free (owner decision 2026-11-10).
pub const PREMIUM_PRICE_MICROS: u64 = 10_200;

/// The price of a call to a toolkit not in [`CALL_PRICES_MICROS`]: the
/// highest tier.
pub const UNLISTED_PRICE_MICROS: u64 = 10_200;

/// What one call to `toolkit` (a Composio toolkit slug) costs us, in
/// micro-dollars.
pub fn call_price_micros(toolkit: &str) -> u64 {
    CALL_PRICES_MICROS
        .iter()
        .find(|(slug, _)| *slug == toolkit)
        .map_or(UNLISTED_PRICE_MICROS, |(_, price)| *price)
}

/// What one call by `source`'s importer costs us, in micro-dollars.
pub fn source_price_micros(source: ImportSource) -> u64 {
    call_price_micros(source.as_ref())
}

/// The Composio-managed app calls our plan includes each month (Pro: up to
/// 20,000 of its 100,000 tool calls may use Composio-managed apps; Composio's
/// dashboard tooltip, read by the owner 2026-11-10). Imports, inbox polling and
/// outside actions all share them; we are emailed at 50% and 80% of a UTC
/// calendar month.
pub const MANAGED_CALLS_PER_MONTH: u64 = 20_000;

/// The limits a call is counted against, all in micro-dollars.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallLimits {
    /// What this call costs.
    pub price: u64,
    /// Spend per run ([`RUN_MICROS`]).
    pub run_ceiling: u64,
    /// Spend outside runs per person, app and day
    /// ([`OUTSIDE_RUN_MICROS_PER_DAY`]).
    pub outside_runs_per_day: u64,
    /// Spend per organization and day ([`ORG_MICROS_PER_DAY`]).
    pub org_per_day: u64,
    /// The organization's lifetime free spend ([`FREE_IMPORT_MICROS`]),
    /// unless it is known to have bought credits or is outside the platform.
    /// The ledger also lifts it for an organization it saw purchase before.
    pub free: Option<u64>,
    /// The platform just said the organization bought credits: the ledger
    /// remembers it, since a purchase never reverts.
    pub purchased: bool,
}

impl CallLimits {
    /// The limits for a call by `source`'s importer, for an organization in
    /// `purchase` standing.
    pub fn for_call(source: ImportSource, purchase: Purchase) -> Self {
        Self::for_toolkit(source.as_ref(), purchase)
    }

    /// The limits for a call to `toolkit` (a Composio toolkit slug), for an
    /// organization in `purchase` standing.
    pub fn for_toolkit(toolkit: &str, purchase: Purchase) -> Self {
        Self {
            price: call_price_micros(toolkit),
            run_ceiling: RUN_MICROS,
            outside_runs_per_day: OUTSIDE_RUN_MICROS_PER_DAY,
            org_per_day: ORG_MICROS_PER_DAY,
            free: match purchase {
                Purchase::NotPurchased | Purchase::Unknown => Some(FREE_IMPORT_MICROS),
                Purchase::Purchased | Purchase::NotLinked => None,
            },
            purchased: purchase == Purchase::Purchased,
        }
    }
}

/// Whether a person's organization has bought credits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purchase {
    /// It has: no free allowance applies.
    Purchased,
    /// It never has (promotions do not count): the free allowance applies,
    /// unless the ledger saw it purchase before.
    NotPurchased,
    /// The platform could not be asked: as [`Purchase::NotPurchased`], so a
    /// purchase seen before still counts.
    Unknown,
    /// The person is outside the platform (a deployment without credits): no
    /// free allowance applies.
    NotLinked,
}

/// Told when a person has used today's runs for an app.
pub const STARTS_USED: &str = "This app has been imported several times today. Imports pick up only what is new, so try again tomorrow.";

/// Told when spend outside a run reaches [`OUTSIDE_RUN_MICROS_PER_DAY`].
pub const OUTSIDE_RUN_CALLS_USED: &str =
    "Imports from this app reached today's limit. Try again tomorrow.";

/// Told when an organization's imports reach [`ORG_MICROS_PER_DAY`].
pub const ORG_CALLS_USED: &str = "Your workspace's imports reached today's limit, so this one stopped. What was imported is kept. Contact us and we will finish it for you.";

/// The run's error when it reaches [`RUN_MICROS`].
pub const CALL_CEILING_REACHED: &str = "This import is larger than we run automatically, so it stopped. What was imported is kept. Contact us and we will finish it for you.";

/// Told when an organization that never bought credits used its free
/// allowance ([`FREE_IMPORT_MICROS`]).
pub const FREE_IMPORTS_USED: &str = "This workspace has used its free imports. Buy credits at https://account.amalgament.com/billing to keep importing: what was imported is kept, and running the import again brings in the rest.";

/// How a capped run start went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStart {
    /// The run started, and it counts toward today's starts.
    Started,
    /// A run for this source is already going.
    Busy,
    /// Today's starts for this app are used.
    StartsUsed,
}

/// The counter's answer for one connected-app call by an import.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportCall {
    /// Make the call; it was counted.
    Allowed,
    /// The run reached its ceiling: do not make the call.
    CeilingReached,
    /// Calls outside a run reached today's cap: do not make the call.
    DailyCapReached,
    /// The organization's calls reached today's ceiling: do not make it.
    OrgCapReached,
    /// The organization never bought credits and used its free allowance.
    FreeAllowanceUsed,
}

impl ImportCall {
    /// The internal limit this refusal tripped, recorded for us; `None` when
    /// allowed, or for the free allowance, which the person is told about.
    pub fn tripped(self) -> Option<LimitKind> {
        match self {
            Self::Allowed | Self::FreeAllowanceUsed => None,
            Self::CeilingReached => Some(LimitKind::RunCeiling),
            Self::DailyCapReached => Some(LimitKind::OutsideRuns),
            Self::OrgCapReached => Some(LimitKind::OrgDay),
        }
    }
}

/// An internal limit, as recorded when it trips (`import_limit_trips`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::AsRefStr)]
#[strum(serialize_all = "snake_case")]
pub enum LimitKind {
    /// A person used today's starts for an app.
    Starts,
    /// A run reached its call ceiling.
    RunCeiling,
    /// A person's calls outside runs reached today's cap for an app.
    OutsideRuns,
    /// An organization reached its calls for the day.
    OrgDay,
    /// All organizations together passed [`ALL_ORGS_MICROS_PER_DAY`].
    AllOrgsDay,
    /// This month's Composio-managed app calls passed half of
    /// [`MANAGED_CALLS_PER_MONTH`].
    #[strum(serialize = "managed_calls_50")]
    ManagedCalls50,
    /// This month's Composio-managed app calls passed 80% of
    /// [`MANAGED_CALLS_PER_MONTH`].
    #[strum(serialize = "managed_calls_80")]
    ManagedCalls80,
}

/// A tripped internal limit waiting to be sent to us.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimitTrip {
    /// The UTC day it tripped on (the month's first day for the monthly
    /// managed-call levels).
    pub day: chrono::NaiveDate,
    /// Which limit.
    pub kind: LimitKind,
    /// Who tripped it, and from which account and app; absent for
    /// [`LimitKind::AllOrgsDay`].
    pub by: Option<TripBy>,
    /// The calls to report: all organizations' that day for
    /// [`LimitKind::AllOrgsDay`], the month's managed calls for the levels.
    pub calls: Option<u64>,
}

/// Who tripped a limit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TripBy {
    /// The person whose import tripped it.
    pub user: String,
    /// Their team, or the person when they have no team.
    pub account: String,
    /// The app.
    pub source: ImportSource,
}

/// How sending one tripped limit to us went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertOutcome {
    /// It reached the platform: emailed, or deliberately not (already sent
    /// today, mail off, no platform organization).
    Delivered,
    /// Refused as it stands: sending it again cannot help.
    Rejected,
    /// Not reached (an outage): send it again on a later sweep.
    Retry,
}
