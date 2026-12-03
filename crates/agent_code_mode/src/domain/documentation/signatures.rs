//! The exact signatures a described task needs. An entity index names each
//! method with a one-line signature, but its options' fields and its return
//! type are in the method's reference, one `ReadCodeDocs` call away, and a
//! weak model often guesses instead of making it. So a `DescribeCodeTools`
//! task also returns the references of the methods the task most likely
//! calls, and of the option types they take, within [`REFERENCE_BYTES`].
//!
//! The pick is by words, with no model: the task's verbs against each method
//! name, and its nouns against each class name and summary. A wrong pick
//! costs only bytes; the indexes are still there to read from.

use super::{SymbolReference, symbol_reference};

#[cfg(test)]
mod test;

/// What a method named for one of the task's verbs adds to its score, more
/// than any noun-only match can reach.
const VERB_RANK: u32 = 100;

/// Most methods whose references a task gets.
const METHODS: usize = 4;

/// Most bytes of references a task gets on top of its indexes. The first
/// reference always comes back whole.
pub(super) const REFERENCE_BYTES: usize = 8 * 1024;

/// Words that say nothing about which method a task calls.
const STOPWORDS: &[&str] = &[
    "a", "all", "an", "and", "any", "are", "as", "at", "be", "by", "each", "every", "for", "from",
    "i", "in", "into", "is", "it", "its", "me", "my", "of", "on", "or", "our", "that", "the",
    "their", "them", "then", "this", "to", "we", "with", "you", "your",
];

/// Verbs people use, each with the method verb it means.
const VERBS: &[(&str, &str)] = &[
    ("add", "create"),
    ("create", "create"),
    ("make", "create"),
    ("new", "create"),
    ("write", "create"),
    ("change", "update"),
    ("edit", "update"),
    ("mark", "update"),
    ("move", "update"),
    ("rename", "update"),
    ("set", "update"),
    ("update", "update"),
    ("find", "search"),
    ("look", "search"),
    ("search", "search"),
    ("list", "list"),
    ("show", "list"),
    ("which", "list"),
    ("get", "get"),
    ("open", "get"),
    ("read", "get"),
    ("count", "query"),
    ("how", "query"),
    ("query", "query"),
    ("sum", "query"),
    ("total", "query"),
    ("delete", "delete"),
    ("remove", "delete"),
    ("trash", "delete"),
    ("draft", "send"),
    ("email", "send"),
    ("reply", "send"),
    ("send", "send"),
];

/// The method verb `word` means, when it is one of [`VERBS`].
fn verb(word: &str) -> Option<&'static str> {
    VERBS
        .iter()
        .find(|(said, _)| *said == word)
        .map(|(_, meant)| *meant)
}

/// A crude singular, so "tasks" meets `Task`.
fn singular(word: &str) -> &str {
    word.strip_suffix("ies")
        .filter(|stem| stem.len() > 2)
        .map_or_else(
            || {
                word.strip_suffix('s')
                    .filter(|stem| stem.len() > 2 && !stem.ends_with('s'))
                    .unwrap_or(word)
            },
            |stem| stem,
        )
}

/// Lowercase words of `text`, camelCase split.
fn words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut previous_lower = false;
    for c in text.chars() {
        if !c.is_alphanumeric() {
            previous_lower = false;
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            continue;
        }
        if c.is_uppercase() && previous_lower && !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
        previous_lower = c.is_lowercase() || c.is_ascii_digit();
        current.extend(c.to_lowercase());
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

/// One method line of an entity index.
struct Method<'a> {
    symbol: &'a str,
    line: &'a str,
}

/// Every method line of `index`: `- \`Class.method\`: signature — summary`.
fn methods(index: &str) -> impl Iterator<Item = Method<'_>> {
    index.lines().filter_map(|line| {
        let symbol = line.strip_prefix("- `")?.split('`').next()?;
        symbol.contains('.').then_some(Method { symbol, line })
    })
}

/// An index as its own lifetime, so the method lines it yields outlive the
/// slice that held it.
fn index_text<'a>(index: &&'a str) -> &'a str {
    *index
}

