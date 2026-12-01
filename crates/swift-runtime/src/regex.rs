//! Swift `Regex`: a small backtracking engine over the pattern
//! subset Swift developers reach for most.
//!
//! Milestone 37. Supported: literals, `.`, `*`, `+`, `?`,
//! `{n}`, `{n,}`, `{n,m}`, character classes `[...]` and
//! `[^...]`, `\d \D \w \W \s \S`, groups `(...)`, alternation
//! `|`, anchors `^` and `$`, and escapes of punctuation. Not
//! supported: lookahead, lookbehind, backreferences, lazy
//! quantifiers, and Unicode property classes; those are a typed
//! error at compile time, not a silent wrong answer. Matching is
//! greedy and leftmost, like `NSRegularExpression`. A fuel cap
//! stops pathological patterns from looping forever: when it is
//! spent the match simply fails.

use super::SwiftError;

/// One match: byte offsets of the whole match and of each
/// capture group (`None` when the group did not participate).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwiftMatch {
    pub start: usize,
    pub end: usize,
    pub groups: Vec<Option<(usize, usize)>>,
}

impl SwiftMatch {
    /// Text of the whole match.
    pub fn text<'a>(&self, source: &'a str) -> &'a str {
        &source[self.start..self.end]
    }

    /// Text of capture group `index` (0 is the whole match), or
    /// None when the group did not participate.
    pub fn group_text<'a>(
        &self,
        source: &'a str,
        index: usize,
    ) -> Option<&'a str> {
        if index == 0 {
            return Some(self.text(source));
        }
        self.groups
            .get(index - 1)
            .and_then(|g| g.map(|(s, e)| &source[s..e]))
    }
}

#[derive(Debug, Clone, PartialEq)]
enum ClassItem {
    Ch(char),
    Range(char, char),
    Digit(bool),
    Word(bool),
    Space(bool),
}

