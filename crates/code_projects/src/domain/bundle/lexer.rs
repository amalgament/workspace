//! A JavaScript tokenizer for the bundler: it tells code from comments,
//! strings, template literals (with nested `${}`) and regular expression
//! literals, so the bundler only acts on `import` and `export` tokens that
//! are code.
//!
//! It is a build check, not a security boundary: the sandbox a worker runs
//! in is what confines it. Where this tokenizer cannot be sure what a
//! character is, it refuses the file with a reason rather than guess:
//!
//! - outside strings, templates, comments and regular expressions, only
//!   ASCII is accepted (names must be ASCII); U+2028 and U+2029 are line
//!   breaks, as JavaScript reads them, and end a `//` comment;
//! - a `/` is a regular expression or a division by the token before it.
//!   After `)` it is a regular expression only when the parentheses belong
//!   to `if`, `while`, `for` or `with`. After `}` or the word `of` either
//!   reading is possible, so the file is refused;
//! - template literals nest at most [`MAX_TEMPLATE_DEPTH`] deep, the only
//!   recursion here.
//!
//! Hand-written rather than a `logos` grammar because JavaScript lexing is
//! context sensitive: what `/` means depends on what came before, and a
//! template literal nests code inside text.

/// Deepest nesting of template literals inside `${}`.
pub(super) const MAX_TEMPLATE_DEPTH: u32 = 32;

/// What a token is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// An identifier or keyword.
    Ident,
    /// One punctuator character, or `++` / `--`.
    Punct,
    /// A quoted string, quotes included.
    Str,
    /// A literal piece of a template, delimiters included.
    Template,
    /// A numeric literal.
    Number,
    /// A regular expression literal with its flags.
    Regex,
}

/// One token of a module's source.
#[derive(Debug, Clone, Copy)]
pub(super) struct Token {
    pub(super) kind: Kind,
    pub(super) start: usize,
    pub(super) end: usize,
    /// How many `(`, `[`, `{` and `${` are open around it. An opener and its
    /// closer carry the same depth.
    pub(super) depth: u32,
    /// Whether a line break separates it from the token before.
    pub(super) newline_before: bool,
    /// For a `)`: whether it closes the head of `if`, `while`, `for` or
    /// `with`, after which a statement (and so a regular expression) starts.
    control_head: bool,
}

impl Token {
    pub(super) fn text<'a>(&self, source: &'a str) -> &'a str {
        &source[self.start..self.end]
    }

    pub(super) fn is(&self, source: &str, kind: Kind, text: &str) -> bool {
        self.kind == kind && self.text(source) == text
    }

    pub(super) fn punct(&self, source: &str, text: &str) -> bool {
        self.is(source, Kind::Punct, text)
    }

    pub(super) fn word(&self, source: &str, text: &str) -> bool {
        self.is(source, Kind::Ident, text)
    }
}

/// Reserved words after which an expression starts, so `/` is a regular
/// expression. `await` and `yield` are reserved in module code.
const REGEX_AFTER: [&str; 13] = [
    "return",
    "typeof",
    "instanceof",
    "in",
    "new",
    "delete",
    "void",
    "throw",
    "case",
    "do",
    "else",
    "yield",
    "await",
];

/// Words whose parenthesized head is followed by a statement.
const CONTROL_WORDS: [&str; 4] = ["if", "while", "for", "with"];

/// U+2028 and U+2029, the two line breaks outside ASCII, are three bytes.
const LINE_SEPARATORS: [&str; 2] = ["\u{2028}", "\u{2029}"];

/// What a `/` is, by the token before it.
enum Slash {
    Regex,
    Division,
    /// Either reading is possible; the reason says what to change.
    Unclear(&'static str),
}

struct Lexer<'a> {
    source: &'a str,
    bytes: &'a [u8],
    at: usize,
    depth: u32,
    template_depth: u32,
    newline: bool,
    tokens: Vec<Token>,
    /// For each open `(`: whether it starts a control head.
    parens: Vec<bool>,
}

fn ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$'
}

fn ident_part(byte: u8) -> bool {
    ident_start(byte) || byte.is_ascii_digit()
}

