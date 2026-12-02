//! WebKit round 6 (Milestone 84): content-blocker
//! compilation to a regex program (the WebKit
//! url-filter regex subset compiled to an NFA, with
//! css-display-none and make-https actions and
//! top-frame URL conditions), user-script injection
//! planning across frames and document phases,
//! download resume data with validator checks, and
//! find-in-page match navigation. Round 4 compiled
//! glob rule lists and round 5 decided navigation
//! policy; this round is the compiled-program layer
//! real content blockers run. The regex subset is
//! literals, dot, quantifiers, character classes,
//! anchors, alternation, groups, and the \d \w \s
//! classes; backreferences and lookahead are refused
//! at compile time with a typed error. Matching is
//! case-insensitive, as WebKit's url-filter matching
//! is.

use crate::download::{DownloadState, WKDownload};
use crate::messages::{UserScriptInjectionTime, WKUserScript};
use crate::round4::LoadType4;
use crate::WebError;

// ---------------------------------------------------------------------
// Regex subset compiled to an NFA
// ---------------------------------------------------------------------

#[derive(Debug, Clone)]
enum State6 {
    Char(char, usize),
    AnyChar(usize),
    Class {
        ranges: Vec<(char, char)>,
        negated: bool,
        next: usize,
    },
    Split(usize, usize),
    Eps(usize),
    AssertStart(usize),
    AssertEnd(usize),
    Match,
}

impl State6 {
    /// The consuming transition out of this state, when
    /// it has one: (next state) for char-like states.
    fn consuming_next(&self) -> Option<usize> {
        match self {
            State6::Char(_, next) | State6::AnyChar(next) => Some(*next),
            State6::Class { next, .. } => Some(*next),
            _ => None,
        }
    }

    fn remap(&self, offset: usize) -> State6 {
        let map = |index: usize| {
            if index == usize::MAX {
                index
            } else {
                index + offset
            }
        };
        match self {
            State6::Char(c, next) => State6::Char(*c, map(*next)),
            State6::AnyChar(next) => State6::AnyChar(map(*next)),
            State6::Class {
                ranges,
                negated,
                next,
            } => State6::Class {
                ranges: ranges.clone(),
                negated: *negated,
                next: map(*next),
            },
            State6::Split(a, b) => State6::Split(map(*a), map(*b)),
            State6::Eps(next) => State6::Eps(map(*next)),
            State6::AssertStart(next) => State6::AssertStart(map(*next)),
            State6::AssertEnd(next) => State6::AssertEnd(map(*next)),
            State6::Match => State6::Match,
        }
    }
}

/// A compiled url-filter regex: an NFA over the subset
/// in the module docs. Matching is a substring search
/// (the pattern may match anywhere) unless anchored.
#[derive(Debug, Clone)]
pub struct Regex6 {
    states: Vec<State6>,
    start: usize,
    source: String,
}

struct Parser6 {
    chars: Vec<char>,
    pos: usize,
}

fn regex_err(message: impl Into<String>) -> WebError {
    WebError::NavigationFailed(format!("url-filter regex: {}", message.into()))
}

