//! Build the one ES module a worker project runs as: the entry file named in
//! `amalgament.json` and every file it imports, joined in dependency order.
//!
//! In process and deterministic: no network, no package registry, no file
//! outside the project. Each file becomes an async function whose result is
//! its exports; a file's imports are read from the results of the files
//! before it. Only a fixed subset of module syntax is supported, and
//! anything outside it is refused with a plain reason rather than built
//! wrong.
//!
//! These refusals are build checks, there so that what is built means what
//! its author wrote. They are not what confines a worker: the sandbox it
//! runs in is the boundary, and nothing here is relied on for safety.
//!
//! Supported:
//!
//! - `import d from`, `import { a, b as c } from`, `import * as ns from`,
//!   `import d, { a } from`, `import './x.js'`, and a default import of a
//!   `.json` file (with or without `with { type: 'json' }`);
//! - `export function`, `export async function`, `export class`,
//!   `export const name = ...` (one name per statement),
//!   `export { a, b as c }` of names declared with `const`, `function` or
//!   `class` (or imported), `export { a } from`, and `export default`;
//! - specifiers that start with `./` or `../`, stay inside the project and
//!   end in `.js`, `.mjs` or `.json`.
//!
//! Refused: `import()`, package and URL specifiers, `export *`,
//! `export let` / `export var`, destructuring exports, circular imports, a
//! `#!` first line, and files the tokenizer cannot read with certainty (see
//! `lexer.rs`). An exported name is read once, after its file has run, which
//! is why only bindings that cannot be reassigned may be exported: assigning
//! to an exported function or class by name (`=`, `+=`, `++` and the like)
//! is refused. An assignment the check cannot see, such as one through
//! destructuring (`[name] = ...`), leaves importers with the value the name
//! had when its file finished.
//!
//! Recursion is bounded: imports nest at most [`MAX_IMPORT_DEPTH`] files
//! deep, templates at most `lexer::MAX_TEMPLATE_DEPTH`, and JSON by
//! `serde_json`'s own limit.

mod lexer;
#[cfg(test)]
mod test;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use lexer::{Kind, Token, lex};
use sha2::{Digest, Sha256};

/// The project file that names the entry and the manifest.
pub const PROJECT_FILE: &str = "amalgament.json";
/// The entry when the project file names none.
pub const DEFAULT_ENTRY: &str = "src/main.js";
/// Largest built module, in bytes: the code runner's own source limit.
pub const MAX_BUNDLE_BYTES: usize = 64 * 1024;
/// Most files one build joins.
pub const MAX_MODULES: usize = 200;
/// Longest chain of files importing one another.
pub const MAX_IMPORT_DEPTH: usize = 32;
/// The name a default export takes inside its file's function.
const DEFAULT_LOCAL: &str = "__am_default";

/// What a project file holds, as far as a build can use it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceContent {
    /// UTF-8 text.
    Text(String),
    /// Present, but larger than a built module may be.
    TooLarge,
    /// Present, but not UTF-8 text.
    NotText,
}

/// The `.js`, `.mjs` and `.json` files of one project version, by path.
pub type SourceFiles = BTreeMap<String, SourceContent>;

/// A built worker module and what it was built from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerBundle {
    /// The entry file.
    pub entry: String,
    /// The single ES module, exporting the entry's exports.
    pub source: String,
    /// Lower-case hex SHA-256 of `source`.
    pub sha256: String,
    /// The `manifest` object of the project file, not yet checked.
    pub manifest: serde_json::Value,
}

/// Why a project version could not be built, in words a person can act on.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct BundleError(pub String);

