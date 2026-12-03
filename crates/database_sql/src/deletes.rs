//! Whether a statement deletes rows, columns or tables, read from its tokens.
//!
//! Every delete by an agent asks a person first (owner decision,
//! 2026-11-19), and the approval rules ask this before a statement runs. Only
//! the statement's own words count: `DELETE`, or a bare `DROP` or `TRUNCATE`.
//! A string literal or a quoted name that spells one (`'delete me'`,
//! `"Drop-off Date"`) deletes nothing, so an `UPDATE` naming such a row is a
//! plain update.

#[cfg(test)]
mod test;

use crate::parse::lexer::{self, TokenKind};

/// Bare words (lexed as names) that start a deleting schema statement:
/// `DROP TABLE`, `ALTER TABLE ... DROP COLUMN`, `TRUNCATE`.
const DELETING_WORDS: [&str; 2] = ["DROP", "TRUNCATE"];

/// Every SQL word that deletes, for a statement the lexer cannot read.
const DELETING_SQL: [&str; 3] = ["DELETE", "DROP", "TRUNCATE"];

/// Whether `sql` deletes rows, columns or tables. A statement the lexer
/// cannot read (it would not run either) falls back to any deleting word
/// anywhere, so it errs towards asking.
#[must_use]
pub fn statement_deletes(sql: &str) -> bool {
    let Ok(tokens) = lexer::lex(sql) else {
        return sql
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .any(|word| DELETING_SQL.iter().any(|w| word.eq_ignore_ascii_case(w)));
    };
    tokens.iter().any(|token| match &token.kind {
        TokenKind::Delete => true,
        TokenKind::Identifier(word) => DELETING_WORDS
            .iter()
            .any(|deleting| word.eq_ignore_ascii_case(deleting)),
        _ => false,
    })
}