impl Parser6 {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += 1;
        Some(c)
    }

    fn parse_alt(&mut self, states: &mut Vec<State6>) -> Result<(usize, Vec<usize>), WebError> {
        let (start, mut outs) = self.parse_concat(states)?;
        let mut start = start;
        while self.peek() == Some('|') {
            self.bump();
            let (other_start, other_outs) = self.parse_concat(states)?;
            let split = states.len();
            states.push(State6::Split(start, other_start));
            start = split;
            outs.extend(other_outs);
        }
        Ok((start, outs))
    }

    fn parse_concat(
        &mut self,
        states: &mut Vec<State6>,
    ) -> Result<(usize, Vec<usize>), WebError> {
        let mut start: Option<usize> = None;
        let mut outs: Vec<usize> = Vec::new();
        loop {
            match self.peek() {
                None | Some('|') | Some(')') => break,
                Some('*') | Some('+') | Some('?') => {
                    return Err(regex_err("quantifier with no preceding atom"));
                }
                _ => {}
            }
            let atom_mark = states.len();
            let (atom_start, atom_outs) = self.parse_atom(states)?;
            let (atom_start, atom_outs) =
                self.parse_quantifier(states, atom_start, atom_outs, atom_mark)?;
            match start {
                None => {
                    start = Some(atom_start);
                    outs = atom_outs;
                }
                Some(_) => {
                    patch6(states, &outs, atom_start);
                    outs = atom_outs;
                }
            }
        }
        match start {
            Some(s) => Ok((s, outs)),
            None => {
                // Empty alternative: matches the empty string.
                let eps = states.len();
                states.push(State6::Eps(usize::MAX));
                Ok((eps, vec![eps]))
            }
        }
    }

    fn parse_quantifier(
        &mut self,
        states: &mut Vec<State6>,
        start: usize,
        outs: Vec<usize>,
        atom_mark: usize,
    ) -> Result<(usize, Vec<usize>), WebError> {
        match self.peek() {
            Some('*') => {
                self.bump();
                let split = states.len();
                states.push(State6::Split(start, usize::MAX));
                patch6(states, &outs, split);
                Ok((split, vec![split]))
            }
            Some('+') => {
                self.bump();
                let split = states.len();
                states.push(State6::Split(start, usize::MAX));
                patch6(states, &outs, split);
                Ok((start, vec![split]))
            }
            Some('?') => {
                self.bump();
                let split = states.len();
                states.push(State6::Split(start, usize::MAX));
                let mut outs = outs;
                outs.push(split);
                Ok((split, outs))
            }
            Some('{')
                if self
                    .chars
                    .get(self.pos + 1)
                    .map_or(false, |c| c.is_ascii_digit()) =>
            {
                let (min, max) = self.parse_repeat_bounds()?;
                self.repeat_fragment(states, start, outs, atom_mark, min, max)
            }
            _ => Ok((start, outs)),
        }
    }

    fn parse_repeat_bounds(&mut self) -> Result<(usize, Option<usize>), WebError> {
        self.bump(); // '{'
        let mut min = String::new();
        while self.peek().map_or(false, |c| c.is_ascii_digit()) {
            min.push(self.bump().unwrap());
        }
        let min: usize = min.parse().map_err(|_| regex_err("bad repeat count"))?;
        let max = match self.peek() {
            Some('}') => {
                self.bump();
                Some(min)
            }
            Some(',') => {
                self.bump();
                let mut max = String::new();
                while self.peek().map_or(false, |c| c.is_ascii_digit()) {
                    max.push(self.bump().unwrap());
                }
                if self.bump() != Some('}') {
                    return Err(regex_err("unbalanced repeat"));
                }
                if max.is_empty() {
                    None
                } else {
                    Some(max.parse().map_err(|_| regex_err("bad repeat count"))?)
                }
            }
            _ => return Err(regex_err("unbalanced repeat")),
        };
        if min > 1000 || max.map_or(false, |m| m > 1000 || m < min) {
            return Err(regex_err("repeat count out of range"));
        }
        Ok((min, max))
    }

    /// Build `min..=max` copies of the atom fragment in
    /// states[atom_mark..]: `min` required copies, then
    /// optional copies (or a star when unbounded).
    fn repeat_fragment(
        &mut self,
        states: &mut Vec<State6>,
        start: usize,
        outs: Vec<usize>,
        atom_mark: usize,
        min: usize,
        max: Option<usize>,
    ) -> Result<(usize, Vec<usize>), WebError> {
        let atom_end = states.len();
        if max == Some(0) {
            let eps = states.len();
            states.push(State6::Eps(usize::MAX));
            return Ok((eps, vec![eps]));
        }
        fn clone_fragment(
            states: &mut Vec<State6>,
            atom_mark: usize,
            atom_end: usize,
            start: usize,
            outs: &[usize],
        ) -> (usize, Vec<usize>) {
            let offset = states.len() - atom_mark;
            for i in atom_mark..atom_end {
                let cloned = states[i].remap(offset);
                states.push(cloned);
            }
            // The original's out-edges may already be
            // patched to an earlier copy; the clone's
            // out-edges dangle again.
            for out in outs {
                match &mut states[out + offset] {
                    State6::Split(_, b) => *b = usize::MAX,
                    State6::Eps(next)
                    | State6::AssertStart(next)
                    | State6::AssertEnd(next)
                    | State6::Char(_, next)
                    | State6::AnyChar(next) => *next = usize::MAX,
                    State6::Class { next, .. } => *next = usize::MAX,
                    State6::Match => {}
                }
            }
            (
                start + offset,
                outs.iter().map(|o| o + offset).collect(),
            )
        }
        let atom_outs = outs.clone();
        let clone = |states: &mut Vec<State6>| {
            clone_fragment(states, atom_mark, atom_end, start, &atom_outs)
        };
        let (result_start, mut result_outs) = if min == 0 {
            let split = states.len();
            states.push(State6::Split(start, usize::MAX));
            let mut outs = outs;
            outs.push(split);
            (split, outs)
        } else {
            (start, outs)
        };
        let required = if min == 0 { 1 } else { min };
        for _ in 1..required {
            let (clone_start, clone_outs) = clone(states);
            patch6(states, &result_outs, clone_start);
            result_outs = clone_outs;
        }
        match max {
            None => {
                if min == 0 {
                    // The split already skips; loop the
                    // fragment back into it (a star).
                    let split = result_start;
                    let atom_outs: Vec<usize> =
                        result_outs.iter().copied().filter(|o| *o != split).collect();
                    patch6(states, &atom_outs, split);
                    result_outs = vec![split];
                } else {
                    let (clone_start, clone_outs) = clone(states);
                    let split = states.len();
                    states.push(State6::Split(clone_start, usize::MAX));
                    patch6(states, &result_outs, split);
                    patch6(states, &clone_outs, split);
                    result_outs = vec![split];
                }
            }
            Some(max) => {
                for _ in required..max {
                    let (clone_start, clone_outs) = clone(states);
                    let split = states.len();
                    states.push(State6::Split(clone_start, usize::MAX));
                    patch6(states, &result_outs, split);
                    result_outs = clone_outs;
                    result_outs.push(split);
                }
            }
        }
        Ok((result_start, result_outs))
    }

    fn parse_atom(
        &mut self,
        states: &mut Vec<State6>,
    ) -> Result<(usize, Vec<usize>), WebError> {
        let c = self.bump().ok_or_else(|| regex_err("unexpected end"))?;
        let state = match c {
            '(' => {
                if self.peek() == Some('?') {
                    return Err(regex_err("lookahead and group flags are not supported"));
                }
                let (start, outs) = self.parse_alt(states)?;
                if self.bump() != Some(')') {
                    return Err(regex_err("unbalanced parenthesis"));
                }
                return Ok((start, outs));
            }
            '[' => self.parse_class()?,
            '.' => State6::AnyChar(usize::MAX),
            '^' => State6::AssertStart(usize::MAX),
            '$' => State6::AssertEnd(usize::MAX),
            '\\' => {
                let escaped = self
                    .bump()
                    .ok_or_else(|| regex_err("trailing backslash"))?;
                match escaped {
                    'd' => State6::Class {
                        ranges: vec![('0', '9')],
                        negated: false,
                        next: usize::MAX,
                    },
                    'w' => State6::Class {
                        ranges: vec![('a', 'z'), ('0', '9'), ('_', '_')],
                        negated: false,
                        next: usize::MAX,
                    },
                    's' => State6::Class {
                        ranges: vec![(' ', ' '), ('\t', '\t'), ('\n', '\n'), ('\r', '\r')],
                        negated: false,
                        next: usize::MAX,
                    },
                    'D' => State6::Class {
                        ranges: vec![('0', '9')],
                        negated: true,
                        next: usize::MAX,
                    },
                    'W' => State6::Class {
                        ranges: vec![('a', 'z'), ('0', '9'), ('_', '_')],
                        negated: true,
                        next: usize::MAX,
                    },
                    'S' => State6::Class {
                        ranges: vec![(' ', ' '), ('\t', '\t'), ('\n', '\n'), ('\r', '\r')],
                        negated: true,
                        next: usize::MAX,
                    },
                    '1'..='9' => return Err(regex_err("backreferences are not supported")),
                    other => State6::Char(other.to_ascii_lowercase(), usize::MAX),
                }
            }
            other => State6::Char(other.to_ascii_lowercase(), usize::MAX),
        };
        let index = states.len();
        states.push(state);
        Ok((index, vec![index]))
    }

    fn parse_class(&mut self) -> Result<State6, WebError> {
        let negated = if self.peek() == Some('^') {
            self.bump();
            true
        } else {
            false
        };
        let mut ranges = Vec::new();
        let mut first = true;
        loop {
            let c = self
                .bump()
                .ok_or_else(|| regex_err("unbalanced character class"))?;
            if c == ']' && !first {
                break;
            }
            first = false;
            let lo = if c == '\\' {
                self.bump()
                    .ok_or_else(|| regex_err("trailing backslash in class"))?
            } else {
                c
            }
            .to_ascii_lowercase();
            if self.peek() == Some('-')
                && self.chars.get(self.pos + 1).copied() != Some(']')
                && self.chars.get(self.pos + 1).is_some()
            {
                self.bump(); // '-'
                let hi_raw = self
                    .bump()
                    .ok_or_else(|| regex_err("unbalanced character class"))?;
                let hi = if hi_raw == '\\' {
                    self.bump()
                        .ok_or_else(|| regex_err("trailing backslash in class"))?
                } else {
                    hi_raw
                }
                .to_ascii_lowercase();
                if hi < lo {
                    return Err(regex_err("character class range is reversed"));
                }
                ranges.push((lo, hi));
            } else {
                ranges.push((lo, lo));
            }
        }
        Ok(State6::Class {
            ranges,
            negated,
            next: usize::MAX,
        })
    }
}

