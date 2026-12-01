//! NSRegularExpression: a small regular-expression subset.
//!
//! Supports literals, `.`, `*`, `+`, `?`, `{n}`, `{n,}`,
//! `{n,m}`, character classes (`[a-z]`, `[^...]`, `\d`, `\w`,
//! `\s` and their negations), groups `(...)`, alternation
//! (`|`), and anchors (`^`, `$`). Matching is a backtracking
//! search over characters; ranges are reported in UTF-16 code
//! units, as NSString does. Anything outside the subset is a
//! typed error, never a silent partial match.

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
    Seq(Vec<Ast>),
    Alt(Vec<Ast>),
    Repeat {
        node: Box<Ast>,
        min: usize,
        max: Option<usize>,
    },
    AnchorStart,
    AnchorEnd,
}

struct Parser<'a> {
    chars: Vec<char>,
    pos: usize,
    groups: usize,
    pattern: &'a str,
}

impl<'a> Parser<'a> {
    fn new(pattern: &'a str) -> Self {
        Self {
            chars: pattern.chars().collect(),
            pos: 0,
            groups: 0,
            pattern,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<char> {
        let ch = self.peek();
        if ch.is_some() {
            self.pos += 1;
        }
        ch
    }

    fn expect(&mut self, ch: char) -> Result<(), RegexError> {
        if self.next() == Some(ch) {
            Ok(())
        } else {
            Err(RegexError::InvalidPattern(format!(
                "expected {ch} in {}",
                self.pattern
            )))
        }
    }

    fn parse(&mut self) -> Result<Ast, RegexError> {
        let ast = self.parse_alt()?;
        if self.pos != self.chars.len() {
            return Err(RegexError::InvalidPattern(format!(
                "unexpected {} in {}",
                self.chars[self.pos], self.pattern
            )));
        }
        Ok(ast)
    }

    fn parse_alt(&mut self) -> Result<Ast, RegexError> {
        let mut branches = vec![self.parse_seq()?];
        while self.peek() == Some('|') {
            self.next();
            branches.push(self.parse_seq()?);
        }
        if branches.len() == 1 {
            Ok(branches.pop().unwrap())
        } else {
            Ok(Ast::Alt(branches))
        }
    }

    fn parse_seq(&mut self) -> Result<Ast, RegexError> {
        let mut items = Vec::new();
        while let Some(ch) = self.peek() {
            if ch == '|' || ch == ')' {
                break;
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
                self.next();
                let min = self.parse_number()?;
                let max = if self.peek() == Some(',') {
                    self.next();
                    if self.peek() == Some('}') {
                        None
                    } else {
                        Some(self.parse_number()?)
                    }
                } else {
                    Some(min)
                };
                self.expect('}')?;
                if let Some(max) = max {
                    if max < min {
                        return Err(RegexError::InvalidPattern(format!(
                            "{{{min},{max}}} has a max below its min in {}",
                            self.pattern
                        )));
                    }
                }
                (min, max)
            }
            _ => return Ok(atom),
        };
        Ok(Ast::Repeat {
            node: Box::new(atom),
            min,
            max,
        })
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
                .ok_or_else(|| {
                    RegexError::InvalidPattern(format!("number too large in {}", self.pattern))
                })?;
            self.next();
        }
        if !any {
            return Err(RegexError::InvalidPattern(format!(
                "expected a number in {}",
                self.pattern
            )));
        }
        Ok(value)
    }

    fn parse_atom(&mut self) -> Result<Ast, RegexError> {
        match self.next() {
            Some('(') => {
                self.groups += 1;
                let index = self.groups;
                let inner = self.parse_alt()?;
                self.expect(')')?;
                Ok(Ast::Group(index, Box::new(inner)))
            }
            Some('.') => Ok(Ast::AnyChar),
            Some('^') => Ok(Ast::AnchorStart),
            Some('$') => Ok(Ast::AnchorEnd),
            Some('[') => self.parse_class(),
            Some('\\') => match self.next() {
                Some('d') => Ok(Ast::Class {
                    negated: false,
                    items: vec![ClassItem::Digit],
                }),
                Some('D') => Ok(Ast::Class {
                    negated: false,
                    items: vec![ClassItem::NotDigit],
                }),
                Some('w') => Ok(Ast::Class {
                    negated: false,
                    items: vec![ClassItem::Word],
                }),
                Some('W') => Ok(Ast::Class {
                    negated: false,
                    items: vec![ClassItem::NotWord],
                }),
                Some('s') => Ok(Ast::Class {
                    negated: false,
                    items: vec![ClassItem::Space],
                }),
                Some('S') => Ok(Ast::Class {
                    negated: false,
                    items: vec![ClassItem::NotSpace],
                }),
                Some('n') => Ok(Ast::Char('\n')),
                Some('t') => Ok(Ast::Char('\t')),
                Some('r') => Ok(Ast::Char('\r')),
                Some(ch) => Ok(Ast::Char(ch)),
                None => Err(RegexError::InvalidPattern(format!(
                    "trailing backslash in {}",
                    self.pattern
                ))),
            },
            Some(ch) => Ok(Ast::Char(ch)),
            None => Err(RegexError::InvalidPattern(format!(
                "unexpected end of {}",
                self.pattern
            ))),
        }
    }

    fn parse_class(&mut self) -> Result<Ast, RegexError> {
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
                return Err(RegexError::InvalidPattern(format!(
                    "unterminated class in {}",
                    self.pattern
                )));
            };
            if ch == ']' && !first {
                self.next();
                break;
            }
            first = false;
            let lo = self.parse_class_char()?;
            if self.peek() == Some('-')
                && self.chars.get(self.pos + 1).copied() != Some(']')
                && self.chars.get(self.pos + 1).is_some()
            {
                self.next();
                let hi = self.parse_class_char()?;
                match (lo, hi) {
                    (ClassItem::Char(a), ClassItem::Char(b)) => {
                        if b < a {
                            return Err(RegexError::InvalidPattern(format!(
                                "reversed range {a}-{b} in {}",
                                self.pattern
                            )));
                        }
                        items.push(ClassItem::Range(a, b));
                    }
                    _ => {
                        return Err(RegexError::InvalidPattern(format!(
                            "range over a class escape in {}",
                            self.pattern
                        )))
                    }
                }
            } else {
                items.push(lo);
            }
        }
        Ok(Ast::Class { negated, items })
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
                Some('n') => Ok(ClassItem::Char('\n')),
                Some('t') => Ok(ClassItem::Char('\t')),
                Some('r') => Ok(ClassItem::Char('\r')),
                Some(ch) => Ok(ClassItem::Char(ch)),
                None => Err(RegexError::InvalidPattern(format!(
                    "trailing backslash in {}",
                    self.pattern
                ))),
            },
            Some(ch) => Ok(ClassItem::Char(ch)),
            None => Err(RegexError::InvalidPattern(format!(
                "unterminated class in {}",
                self.pattern
            ))),
        }
    }
}