fn refuse<T>(reason: impl Into<String>) -> Result<T, BundleError> {
    Err(BundleError(reason.into()))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectFile {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    entry: Option<String>,
    /// The first starter layout named the entry here.
    #[serde(default)]
    entry_points: Option<EntryPoints>,
    #[serde(default)]
    manifest: Option<serde_json::Value>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct EntryPoints {
    main: String,
}

#[derive(Debug, Default)]
struct Import {
    specifier: String,
    default: Option<String>,
    namespace: Option<String>,
    /// (name in the imported file, local name).
    named: Vec<(String, String)>,
}

#[derive(Debug)]
enum Exported {
    /// A binding of this file.
    Local(String),
    /// A name of the file its `index`th import names.
    From { import: usize, name: String },
}

#[derive(Debug)]
struct Parsed {
    body: String,
    imports: Vec<Import>,
    exports: Vec<(String, Exported)>,
}

/// A text edit: replace `start..end` of the source.
struct Edit {
    start: usize,
    end: usize,
    with: String,
}

struct Parser<'a> {
    source: &'a str,
    tokens: &'a [Token],
    imports: Vec<Import>,
    exports: Vec<(String, Exported)>,
    edits: Vec<Edit>,
}

fn ends_expression(source: &str, token: &Token) -> bool {
    let text = token.text(source);
    match token.kind {
        Kind::Ident => !matches!(
            text,
            "in" | "instanceof" | "typeof" | "new" | "void" | "delete" | "await" | "yield"
        ),
        Kind::Number | Kind::Str | Kind::Regex => true,
        Kind::Template => text.ends_with('`'),
        Kind::Punct => matches!(text, ")" | "]" | "}" | "++" | "--"),
    }
}

fn continues_expression(source: &str, token: &Token) -> bool {
    let text = token.text(source);
    match token.kind {
        Kind::Ident => matches!(text, "in" | "instanceof"),
        Kind::Template => true,
        Kind::Punct => matches!(
            text,
            "." | ","
                | "("
                | "["
                | "+"
                | "-"
                | "*"
                | "/"
                | "%"
                | "="
                | "<"
                | ">"
                | "&"
                | "|"
                | "^"
                | "?"
                | ":"
        ),
        Kind::Number | Kind::Str | Kind::Regex => false,
    }
}

impl<'a> Parser<'a> {
    fn token(&self, at: usize) -> Option<&'a Token> {
        self.tokens.get(at)
    }

    fn text(&self, at: usize) -> Option<&'a str> {
        self.token(at).map(|token| token.text(self.source))
    }

    fn is_word(&self, at: usize, word: &str) -> bool {
        self.token(at)
            .is_some_and(|token| token.word(self.source, word))
    }

    fn is_punct(&self, at: usize, punct: &str) -> bool {
        self.token(at)
            .is_some_and(|token| token.punct(self.source, punct))
    }

    fn ident(&self, at: usize) -> Option<&'a str> {
        self.token(at)
            .filter(|token| token.kind == Kind::Ident)
            .map(|token| token.text(self.source))
    }

    /// The text of a string token without its quotes. Escapes are refused,
    /// so the text is exactly the path the author typed.
    fn specifier(&self, at: usize) -> Result<String, String> {
        let token = self
            .token(at)
            .filter(|token| token.kind == Kind::Str)
            .ok_or("an import is missing the file it imports from")?;
        let text = token.text(self.source);
        let inner = &text[1..text.len() - 1];
        if inner.contains('\\') {
            return Err(format!(
                "the import path {text} uses a backslash, which is not supported"
            ));
        }
        Ok(inner.to_owned())
    }

    /// Replace a whole statement with an empty one, keeping its line breaks
    /// so later lines keep their numbers. The `;` keeps the lines around it
    /// from joining into one statement.
    fn drop_statement(&mut self, first: usize, after: usize) {
        let (Some(start), Some(end)) = (
            self.token(first).map(|token| token.start),
            after
                .checked_sub(1)
                .and_then(|last| self.token(last))
                .map(|token| token.end),
        ) else {
            return;
        };
        let breaks = self.source[start..end].matches('\n').count();
        self.edits.push(Edit {
            start,
            end,
            with: format!(";{}", "\n".repeat(breaks)),
        });
    }

    /// The index after an optional `with { ... }` and an optional `;`.
    fn statement_end(&self, mut at: usize) -> usize {
        if (self.is_word(at, "with") || self.is_word(at, "assert")) && self.is_punct(at + 1, "{") {
            let depth = self.token(at + 1).map_or(0, |token| token.depth);
            let mut close = at + 2;
            while let Some(token) = self.token(close) {
                if token.depth == depth && token.punct(self.source, "}") {
                    break;
                }
                close += 1;
            }
            at = close + 1;
        }
        if self.is_punct(at, ";") {
            at += 1;
        }
        at
    }

    /// A `{ a, b as c }` list starting at its `{`. Returns the pairs and the
    /// index after the `}`.
    fn name_list(&self, mut at: usize) -> Result<(Vec<(String, String)>, usize), String> {
        let mut names = Vec::new();
        at += 1;
        loop {
            if self.is_punct(at, "}") {
                return Ok((names, at + 1));
            }
            let first = self.ident(at).ok_or(
                "an import or export list names something that is not a plain name (quoted names are not supported)",
            )?;
            at += 1;
            let second = if self.is_word(at, "as") && self.ident(at + 1).is_some() {
                at += 2;
                self.ident(at - 1).unwrap_or(first)
            } else {
                first
            };
            names.push((first.to_owned(), second.to_owned()));
            if self.is_punct(at, ",") {
                at += 1;
            } else if !self.is_punct(at, "}") {
                return Err("an import or export list is not closed".to_owned());
            }
        }
    }

    /// An `import` declaration whose keyword is at `at`. Returns the index
    /// after it.
    fn import(&mut self, at: usize) -> Result<usize, String> {
        let mut next = at + 1;
        let mut import = Import::default();
        if self
            .token(next)
            .is_some_and(|token| token.kind == Kind::Str)
        {
            import.specifier = self.specifier(next)?;
            next += 1;
        } else {
            if let Some(name) = self.ident(next)
                && (self.is_punct(next + 1, ",") || self.is_word(next + 1, "from"))
            {
                import.default = Some(name.to_owned());
                next += 1;
                if self.is_punct(next, ",") {
                    next += 1;
                }
            }
            if self.is_punct(next, "*") {
                let name = self
                    .ident(next + 2)
                    .filter(|_| self.is_word(next + 1, "as"))
                    .ok_or("`import *` needs a name: import * as name from ...")?;
                import.namespace = Some(name.to_owned());
                next += 3;
            } else if self.is_punct(next, "{") {
                let (names, after) = self.name_list(next)?;
                import.named = names;
                next = after;
            }
            if !self.is_word(next, "from") {
                return Err("an import statement could not be read".to_owned());
            }
            import.specifier = self.specifier(next + 1)?;
            next += 2;
        }
        let end = self.statement_end(next);
        self.drop_statement(at, end);
        self.imports.push(import);
        Ok(end)
    }

    /// The index of the name slot of a `function` or `class` declaration
    /// starting at `at` (`function`, `async function` or `class`), or `None`
    /// when `at` starts none.
    fn declaration_name(&self, at: usize) -> Option<usize> {
        let function = if self.is_word(at, "function") {
            at
        } else if self.is_word(at, "async") && self.is_word(at + 1, "function") {
            at + 1
        } else if self.is_word(at, "class") {
            return Some(at + 1);
        } else {
            return None;
        };
        Some(if self.is_punct(function + 1, "*") {
            function + 2
        } else {
            function + 1
        })
    }

    fn remove(&mut self, first: usize, last: usize) {
        if let (Some(first), Some(last)) = (self.token(first), self.token(last)) {
            self.edits.push(Edit {
                start: first.start,
                end: last.end,
                with: String::new(),
            });
        }
    }

    /// An `export` declaration whose keyword is at `at`. Returns the index
    /// to continue from.
    fn export(&mut self, at: usize) -> Result<usize, String> {
        let next = at + 1;
        if self.is_word(next, "default") {
            let value = next + 1;
            match self.declaration_name(value) {
                Some(slot) => {
                    let named = self
                        .ident(slot)
                        .filter(|name| *name != "extends")
                        .map(str::to_owned);
                    self.remove(at, next);
                    let local = match named {
                        Some(name) => name,
                        None => {
                            // An unnamed declaration gets a name, so it stays
                            // a declaration.
                            let before = self.token(slot - 1).map_or(0, |token| token.end);
                            self.edits.push(Edit {
                                start: before,
                                end: before,
                                with: format!(" {DEFAULT_LOCAL}"),
                            });
                            DEFAULT_LOCAL.to_owned()
                        }
                    };
                    self.exports
                        .push(("default".to_owned(), Exported::Local(local)));
                }
                None => {
                    if let (Some(first), Some(last)) = (self.token(at), self.token(next)) {
                        self.edits.push(Edit {
                            start: first.start,
                            end: last.end,
                            with: format!("const {DEFAULT_LOCAL} ="),
                        });
                    }
                    self.exports.push((
                        "default".to_owned(),
                        Exported::Local(DEFAULT_LOCAL.to_owned()),
                    ));
                }
            }
            return Ok(value);
        }
        if let Some(slot) = self.declaration_name(next) {
            let name = self
                .ident(slot)
                .ok_or("an exported function or class needs a name")?;
            self.remove(at, at);
            self.exports
                .push((name.to_owned(), Exported::Local(name.to_owned())));
            return Ok(slot);
        }
        if self.is_word(next, "const") {
            let name = self.ident(next + 1).ok_or(
                "`export const { ... }` is not supported; export each name with its own `export const name = ...`",
            )?;
            if !self.is_punct(next + 2, "=") {
                return Err(format!("`export const {name}` needs a value"));
            }
            self.single_declarator(next + 2, name)?;
            self.remove(at, at);
            self.exports
                .push((name.to_owned(), Exported::Local(name.to_owned())));
            return Ok(next + 2);
        }
        if self.is_word(next, "let") || self.is_word(next, "var") {
            return Err(
                "`export let` and `export var` are not supported; export a const, a function or a class"
                    .to_owned(),
            );
        }
        if self.is_punct(next, "*") {
            return Err(
                "`export *` is not supported; name each export, as in export { a, b } from './file.js'"
                    .to_owned(),
            );
        }
        if self.is_punct(next, "{") {
            let (names, after) = self.name_list(next)?;
            if self.is_word(after, "from") {
                let specifier = self.specifier(after + 1)?;
                let import = self.imports.len();
                self.imports.push(Import {
                    specifier,
                    ..Import::default()
                });
                for (name, exported) in names {
                    self.exports
                        .push((exported, Exported::From { import, name }));
                }
                let end = self.statement_end(after + 2);
                self.drop_statement(at, end);
                return Ok(end);
            }
            for (local, exported) in names {
                self.exports.push((exported, Exported::Local(local)));
            }
            let end = self.statement_end(after);
            self.drop_statement(at, end);
            return Ok(end);
        }
        Err(format!(
            "`export {}` is not supported",
            self.text(next).unwrap_or_default()
        ))
    }

    /// Refuse `export const a = 1, b = 2`: only `a` would be exported.
    /// `equals` is the index of the `=` after the name.
    fn single_declarator(&self, equals: usize, name: &str) -> Result<(), String> {
        let mut at = equals + 1;
        while let (Some(token), Some(previous)) = (self.token(at), self.token(at - 1)) {
            if token.depth == 0 {
                if token.punct(self.source, ";")
                    || (token.newline_before
                        && ends_expression(self.source, previous)
                        && !continues_expression(self.source, token))
                {
                    break;
                }
                if token.punct(self.source, ",") {
                    return Err(format!(
                        "`export const {name} = ..., ...` declares several names in one statement; give each exported const its own statement"
                    ));
                }
            }
            at += 1;
        }
        Ok(())
    }

    /// Refuse an assignment, by name, to an exported function or class:
    /// importers would keep the value from before it. A `const` cannot be
    /// assigned at all, so only declarations are looked for.
    fn refuse_reassigned_exports(&self) -> Result<(), String> {
        let mut declared = BTreeSet::new();
        for (at, token) in self.tokens.iter().enumerate() {
            if token.depth == 0
                && (token.word(self.source, "function") || token.word(self.source, "class"))
                && let Some(name) = self.declaration_name(at).and_then(|slot| self.ident(slot))
            {
                declared.insert(name);
            }
        }
        let exported: BTreeSet<&str> = self
            .exports
            .iter()
            .filter_map(|(_, from)| match from {
                Exported::Local(local) => Some(local.as_str()),
                Exported::From { .. } => None,
            })
            .filter(|local| declared.contains(local))
            .collect();
        let step = |at: usize| self.is_punct(at, "++") || self.is_punct(at, "--");
        // Tokens that touch, so `+` then `=` is `+=` and not `+ =`.
        let adjacent = |first: usize, second: usize| {
            matches!(
                (self.token(first), self.token(second)),
                (Some(first), Some(second)) if first.end == second.start
            )
        };
        for (at, token) in self.tokens.iter().enumerate() {
            if token.kind != Kind::Ident || !exported.contains(token.text(self.source)) {
                continue;
            }
            if at
                .checked_sub(1)
                .is_some_and(|before| self.is_punct(before, "."))
            {
                continue;
            }
            // Past one or two operator characters, as in `+=`, `**=`, `||=`.
            let mut equals = at + 1;
            let mut operators = 0;
            while operators < 3
                && self.token(equals).is_some_and(|next| {
                    next.kind == Kind::Punct
                        && matches!(
                            next.text(self.source),
                            "+" | "-" | "*" | "/" | "%" | "&" | "|" | "^" | "<" | ">" | "?"
                        )
                })
                && adjacent(equals, equals + 1)
            {
                equals += 1;
                operators += 1;
            }
            let assigned = self.is_punct(equals, "=")
                && !(adjacent(equals, equals + 1)
                    && (self.is_punct(equals + 1, "=") || self.is_punct(equals + 1, ">")))
                // `a <= b` and `a >= b` compare.
                && !(operators == 1
                    && (self.is_punct(at + 1, "<") || self.is_punct(at + 1, ">")));
            let stepped = step(at + 1) || at.checked_sub(1).is_some_and(step);
            if assigned || stepped {
                return Err(format!(
                    "it assigns a new value to `{}`, which it exports; files that import it would keep the old one. Export a function that returns the current value instead",
                    token.text(self.source)
                ));
            }
        }
        Ok(())
    }

    /// Names of this file that can never be reassigned: top-level `const`,
    /// `function` and `class` declarations, and imports.
    fn stable_names(&self) -> BTreeSet<&'a str> {
        let mut names = BTreeSet::new();
        for (at, token) in self.tokens.iter().enumerate() {
            if token.depth != 0 || token.kind != Kind::Ident {
                continue;
            }
            let slot = if token.word(self.source, "const") {
                Some(at + 1)
            } else if token.word(self.source, "function") || token.word(self.source, "class") {
                self.declaration_name(at)
            } else {
                None
            };
            if let Some(name) = slot.and_then(|slot| self.ident(slot)) {
                names.insert(name);
            }
        }
        names
    }
}