/// Point every dangling out-edge in `outs` at `target`.
fn patch6(states: &mut [State6], outs: &[usize], target: usize) {
    for &index in outs {
        match &mut states[index] {
            State6::Split(_, b) if *b == usize::MAX => *b = target,
            State6::Eps(next) if *next == usize::MAX => *next = target,
            State6::AssertStart(next) if *next == usize::MAX => *next = target,
            State6::AssertEnd(next) if *next == usize::MAX => *next = target,
            State6::Char(_, next) if *next == usize::MAX => *next = target,
            State6::AnyChar(next) if *next == usize::MAX => *next = target,
            State6::Class { next, .. } if *next == usize::MAX => *next = target,
            _ => {}
        }
    }
}

impl Regex6 {
    /// Compile a url-filter pattern. Matching is
    /// case-insensitive: literals and classes are folded
    /// to lowercase at compile time and the input is
    /// folded at match time.
    pub fn compile(pattern: &str) -> Result<Self, WebError> {
        if pattern.is_empty() {
            return Err(regex_err("pattern must not be empty"));
        }
        let mut parser = Parser6 {
            chars: pattern.chars().collect(),
            pos: 0,
        };
        let mut states = Vec::new();
        let (start, outs) = parser.parse_alt(&mut states)?;
        if parser.pos != parser.chars.len() {
            return Err(regex_err("unbalanced parenthesis"));
        }
        let match_state = states.len();
        states.push(State6::Match);
        patch6(&mut states, &outs, match_state);
        Ok(Self {
            states,
            start,
            source: pattern.to_string(),
        })
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    /// Epsilon closure of the live set at one input
    /// position, run to a fixpoint. Assertions are
    /// position-dependent, so the closure is recomputed
    /// at every position rather than carried across
    /// steps.
    fn closure(&self, set: &mut Vec<bool>, pos: usize, len: usize) {
        loop {
            let mut changed = false;
            for index in 0..self.states.len() {
                if !set[index] {
                    continue;
                }
                let successors: &[usize] = match &self.states[index] {
                    State6::Split(a, b) => {
                        if !set[*a] {
                            set[*a] = true;
                            changed = true;
                        }
                        if !set[*b] {
                            set[*b] = true;
                            changed = true;
                        }
                        &[]
                    }
                    State6::Eps(next) => std::slice::from_ref(next),
                    State6::AssertStart(next) => {
                        if pos == 0 {
                            std::slice::from_ref(next)
                        } else {
                            &[]
                        }
                    }
                    State6::AssertEnd(next) => {
                        if pos == len {
                            std::slice::from_ref(next)
                        } else {
                            &[]
                        }
                    }
                    _ => &[],
                };
                for next in successors {
                    if !set[*next] {
                        set[*next] = true;
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }

    /// Consume one character: the raw target states of
    /// every live consuming transition that matches.
    /// Epsilon closure runs separately at the new
    /// position.
    fn step(&self, set: &[bool], c: char) -> Vec<bool> {
        let mut next = vec![false; self.states.len()];
        for (index, state) in self.states.iter().enumerate() {
            if !set[index] {
                continue;
            }
            let matched = match state {
                State6::Char(want, _) => *want == c,
                State6::AnyChar(_) => c != '\n',
                State6::Class {
                    ranges, negated, ..
                } => {
                    let inside = ranges.iter().any(|(lo, hi)| *lo <= c && c <= *hi);
                    inside != *negated
                }
                _ => false,
            };
            if matched {
                if let Some(target) = state.consuming_next() {
                    next[target] = true;
                }
            }
        }
        next
    }

    /// Whether the pattern matches anywhere in `text`
    /// (substring search; `^` and `$` anchor it).
    pub fn is_match(&self, text: &str) -> bool {
        let text: Vec<char> = text.chars().map(|c| c.to_ascii_lowercase()).collect();
        let len = text.len();
        let match_index = self.states.len() - 1;
        let mut set = vec![false; self.states.len()];
        for pos in 0..=len {
            // Unanchored start: the start state joins the
            // live set at every position (an AssertStart
            // at the pattern head still only fires at 0).
            set[self.start] = true;
            self.closure(&mut set, pos, len);
            if set[match_index] {
                return true;
            }
            if pos == len {
                break;
            }
            set = self.step(&set, text[pos]);
        }
        false
    }
}

// ---------------------------------------------------------------------
// Content-blocker program
// ---------------------------------------------------------------------

/// What a matching blocker rule does. Actions combine
/// across matching rules the way WebKit combines them:
/// a block stops the load, selectors accumulate,
/// make-https rewrites the URL, and
/// ignore-previous-rules discards everything decided
/// by earlier rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockerAction6 {
    Block,
    BlockCookies,
    CssDisplayNone(String),
    MakeHttps,
    IgnorePreviousRules,
    Allow,
}

/// One blocker trigger: a url-filter regex plus the
/// conditions WebKit content blockers carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trigger6 {
    pub url_filter: String,
    pub resource_types: Vec<String>,
    pub load_types: Vec<LoadType4>,
    /// Regexes the top frame's URL must match (any).
    pub if_top_url: Vec<String>,
    /// Regexes the top frame's URL must not match.
    pub unless_top_url: Vec<String>,
    pub if_domain: Vec<String>,
    pub unless_domain: Vec<String>,
}

impl Trigger6 {
    pub fn new(url_filter: &str) -> Self {
        Self {
            url_filter: url_filter.to_string(),
            resource_types: Vec::new(),
            load_types: Vec::new(),
            if_top_url: Vec::new(),
            unless_top_url: Vec::new(),
            if_domain: Vec::new(),
            unless_domain: Vec::new(),
        }
    }

    pub fn for_resource_type(mut self, resource_type: &str) -> Self {
        self.resource_types.push(resource_type.to_string());
        self
    }

    pub fn for_load_type(mut self, load_type: LoadType4) -> Self {
        self.load_types.push(load_type);
        self
    }

    pub fn if_top_url(mut self, pattern: &str) -> Self {
        self.if_top_url.push(pattern.to_string());
        self
    }

    pub fn unless_top_url(mut self, pattern: &str) -> Self {
        self.unless_top_url.push(pattern.to_string());
        self
    }

    pub fn if_domain(mut self, domain: &str) -> Self {
        self.if_domain.push(domain.to_string());
        self
    }

    pub fn unless_domain(mut self, domain: &str) -> Self {
        self.unless_domain.push(domain.to_string());
        self
    }
}

/// One content-blocker rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockerRule6 {
    pub trigger: Trigger6,
    pub action: BlockerAction6,
}

impl BlockerRule6 {
    pub fn new(url_filter: &str, action: BlockerAction6) -> Self {
        Self {
            trigger: Trigger6::new(url_filter),
            action,
        }
    }
}

/// The combined decision for one load.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BlockerDecision6 {
    pub blocked: bool,
    pub block_cookies: bool,
    pub selectors: Vec<String>,
    pub make_https: bool,
    /// Indices of the rules that matched, in order
    /// (an ignore-previous-rules match clears the
    /// earlier entries).
    pub matched: Vec<usize>,
}

impl BlockerDecision6 {
    pub fn allows(&self) -> bool {
        !self.blocked
    }

