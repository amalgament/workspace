//! A list as CSV text: what the CRM import reads and what an export saves.

use super::models::{Field, ListKind, Prospect};

#[cfg(test)]
mod test;

/// One CSV field, quoted when it has to be. A leading `=`, `+`, `-` or `@`
/// is prefixed with `'` so a spreadsheet never runs it as a formula.
fn field(value: &str) -> String {
    let value = match value.chars().next() {
        Some('=' | '+' | '-' | '@') => format!("'{value}"),
        _ => value.to_owned(),
    };
    if value.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value
    }
}

/// The CSV columns a list of `kind` sends, in order: the CRM import reads
/// `Name` and `Website` (companies) or `Name` and `Email` (people).
#[must_use]
pub const fn columns(kind: ListKind) -> &'static [Field] {
    match kind {
        ListKind::Companies => &[
            Field::Name,
            Field::Website,
            Field::Industry,
            Field::Employees,
            Field::Location,
            Field::Phone,
            Field::Rating,
            Field::Linkedin,
        ],
        ListKind::People => &[
            Field::Name,
            Field::Email,
            Field::Title,
            Field::Company,
            Field::Website,
            Field::Linkedin,
            Field::Location,
        ],
    }
}

/// `rows` as CSV with a header row, adding a `Stage` column with `stage`
/// on every row when given.
#[must_use]
pub fn to_csv(kind: ListKind, rows: &[Prospect], stage: Option<&str>) -> String {
    let fields = columns(kind);
    let mut out = String::new();
    let mut header: Vec<String> = fields.iter().map(|f| field(f.label())).collect();
    if stage.is_some() {
        header.push("Stage".to_owned());
    }
    out.push_str(&header.join(","));
    out.push('\n');
    for row in rows {
        let mut cells: Vec<String> = fields
            .iter()
            .map(|f| field(row.get(*f).unwrap_or("")))
            .collect();
        if let Some(stage) = stage {
            cells.push(field(stage));
        }
        out.push_str(&cells.join(","));
        out.push('\n');
    }
    out
}