#[derive(Debug, Clone, PartialEq)]
enum Node {
    Char(char),
    Any,
    Class {
        negated: bool,
        items: Vec<ClassItem>,
    },
    Digit(bool),
    Word(bool),
    Space(bool),
    /// Capture group `index` (1-based), around `inner`.
    Group(usize, Box<Node>),
    Seq(Vec<Node>),
    Alt(Vec<Node>),
    Repeat {
        node: Box<Node>,
        min: u32,
        max: Option<u32>,
    },
    Start,
    End,
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
    groups: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek();
        if c.is_some() {
            self.pos += 1;
        }
        c
    }

    fn expect(&mut self, want: char) -> Result<(), SwiftError> {
        match self.next() {
            Some(c) if c == want => Ok(()),
            _ => Err(SwiftError::InvalidRegex(format!(
                "expected '{want}' in pattern"
            ))),
        }
    }

    fn parse_alt(&mut self) -> Result<Node, SwiftError> {
        let mut options = vec![self.parse_seq()?];
        while self.peek() == Some('|') {
            self.next();
            options.push(self.parse_seq()?);
        }
        if options.len() == 1 {
            Ok(options.pop().unwrap())
        } else {
            Ok(Node::Alt(options))
        }
    }

    fn parse_seq(&mut self) -> Result<Node, SwiftError> {
        let mut nodes = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' {
                break;
            }
            let atom = self.parse_atom()?;
            nodes.push(self.parse_quantifier(atom)?);
        }
        Ok(Node::Seq(nodes))
    }

    fn parse_quantifier(&mut self, atom: Node) -> Result<Node, SwiftError> {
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
                let min = self.parse_count()?;
                let max = match self.peek() {
                    Some(',') => {
                        self.next();
                        if self.peek() == Some('}') {
                            None
                        } else {
                            Some(self.parse_count()?)
                        }
                    }
                    Some('}') => Some(min),
                    _ => {
                        return Err(SwiftError::InvalidRegex(
                            "expected ',' or '}' in counted repeat".to_string(),
                        ))
                    }
                };
                self.expect('}')?;
                if let Some(max) = max {
                    if max < min {
                        return Err(SwiftError::InvalidRegex(format!(
                            "repeat {{{min},{max}}} has min above max"
                        )));
                    }
                }
                (min, max)
            }
            _ => return Ok(atom),
        };
        // A lazy `?` after a quantifier is not supported.
        if self.peek() == Some('?') {
            return Err(SwiftError::InvalidRegex(
                "lazy quantifiers are not supported".to_string(),
            ));
        }
        Ok(Node::Repeat {
            node: Box::new(atom),
            min,
            max,
        })
    }

    fn parse_count(&mut self) -> Result<u32, SwiftError> {
        let mut value: u32 = 0;
        let mut any = false;
        while let Some(c) = self.peek() {
            if !c.is_ascii_digit() {
                break;
            }
            any = true;
            value = value
                .checked_mul(10)
                .and_then(|v| v.checked_add(c as u32 - '0' as u32))
                .ok_or_else(|| {
                    SwiftError::InvalidRegex("repeat count is too large".to_string())
                })?;
            self.next();
        }
        if !any {
            return Err(SwiftError::InvalidRegex(
                "expected a number in counted repeat".to_string(),
            ));
        }
        Ok(value)
    }

    fn parse_atom(&mut self) -> Result<Node, SwiftError> {
        match self.next() {
            None => Err(SwiftError::InvalidRegex(
                "unexpected end of pattern".to_string(),
            )),
            Some('(') => {
                // `(?:...)` is a non-capturing group; anything
                // else after `(` starts a capture group.
                if self.peek() == Some('?') {
                    self.next();
                    if self.peek() == Some(':') {
                        self.next();
                        let inner = self.parse_alt()?;
                        self.expect(')')?;
                        Ok(inner)
                    } else {
                        Err(SwiftError::InvalidRegex(
                            "only (?:...) groups are supported after (?".to_string(),
                        ))
                    }
                } else {
                    self.groups += 1;
                    let index = self.groups;
                    let inner = self.parse_alt()?;
                    self.expect(')')?;
                    Ok(Node::Group(index, Box::new(inner)))
                }
            }
            Some('[') => self.parse_class(),
            Some('.') => Ok(Node::Any),
            Some('^') => Ok(Node::Start),
            Some('$') => Ok(Node::End),
            Some('\\') => self.parse_escape(),
            Some(c) => Ok(Node::Char(c)),
        }
    }

    fn parse_class(&mut self) -> Result<Node, SwiftError> {
        let mut negated = false;
        if self.peek() == Some('^') {
            self.next();
            negated = true;
        }
        let mut items = Vec::new();
        // A `]` first is a literal member, as in `[]]`.
        if self.peek() == Some(']') {
            items.push(ClassItem::Ch(']'));
            self.next();
        }
        loop {
            let c = match self.next() {
                Some(']') => break,
                None => {
                    return Err(SwiftError::InvalidRegex(
                        "unterminated character class".to_string(),
                    ))
                }
                Some('\\') => {
                    let esc = self.parse_escape()?;
                    match esc {
                        Node::Digit(neg) => items.push(ClassItem::Digit(neg)),
                        Node::Word(neg) => items.push(ClassItem::Word(neg)),
                        Node::Space(neg) => items.push(ClassItem::Space(neg)),
                        Node::Char(c) => items.push(ClassItem::Ch(c)),
                        _ => {
                            return Err(SwiftError::InvalidRegex(
                                "unsupported escape in character class".to_string(),
                            ))
                        }
                    }
                    continue;
                }
                Some(c) => c,
            };
            if self.peek() == Some('-') {
                // A `-` at the end is a literal member.
                if self.chars.get(self.pos + 1) == Some(&']') {
                    items.push(ClassItem::Ch(c));
                    continue;
                }
                self.next();
                let end = match self.next() {
                    Some(']') => {
                        return Err(SwiftError::InvalidRegex(
                            "range ends at ']'".to_string(),
                        ))
                    }
                    None => {
                        return Err(SwiftError::InvalidRegex(
                            "unterminated character class".to_string(),
                        ))
                    }
                    Some('\\') => match self.parse_escape()? {
                        Node::Char(c) => c,
                        _ => {
                            return Err(SwiftError::InvalidRegex(
                                "unsupported escape in character class range"
                                    .to_string(),
                            ))
                        }
                    },
                    Some(c) => c,
                };
                if end < c {
                    return Err(SwiftError::InvalidRegex(format!(
                        "character range '{c}-{end}' is backwards"
                    )));
                }
                items.push(ClassItem::Range(c, end));
            } else {
                items.push(ClassItem::Ch(c));
            }
        }
        if items.is_empty() {
            return Err(SwiftError::InvalidRegex(
                "empty character class".to_string(),
            ));
        }
        Ok(Node::Class { negated, items })
    }

    fn parse_escape(&mut self) -> Result<Node, SwiftError> {
        match self.next() {
            Some('d') => Ok(Node::Digit(false)),
            Some('D') => Ok(Node::Digit(true)),
            Some('w') => Ok(Node::Word(false)),
            Some('W') => Ok(Node::Word(true)),
            Some('s') => Ok(Node::Space(false)),
            Some('S') => Ok(Node::Space(true)),
            Some('n') => Ok(Node::Char('\n')),
            Some('t') => Ok(Node::Char('\t')),
            Some('r') => Ok(Node::Char('\r')),
            Some('b') => Err(SwiftError::InvalidRegex(
                "word boundaries are not supported".to_string(),
            )),
            Some(c) if c.is_ascii_punctuation() => Ok(Node::Char(c)),
            Some(c) => Err(SwiftError::InvalidRegex(format!(
                "unsupported escape '\\{c}'"
            ))),
            None => Err(SwiftError::InvalidRegex(
                "pattern ends with a backslash".to_string(),
            )),
        }
    }
}

