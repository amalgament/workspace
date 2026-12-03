//! Anything that leaves the workspace needs the person's own approval
//! (owner decision, 2026-11-25).
//!
//! A call that reaches people or systems outside the workspace waits for a
//! card in every turn, the owner's own included, whatever their Ask first
//! choice: sending email, calendar invitations that reach other people,
//! invitations to join the workspace, writes to a connected app or a custom
//! MCP server, and publishing. Internal work (databases, documents, tasks,
//! CRM records inside the workspace) is not decided here and stays free in
//! the owner's own turn.
//!
//! Text the model writes never counts as approval: only the person's click on
//! the card does (the approval route refuses every program), and no standing
//! approval ever covers an outward call, so each one gets its own card with
//! its exact arguments. The rule is keyed on the server, the tool and its
//! arguments here, on the server side, so a prompt injected into something
//! the agent read cannot talk its way past it.

use serde_json::Value;

use super::{MACRO_SERVER_SLUG, known_read};

/// Macro tools that always reach outside the workspace when they run.
pub const MACRO_OUTWARD_TOOLS: &[&str] = &[
    // Sends an email at once (no composer or review card).
    "SendConfirmedEmail",
    // Creates an event at once; its guests are invited.
    "CreateConfirmedCalendarEvent",
    // Writes the change to the calendar provider at once; guests are told.
    "UpdateCalendarEvent",
    // Emails an invitation to join the workspace.
    "InviteTeamMember",
    "InviteOutsideTeamMember",
    // Runs a connected app's action that sends, posts, creates or pays.
    "CallConnection",
    // Puts an app at a link for people outside the workspace.
    "PublishApp",
    // Writes a DNS record at the customer's own provider, changing their
    // live domain (crates/customer_domains, on feat/domains-dns until the
    // release merge).
    "AddDomainRecords",
    // Reach the open web: whatever the URL or query carries leaves the
    // workspace, and text the agent read can put workspace data there
    // (owner decision, 2026-11-25: every call in an agent turn gets a card;
    // no exception for a URL the person typed, which the gate cannot see).
    "WebFetch",
    "WebSearch",
];

/// The Macro tools that reach the open web and use nobody's access, so the
/// in-app gate would otherwise run them without a look.
pub const WEB_TOOLS: &[&str] = &["WebFetch", "WebSearch"];

/// The Macro tool that calls one of the team's custom connections (an
/// outside app's own API, under the login stored on it); outward unless it
/// only reads.
pub const CALL_CUSTOM_CONNECTION: &str = "CallCustomConnection";

/// Whether a `CallCustomConnection` call only reads: its method is GET or
/// HEAD, or left out (GET). Any other method, or one that is not text,
/// changes something at the outside app.
#[must_use]
pub fn custom_call_reads(arguments: &Value) -> bool {
    match arguments.get("method") {
        None | Some(Value::Null) => true,
        Some(Value::String(method)) => {
            method.eq_ignore_ascii_case("GET") || method.eq_ignore_ascii_case("HEAD")
        }
        Some(_) => false,
    }
}

/// The Macro tool that drafts an event; outward only when it invites guests.
const CREATE_CALENDAR_EVENT: &str = "CreateCalendarEvent";

/// The Macro tool that changes a booking; every change but recording
/// attendance notifies the attendees.
const CHANGE_BOOKING: &str = "ChangeBooking";

/// The Macro tool that changes who may open an item; outward when it opens
/// the item's link to anyone.
const UPDATE_SHARING: &str = "UpdateSharing";

/// The Macro tool that opens a form; outward when anyone may answer it.
const SET_FORM_ACCESS: &str = "SetFormAccess";

/// Whether calling `tool` on `server_slug` with `arguments` reaches outside
/// the workspace, and so always waits for the person's own card and is never
/// covered by a standing approval.
///
/// A connected app's tool is outward unless it is one we know only reads
/// ([`known_read`], an exact allowlist; never the app's own hints): every
/// write to an app is a write to somebody else's system. A custom MCP
/// server's tool (the person's own server, or one a teammate shared) is
/// always outward: its names and hints are whatever the server says, and
/// nothing of ours proves one only reads.
#[must_use]
pub fn sends_outward(server_slug: &str, tool: &str, arguments: &Value) -> bool {
    if custom_server(server_slug) {
        return true;
    }
    if server_slug != MACRO_SERVER_SLUG {
        return !known_read(server_slug, tool, None);
    }
    match tool {
        CREATE_CALENDAR_EVENT => arguments
            .get("attendees")
            .and_then(Value::as_array)
            .is_some_and(|attendees| !attendees.is_empty()),
        CHANGE_BOOKING => {
            arguments
                .get("change")
                .and_then(|change| change.get("action"))
                .and_then(Value::as_str)
                != Some("attendance")
        }
        UPDATE_SHARING => arguments.get("linkScope").and_then(Value::as_str) == Some("public"),
        SET_FORM_ACCESS => names_public_audience(arguments),
        // A change through a custom connection writes to somebody else's
        // system under the team's stored login: a card every time.
        CALL_CUSTOM_CONNECTION => !custom_call_reads(arguments),
        _ => MACRO_OUTWARD_TOOLS.contains(&tool),
    }
}

/// The approval record's slug prefix for a custom MCP server
/// (`custom-<key>`).
const CUSTOM_SERVER_PREFIX: &str = "custom-";

/// Whether `server_slug` names a custom MCP server rather than a connected
/// app or Macro's own server.
#[must_use]
pub fn custom_server(server_slug: &str) -> bool {
    server_slug.starts_with(CUSTOM_SERVER_PREFIX)
}

/// Whether any `audience` in `value` is `public`, at any depth.
fn names_public_audience(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.iter().any(|(key, inner)| {
            (key == "audience"
                && inner
                    .as_str()
                    .is_some_and(|audience| audience.eq_ignore_ascii_case("public")))
                || names_public_audience(inner)
        }),
        Value::Array(items) => items.iter().any(names_public_audience),
        _ => false,
    }
}