    /// The URL after make-https rewriting, when the
    /// decision carries it and the URL is http.
    pub fn rewritten_url(&self, url: &str) -> Option<String> {
        if self.make_https {
            url.strip_prefix("http://")
                .map(|rest| format!("https://{rest}"))
        } else {
            None
        }
    }
}

struct CompiledRule6 {
    url_filter: Regex6,
    if_top_url: Vec<Regex6>,
    unless_top_url: Vec<Regex6>,
    trigger: Trigger6,
    action: BlockerAction6,
}

/// A compiled content-blocker program: every rule's
/// regexes compiled once, evaluated per load.
pub struct BlockerProgram6 {
    rules: Vec<CompiledRule6>,
}

fn domain_matches6(domain: &str, host: &str) -> bool {
    let domain = domain.trim_start_matches('.').to_lowercase();
    let host = host.to_lowercase();
    host == domain || host.ends_with(&format!(".{domain}"))
}

fn host_of6(url: &str) -> String {
    networking::Url::parse(url).map(|u| u.host).unwrap_or_default()
}

impl BlockerProgram6 {
    pub fn compile(rules: Vec<BlockerRule6>) -> Result<Self, WebError> {
        let mut compiled = Vec::with_capacity(rules.len());
        for rule in rules {
            if let BlockerAction6::CssDisplayNone(selector) = &rule.action {
                if selector.trim().is_empty() {
                    return Err(WebError::NavigationFailed(
                        "css-display-none selector must not be empty".to_string(),
                    ));
                }
            }
            for domain in rule
                .trigger
                .if_domain
                .iter()
                .chain(rule.trigger.unless_domain.iter())
            {
                if domain.is_empty() || domain.contains("://") || domain.contains('/') {
                    return Err(WebError::NavigationFailed(format!(
                        "invalid rule domain {domain}"
                    )));
                }
            }
            let url_filter = Regex6::compile(&rule.trigger.url_filter)?;
            let mut if_top_url = Vec::new();
            for pattern in &rule.trigger.if_top_url {
                if_top_url.push(Regex6::compile(pattern)?);
            }
            let mut unless_top_url = Vec::new();
            for pattern in &rule.trigger.unless_top_url {
                unless_top_url.push(Regex6::compile(pattern)?);
            }
            compiled.push(CompiledRule6 {
                url_filter,
                if_top_url,
                unless_top_url,
                trigger: rule.trigger,
                action: rule.action,
            });
        }
        Ok(Self { rules: compiled })
    }

    pub fn rule_count(&self) -> usize {
        self.rules.len()
    }

    fn rule_matches(
        rule: &CompiledRule6,
        url: &str,
        resource_type: &str,
        load_type: LoadType4,
        top_url: &str,
    ) -> bool {
        let t = &rule.trigger;
        if !t.resource_types.is_empty() && !t.resource_types.iter().any(|r| r == resource_type) {
            return false;
        }
        if !t.load_types.is_empty() && !t.load_types.contains(&load_type) {
            return false;
        }
        if !rule.if_top_url.is_empty()
            && !rule.if_top_url.iter().any(|re| re.is_match(top_url))
        {
            return false;
        }
        if rule.unless_top_url.iter().any(|re| re.is_match(top_url)) {
            return false;
        }
        if !t.if_domain.is_empty() || !t.unless_domain.is_empty() {
            let host = host_of6(top_url);
            if !t.if_domain.is_empty() && !t.if_domain.iter().any(|d| domain_matches6(d, &host)) {
                return false;
            }
            if t.unless_domain.iter().any(|d| domain_matches6(d, &host)) {
                return false;
            }
        }
        rule.url_filter.is_match(url)
    }