/// How well `method` fits a task with these verbs and nouns; zero when it
/// shares too little with the task. A method named for one of the task's
/// verbs outranks every method that only shares its nouns.
fn score(method: &Method<'_>, verbs: &[&str], nouns: &[&str]) -> u32 {
    let (class, name) = method
        .symbol
        .rsplit_once('.')
        .unwrap_or(("", method.symbol));
    let name_words = words(name);
    let verb_hit = name_words
        .iter()
        .any(|word| verb(word).is_some_and(|meant| verbs.contains(&meant)));
    let class_words: Vec<String> = words(class)
        .into_iter()
        .filter(|word| word != "namespace")
        .collect();
    let class_hits = class_words
        .iter()
        .filter(|word| nouns.contains(&singular(word)))
        .count();
    let name_hits = name_words
        .iter()
        .filter(|word| nouns.contains(&singular(word)))
        .count();
    let summary_hits = words(method.line)
        .iter()
        .filter(|word| nouns.contains(&singular(word)))
        .count()
        .min(2);
    let points = 4 * u32::from(verb_hit)
        + 3 * u32::try_from(class_hits.min(2)).unwrap_or(2)
        + 2 * u32::try_from(name_hits.min(2)).unwrap_or(2)
        + u32::try_from(summary_hits).unwrap_or(2);
    // A verb alone matches every `create` in the SDK; a noun alone, every
    // method of the class. Both, or a strong noun match, say this method.
    if verb_hit && class_hits + name_hits > 0 {
        VERB_RANK + points
    } else if class_hits + name_hits >= 2 {
        points
    } else {
        0
    }
}

/// The methods of `indexes` a task most likely calls, best first, at most
/// [`METHODS`].
pub(super) fn likely_methods<'a>(task: &str, indexes: &[&'a str]) -> Vec<&'a str> {
    let task_words: Vec<String> = words(task)
        .into_iter()
        .filter(|word| !STOPWORDS.contains(&word.as_str()))
        .collect();
    // A word is the task's verb or one of its nouns, never both: a task to
    // "call the lender" is not about creating anything called "create".
    let verbs: Vec<&str> = task_words.iter().filter_map(|word| verb(word)).collect();
    let nouns: Vec<&str> = task_words
        .iter()
        .filter(|word| verb(word).is_none())
        .map(|word| singular(word))
        .collect();
    let mut scored: Vec<(u32, usize, &str)> = indexes
        .iter()
        .flat_map(|index| methods(index_text(index)))
        .enumerate()
        .map(|(order, method)| (score(&method, &verbs, &nouns), order, method.symbol))
        .filter(|(points, _, _)| *points > 0)
        .collect();
    // Best first; among equals, the index's own order.
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut picked: Vec<&str> = Vec::new();
    for (_, _, symbol) in scored {
        if !picked.contains(&symbol) {
            picked.push(symbol);
        }
        if picked.len() == METHODS {
            break;
        }
    }
    picked
}

/// The option and input types a reference names in backticks, which hold
/// the fields a call takes.
fn option_types(reference: &str) -> Vec<&str> {
    let mut types = Vec::new();
    for (index, part) in reference.split('`').enumerate() {
        let is_type = index % 2 == 1
            && part.chars().next().is_some_and(char::is_uppercase)
            && part.chars().all(|c| c.is_alphanumeric() || c == '_')
            && ["Options", "Input", "Params", "Request"]
                .iter()
                .any(|suffix| part.ends_with(suffix));
        if is_type && !types.contains(&part) {
            types.push(part);
        }
    }
    types
}

/// The references a task most likely needs: each likely method's, then the
/// option types it names, until [`REFERENCE_BYTES`].
pub(super) fn task_references(task: &str, indexes: &[&str]) -> Vec<SymbolReference> {
    let mut symbols: Vec<String> = Vec::new();
    for method in likely_methods(task, indexes) {
        symbols.push(method.to_owned());
        if let Some(reference) = symbol_reference(method) {
            for option in option_types(reference) {
                if !symbols.iter().any(|symbol| symbol == option) {
                    symbols.push(option.to_owned());
                }
            }
        }
    }
    let mut bytes = 0;
    let mut references = Vec::new();
    for symbol in symbols {
        let Some(reference) = symbol_reference(&symbol) else {
            continue;
        };
        if !references.is_empty() && bytes + reference.len() > REFERENCE_BYTES {
            continue;
        }
        bytes += reference.len();
        references.push(SymbolReference {
            symbol,
            reference: reference.to_owned(),
        });
    }
    references
}