fn class_item_matches(item: &ClassItem, ch: char) -> bool {
    match item {
        ClassItem::Char(c) => *c == ch,
        ClassItem::Range(a, b) => *a <= ch && ch <= *b,
        ClassItem::Digit => ch.is_ascii_digit(),
        ClassItem::NotDigit => !ch.is_ascii_digit(),
        ClassItem::Word => ch.is_alphanumeric() || ch == '_',
        ClassItem::NotWord => !(ch.is_alphanumeric() || ch == '_'),
        ClassItem::Space => ch.is_whitespace(),
        ClassItem::NotSpace => !ch.is_whitespace(),
    }
}

fn class_matches(negated: bool, items: &[ClassItem], ch: char) -> bool {
    let inside = items.iter().any(|item| class_item_matches(item, ch));
    inside != negated
}

/// Backtracking matcher. `nodes` is the remaining sequence to
/// match; `caps` holds the in-progress group ranges in char
/// indices. Returns the end index on a match.
fn match_seq(
    nodes: &[Ast],
    text: &[char],
    pos: usize,
    caps: &mut Vec<Option<(usize, usize)>>,
) -> Option<usize> {
    if nodes.is_empty() {
        return Some(pos);
    }
    match &nodes[0] {
        Ast::Char(c) => {
            if text.get(pos) == Some(c) {
                match_seq(&nodes[1..], text, pos + 1, caps)
            } else {
                None
            }
        }
        Ast::AnyChar => {
            if pos < text.len() {
                match_seq(&nodes[1..], text, pos + 1, caps)
            } else {
                None
            }
        }
        Ast::Class { negated, items } => match text.get(pos) {
            Some(ch) if class_matches(*negated, items, *ch) => {
                match_seq(&nodes[1..], text, pos + 1, caps)
            }
            _ => None,
        },
        Ast::Group(index, inner) => {
            let start = pos;
            let saved = caps.get(*index).copied().flatten();
            let end = match_seq(&[inner.as_ref().clone()], text, pos, caps);
            match end {
                Some(end) => {
                    if caps.len() <= *index {
                        caps.resize(*index + 1, None);
                    }
                    caps[*index] = Some((start, end));
                    match match_seq(&nodes[1..], text, end, caps) {
                        Some(final_end) => Some(final_end),
                        None => {
                            caps[*index] = saved;
                            None
                        }
                    }
                }
                None => None,
            }
        }
        Ast::Seq(inner) => {
            let mut all: Vec<Ast> = inner.clone();
            all.extend_from_slice(&nodes[1..]);
            match_seq(&all, text, pos, caps)
        }
        Ast::Alt(branches) => {
            for branch in branches {
                let mut trial = caps.clone();
                let mut seq: Vec<Ast> = vec![branch.clone()];
                seq.extend_from_slice(&nodes[1..]);
                if let Some(end) = match_seq(&seq, text, pos, &mut trial) {
                    *caps = trial;
                    return Some(end);
                }
            }
            None
        }
        Ast::Repeat { node, min, max } => {
            match_repeat(node, *min, *max, 0, &nodes[1..], text, pos, caps)
        }
        Ast::AnchorStart => {
            if pos == 0 {
                match_seq(&nodes[1..], text, pos, caps)
            } else {
                None
            }
        }
        Ast::AnchorEnd => {
            if pos == text.len() {
                match_seq(&nodes[1..], text, pos, caps)
            } else {
                None
            }
        }
    }
}