    /// Evaluate the program for one load. Matching
    /// rules combine: block and block-cookies set their
    /// flags, css-display-none selectors accumulate,
    /// make-https sets its flag, allow clears the block
    /// flags, and ignore-previous-rules discards every
    /// earlier decision.
    pub fn evaluate(
        &self,
        url: &str,
        resource_type: &str,
        load_type: LoadType4,
        top_url: &str,
    ) -> BlockerDecision6 {
        let mut decision = BlockerDecision6::default();
        for (index, rule) in self.rules.iter().enumerate() {
            if !Self::rule_matches(rule, url, resource_type, load_type, top_url) {
                continue;
            }
            match &rule.action {
                BlockerAction6::IgnorePreviousRules => {
                    decision = BlockerDecision6::default();
                }
                BlockerAction6::Block => {
                    decision.blocked = true;
                    decision.matched.push(index);
                }
                BlockerAction6::BlockCookies => {
                    decision.block_cookies = true;
                    decision.matched.push(index);
                }
                BlockerAction6::CssDisplayNone(selector) => {
                    decision.selectors.push(selector.clone());
                    decision.matched.push(index);
                }
                BlockerAction6::MakeHttps => {
                    decision.make_https = true;
                    decision.matched.push(index);
                }
                BlockerAction6::Allow => {
                    decision.blocked = false;
                    decision.block_cookies = false;
                    decision.matched.push(index);
                }
            }
        }
        decision
    }
}

// ---------------------------------------------------------------------
// User-script injection planning
// ---------------------------------------------------------------------

/// Which script world a user script runs in
/// (`WKContentWorld`): the page's own world or an
/// isolated content world.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum World6 {
    Page,
    Content,
}

/// One user script with its world.
#[derive(Debug, Clone)]
pub struct Script6 {
    pub script: WKUserScript,
    pub world: World6,
}

impl Script6 {
    pub fn new(source: &str, injection_time: UserScriptInjectionTime) -> Self {
        Self {
            script: WKUserScript::new(source, injection_time),
            world: World6::Content,
        }
    }

    pub fn for_main_frame_only(mut self, main_only: bool) -> Self {
        self.script.for_main_frame_only = main_only;
        self
    }

    pub fn in_world(mut self, world: World6) -> Self {
        self.world = world;
        self
    }
}

/// One frame in the frame tree. The main frame has no
/// parent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame6 {
    pub id: u64,
    pub parent: Option<u64>,
    pub url: String,
}

/// A document phase a frame passes through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase6 {
    DocumentStart,
    DocumentEnd,
}

/// One planned injection: run script `script_index` in
/// frame `frame_id`, in `world`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Injection6 {
    pub frame_id: u64,
    pub script_index: usize,
    pub world: World6,
}

struct FrameState6 {
    frame: Frame6,
    /// Scripts already injected into the current
    /// document, by index.
    injected: Vec<bool>,
    started: bool,
}

/// Plans user-script injections across a frame tree.
/// At DocumentStart the AtDocumentStart scripts run;
/// at DocumentEnd the AtDocumentEnd scripts run;
/// main-frame-only scripts skip subframes. A script
/// added after a frame's document started is deferred
/// to that frame's next navigation for
/// AtDocumentStart timing, and still fires at
/// DocumentEnd when its timing is AtDocumentEnd.
/// Navigating a frame resets its document.
pub struct ScriptPlanner6 {
    scripts: Vec<Script6>,
    frames: Vec<FrameState6>,
}

impl Default for ScriptPlanner6 {
    fn default() -> Self {
        Self::new()
    }
}

impl ScriptPlanner6 {
    pub fn new() -> Self {
        Self {
            scripts: Vec::new(),
            frames: Vec::new(),
        }
    }

    pub fn add_script(&mut self, script: Script6) -> usize {
        // A document-start script added to a frame whose
        // document already started is deferred to that
        // frame's next navigation: mark it injected for
        // the current document (navigation resets it).
        let at_start =
            script.script.injection_time == UserScriptInjectionTime::AtDocumentStart;
        self.scripts.push(script);
        for frame in &mut self.frames {
            frame.injected.push(at_start && frame.started);
        }
        self.scripts.len() - 1
    }

    pub fn add_frame(&mut self, frame: Frame6) {
        self.frames.push(FrameState6 {
            frame,
            injected: vec![false; self.scripts.len()],
            started: false,
        });
    }

    /// Navigate a frame to a new document: injection
    /// state resets.
    pub fn navigate(&mut self, frame_id: u64, url: &str) {
        if let Some(state) = self.frames.iter_mut().find(|f| f.frame.id == frame_id) {
            state.frame.url = url.to_string();
            state.started = false;
            for done in &mut state.injected {
                *done = false;
            }
        }
    }

    fn is_main_frame(&self, frame_id: u64) -> bool {
        self.frames
            .iter()
            .find(|f| f.frame.id == frame_id)
            .map_or(false, |f| f.frame.parent.is_none())
    }

    /// Plan the injections for one frame reaching one
    /// phase, in script-addition order.
    pub fn plan(&mut self, frame_id: u64, phase: Phase6) -> Vec<Injection6> {
        let main = self.is_main_frame(frame_id);
        let Some(state) = self.frames.iter_mut().find(|f| f.frame.id == frame_id) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (index, script) in self.scripts.iter().enumerate() {
            if state.injected[index] {
                continue;
            }
            if script.script.for_main_frame_only && !main {
                continue;
            }
            let fires = match (phase, script.script.injection_time) {
                (Phase6::DocumentStart, UserScriptInjectionTime::AtDocumentStart) => true,
                (Phase6::DocumentEnd, UserScriptInjectionTime::AtDocumentEnd) => true,
                _ => false,
            };
            if fires {
                state.injected[index] = true;
                out.push(Injection6 {
                    frame_id,
                    script_index: index,
                    world: script.world,
                });
            }
        }
        if phase == Phase6::DocumentStart {
            state.started = true;
        }
        out
    }

    /// Whether a frame's current document has started.
    pub fn document_started(&self, frame_id: u64) -> bool {
        self.frames
            .iter()
            .find(|f| f.frame.id == frame_id)
            .map_or(false, |f| f.started)
    }
}

// ---------------------------------------------------------------------
// Download resume data
// ---------------------------------------------------------------------

/// The resume data a paused download hands back: where
/// it stopped and the validators the server gave it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeData6 {
    pub url: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

impl ResumeData6 {
    /// Capture resume data from a download. Only a
    /// paused or running download has resume data; a
    /// finished one is already complete and a cancelled
    /// one has nothing to resume.
    pub fn from_download(
        download: &WKDownload,
        etag: Option<String>,
        last_modified: Option<String>,
    ) -> Option<Self> {
        match download.state() {
            DownloadState::Running | DownloadState::Paused => Some(Self {
                url: download.url.clone(),
                downloaded_bytes: download.downloaded_bytes(),
                total_bytes: download.total_bytes,
                etag,
                last_modified,
            }),
            DownloadState::Finished | DownloadState::Cancelled => None,
        }
    }