type Captures = Vec<Option<(usize, usize)>>;

/// The matcher: a backtracking evaluator over the parsed
/// pattern, returning every way a node can match from a
/// position. `fuel` bounds the work so a pathological pattern
/// fails instead of looping.
struct Matcher<'a> {
    chars: &'a [char],
    byte_offsets: &'a [usize],
    fuel: usize,
}

impl<'a> Matcher<'a> {
    fn spend(&mut self) -> bool {
        if self.fuel == 0 {
            return false;
        }
        self.fuel -= 1;
        true
    }

    fn eval(
        &mut self,
        node: &Node,
        pos: usize,
        caps: Captures,
    ) -> Vec<(usize, Captures)> {
        if !self.spend() {
            return Vec::new();
        }
        match node {
            Node::Char(want) => {
                if self.chars.get(pos) == Some(want) {
                    vec![(pos + 1, caps)]
                } else {
                    Vec::new()
                }
            }
            Node::Any => {
                if matches!(self.chars.get(pos), Some(c) if *c != '\n') {
                    vec![(pos + 1, caps)]
                } else {
                    Vec::new()
                }
            }
            Node::Digit(neg) => self.eval_pred(
                pos,
                caps,
                |c| c.is_ascii_digit() != *neg,
            ),
            Node::Word(neg) => self.eval_pred(
                pos,
                caps,
                |c| (c.is_alphanumeric() || c == '_') != *neg,
            ),
            Node::Space(neg) => {
                self.eval_pred(pos, caps, |c| c.is_whitespace() != *neg)
            }
            Node::Class { negated, items } => {
                let inside = |c: char| -> bool {
                    items.iter().any(|item| match item {
                        ClassItem::Ch(want) => c == *want,
                        ClassItem::Range(lo, hi) => c >= *lo && c <= *hi,
                        ClassItem::Digit(neg) => {
                            c.is_ascii_digit() != *neg
                        }
                        ClassItem::Word(neg) => {
                            (c.is_alphanumeric() || c == '_') != *neg
                        }
                        ClassItem::Space(neg) => {
                            c.is_whitespace() != *neg
                        }
                    })
                };
                self.eval_pred(pos, caps, |c| inside(c) != *negated)
            }
            Node::Group(index, inner) => {
                let mut out = Vec::new();
                for (end, mut next_caps) in
                    self.eval(inner, pos, caps)
                {
                    let start_byte = self.byte_offsets[pos];
                    let end_byte = self.byte_offsets[end];
                    if *index > 0 && *index <= next_caps.len() {
                        next_caps[*index - 1] =
                            Some((start_byte, end_byte));
                    }
                    out.push((end, next_caps));
                }
                out
            }
            Node::Seq(nodes) => {
                let mut outcomes = vec![(pos, caps)];
                for node in nodes {
                    let mut next = Vec::new();
                    for (p, c) in outcomes {
                        next.extend(self.eval(node, p, c));
                    }
                    outcomes = next;
                    if outcomes.is_empty() {
                        break;
                    }
                }
                outcomes
            }
            Node::Alt(options) => {
                let mut out = Vec::new();
                for option in options {
                    out.extend(self.eval(option, pos, caps.clone()));
                }
                out
            }
            Node::Repeat { node, min, max } => {
                self.eval_repeat(node, *min, *max, pos, caps)
            }
            Node::Start => {
                if pos == 0 {
                    vec![(pos, caps)]
                } else {
                    Vec::new()
                }
            }
            Node::End => {
                if pos == self.chars.len() {
                    vec![(pos, caps)]
                } else {
                    Vec::new()
                }
            }
        }
    }