fn match_repeat(
    node: &Ast,
    min: usize,
    max: Option<usize>,
    count: usize,
    rest: &[Ast],
    text: &[char],
    pos: usize,
    caps: &mut Vec<Option<(usize, usize)>>,
) -> Option<usize> {
    // Greedy: try one more repetition first, then the rest.
    let can_repeat = max.map(|m| count < m).unwrap_or(true);
    if can_repeat {
        let mut trial = caps.clone();
        if let Some(end) = match_seq(&[node.clone()], text, pos, &mut trial) {
            // An empty repetition must not loop forever.
            if end != pos || count + 1 < min {
                if let Some(final_end) =
                    match_repeat(node, min, max, count + 1, rest, text, end, &mut trial)
                {
                    *caps = trial;
                    return Some(final_end);
                }
            }
        }
    }
    if count >= min {
        return match_seq(rest, text, pos, caps);
    }
    None
}

/// A compiled regular expression.
pub struct NSRegularExpression {
    ast: Ast,
    groups: usize,
    pattern: String,
}

impl NSRegularExpression {
    pub fn new(pattern: &str) -> Result<Self, RegexError> {
        let mut parser = Parser::new(pattern);
        let ast = parser.parse()?;
        Ok(Self {
            ast,
            groups: parser.groups,
            pattern: pattern.to_string(),
        })
    }

    pub fn pattern(&self) -> &str {
        &self.pattern
    }

    /// All non-overlapping matches, leftmost first.
    pub fn matches_in(&self, text: &str) -> Vec<RegexMatch> {
        let chars: Vec<char> = text.chars().collect();
        // UTF-16 offset of each char index, plus the end.
        let mut utf16: Vec<u64> = Vec::with_capacity(chars.len() + 1);
        let mut offset = 0u64;
        utf16.push(0);
        for ch in &chars {
            offset += ch.len_utf16() as u64;
            utf16.push(offset);
        }
        let mut out = Vec::new();
        let mut start = 0usize;
        while start <= chars.len() {
            let mut caps: Vec<Option<(usize, usize)>> = vec![None; self.groups + 1];
            match match_seq(&[self.ast.clone()], &chars, start, &mut caps) {
                Some(end) => {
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
}
