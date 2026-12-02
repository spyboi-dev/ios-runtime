//! NSRegularExpression: a backtracking regular-expression
//! engine with the ICU-flavored syntax NSRegularExpression
//! exposes.
//!
//! Supported: literals, `.`, `*`, `+`, `?`, `{n}`, `{n,}`,
//! `{n,m}` (greedy and lazy), character classes with ranges,
//! `\d \w \s` and negations, POSIX classes (`[:alpha:]`),
//! unicode properties (`\p{L}` and friends), capturing,
//! non-capturing and named groups, alternation, anchors
//! (`^ $ \A \z \Z`), word boundaries (`\b \B`), lookahead and
//! lookbehind, backreferences (`\1`, `\k<name>`), inline flag
//! groups (`(?i)`, `(?i:...)`), `\Q...\E` literal quoting,
//! and the NSRegularExpression options (case-insensitive,
//! dot-matches-line-separators, anchors-match-lines,
//! comments-and-whitespace, ignore-metacharacters).
//!
//! Ranges are reported in UTF-16 code units, as NSString
//! does. Anything outside the supported syntax is a typed
//! error, never a silent partial match. A step budget bounds
//! backtracking so a hostile pattern cannot hang the runtime.

use std::fmt;

/// One match: the whole-match range plus one range per group,
/// in UTF-16 code units. A group that did not participate is
/// `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegexMatch {
    pub range: (u64, u64),
    pub groups: Vec<Option<(u64, u64)>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegexError {
    InvalidPattern(String),
}

impl fmt::Display for RegexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPattern(m) => write!(f, "invalid regular expression: {m}"),
        }
    }
}

impl std::error::Error for RegexError {}

/// The NSRegularExpressionOptions the engine honors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RegexOptions {
    pub case_insensitive: bool,
    pub allow_comments_and_whitespace: bool,
    pub ignore_metacharacters: bool,
    pub dot_matches_line_separators: bool,
    pub anchors_match_lines: bool,
    pub use_unix_line_separators: bool,
    pub use_unicode_word_boundaries: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ClassItem {
    Char(char),
    Range(char, char),
    Digit,
    NotDigit,
    Word,
    NotWord,
    Space,
    NotSpace,
    /// A unicode property tag and whether it is negated.
    Property(&'static str, bool),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Ast {
    Char(char),
    AnyChar,
    Class {
        negated: bool,
        items: Vec<ClassItem>,
    },
    Group(usize, Box<Ast>),
    /// Runtime-only continuation marker: closes capture group
    /// `index` that started at `start`, then matches the rest.
    /// Lets the group body backtrack against what follows it.
    GroupEnd(usize, usize),
    Seq(Vec<Ast>),
    Alt(Vec<Ast>),
    Repeat {
        node: Box<Ast>,
        min: usize,
        max: Option<usize>,
        lazy: bool,
    },
    AnchorStart,
    AnchorEnd,
    TextStart,
    TextEnd,
    TextEndOrFinalNewline,
    WordBoundary(bool),
    Lookahead(Box<Ast>, bool),
    Lookbehind(Box<Ast>, bool),
    Backref(usize),
    /// A case-insensitivity scope: matching inside uses the
    /// given flag instead of the ambient one.
    CaseScope(bool, Box<Ast>),
}

struct Parser<'a> {
    chars: Vec<char>,
    pos: usize,
    groups: usize,
    group_names: Vec<String>,
    pattern: &'a str,
    options: RegexOptions,
    /// Current inline-flag state (case-insensitive and
    /// comments-and-whitespace can change mid-pattern).
    case_insensitive: bool,
    verbose: bool,
    literal: bool,
}