    fn eval_pred(
        &self,
        pos: usize,
        caps: Captures,
        pred: impl Fn(char) -> bool,
    ) -> Vec<(usize, Captures)> {
        match self.chars.get(pos) {
            Some(c) if pred(*c) => vec![(pos + 1, caps)],
            _ => Vec::new(),
        }
    }

    /// Greedy repetition: try the longest repetition first, so
    /// the first outcome is the greedy one.
    fn eval_repeat(
        &mut self,
        node: &Node,
        min: u32,
        max: Option<u32>,
        pos: usize,
        caps: Captures,
    ) -> Vec<(usize, Captures)> {
        // Collect the outcome sets per repetition count, then
        // yield them longest-first.
        let mut by_count: Vec<Vec<(usize, Captures)>> =
            vec![vec![(pos, caps.clone())]];
        let mut current: Vec<(usize, Captures)> = vec![(pos, caps)];
        let mut count = 0u32;
        while max.map_or(true, |m| count < m) {
            let mut next = Vec::new();
            for (p, c) in current {
                for (p2, c2) in self.eval(node, p, c) {
                    // A repetition that matches empty text makes
                    // no progress; keep it once and stop, or the
                    // loop never ends.
                    if p2 == p {
                        continue;
                    }
                    next.push((p2, c2));
                }
            }
            if next.is_empty() {
                break;
            }
            count += 1;
            by_count.push(next.clone());
            current = next;
            // A repetition that matched empty at this count is
            // still a valid stop: the empty outcomes were
            // dropped above, so stop here.
            if count >= 1000 {
                break;
            }
        }
        let mut out = Vec::new();
        for (i, outcomes) in by_count.iter().enumerate().rev() {
            if (i as u32) >= min {
                out.extend(outcomes.iter().cloned());
            }
        }
        out
    }
}

/// A compiled Swift regex.
pub struct SwiftRegex {
    pattern: String,
    root: Node,
    groups: usize,
}