/// Read one module: find its imports and exports and rewrite it into the
/// body of a function.
fn parse(source: &str) -> Result<Parsed, String> {
    let tokens = lex(source)?;
    let mut parser = Parser {
        source,
        tokens: &tokens,
        imports: Vec::new(),
        exports: Vec::new(),
        edits: Vec::new(),
    };
    let mut at = 0;
    while let Some(token) = tokens.get(at) {
        let after_dot = at
            .checked_sub(1)
            .and_then(|before| tokens.get(before))
            .is_some_and(|before| before.punct(source, "."));
        if token.word(source, "import") && !after_dot {
            if parser.is_punct(at + 1, "(") {
                return Err(
                    "import() is not supported; import the file at the top with `import ... from './file.js'`"
                        .to_owned(),
                );
            }
            if token.depth == 0 && !parser.is_punct(at + 1, ".") {
                at = parser.import(at)?;
                continue;
            }
        }
        if token.word(source, "export") && !after_dot && token.depth == 0 {
            at = parser.export(at)?;
            continue;
        }
        at += 1;
    }
    let stable = parser.stable_names();
    let imported: BTreeSet<&str> = parser
        .imports
        .iter()
        .flat_map(|import| {
            import
                .default
                .iter()
                .chain(&import.namespace)
                .map(String::as_str)
                .chain(import.named.iter().map(|(_, local)| local.as_str()))
        })
        .collect();
    let mut seen = BTreeSet::new();
    for (exported, from) in &parser.exports {
        if !seen.insert(exported.as_str()) {
            return Err(format!("it exports `{exported}` twice"));
        }
        if let Exported::Local(local) = from
            && local != DEFAULT_LOCAL
            && !stable.contains(local.as_str())
            && !imported.contains(local.as_str())
        {
            return Err(format!(
                "it exports `{local}`, which must be declared at the top level of the file with its own const, function or class, or be imported (let and var cannot be exported)"
            ));
        }
    }
    parser.refuse_reassigned_exports()?;
    let Parser {
        imports,
        exports,
        mut edits,
        ..
    } = parser;
    edits.sort_by_key(|edit| (edit.start, edit.end));
    let mut body = String::with_capacity(source.len());
    let mut at = 0;
    for edit in edits {
        if edit.start < at {
            return Err("its imports and exports could not be read".to_owned());
        }
        body.push_str(&source[at..edit.start]);
        body.push_str(&edit.with);
        at = edit.end;
    }
    body.push_str(&source[at..]);
    Ok(Parsed {
        body,
        imports,
        exports,
    })
}