impl Lexer<'_> {
    fn peek(&self, ahead: usize) -> Option<u8> {
        self.bytes.get(self.at + ahead).copied()
    }

    /// The byte length of a U+2028 or U+2029 at `at`, if one is there.
    fn line_separator(&self, at: usize) -> Option<usize> {
        let rest = self.source.get(at..)?;
        LINE_SEPARATORS
            .iter()
            .find(|separator| rest.starts_with(**separator))
            .map(|separator| separator.len())
    }

    fn push(&mut self, kind: Kind, start: usize, depth: u32) {
        self.push_marked(kind, start, depth, false);
    }

    fn push_marked(&mut self, kind: Kind, start: usize, depth: u32, control_head: bool) {
        self.tokens.push(Token {
            kind,
            start,
            end: self.at,
            depth,
            newline_before: self.newline,
            control_head,
        });
        self.newline = false;
    }

    /// What a `/` here is, judged by the token before it.
    fn slash(&self) -> Slash {
        let Some(last) = self.tokens.last() else {
            return Slash::Regex;
        };
        let text = last.text(self.source);
        // `x.return` and `x.of` are property names, which are values.
        let property = self
            .tokens
            .len()
            .checked_sub(2)
            .and_then(|before| self.tokens.get(before))
            .is_some_and(|before| before.punct(self.source, "."));
        match last.kind {
            Kind::Ident if property => Slash::Division,
            Kind::Ident if REGEX_AFTER.contains(&text) => Slash::Regex,
            Kind::Ident if text == "of" => Slash::Unclear(
                "a `/` right after the word `of` could be a division or a regular expression; put the regular expression in a variable first",
            ),
            Kind::Ident | Kind::Str | Kind::Number | Kind::Regex => Slash::Division,
            // A template piece that opens `${` is followed by an expression.
            Kind::Template if text.ends_with('{') => Slash::Regex,
            Kind::Template => Slash::Division,
            Kind::Punct => match text {
                ")" if last.control_head => Slash::Regex,
                ")" | "]" | "++" | "--" => Slash::Division,
                "}" => Slash::Unclear(
                    "a `/` right after `}` could be a division or a regular expression; put the regular expression in a variable or wrap the value before it in parentheses",
                ),
                _ => Slash::Regex,
            },
        }
    }

    /// The end of a regular expression literal starting at `self.at`, or
    /// `None` when the line ends first.
    fn regex_end(&self) -> Option<usize> {
        let mut at = self.at + 1;
        let mut in_class = false;
        loop {
            if self.line_separator(at).is_some() {
                return None;
            }
            match self.bytes.get(at).copied()? {
                b'\n' | b'\r' => return None,
                b'\\' => at += 1,
                b'[' => in_class = true,
                b']' => in_class = false,
                b'/' if !in_class => break,
                _ => {}
            }
            at += 1;
        }
        at += 1;
        while self.bytes.get(at).copied().is_some_and(ident_part) {
            at += 1;
        }
        Some(at)
    }

    fn string(&mut self, quote: u8) -> Result<(), String> {
        let start = self.at;
        self.at += 1;
        loop {
            match self.peek(0) {
                None | Some(b'\n' | b'\r') => return Err("a string is never closed".to_owned()),
                Some(b'\\') => self.at += 2,
                Some(byte) if byte == quote => {
                    self.at += 1;
                    break;
                }
                Some(_) => self.at += 1,
            }
        }
        self.push(Kind::Str, start, self.depth);
        Ok(())
    }

    /// A template literal from its opening backtick. Each literal piece is a
    /// token; the code inside `${}` is tokenized one level deeper.
    fn template(&mut self) -> Result<(), String> {
        if self.template_depth >= MAX_TEMPLATE_DEPTH {
            return Err(format!(
                "template strings are nested more than {MAX_TEMPLATE_DEPTH} deep"
            ));
        }
        self.template_depth += 1;
        let mut start = self.at;
        self.at += 1;
        loop {
            match self.peek(0) {
                None => return Err("a template string is never closed".to_owned()),
                Some(b'\\') => self.at += 2,
                Some(b'`') => {
                    self.at += 1;
                    self.push(Kind::Template, start, self.depth);
                    self.template_depth -= 1;
                    return Ok(());
                }
                Some(b'$') if self.peek(1) == Some(b'{') => {
                    self.at += 2;
                    self.push(Kind::Template, start, self.depth);
                    self.depth += 1;
                    self.code(true)?;
                    self.depth -= 1;
                    // `code` stopped on the closing brace of the `${`.
                    start = self.at;
                    self.at += 1;
                }
                Some(_) => self.at += 1,
            }
        }
    }

    /// Tokenize code. Inside a template's `${}` (`in_template`), stop on the
    /// brace that closes it, leaving `self.at` on that brace.
    fn code(&mut self, in_template: bool) -> Result<(), String> {
        let floor = self.depth;
        let paren_floor = self.parens.len();
        loop {
            let Some(byte) = self.peek(0) else {
                return if in_template {
                    Err("a template string is never closed".to_owned())
                } else if self.depth != floor {
                    Err("a bracket is never closed".to_owned())
                } else {
                    Ok(())
                };
            };
            let start = self.at;
            match byte {
                b'\n' | b'\r' => {
                    self.newline = true;
                    self.at += 1;
                }
                b' ' | b'\t' | 0x0b | 0x0c => self.at += 1,
                b'/' if self.peek(1) == Some(b'/') => {
                    // Ends at any line break JavaScript knows, so what
                    // follows U+2028 or U+2029 is read as code, as it runs.
                    while self.peek(0).is_some_and(|b| b != b'\n' && b != b'\r')
                        && self.line_separator(self.at).is_none()
                    {
                        self.at += 1;
                    }
                }
                b'/' if self.peek(1) == Some(b'*') => {
                    let rest = &self.source[self.at + 2..];
                    let close = rest
                        .find("*/")
                        .ok_or_else(|| "a comment is never closed".to_owned())?;
                    if rest[..close].contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
                        self.newline = true;
                    }
                    self.at += 2 + close + 2;
                }
                b'/' => match self.slash() {
                    Slash::Unclear(reason) => return Err(reason.to_owned()),
                    Slash::Division => {
                        self.at += 1;
                        self.push(Kind::Punct, start, self.depth);
                    }
                    Slash::Regex => {
                        self.at = self
                            .regex_end()
                            .ok_or("a regular expression is never closed")?;
                        self.push(Kind::Regex, start, self.depth);
                    }
                },
                b'\'' | b'"' => self.string(byte)?,
                b'`' => self.template()?,
                b'(' | b'[' | b'{' => {
                    if byte == b'(' {
                        self.parens.push(self.opens_control_head());
                    }
                    self.at += 1;
                    self.push(Kind::Punct, start, self.depth);
                    self.depth += 1;
                }
                b')' | b']' | b'}' => {
                    if self.depth == floor {
                        if in_template && byte == b'}' {
                            return Ok(());
                        }
                        return Err("a bracket is closed that was never opened".to_owned());
                    }
                    let control_head = byte == b')'
                        && self.parens.len() > paren_floor
                        && self.parens.pop().unwrap_or(false);
                    self.depth -= 1;
                    self.at += 1;
                    self.push_marked(Kind::Punct, start, self.depth, control_head);
                }
                b'0'..=b'9' => {
                    self.at += 1;
                    while let Some(next) = self.peek(0) {
                        let so_far = &self.source[start..self.at];
                        let exponent_sign = matches!(next, b'+' | b'-')
                            && (so_far.ends_with('e') || so_far.ends_with('E'))
                            && !so_far.starts_with("0x")
                            && !so_far.starts_with("0X");
                        if ident_part(next) || next == b'.' || exponent_sign {
                            self.at += 1;
                        } else {
                            break;
                        }
                    }
                    self.push(Kind::Number, start, self.depth);
                }
                byte if ident_start(byte) => {
                    while self.peek(0).is_some_and(ident_part) {
                        self.at += 1;
                    }
                    self.push(Kind::Ident, start, self.depth);
                }
                b'+' | b'-' if self.peek(1) == Some(byte) => {
                    self.at += 2;
                    self.push(Kind::Punct, start, self.depth);
                }
                byte if byte.is_ascii() => {
                    self.at += 1;
                    self.push(Kind::Punct, start, self.depth);
                }
                _ => match self.line_separator(self.at) {
                    Some(length) => {
                        self.newline = true;
                        self.at += length;
                    }
                    None => {
                        return Err(
                            "it uses a character outside plain ASCII in its code. Such characters are fine inside strings and comments, but names and spacing must be plain ASCII"
                                .to_owned(),
                        );
                    }
                },
            }
        }
    }

    /// Whether a `(` here starts the head of `if`, `while`, `for` or `with`
    /// (`for await (` included).
    fn opens_control_head(&self) -> bool {
        let mut before = self.tokens.iter().rev();
        let Some(last) = before.next() else {
            return false;
        };
        let last_text = last.text(self.source);
        if last.kind != Kind::Ident {
            return false;
        }
        // `x.if(...)` is a method call, not a control head.
        let after_dot =
            |token: Option<&Token>| token.is_some_and(|token| token.punct(self.source, "."));
        if CONTROL_WORDS.contains(&last_text) {
            return !after_dot(before.next());
        }
        if last_text == "await" {
            let previous = before.next();
            return previous.is_some_and(|token| token.word(self.source, "for"))
                && !after_dot(before.next());
        }
        false
    }
}

/// Tokenize one module. The error is a plain reason the source could not be
/// read as JavaScript.
pub(super) fn lex(source: &str) -> Result<Vec<Token>, String> {
    let mut lexer = Lexer {
        source,
        bytes: source.as_bytes(),
        at: 0,
        depth: 0,
        template_depth: 0,
        newline: true,
        tokens: Vec::new(),
        parens: Vec::new(),
    };
    // A byte order mark is not part of the first token.
    if source.starts_with('\u{feff}') {
        lexer.at = '\u{feff}'.len_utf8();
    }
    if source[lexer.at..].starts_with("#!") {
        return Err(
            "it starts with a `#!` line, which is not supported; remove that line".to_owned(),
        );
    }
    lexer.code(false)?;
    Ok(lexer.tokens)
}