impl SwiftRegex {
    /// Compile `pattern`, or return a typed error when it uses
    /// a construct this engine does not support.
    pub fn new(pattern: &str) -> Result<Self, SwiftError> {
        let mut parser = Parser {
            chars: pattern.chars().collect(),
            pos: 0,
            groups: 0,
        };
        let root = parser.parse_alt()?;
        if parser.pos != parser.chars.len() {
            return Err(SwiftError::InvalidRegex(
                "unexpected ')' in pattern".to_string(),
            ));
        }
        Ok(Self {
            pattern: pattern.to_string(),
            root,
            groups: parser.groups,
        })
    }

    pub fn pattern(&self) -> &str {
        &self.pattern
    }

    /// The first (leftmost, greedy) match, or None.
    pub fn first_match(&self, text: &str) -> Option<SwiftMatch> {
        self.matches(text).into_iter().next()
    }

    /// Every non-overlapping match, left to right.
    pub fn matches(&self, text: &str) -> Vec<SwiftMatch> {
        let chars: Vec<char> = text.chars().collect();
        let mut byte_offsets: Vec<usize> =
            chars.iter().map(|_| 0).collect();
        let mut byte = 0;
        for (i, c) in chars.iter().enumerate() {
            byte_offsets[i] = byte;
            byte += c.len_utf8();
        }
        byte_offsets.push(byte);
        let mut matcher = Matcher {
            chars: &chars,
            byte_offsets: &byte_offsets,
            fuel: 200_000,
        };
        let mut out = Vec::new();
        let mut start = 0;
        while start <= chars.len() {
            let mut found: Option<(usize, Captures)> = None;
            for (p, caps) in matcher.eval(
                &self.root,
                start,
                vec![None; self.groups],
            ) {
                found = Some((p, caps));
                break;
            }
            match found {
                Some((end, caps)) => {
                    let groups = caps;
                    out.push(SwiftMatch {
                        start: byte_offsets[start],
                        end: byte_offsets[end],
                        groups,
                    });
                    // An empty match advances one char, or the
                    // search never moves on.
                    start = if end == start { end + 1 } else { end };
                }
                None => start += 1,
            }
        }
        out
    }

    /// How many non-overlapping matches `text` has.
    pub fn number_of_matches(&self, text: &str) -> usize {
        self.matches(text).len()
    }

    /// True when `text` has at least one match.
    pub fn matches_string(&self, text: &str) -> bool {
        self.first_match(text).is_some()
    }