    /// The `Range` header value a resume request sends.
    pub fn range_header(&self) -> String {
        format!("bytes={}-", self.downloaded_bytes)
    }
}

/// What the server reports when a resume is attempted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerState6 {
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub total_bytes: u64,
    pub accepts_ranges: bool,
}

/// How a resume attempt proceeds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResumeDecision6 {
    /// Continue from this byte offset.
    ResumeFrom(u64),
    /// Start over; the reason says why.
    Restart(String),
    /// Nothing left to download.
    AlreadyComplete,
}

/// Decide a resume: complete when every byte is
/// already here, restart when the resource changed
/// (validator or size mismatch) or the server will
/// not serve ranges, otherwise resume from the
/// stored offset.
pub fn resume_decision6(data: &ResumeData6, server: &ServerState6) -> ResumeDecision6 {
    if data.downloaded_bytes >= data.total_bytes && data.total_bytes > 0 {
        return ResumeDecision6::AlreadyComplete;
    }
    if server.total_bytes != data.total_bytes {
        return ResumeDecision6::Restart(format!(
            "resource size changed {} -> {}",
            data.total_bytes, server.total_bytes
        ));
    }
    if let (Some(stored), Some(current)) = (&data.etag, &server.etag) {
        if stored != current {
            return ResumeDecision6::Restart("ETag changed".to_string());
        }
    } else if let (Some(stored), Some(current)) = (&data.last_modified, &server.last_modified) {
        if stored != current {
            return ResumeDecision6::Restart("Last-Modified changed".to_string());
        }
    }
    if !server.accepts_ranges && data.downloaded_bytes > 0 {
        return ResumeDecision6::Restart("server does not accept ranges".to_string());
    }
    ResumeDecision6::ResumeFrom(data.downloaded_bytes)
}

/// A download resumed from resume data: progress
/// continues from the stored offset.
pub struct ResumedDownload6 {
    pub url: String,
    pub total_bytes: u64,
    downloaded_bytes: u64,
    finished: bool,
}

impl ResumedDownload6 {
    pub fn new(data: &ResumeData6, offset: u64) -> Self {
        Self {
            url: data.url.clone(),
            total_bytes: data.total_bytes,
            downloaded_bytes: offset.min(data.total_bytes),
            finished: offset >= data.total_bytes && data.total_bytes > 0,
        }
    }

    pub fn downloaded_bytes(&self) -> u64 {
        self.downloaded_bytes
    }

    pub fn progress(&self) -> f64 {
        if self.total_bytes == 0 {
            return 1.0;
        }
        self.downloaded_bytes as f64 / self.total_bytes as f64
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// Move bytes in; clamps at the total and finishes
    /// there. Returns the new progress.
    pub fn advance(&mut self, bytes: u64) -> f64 {
        self.downloaded_bytes = (self.downloaded_bytes + bytes).min(self.total_bytes);
        if self.downloaded_bytes >= self.total_bytes {
            self.finished = true;
        }
        self.progress()
    }
}

// ---------------------------------------------------------------------
// Find in page
// ---------------------------------------------------------------------

/// Find options, as `WKFindConfiguration` carries them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FindOptions6 {
    pub case_sensitive: bool,
    pub whole_word: bool,
}

impl Default for FindOptions6 {
    fn default() -> Self {
        Self {
            case_sensitive: false,
            whole_word: false,
        }
    }
}

/// A find-in-page session over one text: the matches
/// and the active one, with wrap-around navigation.
pub struct FindSession6 {
    matches: Vec<(usize, usize)>,
    active: Option<usize>,
}

