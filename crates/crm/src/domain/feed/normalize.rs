//! How incoming identifiers are read before anything is matched or stored.
//!
//! - Email: trimmed and lowercased ([`crate::domain::dnd::normalize_email`]).
//! - Phone: E.164. A number written with `+` (or `00`) keeps its country
//!   code. One without is read in the default region, which must be `US` or
//!   `CA`: ten digits, or eleven starting with 1, with an area code and an
//!   exchange that each start 2 to 9. Anything else is refused rather than
//!   guessed: letters, an extension, the wrong number of digits.
//! - Outside id: the source is a slug, the id is opaque text, trimmed.

use super::models::{
    ExternalId, FeedError, Identity, IdentityKind, MAX_EXTERNAL_ID_CHARS, MAX_EXTERNAL_IDS,
};
use crate::domain::dnd::normalize_email;

/// Longest outside system slug.
const MAX_SOURCE_CHARS: usize = 64;
/// Longest email address.
const MAX_EMAIL_CHARS: usize = 320;

/// `raw` as a stored email, or why not.
pub fn email(raw: &str) -> Result<String, FeedError> {
    let email = normalize_email(raw)
        .filter(|email| email.len() <= MAX_EMAIL_CHARS)
        .ok_or_else(|| FeedError::Invalid("email is not an email address".to_owned()))?;
    Ok(email)
}

/// `raw` as E.164, read in `region` when it has no country code.
pub fn phone(raw: &str, region: &str) -> Result<String, FeedError> {
    let refused = || {
        FeedError::Invalid(
            "phone is not a phone number this can read: give ten digits, or + and the country \
             code, with no extension"
                .to_owned(),
        )
    };
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    let number = ["tel:", "smsto:", "sms:"]
        .iter()
        .find_map(|scheme| lower.starts_with(scheme).then(|| &trimmed[scheme.len()..]))
        .unwrap_or(trimmed)
        .trim();
    if number.is_empty()
        || !number
            .chars()
            .all(|c| c.is_ascii_digit() || " +-.()".contains(c))
        || number.chars().skip(1).any(|c| c == '+')
    {
        return Err(refused());
    }
    let digits: String = number.chars().filter(char::is_ascii_digit).collect();
    let north_american = |national: &str| {
        let digit = |at: usize| national.as_bytes().get(at).copied().unwrap_or(b'0');
        national.len() == 10
            && (b'2'..=b'9').contains(&digit(0))
            && (b'2'..=b'9').contains(&digit(3))
    };
    let international = if number.starts_with('+') {
        digits
    } else if let Some(rest) = digits.strip_prefix("00") {
        rest.to_owned()
    } else {
        if !matches!(region.trim().to_ascii_uppercase().as_str(), "US" | "CA") {
            return Err(FeedError::Invalid(
                "a phone without a country code is only read for the US and Canada; write it \
                 with + and its country code"
                    .to_owned(),
            ));
        }
        match digits.len() {
            10 => format!("1{digits}"),
            11 if digits.starts_with('1') => digits,
            _ => return Err(refused()),
        }
    };
    let valid = match international.strip_prefix('1') {
        Some(national) => north_american(national),
        None => (8..=15).contains(&international.len()) && !international.starts_with('0'),
    };
    if !valid {
        return Err(refused());
    }
    Ok(format!("+{international}"))
}

/// The outside ids as identities: slug sources, opaque trimmed ids.
pub fn externals(ids: &[ExternalId]) -> Result<Vec<Identity>, FeedError> {
    if ids.len() > MAX_EXTERNAL_IDS {
        return Err(FeedError::Invalid(format!(
            "a contact carries at most {MAX_EXTERNAL_IDS} outside ids"
        )));
    }
    let mut identities = Vec::with_capacity(ids.len());
    for external in ids {
        let source = external.source.as_str();
        let slug = !source.is_empty()
            && source.len() <= MAX_SOURCE_CHARS
            && source
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
            && source.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit());
        if !slug {
            return Err(FeedError::Invalid(format!(
                "an outside id's source is a slug of lower-case letters, digits, _ and -, at \
                 most {MAX_SOURCE_CHARS} characters"
            )));
        }
        let value = external.id.trim();
        if value.is_empty() || value.chars().count() > MAX_EXTERNAL_ID_CHARS {
            return Err(FeedError::Invalid(format!(
                "an outside id is 1 to {MAX_EXTERNAL_ID_CHARS} characters"
            )));
        }
        let identity = Identity {
            kind: IdentityKind::External,
            source: source.to_owned(),
            value: value.to_owned(),
        };
        if !identities.contains(&identity) {
            identities.push(identity);
        }
    }
    Ok(identities)
}

/// Whether a pipeline field holds sensitive personal data by its name, which
/// no feed may set: government and tax ids (SSN, SIN, ITIN, TIN, passport,
/// driver's license), date of birth, credit score, bank and card numbers,
/// and passwords or PINs. Judged by name only; a feed can still put such a
/// value in an innocently named field, which the person approving its
/// fields is told.
pub fn sensitive_field(name: &str) -> bool {
    const WORDS: [&str; 9] = [
        "ssn", "sin", "itin", "tin", "dob", "fico", "cvv", "cvc", "pin",
    ];
    const PHRASES: [&str; 19] = [
        "socialsecurity",
        "socialinsurance",
        "dateofbirth",
        "birthdate",
        "birthday",
        "taxid",
        "taxpayer",
        "passport",
        "driverlicense",
        "driverslicense",
        "driverlicence",
        "driverslicence",
        "creditscore",
        "bankaccount",
        "routingnumber",
        "cardnumber",
        "maidenname",
        "password",
        "passcode",
    ];
    let lower = name.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let joined = words.concat();
    words.iter().any(|word| WORDS.contains(word))
        || PHRASES.iter().any(|phrase| joined.contains(phrase))
}
