//! Which contact, if any, an incoming person is, from what matched.

use uuid::Uuid;

use super::models::{Identity, IdentityKind};
use super::ports::MatchedIdentity;

/// What the matches decide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Nobody matches.
    NoMatch,
    /// This contact, for certain.
    Contact(Uuid),
    /// Not certain: the reason, and the contacts it might be.
    Uncertain(&'static str, Vec<Uuid>),
    /// It matches a contact the person may not see.
    Hidden,
}

/// Why a match by outside id or email was left for a person: it is that
/// contact, and the call brings a phone or an email they do not hold.
pub const NEW_ADDRESS: &str = "new_phone_or_email_for_contact";

impl Decision {
    /// The one contact the identifiers name: found for certain, or found
    /// and left for a person only because the call brings a new address.
    pub fn named(&self) -> Option<Uuid> {
        match self {
            Decision::Contact(contact) => Some(*contact),
            Decision::Uncertain(NEW_ADDRESS, contacts) => contacts.first().copied(),
            Decision::NoMatch | Decision::Uncertain(..) | Decision::Hidden => None,
        }
    }
}

fn contacts(matches: &[MatchedIdentity], kind: IdentityKind) -> Vec<Uuid> {
    let mut ids: Vec<Uuid> = matches
        .iter()
        .filter(|matched| matched.identity.kind == kind)
        .map(|matched| matched.contact_id)
        .collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// Decide from `matches`, strongest identifier first: an outside id, then an
/// email, then a phone. Uncertain, so left for a person:
///
/// - several contacts on the deciding identifier, or a weaker identifier
///   that points only at someone else;
/// - a phone alone when the call also brings an email: whoever knows a
///   number must not be able to put their email on its contact;
/// - a contact found by outside id or email when the call brings a phone or
///   an email that contact does not hold yet: a feed never adds a way to
///   reach someone on its own word.
pub fn decide(
    matches: &[MatchedIdentity],
    incoming: &[Identity],
    include_hidden: bool,
) -> Decision {
    if !include_hidden && matches.iter().any(|matched| matched.hidden) {
        return Decision::Hidden;
    }
    let mut everyone: Vec<Uuid> = matches.iter().map(|matched| matched.contact_id).collect();
    everyone.sort_unstable();
    everyone.dedup();
    let external = contacts(matches, IdentityKind::External);
    let email = contacts(matches, IdentityKind::Email);
    let phone = contacts(matches, IdentityKind::Phone);
    let brings_email = incoming
        .iter()
        .any(|identity| identity.kind == IdentityKind::Email);

    let strongest = [&external, &email]
        .into_iter()
        .find(|tier| !tier.is_empty());
    let Some(strongest) = strongest else {
        return match phone.as_slice() {
            [] => Decision::NoMatch,
            [_] if brings_email => {
                Decision::Uncertain("phone_matches_contact_with_other_email", everyone)
            }
            [contact] => Decision::Contact(*contact),
            _ => Decision::Uncertain("phone_shared_by_several_contacts", everyone),
        };
    };
    let [contact] = strongest.as_slice() else {
        return Decision::Uncertain("several_contacts_match", everyone);
    };
    let agrees = |tier: &[Uuid]| tier.is_empty() || tier.contains(contact);
    // An email naming someone else is a disagreement even when it names
    // several; a shared phone agrees as long as this contact holds it too.
    if (!email.is_empty() && email.as_slice() != [*contact]) || !agrees(&phone) {
        return Decision::Uncertain("identifiers_match_different_contacts", everyone);
    }
    let held = |identity: &Identity| {
        matches.iter().any(|matched| {
            matched.contact_id == *contact
                && matched.identity.kind == identity.kind
                && matched.identity.value == identity.value
        })
    };
    if incoming
        .iter()
        .any(|identity| identity.kind != IdentityKind::External && !held(identity))
    {
        return Decision::Uncertain(NEW_ADDRESS, vec![*contact]);
    }
    Decision::Contact(*contact)
}