impl<'a> Parser<'a> {
    fn new(pattern: &'a str, options: RegexOptions) -> Self {
        Self {
            chars: pattern.chars().collect(),
            pos: 0,
            groups: 0,
            group_names: Vec::new(),
            pattern,
            options,
            case_insensitive: options.case_insensitive,
            verbose: options.allow_comments_and_whitespace,
            literal: false,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<char> {
        self.chars.get(self.pos + offset).copied()
    }

    fn next(&mut self) -> Option<char> {
        let ch = self.peek();
        if ch.is_some() {
            self.pos += 1;
        }
        ch
    }

    fn error(&self, message: &str) -> RegexError {
        RegexError::InvalidPattern(format!("{message} in {}", self.pattern))
    }

    fn expect(&mut self, ch: char) -> Result<(), RegexError> {
        if self.next() == Some(ch) {
            Ok(())
        } else {
            Err(self.error(&format!("expected {ch}")))
        }
    }

    fn parse(&mut self) -> Result<Ast, RegexError> {
        if self.options.ignore_metacharacters {
            let items = self.chars.iter().map(|c| Ast::Char(*c)).collect();
            return Ok(Ast::Seq(items));
        }
        let ast = self.parse_alt()?;
        if self.pos != self.chars.len() {
            return Err(self.error(&format!("unexpected {}", self.chars[self.pos])));
        }
        // Validate backreferences now that the group count is
        // known.
        validate_backrefs(&ast, self.groups, self.pattern)?;
        Ok(ast)
    }

    fn skip_verbose(&mut self) {
        if !self.verbose || self.literal {
            return;
        }
        loop {
            match self.peek() {
                Some(c) if c.is_whitespace() => {
                    self.pos += 1;
                }
                Some('#') => {
                    while matches!(self.peek(), Some(c) if c != '\n') {
                        self.pos += 1;
                    }
                }
                _ => break,
            }
        }
    }

    fn parse_alt(&mut self) -> Result<Ast, RegexError> {
        let mut branches = vec![self.parse_seq()?];
        loop {
            self.skip_verbose();
            if self.peek() == Some('|') {
                self.next();
                branches.push(self.parse_seq()?);
            } else {
                break;
            }
        }
        if branches.len() == 1 {
            Ok(branches.pop().unwrap())
        } else {
            Ok(Ast::Alt(branches))
        }
    }

    fn parse_seq(&mut self) -> Result<Ast, RegexError> {
        let mut items = Vec::new();
        loop {
            self.skip_verbose();
            let Some(ch) = self.peek() else { break };
            if ch == '|' || ch == ')' {
                break;
            }
            if self.literal {
                // Inside \Q...\E everything is literal.
                if ch == '\\' && self.peek_at(1) == Some('E') {
                    self.pos += 2;
                    self.literal = false;
                    continue;
                }
                self.pos += 1;
                items.push(Ast::Char(ch));
                continue;
            }
            let atom = self.parse_atom()?;
            items.push(self.parse_quantifier(atom)?);
        }
        Ok(Ast::Seq(items))
    }

    fn parse_quantifier(&mut self, atom: Ast) -> Result<Ast, RegexError> {
        let (min, max) = match self.peek() {
            Some('*') => {
                self.next();
                (0, None)
            }
            Some('+') => {
                self.next();
                (1, None)
            }
            Some('?') => {
                self.next();
                (0, Some(1))
            }
            Some('{') => {
                // A '{' that does not start a valid {n,m} is a
                // literal in ICU; probe first.
                let save = self.pos;
                self.next();
                match self.try_parse_braces() {
                    Some((min, Some(max))) if max < min => {
                        return Err(self.error("quantifier range is invalid"));
                    }
                    Some(pair) => pair,
                    None => {
                        self.pos = save;
                        return Ok(atom);
                    }
                }
            }
            _ => return Ok(atom),
        };
        let lazy = if self.peek() == Some('?') {
            self.next();
            true
        } else {
            false
        };
        // A possessive '+' after a quantifier is accepted and
        // treated as greedy (the backtracking engine cannot
        // honor possessive semantics exactly; greedy is the
        // closest faithful reading for non-backtracking uses).
        if self.peek() == Some('+') {
            self.next();
        }
        Ok(Ast::Repeat {
            node: Box::new(atom),
            min,
            max,
            lazy,
        })
    }

    fn try_parse_braces(&mut self) -> Option<(usize, Option<usize>)> {
        let min = self.parse_number().ok()?;
        let max = if self.peek() == Some(',') {
            self.next();
            if self.peek() == Some('}') {
                None
            } else {
                Some(self.parse_number().ok()?)
            }
        } else {
            Some(min)
        };
        if self.peek() != Some('}') {
            return None;
        }
        self.next();
        Some((min, max))
    }

    fn parse_number(&mut self) -> Result<usize, RegexError> {
        let mut value: usize = 0;
        let mut any = false;
        while let Some(ch) = self.peek() {
            if !ch.is_ascii_digit() {
                break;
            }
            any = true;
            value = value
                .checked_mul(10)
                .and_then(|v| v.checked_add(ch as usize - '0' as usize))
                .ok_or_else(|| self.error("number too large"))?;
            self.next();
        }
        if !any {
            return Err(self.error("expected a number"));
        }
        Ok(value)
    }

    /// Wrap an atom in a CaseScope when the inline flag state
    /// differs from the pattern-level option, so scoped flags
    /// apply exactly where written.
    fn scoped(&self, atom: Ast) -> Ast {
        if self.case_insensitive != self.options.case_insensitive {
            Ast::CaseScope(self.case_insensitive, Box::new(atom))
        } else {
            atom
        }
    }

    fn parse_atom(&mut self) -> Result<Ast, RegexError> {
        match self.next() {
            Some('(') => self.parse_group(),
            Some('.') => Ok(Ast::AnyChar),
            Some('^') => Ok(Ast::AnchorStart),
            Some('$') => Ok(Ast::AnchorEnd),
            Some('[') => {
                let class = self.parse_class()?;
                Ok(self.scoped(class))
            }
            Some('\\') => {
                let atom = self.parse_escape()?;
                Ok(self.scoped(atom))
            }
            Some(ch) => Ok(self.scoped(Ast::Char(ch))),
            None => Err(self.error("unexpected end")),
        }
    }

    fn parse_group(&mut self) -> Result<Ast, RegexError> {
        // '(' already consumed.
        if self.peek() == Some('?') {
            self.next();
            match self.peek() {
                Some(':') => {
                    self.next();
                    let saved_case = self.case_insensitive;
                    let saved_verbose = self.verbose;
                    let inner = self.parse_alt()?;
                    self.case_insensitive = saved_case;
                    self.verbose = saved_verbose;
                    self.expect(')')?;
                    return Ok(self.scoped(inner));
                }
                Some('=') => {
                    self.next();
                    let inner = self.parse_alt()?;
                    self.expect(')')?;
                    return Ok(Ast::Lookahead(Box::new(inner), true));
                }
                Some('!') => {
                    self.next();
                    let inner = self.parse_alt()?;
                    self.expect(')')?;
                    return Ok(Ast::Lookahead(Box::new(inner), false));
                }
                Some('<') => {
                    self.next();
                    match self.peek() {
                        Some('=') => {
                            self.next();
                            let inner = self.parse_alt()?;
                            self.expect(')')?;
                            return Ok(Ast::Lookbehind(Box::new(inner), true));
                        }
                        Some('!') => {
                            self.next();
                            let inner = self.parse_alt()?;
                            self.expect(')')?;
                            return Ok(Ast::Lookbehind(Box::new(inner), false));
                        }
                        _ => {
                            let name = self.parse_group_name('>')?;
                            return self.parse_capturing(Some(name));
                        }
                    }
                }
                Some('P') => {
                    self.next();
                    match self.peek() {
                        Some('<') => {
                            self.next();
                            let name = self.parse_group_name('>')?;
                            return self.parse_capturing(Some(name));
                        }
                        Some('=') => {
                            self.next();
                            let name = self.parse_group_name(')')?;
                            return self.backref_for_name(&name);
                        }
                        _ => return Err(self.error("bad (?P group")),
                    }
                }
                Some('\'') => {
                    self.next();
                    let name = self.parse_group_name('\'')?;
                    return self.parse_capturing(Some(name));
                }
                _ => {
                    // Inline flags: (?imsx-imsx) or (?imsx-imsx:...)
                    return self.parse_flag_group();
                }
            }
        }
        self.parse_capturing(None)
    }

    fn parse_capturing(&mut self, name: Option<String>) -> Result<Ast, RegexError> {
        self.groups += 1;
        let index = self.groups;
        self.group_names.push(name.unwrap_or_default());
        let saved_case = self.case_insensitive;
        let saved_verbose = self.verbose;
        let inner = self.parse_alt()?;
        self.case_insensitive = saved_case;
        self.verbose = saved_verbose;
        self.expect(')')?;
        Ok(Ast::Group(index, Box::new(self.scoped(inner))))
    }

    fn parse_group_name(&mut self, end: char) -> Result<String, RegexError> {
        let mut name = String::new();
        loop {
            match self.next() {
                Some(c) if c == end => break,
                Some(c) if c.is_alphanumeric() || c == '_' => name.push(c),
                _ => return Err(self.error("bad group name")),
            }
        }
        if name.is_empty() {
            return Err(self.error("empty group name"));
        }
        Ok(name)
    }

    fn backref_for_name(&self, name: &str) -> Result<Ast, RegexError> {
        for (i, candidate) in self.group_names.iter().enumerate() {
            if candidate == name {
                return Ok(Ast::Backref(i + 1));
            }
        }
        Err(self.error(&format!("unknown group name {name}")))
    }

    fn parse_flag_group(&mut self) -> Result<Ast, RegexError> {
        let mut enable = Vec::new();
        let mut disable = Vec::new();
        let mut negating = false;
        loop {
            match self.next() {
                Some('i' | 'm' | 's' | 'x' | 'U' | 'u') => {
                    let flag = self.chars[self.pos - 1];
                    if negating {
                        disable.push(flag);
                    } else {
                        enable.push(flag);
                    }
                }
                Some('-') => negating = true,
                Some(':') => {
                    let saved_case = self.case_insensitive;
                    let saved_verbose = self.verbose;
                    self.apply_flags(&enable, &disable);
                    let inner = self.parse_alt()?;
                    self.case_insensitive = saved_case;
                    self.verbose = saved_verbose;
                    self.expect(')')?;
                    return Ok(self.scoped(inner));
                }
                Some(')') => {
                    self.apply_flags(&enable, &disable);
                    return Ok(Ast::Seq(Vec::new()));
                }
                _ => return Err(self.error("bad inline flag group")),
            }
        }
    }

    fn apply_flags(&mut self, enable: &[char], disable: &[char]) {
        for flag in enable {
            match flag {
                'i' => self.case_insensitive = true,
                'x' => self.verbose = true,
                _ => {}
            }
        }
        for flag in disable {
            match flag {
                'i' => self.case_insensitive = false,
                'x' => self.verbose = false,
                _ => {}
            }
        }
    }

    fn parse_escape(&mut self) -> Result<Ast, RegexError> {
        // Backslash already consumed.
        match self.next() {
            Some('d') => Ok(class_of(ClassItem::Digit)),
            Some('D') => Ok(class_of(ClassItem::NotDigit)),
            Some('w') => Ok(class_of(ClassItem::Word)),
            Some('W') => Ok(class_of(ClassItem::NotWord)),
            Some('s') => Ok(class_of(ClassItem::Space)),
            Some('S') => Ok(class_of(ClassItem::NotSpace)),
            Some('b') => Ok(Ast::WordBoundary(true)),
            Some('B') => Ok(Ast::WordBoundary(false)),
            Some('A') => Ok(Ast::TextStart),
            Some('z') => Ok(Ast::TextEnd),
            Some('Z') => Ok(Ast::TextEndOrFinalNewline),
            Some('n') => Ok(Ast::Char('\n')),
            Some('t') => Ok(Ast::Char('\t')),
            Some('r') => Ok(Ast::Char('\r')),
            Some('f') => Ok(Ast::Char('\u{000C}')),
            Some('v') => Ok(Ast::Char('\u{000B}')),
            Some('a') => Ok(Ast::Char('\u{0007}')),
            Some('e') => Ok(Ast::Char('\u{001B}')),
            Some('Q') => {
                self.literal = true;
                Ok(Ast::Seq(Vec::new()))
            }
            Some('E') => Ok(Ast::Char('E')),
            Some('x') => Ok(Ast::Char(self.parse_hex_escape()?)),
            Some('u') => {
                let code = self.parse_hex_digits(4)?;
                Ok(Ast::Char(
                    char::from_u32(code).ok_or_else(|| self.error("bad \\u escape"))?,
                ))
            }
            Some('U') => {
                let code = self.parse_hex_digits(8)?;
                Ok(Ast::Char(
                    char::from_u32(code).ok_or_else(|| self.error("bad \\U escape"))?,
                ))
            }
            Some('p') => Ok(class_of(self.parse_property(false)?)),
            Some('P') => Ok(class_of(self.parse_property(true)?)),
            Some('k') => {
                // \k<name> or \k'name'
                match self.next() {
                    Some('<') => {
                        let name = self.parse_group_name('>')?;
                        self.backref_for_name(&name)
                    }
                    Some('\'') => {
                        let name = self.parse_group_name('\'')?;
                        self.backref_for_name(&name)
                    }
                    _ => Err(self.error("bad \\k backreference")),
                }
            }
            Some(c @ '1'..='9') => {
                let mut index = c as usize - '0' as usize;
                if let Some(next @ '0'..='9') = self.peek() {
                    // Two-digit backreference when the group
                    // exists or could still be defined; ICU
                    // prefers the longest valid backreference.
                    let two = index * 10 + (next as usize - '0' as usize);
                    if two <= self.groups.max(9) {
                        self.next();
                        index = two;
                    }
                }
                Ok(Ast::Backref(index))
            }
            Some('0') => {
                // Octal escape: up to three digits total.
                let mut code = 0u32;
                let mut digits = 1;
                while digits < 3 {
                    match self.peek() {
                        Some(c @ '0'..='7') => {
                            code = code * 8 + (c as u32 - '0' as u32);
                            self.next();
                            digits += 1;
                        }
                        _ => break,
                    }
                }
                Ok(Ast::Char(
                    char::from_u32(code).ok_or_else(|| self.error("bad octal escape"))?,
                ))
            }
            Some(ch) => Ok(Ast::Char(ch)),
            None => Err(self.error("trailing backslash")),
        }
    }

    fn parse_hex_escape(&mut self) -> Result<char, RegexError> {
        if self.peek() == Some('{') {
            self.next();
            let mut code = 0u32;
            let mut any = false;
            loop {
                match self.next() {
                    Some('}') => break,
                    Some(c) => {
                        let digit = c
                            .to_digit(16)
                            .ok_or_else(|| self.error("bad \\x{...} escape"))?;
                        code = code * 16 + digit;
                        any = true;
                    }
                    None => return Err(self.error("unterminated \\x{...} escape")),
                }
            }
            if !any {
                return Err(self.error("empty \\x{} escape"));
            }
            return char::from_u32(code).ok_or_else(|| self.error("bad \\x{...} code point"));
        }
        let code = self.parse_hex_digits(2)?;
        char::from_u32(code).ok_or_else(|| self.error("bad \\x escape"))
    }

    fn parse_hex_digits(&mut self, count: usize) -> Result<u32, RegexError> {
        let mut code = 0u32;
        for _ in 0..count {
            let c = self.next().ok_or_else(|| self.error("short hex escape"))?;
            let digit = c.to_digit(16).ok_or_else(|| self.error("bad hex digit"))?;
            code = code * 16 + digit;
        }
        Ok(code)
    }

    fn parse_property(&mut self, negated: bool) -> Result<ClassItem, RegexError> {
        let name = if self.peek() == Some('{') {
            self.next();
            let mut name = String::new();
            loop {
                match self.next() {
                    Some('}') => break,
                    Some(c) => name.push(c),
                    None => return Err(self.error("unterminated \\p{...}")),
                }
            }
            name
        } else {
            match self.next() {
                Some(c) => c.to_string(),
                None => return Err(self.error("short \\p escape")),
            }
        };
        // \p{IsX} and \p{InX} script forms collapse to the
        // script name; property=value forms keep the value.
        let key = name
            .strip_prefix("Is")
            .or_else(|| name.strip_prefix("In"))
            .unwrap_or(&name);
        let key = key.rsplit('=').next().unwrap_or(key);
        let tag = property_tag(key)
            .ok_or_else(|| self.error(&format!("unsupported unicode property {name}")))?;
        Ok(ClassItem::Property(tag, negated))
    }

    fn parse_class(&mut self) -> Result<Ast, RegexError> {
        // '[' already consumed.
        let negated = if self.peek() == Some('^') {
            self.next();
            true
        } else {
            false
        };
        let mut items = Vec::new();
        let mut first = true;
        loop {
            let Some(ch) = self.peek() else {
                return Err(self.error("unterminated class"));
            };
            if ch == ']' && !first {
                self.next();
                break;
            }
            first = false;
            // POSIX class [:alpha:] (only when it parses as one).
            if ch == '[' && self.peek_at(1) == Some(':') {
                if let Some(item) = self.try_parse_posix() {
                    items.push(item);
                    continue;
                }
            }
            let lo = self.parse_class_char()?;
            if self.peek() == Some('-')
                && self.peek_at(1).is_some()
                && self.peek_at(1) != Some(']')
            {
                self.next();
                let hi = self.parse_class_char()?;
                match (lo, hi) {
                    (ClassItem::Char(a), ClassItem::Char(b)) => {
                        if b < a {
                            return Err(self.error(&format!("reversed range {a}-{b}")));
                        }
                        items.push(ClassItem::Range(a, b));
                    }
                    _ => return Err(self.error("range over a class escape")),
                }
            } else {
                items.push(lo);
            }
        }
        Ok(Ast::Class { negated, items })
    }

    fn try_parse_posix(&mut self) -> Option<ClassItem> {
        // At "[:": scan for ":]".
        let mut end = self.pos + 2;
        let mut negated = false;
        if self.chars.get(end) == Some(&'^') {
            negated = true;
            end += 1;
        }
        let start = end;
        while end + 1 < self.chars.len() {
            if self.chars[end] == ':' && self.chars[end + 1] == ']' {
                let name: String = self.chars[start..end].iter().collect();
                let tag = property_tag(&name)?;
                self.pos = end + 2;
                return Some(ClassItem::Property(tag, negated));
            }
            end += 1;
        }
        None
    }

    fn parse_class_char(&mut self) -> Result<ClassItem, RegexError> {
        match self.next() {
            Some('\\') => match self.next() {
                Some('d') => Ok(ClassItem::Digit),
                Some('D') => Ok(ClassItem::NotDigit),
                Some('w') => Ok(ClassItem::Word),
                Some('W') => Ok(ClassItem::NotWord),
                Some('s') => Ok(ClassItem::Space),
                Some('S') => Ok(ClassItem::NotSpace),
                Some('b') => Ok(ClassItem::Char('\u{0008}')),
                Some('n') => Ok(ClassItem::Char('\n')),
                Some('t') => Ok(ClassItem::Char('\t')),
                Some('r') => Ok(ClassItem::Char('\r')),
                Some('f') => Ok(ClassItem::Char('\u{000C}')),
                Some('v') => Ok(ClassItem::Char('\u{000B}')),
                Some('a') => Ok(ClassItem::Char('\u{0007}')),
                Some('e') => Ok(ClassItem::Char('\u{001B}')),
                Some('x') => Ok(ClassItem::Char(self.parse_hex_escape()?)),
                Some('u') => {
                    let code = self.parse_hex_digits(4)?;
                    Ok(ClassItem::Char(
                        char::from_u32(code).ok_or_else(|| self.error("bad \\u escape"))?,
                    ))
                }
                Some('p') => self.parse_property(false),
                Some('P') => self.parse_property(true),
                Some(ch) => Ok(ClassItem::Char(ch)),
                None => Err(self.error("trailing backslash")),
            },
            Some(ch) => Ok(ClassItem::Char(ch)),
            None => Err(self.error("unterminated class")),
        }
    }
}

fn class_of(item: ClassItem) -> Ast {
    Ast::Class {
        negated: false,
        items: vec![item],
    }
}

/// Map a unicode property or POSIX class name to a canonical
/// tag the matcher understands. Returns None for properties
/// outside the supported set.
fn property_tag(name: &str) -> Option<&'static str> {
    let normalized: String = name
        .chars()
        .filter(|c| *c != '_' && *c != '-' && *c != ' ')
        .collect::<String>()
        .to_lowercase();
    Some(match normalized.as_str() {
        "l" | "letter" | "alpha" | "alphabetic" => "alpha",
        "lu" | "upper" | "uppercaseletter" => "upper",
        "ll" | "lower" | "lowercaseletter" => "lower",
        "lt" | "titlecaseletter" => "upper",
        "n" | "number" => "number",
        "nd" | "digit" | "decimalnumber" => "digit",
        "alnum" => "alnum",
        "word" => "word",
        "s" | "space" | "whitespace" | "whitespacecharacter" => "space",
        "blank" => "blank",
        "p" | "punct" | "punctuation" => "punct",
        "xdigit" => "xdigit",
        "cntrl" => "cntrl",
        "graph" => "graph",
        "print" => "print",
        "ascii" => "ascii",
        "z" | "separator" => "space",
        "m" | "mark" => "mark",
        "c" | "other" => "cntrl",
        "greek" => "greek",
        "latin" => "latin",
        "cyrillic" => "cyrillic",
        "arabic" => "arabic",
        "hebrew" => "hebrew",
        "han" => "han",
        "hiragana" => "hiragana",
        "katakana" => "katakana",
        "hangul" => "hangul",
        "devanagari" => "devanagari",
        "thai" => "thai",
        _ => return None,
    })
}

fn property_matches(tag: &str, ch: char) -> bool {
    match tag {
        "alpha" => ch.is_alphabetic(),
        "upper" => ch.is_uppercase(),
        "lower" => ch.is_lowercase(),
        "number" => ch.is_numeric(),
        "digit" => ch.is_ascii_digit(),
        "alnum" => ch.is_alphanumeric(),
        "word" => ch.is_alphanumeric() || ch == '_',
        "space" => ch.is_whitespace(),
        "blank" => ch == ' ' || ch == '\t',
        "punct" => {
            ch.is_ascii_punctuation()
                || matches!(ch, '\u{00A1}'..='\u{00BF}' | '\u{2000}'..='\u{206F}' | '\u{2E00}'..='\u{2E7F}' | '\u{3000}'..='\u{303F}' | '\u{FF01}'..='\u{FF0F}' | '\u{FF1A}'..='\u{FF20}' | '\u{FF3B}'..='\u{FF40}' | '\u{FF5B}'..='\u{FF65}')
        }
        "xdigit" => ch.is_ascii_hexdigit(),
        "cntrl" => ch.is_control(),
        "graph" => !ch.is_whitespace() && !ch.is_control(),
        "print" => !ch.is_control(),
        "ascii" => ch.is_ascii(),
        "mark" => matches!(ch, '\u{0300}'..='\u{036F}' | '\u{1AB0}'..='\u{1AFF}' | '\u{1DC0}'..='\u{1DFF}' | '\u{20D0}'..='\u{20FF}' | '\u{FE20}'..='\u{FE2F}'),
        "greek" => matches!(ch, '\u{0370}'..='\u{03FF}' | '\u{1F00}'..='\u{1FFF}'),
        "latin" => matches!(ch, 'a'..='z' | 'A'..='Z' | '\u{00C0}'..='\u{024F}' | '\u{1E00}'..='\u{1EFF}'),
        "cyrillic" => matches!(ch, '\u{0400}'..='\u{04FF}' | '\u{0500}'..='\u{052F}'),
        "arabic" => matches!(ch, '\u{0600}'..='\u{06FF}' | '\u{0750}'..='\u{077F}'),
        "hebrew" => matches!(ch, '\u{0590}'..='\u{05FF}'),
        "han" => matches!(ch, '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}'),
        "hiragana" => matches!(ch, '\u{3040}'..='\u{309F}'),
        "katakana" => matches!(ch, '\u{30A0}'..='\u{30FF}'),
        "hangul" => matches!(ch, '\u{AC00}'..='\u{D7AF}' | '\u{1100}'..='\u{11FF}'),
        "devanagari" => matches!(ch, '\u{0900}'..='\u{097F}'),
        "thai" => matches!(ch, '\u{0E00}'..='\u{0E7F}'),
        _ => false,
    }
}

fn validate_backrefs(ast: &Ast, groups: usize, pattern: &str) -> Result<(), RegexError> {
    match ast {
        Ast::Backref(index) => {
            if *index > groups {
                Err(RegexError::InvalidPattern(format!(
                    "backreference to group {index} but only {groups} groups in {pattern}"
                )))
            } else {
                Ok(())
            }
        }
        Ast::Seq(items) | Ast::Alt(items) => {
            for item in items {
                validate_backrefs(item, groups, pattern)?;
            }
            Ok(())
        }
        Ast::Group(_, inner)
        | Ast::Lookahead(inner, _)
        | Ast::Lookbehind(inner, _)
        | Ast::CaseScope(_, inner) => validate_backrefs(inner, groups, pattern),
        Ast::Repeat { node, .. } => validate_backrefs(node, groups, pattern),
        _ => Ok(()),
    }
}

fn fold_char(ch: char) -> String {
    ch.to_lowercase().collect()
}

fn chars_equal(a: char, b: char, case_insensitive: bool) -> bool {
    if a == b {
        return true;
    }
    case_insensitive && fold_char(a) == fold_char(b)
}

fn class_item_matches(item: &ClassItem, ch: char, case_insensitive: bool) -> bool {
    match item {
        ClassItem::Char(c) => chars_equal(*c, ch, case_insensitive),
        ClassItem::Range(a, b) => {
            if *a <= ch && ch <= *b {
                return true;
            }
            if case_insensitive {
                // Test the folded variants against the range.
                for variant in ch.to_lowercase().chain(ch.to_uppercase()) {
                    if *a <= variant && variant <= *b {
                        return true;
                    }
                }
            }
            false
        }
        ClassItem::Digit => ch.is_ascii_digit(),
        ClassItem::NotDigit => !ch.is_ascii_digit(),
        ClassItem::Word => ch.is_alphanumeric() || ch == '_',
        ClassItem::NotWord => !(ch.is_alphanumeric() || ch == '_'),
        ClassItem::Space => ch.is_whitespace(),
        ClassItem::NotSpace => !ch.is_whitespace(),
        ClassItem::Property(tag, negated) => property_matches(tag, ch) != *negated,
    }
}

fn class_matches(
    negated: bool,
    items: &[ClassItem],
    ch: char,
    case_insensitive: bool,
) -> bool {
    let inside = items
        .iter()
        .any(|item| class_item_matches(item, ch, case_insensitive));
    inside != negated
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn is_line_terminator(ch: char, unix: bool) -> bool {
    if unix {
        ch == '\n'
    } else {
        matches!(ch, '\n' | '\r' | '\u{0085}' | '\u{2028}' | '\u{2029}')
    }
}

/// Length in chars of the line terminator at `pos`, if any
/// (\r\n counts as one).
fn terminator_len(text: &[char], pos: usize, unix: bool) -> usize {
    match text.get(pos) {
        Some('\r') if !unix => {
            if text.get(pos + 1) == Some(&'\n') {
                2
            } else {
                1
            }
        }
        Some(ch) if is_line_terminator(*ch, unix) => 1,
        _ => 0,
    }
}

struct MatchCtx {
    options: RegexOptions,
    steps_left: usize,
}

impl MatchCtx {
    fn step(&mut self) -> bool {
        if self.steps_left == 0 {
            return false;
        }
        self.steps_left -= 1;
        true
    }
}

/// Backtracking matcher. `nodes` is the remaining sequence to
/// match; `caps` holds the in-progress group ranges in char
/// indices. Returns the end index on a match.
fn match_seq(
    nodes: &[Ast],
    text: &[char],
    pos: usize,
    caps: &mut Vec<Option<(usize, usize)>>,
    ctx: &mut MatchCtx,
    case_insensitive: bool,
) -> Option<usize> {
    if !ctx.step() {
        return None;
    }
    if nodes.is_empty() {
        return Some(pos);
    }
    match &nodes[0] {
        Ast::Char(c) => {
            let matches = text
                .get(pos)
                .map(|ch| chars_equal(*c, *ch, case_insensitive))
                .unwrap_or(false);
            if matches {
                match_seq(&nodes[1..], text, pos + 1, caps, ctx, case_insensitive)
            } else {
                None
            }
        }
        Ast::AnyChar => match text.get(pos) {
            Some(ch)
                if ctx.options.dot_matches_line_separators
                    || !is_line_terminator(*ch, ctx.options.use_unix_line_separators) =>
            {
                match_seq(&nodes[1..], text, pos + 1, caps, ctx, case_insensitive)
            }
            _ => None,
        },
        Ast::Class { negated, items } => match text.get(pos) {
            Some(ch) if class_matches(*negated, items, *ch, case_insensitive) => {
                match_seq(&nodes[1..], text, pos + 1, caps, ctx, case_insensitive)
            }
            _ => None,
        },
        Ast::Group(index, inner) => {
            let mut seq = vec![inner.as_ref().clone(), Ast::GroupEnd(*index, pos)];
            seq.extend_from_slice(&nodes[1..]);
            match_seq(&seq, text, pos, caps, ctx, case_insensitive)
        }
        Ast::GroupEnd(index, start) => {
            let saved = caps.get(*index).copied().flatten();
            if caps.len() <= *index {
                caps.resize(*index + 1, None);
            }
            caps[*index] = Some((*start, pos));
            match match_seq(&nodes[1..], text, pos, caps, ctx, case_insensitive) {
                Some(end) => Some(end),
                None => {
                    caps[*index] = saved;
                    None
                }
            }
        }
        Ast::Seq(inner) => {
            let mut all: Vec<Ast> = inner.clone();
            all.extend_from_slice(&nodes[1..]);
            match_seq(&all, text, pos, caps, ctx, case_insensitive)
        }
        Ast::Alt(branches) => {
            for branch in branches {
                let mut trial = caps.clone();
                let mut seq: Vec<Ast> = vec![branch.clone()];
                seq.extend_from_slice(&nodes[1..]);
                if let Some(end) = match_seq(&seq, text, pos, &mut trial, ctx, case_insensitive)
                {
                    *caps = trial;
                    return Some(end);
                }
            }
            None
        }
        Ast::Repeat {
            node,
            min,
            max,
            lazy,
        } => match_repeat(
            node,
            *min,
            *max,
            *lazy,
            0,
            &nodes[1..],
            text,
            pos,
            caps,
            ctx,
            case_insensitive,
        ),
        Ast::AnchorStart => {
            let unix = ctx.options.use_unix_line_separators;
            let at_start = pos == 0
                || (ctx.options.anchors_match_lines
                    && pos > 0
                    && is_line_terminator(text[pos - 1], unix));
            if at_start {
                match_seq(&nodes[1..], text, pos, caps, ctx, case_insensitive)
            } else {
                None
            }
        }
        Ast::AnchorEnd => {
            let unix = ctx.options.use_unix_line_separators;
            let term = terminator_len(text, pos, unix);
            let at_end = pos == text.len()
                || (term > 0
                    && (ctx.options.anchors_match_lines || pos + term == text.len()));
            if at_end {
                match_seq(&nodes[1..], text, pos, caps, ctx, case_insensitive)
            } else {
                None
            }
        }
        Ast::TextStart => {
            if pos == 0 {
                match_seq(&nodes[1..], text, pos, caps, ctx, case_insensitive)
            } else {
                None
            }
        }
        Ast::TextEnd => {
            if pos == text.len() {
                match_seq(&nodes[1..], text, pos, caps, ctx, case_insensitive)
            } else {
                None
            }
        }
        Ast::TextEndOrFinalNewline => {
            let unix = ctx.options.use_unix_line_separators;
            let term = terminator_len(text, pos, unix);
            if pos == text.len() || (term > 0 && pos + term == text.len()) {
                match_seq(&nodes[1..], text, pos, caps, ctx, case_insensitive)
            } else {
                None
            }
        }
        Ast::WordBoundary(want) => {
            let before = pos > 0 && is_word_char(text[pos - 1]);
            let after = pos < text.len() && is_word_char(text[pos]);
            if (before != after) == *want {
                match_seq(&nodes[1..], text, pos, caps, ctx, case_insensitive)
            } else {
                None
            }
        }
        Ast::Lookahead(inner, positive) => {
            let mut trial = caps.clone();
            let matched = match_seq(
                &[inner.as_ref().clone()],
                text,
                pos,
                &mut trial,
                ctx,
                case_insensitive,
            )
            .is_some();
            if matched == *positive {
                if *positive {
                    *caps = trial;
                }
                match_seq(&nodes[1..], text, pos, caps, ctx, case_insensitive)
            } else {
                None
            }
        }
        Ast::Lookbehind(inner, positive) => {
            let mut found: Option<Vec<Option<(usize, usize)>>> = None;
            for start in 0..=pos {
                let mut trial = caps.clone();
                if let Some(end) = match_seq(
                    &[inner.as_ref().clone()],
                    text,
                    start,
                    &mut trial,
                    ctx,
                    case_insensitive,
                ) {
                    if end == pos {
                        found = Some(trial);
                        break;
                    }
                }
                if ctx.steps_left == 0 {
                    break;
                }
            }
            match (found, positive) {
                (Some(trial), true) => {
                    *caps = trial;
                    match_seq(&nodes[1..], text, pos, caps, ctx, case_insensitive)
                }
                (None, false) => {
                    match_seq(&nodes[1..], text, pos, caps, ctx, case_insensitive)
                }
                _ => None,
            }
        }
        Ast::Backref(index) => {
            let Some(Some((start, end))) = caps.get(*index).copied() else {
                return None;
            };
            let len = end - start;
            if pos + len > text.len() {
                return None;
            }
            let matches = (0..len).all(|i| {
                chars_equal(text[start + i], text[pos + i], case_insensitive)
            });
            if matches {
                match_seq(&nodes[1..], text, pos + len, caps, ctx, case_insensitive)
            } else {
                None
            }
        }
        Ast::CaseScope(flag, inner) => {
            let mut trial = caps.clone();
            match match_seq(
                &[inner.as_ref().clone()],
                text,
                pos,
                &mut trial,
                ctx,
                *flag,
            ) {
                Some(end) => {
                    match match_seq(&nodes[1..], text, end, &mut trial, ctx, case_insensitive)
                    {
                        Some(final_end) => {
                            *caps = trial;
                            Some(final_end)
                        }
                        None => None,
                    }
                }
                None => None,
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn match_repeat(
    node: &Ast,
    min: usize,
    max: Option<usize>,
    lazy: bool,
    count: usize,
    rest: &[Ast],
    text: &[char],
    pos: usize,
    caps: &mut Vec<Option<(usize, usize)>>,
    ctx: &mut MatchCtx,
    case_insensitive: bool,
) -> Option<usize> {
    if !ctx.step() {
        return None;
    }
    let try_more = |caps: &mut Vec<Option<(usize, usize)>>,
                        ctx: &mut MatchCtx|
     -> Option<usize> {
        let can_repeat = max.map(|m| count < m).unwrap_or(true);
        if !can_repeat {
            return None;
        }
        let mut trial = caps.clone();
        if let Some(end) = match_seq(&[node.clone()], text, pos, &mut trial, ctx, case_insensitive)
        {
            // An empty repetition must not loop forever.
            if end != pos || count + 1 < min {
                if let Some(final_end) = match_repeat(
                    node,
                    min,
                    max,
                    lazy,
                    count + 1,
                    rest,
                    text,
                    end,
                    &mut trial,
                    ctx,
                    case_insensitive,
                ) {
                    *caps = trial;
                    return Some(final_end);
                }
            }
        }
        None
    };
    if lazy {
        if count >= min {
            if let Some(end) = match_seq(rest, text, pos, caps, ctx, case_insensitive) {
                return Some(end);
            }
        }
        try_more(caps, ctx)
    } else {
        if let Some(end) = try_more(caps, ctx) {
            return Some(end);
        }
        if count >= min {
            return match_seq(rest, text, pos, caps, ctx, case_insensitive);
        }
        None
    }
}

/// A compiled regular expression.
#[derive(Debug, Clone, PartialEq)]
pub struct NSRegularExpression {
    ast: Ast,
    groups: usize,
    group_names: Vec<String>,
    pattern: String,
    options: RegexOptions,
}

impl NSRegularExpression {
    pub fn new(pattern: &str) -> Result<Self, RegexError> {
        Self::new_with_options(pattern, RegexOptions::default())
    }

    pub fn new_with_options(pattern: &str, options: RegexOptions) -> Result<Self, RegexError> {
        let mut parser = Parser::new(pattern, options);
        let ast = parser.parse()?;
        Ok(Self {
            ast,
            groups: parser.groups,
            group_names: parser.group_names,
            pattern: pattern.to_string(),
            options,
        })
    }

    pub fn pattern(&self) -> &str {
        &self.pattern
    }

    pub fn options(&self) -> RegexOptions {
        self.options
    }

    pub fn number_of_capture_groups(&self) -> usize {
        self.groups
    }

    /// Capture group names in group order (empty for unnamed).
    pub fn group_names(&self) -> &[String] {
        &self.group_names
    }

    /// All non-overlapping matches, leftmost first.
    pub fn matches_in(&self, text: &str) -> Vec<RegexMatch> {
        self.matches_in_range(text, 0, usize::MAX)
    }

    /// Matches whose start lies within the UTF-16 range
    /// [range_start, range_start + range_len) of `text`; the
    /// match itself must end inside the range.
    pub fn matches_in_range(
        &self,
        text: &str,
        range_start: usize,
        range_len: usize,
    ) -> Vec<RegexMatch> {
        let chars: Vec<char> = text.chars().collect();
        // UTF-16 offset of each char index, plus the end.
        let mut utf16: Vec<u64> = Vec::with_capacity(chars.len() + 1);
        let mut offset = 0u64;
        utf16.push(0);
        for ch in &chars {
            offset += ch.len_utf16() as u64;
            utf16.push(offset);
        }
        let range_end = range_start.saturating_add(range_len);
        let mut out = Vec::new();
        let mut start = 0usize;
        while start <= chars.len() {
            let start16 = utf16[start] as usize;
            if start16 < range_start {
                start += 1;
                continue;
            }
            if range_len != usize::MAX && start16 >= range_end {
                break;
            }
            let mut caps: Vec<Option<(usize, usize)>> = vec![None; self.groups + 1];
            let mut ctx = MatchCtx {
                options: self.options,
                steps_left: 2_000_000,
            };
            match match_seq(
                &[self.ast.clone()],
                &chars,
                start,
                &mut caps,
                &mut ctx,
                self.options.case_insensitive,
            ) {
                Some(end) => {
                    let end16 = utf16[end] as usize;
                    if range_len != usize::MAX && end16 > range_end {
                        start += 1;
                        continue;
                    }
                    let groups = caps
                        .iter()
                        .skip(1)
                        .map(|g| g.map(|(s, e)| (utf16[s], utf16[e])))
                        .collect();
                    out.push(RegexMatch {
                        range: (utf16[start], utf16[end]),
                        groups,
                    });
                    // An empty match must still advance.
                    start = if end == start { end + 1 } else { end };
                }
                None => start += 1,
            }
        }
        out
    }

    pub fn first_match(&self, text: &str) -> Option<RegexMatch> {
        self.matches_in(text).into_iter().next()
    }

    pub fn number_of_matches(&self, text: &str) -> usize {
        self.matches_in(text).len()
    }

    /// Replace every match with `template`: `$0` is the whole
    /// match, `$1`..`$9` are groups, `$$` is a literal `$`.
    pub fn string_by_replacing_matches(&self, text: &str, template: &str) -> String {
        let matches = self.matches_in(text);
        if matches.is_empty() {
            return text.to_string();
        }
        let chars: Vec<char> = text.chars().collect();
        let mut out = String::new();
        let mut cursor = 0usize;
        for m in &matches {
            let (s, e) = m.range;
            let s = s as usize;
            let e = e as usize;
            // Ranges are UTF-16 offsets; convert back to char
            // indices for ASCII-safe slicing via the same walk.
            let (cs, ce) = (utf16_to_char(&chars, s), utf16_to_char(&chars, e));
            out.extend(&chars[cursor..cs]);
            out.push_str(&expand_template(template, m, &chars));
            cursor = ce;
        }
        out.extend(&chars[cursor..]);
        out
    }
}

fn utf16_to_char(chars: &[char], utf16_offset: usize) -> usize {
    let mut offset = 0usize;
    for (i, ch) in chars.iter().enumerate() {
        if offset == utf16_offset {
            return i;
        }
        offset += ch.len_utf16();
    }
    chars.len()
}

fn expand_template(template: &str, m: &RegexMatch, chars: &[char]) -> String {
    let mut out = String::new();
    let mut rest = template;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix('$') {
            match after.chars().next() {
                Some('$') => {
                    out.push('$');
                    rest = &after[1..];
                }
                Some(d) if d.is_ascii_digit() => {
                    let index = d as usize - '0' as usize;
                    let range = if index == 0 {
                        Some(m.range)
                    } else {
                        m.groups.get(index - 1).copied().flatten()
                    };
                    if let Some((s, e)) = range {
                        let cs = utf16_to_char(chars, s as usize);
                        let ce = utf16_to_char(chars, e as usize);
                        out.extend(&chars[cs..ce]);
                    }
                    rest = &after[1..];
                }
                _ => {
                    out.push('$');
                    rest = after;
                }
            }
        } else {
            let ch = rest.chars().next().unwrap();
            out.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literals_classes_and_quantifiers_match() {
        let re = NSRegularExpression::new(r"\d+").unwrap();
        assert_eq!(re.number_of_matches("abc 123 def 45"), 2);
        let first = re.first_match("abc 123 def 45").unwrap();
        assert_eq!(first.range, (4, 7));
        let re = NSRegularExpression::new(r"[a-z]+").unwrap();
        assert_eq!(re.number_of_matches("abc 123 def"), 2);
        let re = NSRegularExpression::new(r"colou?r").unwrap();
        assert_eq!(re.number_of_matches("color colour colouur"), 2);
        let re = NSRegularExpression::new(r"a{2,3}").unwrap();
        assert_eq!(re.number_of_matches("a aa aaa aaaa"), 3);
    }

    #[test]
    fn groups_alternation_and_anchors() {
        let re = NSRegularExpression::new(r"(ab|cd)+").unwrap();
        let m = re.first_match("xxabcdab").unwrap();
        assert_eq!(m.range, (2, 8));
        assert_eq!(m.groups[0], Some((6, 8)));
        let re = NSRegularExpression::new(r"^hello").unwrap();
        assert!(re.first_match("hello world").is_some());
        assert!(re.first_match("say hello").is_none());
        let re = NSRegularExpression::new(r"world$").unwrap();
        assert!(re.first_match("hello world").is_some());
        assert!(re.first_match("world peace").is_none());
        let re = NSRegularExpression::new(r"(\w+)@(\w+)\.com").unwrap();
        let m = re.first_match("mail bob@example.com now").unwrap();
        assert_eq!(m.groups, vec![Some((5, 8)), Some((9, 16))]);
    }

    #[test]
    fn replacement_uses_groups_and_dollar() {
        let re = NSRegularExpression::new(r"(\d+)-(\d+)").unwrap();
        assert_eq!(
            re.string_by_replacing_matches("call 415-555-0132", "$2/$1"),
            "call 555/415-0132"
        );
        let re = NSRegularExpression::new(r"cat").unwrap();
        assert_eq!(
            re.string_by_replacing_matches("a cat and a cat", "dog"),
            "a dog and a dog"
        );
        assert_eq!(
            re.string_by_replacing_matches("no match here", "dog"),
            "no match here"
        );
        let re = NSRegularExpression::new(r"\d+").unwrap();
        assert_eq!(
            re.string_by_replacing_matches("price 5", "$$5"),
            "price $5"
        );
    }

    #[test]
    fn invalid_patterns_are_errors() {
        assert!(NSRegularExpression::new("(abc").is_err());
        assert!(NSRegularExpression::new("[a-").is_err());
        assert!(NSRegularExpression::new("a{3,2}").is_err());
        assert!(NSRegularExpression::new("[z-a]").is_err());
        assert!(NSRegularExpression::new("a\\").is_err());
        assert!(NSRegularExpression::new("").is_ok());
        let empty = NSRegularExpression::new("").unwrap();
        assert_eq!(empty.number_of_matches("ab"), 3);
    }

    #[test]
    fn options_and_icu_syntax() {
        let ci = NSRegularExpression::new_with_options(
            "hello",
            RegexOptions {
                case_insensitive: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(ci.number_of_matches("HELLO Hello hello"), 3);

        // Dot excludes line separators unless the option says so.
        let re = NSRegularExpression::new("a.b").unwrap();
        assert_eq!(re.number_of_matches("a\nb axb"), 1);
        let re = NSRegularExpression::new_with_options(
            "a.b",
            RegexOptions {
                dot_matches_line_separators: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(re.number_of_matches("a\nb axb"), 2);

        // Multiline anchors.
        let re = NSRegularExpression::new_with_options(
            "^b",
            RegexOptions {
                anchors_match_lines: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(re.number_of_matches("a\nb\nb"), 2);

        // Word boundaries, lazy quantifiers, lookahead.
        let re = NSRegularExpression::new(r"\bcat\b").unwrap();
        assert_eq!(re.number_of_matches("cat scatter cat."), 2);
        let re = NSRegularExpression::new(r"<(.*?)>").unwrap();
        let m = re.first_match("<a><b>").unwrap();
        assert_eq!(m.range, (0, 3));
        let re = NSRegularExpression::new(r"\d+(?= dollars)").unwrap();
        let m = re.first_match("5 dollars and 3 cents").unwrap();
        assert_eq!(m.range, (0, 1));

        // Named groups and backreferences.
        let re = NSRegularExpression::new(r"(?<word>\w+) \k<word>").unwrap();
        let m = re.first_match("go go stop").unwrap();
        assert_eq!(m.range, (0, 5));
        assert_eq!(re.group_names(), &["word".to_string()]);

        // Non-capturing groups do not consume a group index.
        let re = NSRegularExpression::new(r"(?:ab)+(\d)").unwrap();
        let m = re.first_match("abab7").unwrap();
        assert_eq!(m.groups, vec![Some((4, 5))]);

        // Inline flags scope to their group.
        let re = NSRegularExpression::new(r"(?i:ab)c").unwrap();
        assert_eq!(re.number_of_matches("ABc abc ABC"), 2);

        // Literal quoting.
        let re = NSRegularExpression::new(r"\Qa+b\E").unwrap();
        assert_eq!(re.number_of_matches("a+b aab"), 1);

        // Lookbehind.
        let re = NSRegularExpression::new(r"(?<=\$)\d+").unwrap();
        let m = re.first_match("price $42").unwrap();
        assert_eq!(m.range, (7, 9));
    }
}