/// Join `segment`s onto `base`, refusing a path that leaves the project.
fn normalize(base: &[&str], path: &str) -> Option<String> {
    let mut parts: Vec<&str> = base.to_vec();
    for segment in path.split('/') {
        match segment {
            "." => {}
            ".." => {
                parts.pop()?;
            }
            "" | ".git" => return None,
            segment => parts.push(segment),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// The project path `specifier` names, as imported from `importer`.
fn resolve(importer: &str, specifier: &str) -> Result<String, String> {
    let quoted = format!("\"{specifier}\"");
    if !(specifier.starts_with("./") || specifier.starts_with("../")) {
        return Err(format!(
            "it imports {quoted}, which is not a file in this project. Only files in the project can be imported, with a path that starts with ./ or ../ (packages and web addresses are not available)"
        ));
    }
    if specifier.contains(['?', '#', '\\']) || specifier.chars().any(char::is_control) {
        return Err(format!("the import path {quoted} is not a plain file path"));
    }
    let mut base: Vec<&str> = importer.split('/').collect();
    base.pop();
    let path = normalize(&base, specifier)
        .ok_or_else(|| format!("it imports {quoted}, which points outside the project"))?;
    if !(path.ends_with(".js") || path.ends_with(".mjs") || path.ends_with(".json")) {
        return Err(format!(
            "it imports {quoted}; only .js, .mjs and .json files can be imported, and the path must include the ending"
        ));
    }
    Ok(path)
}

enum Module {
    Script(Parsed, Vec<usize>),
    Json(String),
}

struct Loaded {
    module: Module,
}

impl Loaded {
    fn exports(&self) -> Vec<&str> {
        match &self.module {
            Module::Script(parsed, _) => parsed
                .exports
                .iter()
                .map(|(name, _)| name.as_str())
                .collect(),
            Module::Json(_) => vec!["default"],
        }
    }
}

struct Graph<'a> {
    files: &'a SourceFiles,
    done: Vec<Loaded>,
    index: BTreeMap<String, usize>,
    visiting: Vec<String>,
}

impl<'a> Graph<'a> {
    fn text(&self, path: &str) -> Result<&'a str, String> {
        match self.files.get(path) {
            Some(SourceContent::Text(text)) => Ok(text),
            Some(SourceContent::TooLarge) => Err(format!(
                "{path} is too large to run (a file can be at most {} KB)",
                MAX_BUNDLE_BYTES / 1024
            )),
            Some(SourceContent::NotText) => Err(format!("{path} is not a text file")),
            None => Err(format!("{path} does not exist in this project")),
        }
    }

    /// Load `path` and everything it imports; its position in `done`.
    fn load(&mut self, path: &str) -> Result<usize, String> {
        if let Some(index) = self.index.get(path) {
            return Ok(*index);
        }
        if self.visiting.iter().any(|visiting| visiting == path) {
            let mut chain = self.visiting.join(", then ");
            let _ = write!(chain, ", then {path} again");
            return Err(format!(
                "files import each other in a loop ({chain}); a file cannot import a file that imports it"
            ));
        }
        if self.visiting.len() >= MAX_IMPORT_DEPTH {
            return Err(format!(
                "files import one another more than {MAX_IMPORT_DEPTH} deep, which is the most one app can nest"
            ));
        }
        if self.done.len() + self.visiting.len() >= MAX_MODULES {
            return Err(format!(
                "it is made of more than {MAX_MODULES} files, which is the most one app can join"
            ));
        }
        let text = self.text(path)?;
        let module = if path.ends_with(".json") {
            serde_json::from_str::<serde_json::Value>(text)
                .map_err(|error| format!("{path} is not valid JSON ({error})"))?;
            Module::Json(text.to_owned())
        } else {
            let parsed = parse(text).map_err(|reason| format!("In {path}: {reason}"))?;
            self.visiting.push(path.to_owned());
            let mut dependencies = Vec::with_capacity(parsed.imports.len());
            for import in &parsed.imports {
                let target = resolve(path, &import.specifier)
                    .map_err(|reason| format!("In {path}: {reason}"))?;
                let index = self.load(&target).map_err(|reason| {
                    if reason.starts_with("In ")
                        || reason.contains("in a loop")
                        || reason.contains("deep, which")
                    {
                        reason
                    } else {
                        format!(
                            "In {path}: it imports \"{}\", but {reason}",
                            import.specifier
                        )
                    }
                })?;
                dependencies.push(index);
            }
            self.visiting.pop();
            self.check_names(path, &parsed, &dependencies)?;
            Module::Script(parsed, dependencies)
        };
        let index = self.done.len();
        self.done.push(Loaded { module });
        self.index.insert(path.to_owned(), index);
        Ok(index)
    }

    /// Every name a file imports must be exported by the file it names.
    fn check_names(
        &self,
        path: &str,
        parsed: &Parsed,
        dependencies: &[usize],
    ) -> Result<(), String> {
        let missing = |import: &Import, name: &str| {
            format!(
                "In {path}: it imports `{name}` from \"{}\", which does not export `{name}`",
                import.specifier
            )
        };
        for (import, dependency) in parsed.imports.iter().zip(dependencies) {
            let Some(loaded) = self.done.get(*dependency) else {
                continue;
            };
            let exports = loaded.exports();
            if import.default.is_some() && !exports.contains(&"default") {
                return Err(format!(
                    "In {path}: it imports a default from \"{}\", which has no `export default`",
                    import.specifier
                ));
            }
            if let Some((name, _)) = import
                .named
                .iter()
                .find(|(name, _)| !exports.contains(&name.as_str()))
            {
                return Err(missing(import, name));
            }
        }
        for (_, exported) in &parsed.exports {
            if let Exported::From { import, name } = exported
                && let (Some(source), Some(dependency)) =
                    (parsed.imports.get(*import), dependencies.get(*import))
                && let Some(loaded) = self.done.get(*dependency)
                && !loaded.exports().contains(&name.as_str())
            {
                return Err(missing(source, name));
            }
        }
        Ok(())
    }
}

fn module_name(index: usize) -> String {
    format!("__am_{index}")
}

fn emit(done: &[Loaded], entry: usize) -> String {
    let mut out = String::from(
        "// Built from the project's files. To change it, change the files, not this.\n",
    );
    for (index, loaded) in done.iter().enumerate() {
        let name = module_name(index);
        match &loaded.module {
            Module::Json(text) => {
                let literal = serde_json::Value::from(text.as_str()).to_string();
                let _ = writeln!(
                    out,
                    "const {name} = Object.freeze({{ __proto__: null, default: JSON.parse({literal}) }});"
                );
            }
            Module::Script(parsed, dependencies) => {
                let _ = writeln!(out, "const {name} = await (async () => {{");
                for (import, dependency) in parsed.imports.iter().zip(dependencies) {
                    let from = module_name(*dependency);
                    if let Some(local) = &import.namespace {
                        let _ = write!(out, "const {local} = {from}; ");
                    }
                    let mut fields: Vec<String> = Vec::new();
                    if let Some(local) = &import.default {
                        fields.push(format!("default: {local}"));
                    }
                    for (imported, local) in &import.named {
                        fields.push(format!("{imported}: {local}"));
                    }
                    if !fields.is_empty() {
                        let _ = write!(out, "const {{ {} }} = {from}; ", fields.join(", "));
                    }
                }
                out.push('\n');
                out.push_str(&parsed.body);
                out.push_str("\n;return Object.freeze({ __proto__: null");
                for (exported, source) in &parsed.exports {
                    match source {
                        Exported::Local(local) => {
                            let _ = write!(out, ", {exported}: {local}");
                        }
                        Exported::From { import, name } => {
                            let from = dependencies
                                .get(*import)
                                .map(|dependency| module_name(*dependency))
                                .unwrap_or_default();
                            let _ = write!(out, ", {exported}: {from}.{name}");
                        }
                    }
                }
                out.push_str(" });\n})();\n");
            }
        }
    }
    let Some(loaded) = done.get(entry) else {
        return out;
    };
    let from = module_name(entry);
    let mut names = Vec::new();
    for (position, exported) in loaded.exports().into_iter().enumerate() {
        let _ = writeln!(out, "const __am_export_{position} = {from}.{exported};");
        names.push(format!("__am_export_{position} as {exported}"));
    }
    let _ = writeln!(out, "export {{ {} }};", names.join(", "));
    out
}

/// Read the project file: the entry path and the unchecked manifest.
fn project_file(files: &SourceFiles) -> Result<(String, serde_json::Value), String> {
    let text = match files.get(PROJECT_FILE) {
        Some(SourceContent::Text(text)) => text,
        Some(_) => return Err(format!("{PROJECT_FILE} could not be read as text")),
        None => {
            return Err(format!(
                "the project has no {PROJECT_FILE} file, which says what the app may reach and where its code starts"
            ));
        }
    };
    let value: serde_json::Value = serde_json::from_str(text)
        .map_err(|error| format!("{PROJECT_FILE} is not valid ({error})"))?;
    // serde would read a list as the fields in order; only an object counts.
    if !value.is_object() {
        return Err(format!(
            "{PROJECT_FILE} is not valid (it must be an object)"
        ));
    }
    let file: ProjectFile = serde_json::from_value(value)
        .map_err(|error| format!("{PROJECT_FILE} is not valid ({error})"))?;
    if file.kind.as_deref().is_some_and(|kind| kind != "worker") {
        return Err(format!(
            "{PROJECT_FILE} says this project is not an app that runs on its own"
        ));
    }
    let named = file
        .entry
        .or(file.entry_points.map(|points| points.main))
        .unwrap_or_else(|| DEFAULT_ENTRY.to_owned());
    let entry = normalize(&[], named.strip_prefix("./").unwrap_or(&named))
        .filter(|path| !path.chars().any(char::is_control))
        .filter(|path| path.ends_with(".js") || path.ends_with(".mjs"))
        .ok_or_else(|| {
            format!("{PROJECT_FILE} names an entry that is not a .js or .mjs file in this project")
        })?;
    let manifest = file
        .manifest
        .filter(|manifest| !manifest.is_null())
        .unwrap_or_else(|| serde_json::json!({}));
    Ok((entry, manifest))
}

/// The entry file a project file names, for a caller that only needs to
/// know which file to replace.
pub fn entry_of(project_file_text: &str) -> Result<String, BundleError> {
    let mut files = SourceFiles::new();
    files.insert(
        PROJECT_FILE.to_owned(),
        SourceContent::Text(project_file_text.to_owned()),
    );
    project_file(&files)
        .map(|(entry, _)| entry)
        .map_err(BundleError)
}

/// The project paths `text`, the file at `path`, needs before it can be
/// built: for the project file its entry, for a script the files it
/// imports. Empty when the file cannot be read; the build then says why.
pub fn needs(path: &str, text: &str) -> Vec<String> {
    if path == PROJECT_FILE {
        return entry_of(text).into_iter().collect();
    }
    if path.ends_with(".json") {
        return Vec::new();
    }
    parse(text)
        .map(|parsed| {
            parsed
                .imports
                .iter()
                .filter_map(|import| resolve(path, &import.specifier).ok())
                .collect()
        })
        .unwrap_or_default()
}

/// Build the worker module of one project version from its files.
pub fn build(files: &SourceFiles) -> Result<WorkerBundle, BundleError> {
    let (entry, manifest) = project_file(files).map_err(BundleError)?;
    let mut graph = Graph {
        files,
        done: Vec::new(),
        index: BTreeMap::new(),
        visiting: Vec::new(),
    };
    let index = graph.load(&entry).map_err(BundleError)?;
    let exports_main = graph
        .done
        .get(index)
        .is_some_and(|loaded| loaded.exports().contains(&"main"));
    if !exports_main {
        return refuse(format!(
            "{entry} must export a function named main: export async function main({{ input, worker }}) {{ ... }}"
        ));
    }
    let source = emit(&graph.done, index);
    if source.len() > MAX_BUNDLE_BYTES {
        return refuse(format!(
            "the code is {} KB once its files are joined, and the most that can run is {} KB",
            source.len().div_ceil(1024),
            MAX_BUNDLE_BYTES / 1024
        ));
    }
    let sha256 = hex::encode(Sha256::digest(source.as_bytes()));
    Ok(WorkerBundle {
        entry,
        source,
        sha256,
        manifest,
    })
}
