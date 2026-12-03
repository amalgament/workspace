//! Weekdays in a routine's cron schedule, by name only.
//!
//! The scheduler's `cron` crate numbers weekdays 1 = Sunday to 7 = Saturday,
//! while standard cron numbers them 0 (or 7) = Sunday to 6 = Saturday, so the
//! same number names different days: `5` is Thursday here and Friday in
//! standard cron. Models and MCP clients write standard cron, so these tools
//! refuse weekday numbers and ask for names, which every dialect reads the
//! same way, and show saved weekdays by name.

use anyhow::{Result, bail};

#[cfg(test)]
mod test;

/// Weekday names in the `cron` crate's order: index 0 is its ordinal 1.
const NAMES: [&str; 7] = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];

/// The weekday field of a six- or seven-field expression.
fn weekday_field(expression: &str) -> Option<&str> {
    let fields: Vec<&str> = expression.split_whitespace().collect();
    matches!(fields.len(), 6 | 7).then(|| fields[5])
}

/// The part of a list item before any `/step`; a step is a count, not a day.
fn days_of(item: &str) -> &str {
    item.split_once('/').map_or(item, |(days, _)| days)
}

/// Refuse a schedule whose weekday field names a day by number.
pub fn require_weekday_names(expression: &str) -> Result<()> {
    let Some(field) = weekday_field(expression) else {
        // The field count is refused with its own message.
        return Ok(());
    };
    if field
        .split(',')
        .any(|item| days_of(item).chars().any(|c| c.is_ascii_digit()))
    {
        bail!(
            "The weekday field `{field}` of `{expression}` uses numbers. Write weekdays by name: \
             SUN, MON, TUE, WED, THU, FRI, SAT, a range such as MON-FRI or a list such as \
             MON,WED,FRI. Numbers are refused because cron dialects count them differently \
             (here 1 is Sunday and 5 is Thursday; in standard cron 5 is Friday). For example \
             `0 0 8 * * FRI` runs every Friday at 8:00."
        );
    }
    Ok(())
}

/// One saved weekday number (`1` to `7`) as its name.
fn name_of(day: &str) -> Option<&'static str> {
    let ordinal: usize = day.parse().ok()?;
    NAMES.get(ordinal.checked_sub(1)?).copied()
}

/// A saved schedule with its weekday numbers written as the names they mean
/// to the scheduler (`2-6` becomes `MON-FRI`), so a reader sees, and sends
/// back, the days it runs. The firings are the same; anything else, or a
/// field that does not convert cleanly, is returned unchanged.
#[must_use]
pub fn with_weekday_names(expression: &str) -> String {
    let Some(field) = weekday_field(expression) else {
        return expression.to_owned();
    };
    let named: Option<Vec<String>> = field
        .split(',')
        .map(|item| {
            let (days, step) = match item.split_once('/') {
                Some((days, step)) => (days, Some(step)),
                None => (item, None),
            };
            let days = if days.chars().any(|c| c.is_ascii_digit()) {
                match days.split_once('-') {
                    Some((from, to)) => format!("{}-{}", name_of(from)?, name_of(to)?),
                    None => name_of(days)?.to_owned(),
                }
            } else {
                days.to_owned()
            };
            Some(match step {
                Some(step) => format!("{days}/{step}"),
                None => days,
            })
        })
        .collect();
    let Some(named) = named else {
        return expression.to_owned();
    };
    let mut fields: Vec<String> = expression
        .split_whitespace()
        .map(ToOwned::to_owned)
        .collect();
    fields[5] = named.join(",");
    fields.join(" ")
}