fn is_word_char6(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl FindSession6 {
    /// Find every non-overlapping match of `query` in
    /// `text`. Match ranges are byte ranges. An empty
    /// query matches nothing.
    pub fn find(text: &str, query: &str, options: FindOptions6) -> Self {
        let mut matches = Vec::new();
        if !query.is_empty() {
            let haystack: Vec<char> = text.chars().collect();
            let needle: Vec<char> = query.chars().collect();
            let fold = |c: char| {
                if options.case_sensitive {
                    c
                } else {
                    c.to_ascii_lowercase()
                }
            };
            let mut byte_offsets: Vec<usize> = Vec::with_capacity(haystack.len() + 1);
            let mut offset = 0;
            for c in &haystack {
                byte_offsets.push(offset);
                offset += c.len_utf8();
            }
            byte_offsets.push(offset);
            let mut i = 0;
            while i + needle.len() <= haystack.len() {
                let hit = (0..needle.len()).all(|k| fold(haystack[i + k]) == fold(needle[k]));
                if hit {
                    let whole = !options.whole_word
                        || ((i == 0 || !is_word_char6(haystack[i - 1]))
                            && (i + needle.len() >= haystack.len()
                                || !is_word_char6(haystack[i + needle.len()])));
                    if whole {
                        matches.push((
                            byte_offsets[i],
                            byte_offsets[i + needle.len()],
                        ));
                        i += needle.len();
                        continue;
                    }
                }
                i += 1;
            }
        }
        let active = if matches.is_empty() { None } else { Some(0) };
        Self { matches, active }
    }

    pub fn match_count(&self) -> usize {
        self.matches.len()
    }

    pub fn matches(&self) -> &[(usize, usize)] {
        &self.matches
    }

    pub fn active_index(&self) -> Option<usize> {
        self.active
    }

    pub fn active_range(&self) -> Option<(usize, usize)> {
        self.active.map(|i| self.matches[i])
    }

    /// Move to the next match, wrapping at the end.
    /// Returns the new active range.
    pub fn next(&mut self) -> Option<(usize, usize)> {
        let active = self.active?;
        self.active = Some((active + 1) % self.matches.len());
        self.active_range()
    }

    /// Move to the previous match, wrapping at the
    /// start.
    pub fn prev(&mut self) -> Option<(usize, usize)> {
        let active = self.active?;
        self.active = Some((active + self.matches.len() - 1) % self.matches.len());
        self.active_range()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::round4::{CompiledRuleList4, Rule4, RuleAction4};

    #[test]
    fn regex_subset_compiles_and_matches() {
        let re = Regex6::compile(r"^https?://([a-z0-9-]+\.)*ads\.example\.com/").unwrap();
        assert!(re.is_match("https://cdn.ads.example.com/banner.js"));
        assert!(re.is_match("http://ads.example.com/x"));
        assert!(!re.is_match("https://example.com/ads"));
        assert!(!re.is_match("ftp://ads.example.com/"));
        // Case-insensitive, unanchored search.
        let re = Regex6::compile("TRACKER").unwrap();
        assert!(re.is_match("https://x.example/tracker.gif"));
        // Alternation, classes, quantifiers.
        let re = Regex6::compile(r"\.(gif|png|jpe?g)$").unwrap();
        assert!(re.is_match("https://x.example/a.png"));
        assert!(re.is_match("https://x.example/a.jpeg"));
        assert!(re.is_match("https://x.example/a.jpg"));
        assert!(!re.is_match("https://x.example/a.png?w=1"));
        let re = Regex6::compile(r"/[0-9]{2,3}$").unwrap();
        assert!(re.is_match("/42"));
        assert!(re.is_match("/123"));
        assert!(!re.is_match("/4"));
        assert!(!re.is_match("/1234"));
        let re = Regex6::compile(r"ab{0,}c").unwrap();
        assert!(re.is_match("ac"));
        assert!(re.is_match("abbbc"));
        assert!(Regex6::compile("a{3,2}").is_err());
        let re = Regex6::compile(r"[^a-z]end").unwrap();
        assert!(re.is_match("1end"));
        assert!(!re.is_match("bend"));
        let re = Regex6::compile(r"a.c").unwrap();
        assert!(re.is_match("abc"));
        assert!(!re.is_match("ac"));
        // Compile errors are typed.
        assert!(Regex6::compile("").is_err());
        assert!(Regex6::compile("(abc").is_err());
        assert!(Regex6::compile("[abc").is_err());
        assert!(Regex6::compile("*abc").is_err());
        assert!(Regex6::compile(r"abc\").is_err());
        assert!(Regex6::compile(r"(a)\1").is_err());
        assert!(Regex6::compile("(?=a)b").is_err());
        assert!(Regex6::compile("[z-a]").is_err());
    }

    #[test]
    fn blocker_program_combines_actions() {
        let program = BlockerProgram6::compile(vec![
            BlockerRule6::new(
                r"ads\.example\.com",
                BlockerAction6::CssDisplayNone(".ad-banner".to_string()),
            ),
            BlockerRule6::new(
                r"tracker\.example",
                BlockerAction6::BlockCookies,
            )
            .with_trigger(|t| t.for_load_type(LoadType4::ThirdParty)),
            BlockerRule6::new(r"^http://", BlockerAction6::MakeHttps),
            BlockerRule6::new(
                r"ads\.example\.com/allowed",
                BlockerAction6::IgnorePreviousRules,
            ),
            BlockerRule6::new(r"popups\.example", BlockerAction6::Block),
        ])
        .unwrap();

        let d = program.evaluate(
            "https://cdn.ads.example.com/banner.js",
            "script",
            LoadType4::ThirdParty,
            "https://news.example/article",
        );
        assert!(d.allows());
        assert_eq!(d.selectors, vec![".ad-banner".to_string()]);
        assert_eq!(d.matched, vec![0]);

        let d = program.evaluate(
            "https://tracker.example/pixel.gif",
            "image",
            LoadType4::ThirdParty,
            "https://news.example/article",
        );
        assert!(d.block_cookies);
        let d = program.evaluate(
            "https://tracker.example/pixel.gif",
            "image",
            LoadType4::FirstParty,
            "https://tracker.example/page",
        );
        assert!(!d.block_cookies, "first-party load skips the rule");

        let d = program.evaluate(
            "http://cdn.ads.example.com/banner.js",
            "script",
            LoadType4::ThirdParty,
            "https://news.example/article",
        );
        assert!(d.make_https);
        assert_eq!(
            d.rewritten_url("http://cdn.ads.example.com/banner.js").as_deref(),
            Some("https://cdn.ads.example.com/banner.js")
        );

        // Ignore-previous-rules discards the selector.
        let d = program.evaluate(
            "https://ads.example.com/allowed/x.js",
            "script",
            LoadType4::ThirdParty,
            "https://news.example/article",
        );
        assert!(d.selectors.is_empty());
        assert!(d.matched.is_empty());

        let d = program.evaluate(
            "https://popups.example/window",
            "document",
            LoadType4::ThirdParty,
            "https://news.example/article",
        );
        assert!(d.blocked);
        assert!(!d.allows());

        // Top-url and domain conditions.
        let program = BlockerProgram6::compile(vec![BlockerRule6 {
            trigger: Trigger6::new(r"widget\.example")
                .if_top_url(r"news\.example")
                .unless_domain("sports.example"),
            action: BlockerAction6::Block,
        }])
        .unwrap();
        assert!(program
            .evaluate(
                "https://widget.example/w.js",
                "script",
                LoadType4::ThirdParty,
                "https://news.example/story",
            )
            .blocked);
        assert!(!program
            .evaluate(
                "https://widget.example/w.js",
                "script",
                LoadType4::ThirdParty,
                "https://sports.example/story",
            )
            .blocked);
        // Compile-time refusals.
        assert!(BlockerProgram6::compile(vec![BlockerRule6::new(
            "x",
            BlockerAction6::CssDisplayNone("  ".to_string()),
        )])
        .is_err());
        assert!(BlockerProgram6::compile(vec![BlockerRule6::new("(bad", BlockerAction6::Block)])
            .is_err());
    }

    #[test]
    fn blocker_agrees_with_round4_globs() {
        // The same intent in round 4 glob form and in
        // round 6 regex form decides the same loads.
        let glob = CompiledRuleList4::compile(vec![
            Rule4::new("*://*.ads.example.com/*", RuleAction4::Block),
            Rule4::new("*://tracker.example/*", RuleAction4::BlockCookies),
        ])
        .unwrap();
        let program = BlockerProgram6::compile(vec![
            BlockerRule6::new(
                r"^https?://[^/]*\.ads\.example\.com/",
                BlockerAction6::Block,
            ),
            BlockerRule6::new(r"^https?://tracker\.example/", BlockerAction6::BlockCookies),
        ])
        .unwrap();
        for url in [
            "https://cdn.ads.example.com/banner.js",
            "https://ads.example.com/banner.js",
            "https://tracker.example/pixel.gif",
            "https://example.com/page",
            "http://a.ads.example.com/x",
        ] {
            let glob_action = glob.evaluate(url, "script", LoadType4::ThirdParty);
            let decision = program.evaluate(url, "script", LoadType4::ThirdParty, url);
            assert_eq!(
                glob_action == RuleAction4::Block,
                decision.blocked,
                "{url}"
            );
            assert_eq!(
                glob_action == RuleAction4::BlockCookies,
                decision.block_cookies,
                "{url}"
            );
        }
    }

    #[test]
    fn script_plan_respects_frames_and_phases() {
        let mut planner = ScriptPlanner6::new();
        planner.add_frame(Frame6 {
            id: 1,
            parent: None,
            url: "https://example.com/".to_string(),
        });
        planner.add_frame(Frame6 {
            id: 2,
            parent: Some(1),
            url: "https://example.com/embed".to_string(),
        });
        let early = planner.add_script(
            Script6::new("early", UserScriptInjectionTime::AtDocumentStart)
                .for_main_frame_only(true),
        );
        let late = planner.add_script(
            Script6::new("late", UserScriptInjectionTime::AtDocumentEnd)
                .for_main_frame_only(false)
                .in_world(World6::Page),
        );
        let everywhere = planner.add_script(
            Script6::new("everywhere", UserScriptInjectionTime::AtDocumentStart)
                .for_main_frame_only(false),
        );

        let plan = planner.plan(1, Phase6::DocumentStart);
        assert_eq!(
            plan.iter().map(|i| i.script_index).collect::<Vec<_>>(),
            vec![early, everywhere]
        );
        // Re-planning the same phase injects nothing twice.
        assert!(planner.plan(1, Phase6::DocumentStart).is_empty());
        let plan = planner.plan(2, Phase6::DocumentStart);
        assert_eq!(
            plan.iter().map(|i| i.script_index).collect::<Vec<_>>(),
            vec![everywhere],
            "main-frame-only script skips the subframe"
        );
        let plan = planner.plan(2, Phase6::DocumentEnd);
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].script_index, late);
        assert_eq!(plan[0].world, World6::Page);

        // A script added after document start is deferred
        // for AtDocumentStart until the next navigation.
        let deferred = planner.add_script(
            Script6::new("deferred", UserScriptInjectionTime::AtDocumentStart)
                .for_main_frame_only(false),
        );
        assert!(planner.document_started(1));
        assert!(planner.plan(1, Phase6::DocumentStart).is_empty());
        planner.navigate(1, "https://example.com/next");
        let plan = planner.plan(1, Phase6::DocumentStart);
        assert!(plan.iter().any(|i| i.script_index == deferred));
        assert!(plan.iter().any(|i| i.script_index == early));
    }

    #[test]
    fn download_resume_decisions() {
        let mut download = WKDownload::new("https://example.com/file.zip", "/tmp/file.zip", 1000);
        download.advance(400).unwrap();
        download.pause().unwrap();
        let data = ResumeData6::from_download(
            &download,
            Some("\"abc\"".to_string()),
            Some("Mon, 21 Oct 2013 20:13:21 GMT".to_string()),
        )
        .unwrap();
        assert_eq!(data.range_header(), "bytes=400-");

        let server = ServerState6 {
            etag: Some("\"abc\"".to_string()),
            last_modified: None,
            total_bytes: 1000,
            accepts_ranges: true,
        };
        assert_eq!(
            resume_decision6(&data, &server),
            ResumeDecision6::ResumeFrom(400)
        );
        let changed = ServerState6 {
            etag: Some("\"xyz\"".to_string()),
            ..server.clone()
        };
        assert!(matches!(
            resume_decision6(&data, &changed),
            ResumeDecision6::Restart(_)
        ));
        let no_ranges = ServerState6 {
            accepts_ranges: false,
            ..server.clone()
        };
        assert!(matches!(
            resume_decision6(&data, &no_ranges),
            ResumeDecision6::Restart(_)
        ));
        let resized = ServerState6 {
            total_bytes: 2000,
            ..server.clone()
        };
        assert!(matches!(
            resume_decision6(&data, &resized),
            ResumeDecision6::Restart(_)
        ));

        let mut resumed = ResumedDownload6::new(&data, 400);
        assert_eq!(resumed.progress(), 0.4);
        assert_eq!(resumed.advance(600), 1.0);
        assert!(resumed.is_finished());

        // Finished and cancelled downloads have no resume
        // data; a complete resume reports AlreadyComplete.
        let mut done = WKDownload::new("https://example.com/a", "/tmp/a", 10);
        done.advance(10).unwrap();
        assert!(ResumeData6::from_download(&done, None, None).is_none());
        let complete = ResumeData6 {
            url: "https://example.com/a".to_string(),
            downloaded_bytes: 10,
            total_bytes: 10,
            etag: None,
            last_modified: None,
        };
        assert_eq!(
            resume_decision6(&complete, &server),
            ResumeDecision6::AlreadyComplete
        );
    }

    #[test]
    fn find_in_page_navigation() {
        let text = "The cat sat. Cat cats scatter.";
        let mut session = FindSession6::find(text, "cat", FindOptions6::default());
        assert_eq!(session.match_count(), 4);
        assert_eq!(session.active_range(), Some((4, 7)));
        assert_eq!(session.next(), Some((13, 16)));
        assert_eq!(session.next(), Some((17, 20)));
        assert_eq!(session.next(), Some((23, 26)));
        assert_eq!(session.next(), Some((4, 7)), "wraps");
        assert_eq!(session.prev(), Some((23, 26)), "wraps back");

        let whole = FindSession6::find(
            text,
            "cat",
            FindOptions6 {
                case_sensitive: false,
                whole_word: true,
            },
        );
        assert_eq!(whole.match_count(), 2, "cats and scatter excluded");
        let sensitive = FindSession6::find(
            text,
            "cat",
            FindOptions6 {
                case_sensitive: true,
                whole_word: false,
            },
        );
        assert_eq!(sensitive.match_count(), 3);
        let none = FindSession6::find(text, "dog", FindOptions6::default());
        assert_eq!(none.match_count(), 0);
        assert_eq!(none.active_range(), None);
        let empty = FindSession6::find(text, "", FindOptions6::default());
        assert_eq!(empty.match_count(), 0);
    }
}

// Test-only helper used above: adjust a rule's trigger
// inline.
#[cfg(test)]
impl BlockerRule6 {
    fn with_trigger<F: FnOnce(Trigger6) -> Trigger6>(mut self, f: F) -> Self {
        self.trigger = f(self.trigger);
        self
    }
}

