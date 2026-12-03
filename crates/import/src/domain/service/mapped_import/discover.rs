//! Finding a connected app's listing tools, and reading their answers
//! without a model: where the records are, how to ask for the next page,
//! and what the app says its total is.

use serde_json::{Map, Value};

use crate::domain::models::mapped::{NextPage, PAGE_SIZE, Paging};
use crate::domain::ports::mapped::AppTool;

#[cfg(test)]
mod test;

/// Words in a tool slug that mark a change. A tool named with any of them is
/// never called by an import, whatever else its name says.
const WRITE_WORDS: &[&str] = &[
    "ACCEPT",
    "ADD",
    "APPLY",
    "APPROVE",
    "ARCHIVE",
    "ASSIGN",
    "ATTACH",
    "BATCH",
    "BLOCK",
    "BULK",
    "CANCEL",
    "CLEAR",
    "CLOSE",
    "CONVERT",
    "COPY",
    "CREATE",
    "DECLINE",
    "DELETE",
    "DETACH",
    "DISABLE",
    "DUPLICATE",
    "EDIT",
    "EMPTY",
    "ENABLE",
    "EXECUTE",
    "EXPORT",
    "FOLLOW",
    "FORWARD",
    "GENERATE",
    "GRANT",
    "IMPORT",
    "INSERT",
    "INVITE",
    "LIKE",
    "LINK",
    "LOCK",
    "MARK",
    "MERGE",
    "MODIFY",
    "MOVE",
    "OPEN",
    "PATCH",
    "PIN",
    "POST",
    "PUBLISH",
    "PURGE",
    "PUT",
    "REJECT",
    "REMOVE",
    "RENAME",
    "REOPEN",
    "REPLY",
    "RESET",
    "RESOLVE",
    "RESTORE",
    "REVOKE",
    "RUN",
    "SCHEDULE",
    "SEND",
    "SET",
    "SHARE",
    "STAR",
    "START",
    "STOP",
    "SUBSCRIBE",
    "SYNC",
    "TRASH",
    "TRIGGER",
    "UNARCHIVE",
    "UNFOLLOW",
    "UNLINK",
    "UNLOCK",
    "UNPIN",
    "UNPUBLISH",
    "UNSTAR",
    "UNSUBSCRIBE",
    "UPDATE",
    "UPLOAD",
    "UPSERT",
    "WRITE",
];

/// Arguments that set a page size, in preference order.
const SIZE_PARAMS: &[&str] = &[
    "limit",
    "page_size",
    "pageSize",
    "per_page",
    "perPage",
    "max_results",
    "maxResults",
    "maxRecords",
    "count",
    "top",
    "size",
];

/// Arguments that take a cursor, in preference order.
const CURSOR_PARAMS: &[&str] = &[
    "cursor",
    "page_token",
    "pageToken",
    "after",
    "starting_after",
    "start_cursor",
    "next_cursor",
    "next_page_token",
    "continuation_token",
    "offset_token",
];

/// Arguments that take a page number.
const PAGE_PARAMS: &[&str] = &["page", "page_number", "pageNumber"];

/// Arguments that take a record offset.
const OFFSET_PARAMS: &[&str] = &["offset", "start", "skip"];

/// Answer keys that carry the next page's cursor.
const CURSOR_KEYS: &[&str] = &[
    "next_cursor",
    "nextCursor",
    "next_page_token",
    "nextPageToken",
    "next_start_cursor",
    "continuation_token",
    "cursor",
    "after",
    "offset",
];

/// Answer keys that carry the app's total.
const TOTAL_KEYS: &[&str] = &[
    "total",
    "total_count",
    "totalCount",
    "total_results",
    "totalResults",
    "totalSize",
    "total_size",
];

/// How deep answers are searched for records, cursors and totals.
const MAX_DEPTH: usize = 4;

/// The most listing tools a toolkit offers the proposal.
pub const MAX_LISTING_TOOLS: usize = crate::domain::models::mapped::MAX_RESOURCES;

/// The toolkit's tools that list records and can be called with no
/// arguments but paging: their slug names a listing and no change, and each
/// required argument has a default. At most [`MAX_LISTING_TOOLS`], listings
/// named `LIST` first.
pub fn listing_tools(tools: &[AppTool]) -> Vec<&AppTool> {
    let mut picked: Vec<&AppTool> = tools
        .iter()
        .filter(|tool| {
            is_listing(&tool.slug)
                && read_only_when_hinted(&tool.tags)
                && required_arguments_filled(&tool.input_schema)
        })
        .collect();
    picked.sort_by_key(|tool| {
        let words = words(&tool.slug);
        (!words.contains(&"LIST"), tool.slug.len(), tool.slug.clone())
    });
    picked.truncate(MAX_LISTING_TOOLS);
    picked
}

fn words(slug: &str) -> Vec<&str> {
    slug.split('_').filter(|word| !word.is_empty()).collect()
}