    /// Replace every match with `template`: `$0` is the whole
    /// match, `$1`.. are capture groups, `$$` is a literal `$`.
    /// A group that did not participate expands to empty.
    pub fn replacing(&self, text: &str, template: &str) -> String {
        let matches = self.matches(text);
        if matches.is_empty() {
            return text.to_string();
        }
        let mut out = String::new();
        let mut cursor = 0;
        for m in &matches {
            out.push_str(&text[cursor..m.start]);
            let mut chars = template.chars().peekable();
            while let Some(c) = chars.next() {
                if c != '$' {
                    out.push(c);
                    continue;
                }
                match chars.peek() {
                    Some('$') => {
                        chars.next();
                        out.push('$');
                    }
                    Some(d) if d.is_ascii_digit() => {
                        let mut index = 0usize;
                        while let Some(d) = chars.peek() {
                            if !d.is_ascii_digit() {
                                break;
                            }
                            index = index * 10 + (*d as usize - '0' as usize);
                            chars.next();
                        }
                        if let Some(part) = m.group_text(text, index) {
                            out.push_str(part);
                        }
                    }
                    _ => out.push('$'),
                }
            }
            cursor = m.end;
        }
        out.push_str(&text[cursor..]);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_and_any_match() {
        let re = SwiftRegex::new("hello").unwrap();
        let m = re.first_match("say hello there").unwrap();
        assert_eq!((m.start, m.end), (4, 9));
        assert_eq!(m.text("say hello there"), "hello");
        let re = SwiftRegex::new("h.llo").unwrap();
        assert!(re.matches_string("hello"));
        assert!(!re.matches_string("hllo"));
    }

    #[test]
    fn plus_is_greedy() {
        let re = SwiftRegex::new("a+").unwrap();
        let m = re.first_match("aaab").unwrap();
        assert_eq!(m.text("aaab"), "aaa");
        assert_eq!(re.number_of_matches("aa bb aaa"), 2);
        assert_eq!(re.number_of_matches("aa bb aaa a"), 3);
    }

    #[test]
    fn digit_word_space_classes() {
        let re = SwiftRegex::new(r"\d+").unwrap();
        let m = re.first_match("abc123def").unwrap();
        assert_eq!(m.text("abc123def"), "123");
        let re = SwiftRegex::new(r"\w+").unwrap();
        assert_eq!(re.first_match("hi there").unwrap().text("hi there"), "hi");
        let re = SwiftRegex::new(r"\s").unwrap();
        assert_eq!(re.number_of_matches("a b\tc"), 2);
    }

    #[test]
    fn character_class_and_negation() {
        let re = SwiftRegex::new("[a-z]+").unwrap();
        assert_eq!(
            re.first_match("ABCdef").unwrap().text("ABCdef"),
            "def"
        );
        let re = SwiftRegex::new("[^0-9]+").unwrap();
        assert_eq!(
            re.first_match("123abc456").unwrap().text("123abc456"),
            "abc"
        );
        let re = SwiftRegex::new("colou?r").unwrap();
        assert!(re.matches_string("color"));
        assert!(re.matches_string("colour"));
        assert!(!re.matches_string("colouur"));
    }

    #[test]
    fn anchors_and_counted_repeats() {
        let re = SwiftRegex::new("^[A-Z][a-z]+$").unwrap();
        assert!(re.matches_string("Hello"));
        assert!(!re.matches_string("hello"));
        assert!(!re.matches_string("Hello!"));
        let re = SwiftRegex::new("a{2,3}").unwrap();
        assert_eq!(re.first_match("aaaa").unwrap().text("aaaa"), "aaa");
        assert_eq!(re.first_match("a").is_none(), true);
        let re = SwiftRegex::new("ab{2}").unwrap();
        assert_eq!(re.first_match("abb").unwrap().text("abb"), "abb");
    }

    #[test]
    fn groups_and_alternation() {
        let re = SwiftRegex::new("(ab|cd)+").unwrap();
        let m = re.first_match("xxabcdab").unwrap();
        assert_eq!(m.text("xxabcdab"), "abcdab");
        let re = SwiftRegex::new(r"(\d+)-(\d+)").unwrap();
        let m = re.first_match("id 12-34 end").unwrap();
        assert_eq!(m.group_text("id 12-34 end", 1), Some("12"));
        assert_eq!(m.group_text("id 12-34 end", 2), Some("34"));
        assert_eq!(m.group_text("id 12-34 end", 3), None);
    }

    #[test]
    fn replacing_uses_group_refs() {
        let re = SwiftRegex::new(r"(\d+)-(\d+)").unwrap();
        assert_eq!(
            re.replacing("12-34 and 56-78", "$2/$1"),
            "34/12 and 78/56"
        );
        assert_eq!(re.replacing("no digits", "$1"), "no digits");
    }

    #[test]
    fn unsupported_constructs_are_typed_errors() {
        assert!(SwiftRegex::new("[a-").is_err());
        assert!(SwiftRegex::new("(ab").is_err());
        assert!(SwiftRegex::new("a{2,1}").is_err());
        assert!(SwiftRegex::new("a*?").is_err());
        assert!(SwiftRegex::new(r"\bword").is_err());
        assert!(SwiftRegex::new("(?=a)").is_err());
    }

    #[test]
    fn empty_match_advances() {
        // `x*` matches empty at every position; the search must
        // still terminate and count each position once.
        let re = SwiftRegex::new("x*").unwrap();
        let matches = re.matches("ab");
        assert_eq!(matches.len(), 3);
        assert!(matches.iter().all(|m| m.start == m.end));
    }
}
