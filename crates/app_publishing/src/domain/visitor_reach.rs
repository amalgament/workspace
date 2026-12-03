//! What a published app's code reaches for that visitors can't have, so the
//! owner hears it before a visitor meets it. The published runtime answers
//! only `runQuery` (for the queries the owner chose), `addRow` (to the chosen
//! tables), `toast` and `me` (always `null`); it defines every other method
//! the workspace frame offers, and each rejects with an Error whose `code` is
//! `"not_available"`, never "is not a function". The scan is a plain text search of the
//! app's script, so a name in a comment counts too: it only warns, it never
//! grants or refuses anything.
//!
//! A named action counts when the script names it as a string, as in
//! `runAction('sendMessage', ...)`, and visitors can't run it
//! (`visitor_actions`).
//!
//! The web Publish card runs the same scan
//! (`apps/web/src/features/block-app/core/publication.ts`, `visitorGaps`);
//! change both together.

mod sites;
#[cfg(test)]
mod test;

use serde::{Deserialize, Serialize};
use workspace_apps::domain::models::{AppAction, NamedQuery};

use super::policy::PublicationPolicy;
use super::visitor_actions::{ActionRefusal, visitor_action};

/// A `workspace` call the published runtime does not answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum UnavailableCall {
    /// `workspace.readRows`: a SQL read, which a visitor could steer.
    ReadRows,
    /// `workspace.updateRow`.
    UpdateRow,
    /// `workspace.listTasks`.
    ListTasks,
    /// `workspace.createTask`.
    CreateTask,
    /// `workspace.listContacts`.
    ListContacts,
    /// `workspace.listCompanies`.
    ListCompanies,
    /// `workspace.showFile`.
    ShowFile,
    /// `workspace.download`.
    Download,
    /// `workspace.print`.
    Print,
    /// `workspace.createDocument`.
    CreateDocument,
    /// `workspace.copyText`.
    CopyText,
}

const UNAVAILABLE: [UnavailableCall; 11] = [
    UnavailableCall::ReadRows,
    UnavailableCall::UpdateRow,
    UnavailableCall::ListTasks,
    UnavailableCall::CreateTask,
    UnavailableCall::ListContacts,
    UnavailableCall::ListCompanies,
    UnavailableCall::ShowFile,
    UnavailableCall::Download,
    UnavailableCall::Print,
    UnavailableCall::CreateDocument,
    UnavailableCall::CopyText,
];

impl UnavailableCall {
    /// The method's name on `workspace`.
    pub fn method(self) -> &'static str {
        match self {
            Self::ReadRows => "readRows",
            Self::UpdateRow => "updateRow",
            Self::ListTasks => "listTasks",
            Self::CreateTask => "createTask",
            Self::ListContacts => "listContacts",
            Self::ListCompanies => "listCompanies",
            Self::ShowFile => "showFile",
            Self::Download => "download",
            Self::Print => "print",
            Self::CreateDocument => "createDocument",
            Self::CopyText => "copyText",
        }
    }
}

/// What visitors of a publication won't get from its pinned code.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct VisitorGaps {
    /// Calls the code makes that reject for visitors.
    pub calls: Vec<UnavailableCall>,
    /// The app's named queries the code runs that the owner did not choose,
    /// so they are refused for visitors.
    pub queries_not_chosen: Vec<String>,
    /// The app's named actions the code runs that visitors can't, each with
    /// why: `runAction` answers them with code `not_available`.
    pub actions_not_available: Vec<ActionGap>,
    /// Where each of the above is used, for the owner's notice: one entry
    /// per call, action or query, in the order above.
    pub uses: Vec<GapUse>,
}

/// One thing visitors won't get, and where the script uses it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct GapUse {
    /// The call as the script makes it, such as `workspace.readRows` or
    /// `workspace.runAction('sendMessage')`.
    pub call: String,
    /// The handlers and named functions it is in, such as "the submit
    /// handler on form"; empty when the scan can't tell.
    pub sites: Vec<String>,
}

/// One of the app's named actions visitors can't run, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "inbound", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ActionGap {
    /// The action's name, as `runAction` names it.
    pub name: String,
    /// Why visitors can't run it.
    pub refusal: ActionRefusal,
}

impl VisitorGaps {
    /// Whether visitors get everything the code reaches for.
    pub fn is_empty(&self) -> bool {
        self.calls.is_empty()
            && self.queries_not_chosen.is_empty()
            && self.actions_not_available.is_empty()
    }
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '$'
}

/// Where `js` has `word` as a whole identifier, as in `workspace.readRows(`.
fn word_offsets<'a>(js: &'a str, word: &'a str) -> impl Iterator<Item = usize> + 'a {
    js.match_indices(word).map(|(at, _)| at).filter(move |&at| {
        let before = js[..at].chars().next_back();
        let after = js[at + word.len()..].chars().next();
        !before.is_some_and(is_name_char) && !after.is_some_and(is_name_char)
    })
}

/// Whether `js` has `word` as a whole identifier.
fn has_word(js: &str, word: &str) -> bool {
    word_offsets(js, word).next().is_some()
}

/// Where `js` names `text` as a string, as in `runQuery('listings')`.
fn string_offsets(js: &str, text: &str) -> Vec<usize> {
    let mut offsets: Vec<usize> = ['\'', '"', '`']
        .iter()
        .flat_map(|quote| {
            js.match_indices(&format!("{quote}{text}{quote}"))
                .map(|(at, _)| at)
                .collect::<Vec<_>>()
        })
        .collect();
    offsets.sort_unstable();
    offsets
}

/// Whether `js` names `text` as a string.
fn has_string(js: &str, text: &str) -> bool {
    !string_offsets(js, text).is_empty()
}

/// The gaps between what `js` reaches for and what visitors of `policy` are
/// given, for an app with `named` queries and `actions`.
pub fn visitor_gaps(
    js: &str,
    named: &[NamedQuery],
    actions: &[AppAction],
    policy: &PublicationPolicy,
) -> VisitorGaps {
    let chosen = &policy.queries;
    let calls: Vec<UnavailableCall> = UNAVAILABLE
        .into_iter()
        .filter(|call| has_word(js, call.method()))
        .collect();

    let queries_not_chosen: Vec<String> = named
        .iter()
        .map(|query| query.name.clone())
        .filter(|name| !chosen.contains(name) && has_string(js, name))
        .collect();

    let actions_not_available: Vec<ActionGap> = actions
        .iter()
        .filter(|action| has_string(js, &action.name))
        .filter_map(|action| {
            visitor_action(actions, policy, &action.name)
                .err()
                .map(|refusal| ActionGap {
                    name: action.name.clone(),
                    refusal,
                })
        })
        .collect();

    let mut uses = Vec::new();
    for call in &calls {
        uses.push(GapUse {
            call: format!("workspace.{}", call.method()),
            sites: sites::sites_of(js, word_offsets(js, call.method())),
        });
    }
    for gap in &actions_not_available {
        uses.push(GapUse {
            call: format!("workspace.runAction('{}')", gap.name),
            sites: sites::sites_of(js, string_offsets(js, &gap.name)),
        });
    }
    for query in &queries_not_chosen {
        uses.push(GapUse {
            call: format!("workspace.runQuery('{query}')"),
            sites: sites::sites_of(js, string_offsets(js, query)),
        });
    }

    VisitorGaps {
        calls,
        queries_not_chosen,
        actions_not_available,
        uses,
    }
}