/// Whether `slug` names a listing and nothing that changes data.
pub fn is_listing(slug: &str) -> bool {
    let upper = slug.to_ascii_uppercase();
    if upper != slug {
        return false;
    }
    let words = words(slug);
    if words.iter().any(|word| WRITE_WORDS.contains(word)) {
        return false;
    }
    words.contains(&"LIST")
        || words.contains(&"SEARCH")
        || (words.contains(&"GET") && words.contains(&"ALL"))
}

/// Composio's tag for a tool that changes nothing.
const READ_ONLY_TAG: &str = "readOnlyHint";

/// Whether a tool's tags allow it: a tool carrying Composio's behaviour
/// hints (`readOnlyHint`, `destructiveHint`, ...) must be marked read-only;
/// one without hints is judged by its name alone.
pub fn read_only_when_hinted(tags: &[String]) -> bool {
    let hinted = tags.iter().any(|tag| tag.ends_with("Hint"));
    !hinted || tags.iter().any(|tag| tag == READ_ONLY_TAG)
}

fn properties(schema: &Value) -> Option<&Map<String, Value>> {
    schema.get("properties")?.as_object()
}

fn required_arguments_filled(schema: &Value) -> bool {
    let Some(required) = schema.get("required").and_then(Value::as_array) else {
        return true;
    };
    required.iter().all(|name| {
        let Some(name) = name.as_str() else {
            return false;
        };
        is_paging_param(name)
            || properties(schema)
                .and_then(|props| props.get(name))
                .is_some_and(|prop| prop.get("default").is_some())
    })
}

fn is_paging_param(name: &str) -> bool {
    SIZE_PARAMS.contains(&name)
        || CURSOR_PARAMS.contains(&name)
        || PAGE_PARAMS.contains(&name)
        || OFFSET_PARAMS.contains(&name)
}

fn first_param<'a>(schema: &Value, names: &[&'a str]) -> Option<&'a str> {
    let props = properties(schema)?;
    names.iter().copied().find(|name| props.contains_key(*name))
}

/// The arguments for a tool's first page of `size` records: its required
/// arguments' defaults and the page size, when it takes one.
pub fn first_arguments(schema: &Value, size: u32) -> Value {
    let mut arguments = Map::new();
    if let (Some(required), Some(props)) = (
        schema.get("required").and_then(Value::as_array),
        properties(schema),
    ) {
        for name in required.iter().filter_map(Value::as_str) {
            if let Some(default) = props.get(name).and_then(|prop| prop.get("default")) {
                arguments.insert(name.to_owned(), default.clone());
            }
        }
    }
    if let Some(param) = first_param(schema, SIZE_PARAMS) {
        arguments.insert(param.to_owned(), Value::from(size));
    }
    if let Some(param) = first_param(schema, PAGE_PARAMS) {
        arguments.insert(param.to_owned(), Value::from(1));
    }
    Value::Object(arguments)
}

/// How a tool pages, from its input schema and its first answer. `None`
/// when the answer holds no list of records.
pub fn detect_paging(schema: &Value, answer: &Value) -> Option<Paging> {
    let (records_path, _) = find_records(answer)?;
    let size_param = first_param(schema, SIZE_PARAMS).map(str::to_owned);
    let cursor = find_cursor(answer);
    let next = if let (Some(param), Some((path, _))) = (first_param(schema, CURSOR_PARAMS), &cursor)
    {
        NextPage::Cursor {
            param: param.to_owned(),
            path: path.clone(),
        }
    } else if let Some((path, Value::String(_))) = &cursor
        && path.last().map(String::as_str) == Some("offset")
        && first_param(schema, &["offset"]).is_some()
    {
        // An opaque offset token (Airtable's): a cursor named offset.
        NextPage::Cursor {
            param: "offset".to_owned(),
            path: path.clone(),
        }
    } else if let Some(param) = first_param(schema, PAGE_PARAMS) {
        NextPage::PageNumber {
            param: param.to_owned(),
        }
    } else if let Some(param) = first_param(schema, OFFSET_PARAMS) {
        NextPage::Offset {
            param: param.to_owned(),
        }
    } else {
        // No paging argument, or a cursor argument with no cursor in the
        // first answer: everything came in one page.
        NextPage::Single
    };
    Some(Paging {
        size_param,
        next,
        records_path,
        first_page: first_arguments(schema, PAGE_SIZE),
    })
}

/// The records in an answer: the answer itself when it is a list of
/// objects, else the longest list of objects within [`MAX_DEPTH`] levels,
/// with its path.
pub fn find_records(answer: &Value) -> Option<(Vec<String>, &Vec<Value>)> {
    if let Value::Array(items) = answer
        && items.iter().all(Value::is_object)
    {
        return Some((Vec::new(), items));
    }
    let mut best: Option<(Vec<String>, &Vec<Value>)> = None;
    let mut queue: Vec<(Vec<String>, &Value)> = vec![(Vec::new(), answer)];
    while let Some((path, value)) = queue.pop() {
        let Value::Object(object) = value else {
            continue;
        };
        for (key, child) in object {
            let mut child_path = path.clone();
            child_path.push(key.clone());
            match child {
                Value::Array(items) if !items.is_empty() && items.iter().all(Value::is_object) => {
                    let longer = best.as_ref().is_none_or(|(best_path, best_items)| {
                        items.len() > best_items.len()
                            || (items.len() == best_items.len()
                                && child_path.len() < best_path.len())
                    });
                    if longer {
                        best = Some((child_path, items));
                    }
                }
                Value::Array(items) if items.is_empty() && best.is_none() => {
                    best = Some((child_path, items));
                }
                Value::Object(_) if child_path.len() < MAX_DEPTH => {
                    queue.push((child_path, child));
                }
                _ => {}
            }
        }
    }
    best
}

/// The value at `path`, if there is one.
pub fn at_path<'a>(value: &'a Value, path: &[String]) -> Option<&'a Value> {
    path.iter().try_fold(value, |value, key| match value {
        Value::Object(object) => object.get(key),
        Value::Array(items) => key.parse::<usize>().ok().and_then(|index| items.get(index)),
        _ => None,
    })
}

/// The records at `path`, or none.
pub fn records_at<'a>(answer: &'a Value, path: &[String]) -> &'a [Value] {
    match at_path(answer, path) {
        Some(Value::Array(items)) => items,
        _ => &[],
    }
}

fn usable_cursor(value: &Value) -> bool {
    match value {
        Value::String(text) => !text.is_empty(),
        Value::Number(_) => true,
        _ => false,
    }
}

/// The next page's cursor in an answer and its path, searched breadth
/// first so `next_cursor` at the top wins over one nested deeper.
pub fn find_cursor(answer: &Value) -> Option<(Vec<String>, Value)> {
    let mut level: Vec<(Vec<String>, &Value)> = vec![(Vec::new(), answer)];
    for _ in 0..MAX_DEPTH {
        let mut next_level = Vec::new();
        for (path, value) in level {
            let Value::Object(object) = value else {
                continue;
            };
            for key in CURSOR_KEYS {
                if let Some(found) = object.get(*key).filter(|found| usable_cursor(found)) {
                    let mut found_path = path.clone();
                    found_path.push((*key).to_owned());
                    return Some((found_path, found.clone()));
                }
            }
            for (key, child) in object {
                if child.is_object() {
                    let mut child_path = path.clone();
                    child_path.push(key.clone());
                    next_level.push((child_path, child));
                }
            }
        }
        level = next_level;
    }
    None
}

/// The total the app reports, when it reports one.
pub fn find_total(answer: &Value) -> Option<u64> {
    let mut level: Vec<&Value> = vec![answer];
    for _ in 0..MAX_DEPTH {
        let mut next_level = Vec::new();
        for value in level {
            let Value::Object(object) = value else {
                continue;
            };
            for key in TOTAL_KEYS {
                if let Some(total) = object.get(*key).and_then(Value::as_u64) {
                    return Some(total);
                }
            }
            next_level.extend(object.values().filter(|child| child.is_object()));
        }
        level = next_level;
    }
    None
}

/// Whether an answer says there is another page.
pub fn has_next(paging: &Paging, answer: &Value, records: usize, size: u32) -> bool {
    match &paging.next {
        NextPage::Cursor { path, .. } => at_path(answer, path).is_some_and(usable_cursor),
        NextPage::PageNumber { .. } | NextPage::Offset { .. } => {
            records > 0 && (paging.size_param.is_none() || records >= size as usize)
        }
        NextPage::Single => false,
    }
}

/// The arguments for the page after the one `current` read, given its
/// answer; `None` at the end.
pub fn next_arguments(
    paging: &Paging,
    current: &Value,
    answer: &Value,
    records: usize,
    size: u32,
) -> Option<Value> {
    if !has_next(paging, answer, records, size) {
        return None;
    }
    let mut next = current.as_object().cloned().unwrap_or_default();
    match &paging.next {
        NextPage::Cursor { param, path } => {
            let cursor = at_path(answer, path)?.clone();
            if next.get(param) == Some(&cursor) {
                // The app handed back the cursor it was given: no progress.
                return None;
            }
            next.insert(param.clone(), cursor);
        }
        NextPage::PageNumber { param } => {
            let page = next.get(param).and_then(Value::as_u64).unwrap_or(1);
            next.insert(param.clone(), Value::from(page + 1));
        }
        NextPage::Offset { param } => {
            let offset = next.get(param).and_then(Value::as_u64).unwrap_or(0);
            next.insert(param.clone(), Value::from(offset + records as u64));
        }
        NextPage::Single => return None,
    }
    Some(Value::Object(next))
}
