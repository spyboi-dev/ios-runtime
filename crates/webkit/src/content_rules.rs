//! Content blockers: `WKContentRuleList`.
//!
//! Milestone 35. A rule list is a set of rules, each matching
//! URLs by a glob (`*` matches any run of characters) and an
//! optional resource type. The first matching rule wins: it
//! blocks the load, blocks only its cookies, or explicitly
//! allows it. With no matching rule the load is allowed. The
//! store compiles a list from rules and holds it by identifier;
//! compiling is pure Rust, there is no WebKit JSON compiler
//! here, and the docs say so.

use std::collections::HashMap;
use std::fmt;

/// What a matching rule does to a load.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentRuleAction {
    /// Stop the load.
    Block,
    /// Load the resource but drop its cookies.
    BlockCookies,
    /// Load normally, overriding an earlier block.
    Allow,
}

/// One content rule: a URL glob, an action, and an optional
/// resource type it applies to (`"image"`, `"script"`,
/// `"document"`, ...). `None` matches every resource type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentRule {
    pub url_filter: String,
    pub action: ContentRuleAction,
    pub resource_type: Option<String>,
}

impl ContentRule {
    pub fn new(url_filter: &str, action: ContentRuleAction) -> Self {
        Self {
            url_filter: url_filter.to_string(),
            action,
            resource_type: None,
        }
    }

    pub fn for_resource_type(mut self, resource_type: &str) -> Self {
        self.resource_type = Some(resource_type.to_string());
        self
    }

    /// Whether this rule matches a URL of the given resource
    /// type. The filter is a glob: `*` matches any characters,
    /// anything else matches literally, in order.
    pub fn matches(&self, url: &str, resource_type: &str) -> bool {
        if let Some(want) = &self.resource_type {
            if want != resource_type {
                return false;
            }
        }
        glob_match(&self.url_filter, url)
    }
}

/// Glob match: `*` matches any (possibly empty) run of
/// characters, everything else matches literally, in order. The
/// whole pattern must match the whole string.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    glob_match_from(&pattern, 0, &text, 0)
}

fn glob_match_from(p: &[char], mut pi: usize, t: &[char], mut ti: usize) -> bool {
    while pi < p.len() {
        if p[pi] == '*' {
            // Collapse runs of stars, then try every split.
            while pi < p.len() && p[pi] == '*' {
                pi += 1;
            }
            if pi == p.len() {
                return true;
            }
            for skip in ti..=t.len() {
                if glob_match_from(p, pi, t, skip) {
                    return true;
                }
            }
            return false;
        }
        if ti >= t.len() || p[pi] != t[ti] {
            return false;
        }
        pi += 1;
        ti += 1;
    }
    ti == t.len()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContentRuleError {
    EmptyFilter,
    DuplicateIdentifier(String),
    UnknownIdentifier(String),
}

impl fmt::Display for ContentRuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyFilter => write!(f, "content rule filter must not be empty"),
            Self::DuplicateIdentifier(id) => {
                write!(f, "content rule list {id} already exists")
            }
            Self::UnknownIdentifier(id) => {
                write!(f, "no content rule list named {id}")
            }
        }
    }
}

impl std::error::Error for ContentRuleError {}

/// A compiled rule list: rules in order, first match wins.
#[derive(Debug, Clone)]
pub struct WKContentRuleList {
    pub identifier: String,
    rules: Vec<ContentRule>,
}

impl WKContentRuleList {
    pub fn new(identifier: &str, rules: Vec<ContentRule>) -> Result<Self, ContentRuleError> {
        if rules.iter().any(|r| r.url_filter.is_empty()) {
            return Err(ContentRuleError::EmptyFilter);
        }
        Ok(Self {
            identifier: identifier.to_string(),
            rules,
        })
    }

    pub fn rules(&self) -> &[ContentRule] {
        &self.rules
    }

    /// The action for a URL of a resource type: the first
    /// matching rule's action, or `Allow` when nothing matches.
    pub fn evaluate(&self, url: &str, resource_type: &str) -> ContentRuleAction {
        for rule in &self.rules {
            if rule.matches(url, resource_type) {
                return rule.action;
            }
        }
        ContentRuleAction::Allow
    }

    /// Whether the load is blocked outright.
    pub fn blocks(&self, url: &str, resource_type: &str) -> bool {
        self.evaluate(url, resource_type) == ContentRuleAction::Block
    }
}

/// Holds compiled rule lists by identifier, as
/// `WKContentRuleListStore` does.
pub struct WKContentRuleListStore {
    lists: HashMap<String, WKContentRuleList>,
}

impl WKContentRuleListStore {
    pub fn new() -> Self {
        Self {
            lists: HashMap::new(),
        }
    }

    /// Compile and store a list. Fails when the identifier is
    /// already taken or a rule has an empty filter.
    pub fn compile(
        &mut self,
        identifier: &str,
        rules: Vec<ContentRule>,
    ) -> Result<(), ContentRuleError> {
        if self.lists.contains_key(identifier) {
            return Err(ContentRuleError::DuplicateIdentifier(
                identifier.to_string(),
            ));
        }
        let list = WKContentRuleList::new(identifier, rules)?;
        self.lists.insert(identifier.to_string(), list);
        Ok(())
    }

    pub fn get(&self, identifier: &str) -> Option<&WKContentRuleList> {
        self.lists.get(identifier)
    }

    pub fn remove(&mut self, identifier: &str) -> Result<(), ContentRuleError> {
        if self.lists.remove(identifier).is_none() {
            return Err(ContentRuleError::UnknownIdentifier(
                identifier.to_string(),
            ));
        }
        Ok(())
    }

    pub fn identifiers(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.lists.keys().cloned().collect();
        ids.sort();
        ids
    }
}

impl Default for WKContentRuleListStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ad_blocker() -> WKContentRuleList {
        WKContentRuleList::new(
            "ads",
            vec![
                ContentRule::new("*://*.ads.example.com/*", ContentRuleAction::Block),
                ContentRule::new("*://tracker.example/*", ContentRuleAction::BlockCookies),
                ContentRule::new(
                    "*://tracker.example/allow/*",
                    ContentRuleAction::Allow,
                ),
            ],
        )
        .unwrap()
    }

    #[test]
    fn glob_match_basics() {
        assert!(glob_match("*", "anything"));
        assert!(glob_match("*.example.com", "a.example.com"));
        assert!(!glob_match("*.example.com", "example.com"));
        assert!(glob_match("https://*.ads.example.com/*", "https://x.ads.example.com/banner.js"));
        assert!(!glob_match("https://*.ads.example.com/*", "https://ads.example.com/"));
        assert!(glob_match("a*b*c", "aXXbYYc"));
        assert!(!glob_match("a*b*c", "aXXbYY"));
        assert!(glob_match("exact", "exact"));
        assert!(!glob_match("exact", "exactx"));
    }

    #[test]
    fn first_matching_rule_wins() {
        let list = ad_blocker();
        assert!(list.blocks(
            "https://cdn.ads.example.com/banner.png",
            "image"
        ));
        assert_eq!(
            list.evaluate("https://tracker.example/pixel.gif", "image"),
            ContentRuleAction::BlockCookies
        );
        // The allow rule comes after the block-cookies rule for
        // the same host, so the allow only wins on its own path.
        assert_eq!(
            list.evaluate("https://tracker.example/allow/x", "image"),
            ContentRuleAction::BlockCookies
        );
        assert_eq!(
            list.evaluate("https://example.com/page", "document"),
            ContentRuleAction::Allow
        );
        assert!(!list.blocks("https://example.com/page", "document"));
    }

    #[test]
    fn rules_can_be_scoped_to_a_resource_type() {
        let list = WKContentRuleList::new(
            "images",
            vec![ContentRule::new("*://*.example.com/*", ContentRuleAction::Block)
                .for_resource_type("image")],
        )
        .unwrap();
        assert!(list.blocks("https://a.example.com/x.png", "image"));
        assert!(!list.blocks("https://a.example.com/x.png", "script"));
    }

    #[test]
    fn store_compile_get_remove() {
        let mut store = WKContentRuleListStore::new();
        store.compile("ads", vec![ContentRule::new("*ads*", ContentRuleAction::Block)])
            .unwrap();
        assert_eq!(store.identifiers(), vec!["ads".to_string()]);
        assert!(store.get("ads").is_some());
        assert!(matches!(
            store.compile("ads", vec![]),
            Err(ContentRuleError::DuplicateIdentifier(_))
        ));
        assert!(matches!(
            store.compile("bad", vec![ContentRule::new("", ContentRuleAction::Block)]),
            Err(ContentRuleError::EmptyFilter)
        ));
        store.remove("ads").unwrap();
        assert_eq!(store.identifiers(), Vec::<String>::new());
        assert!(matches!(
            store.remove("ads"),
            Err(ContentRuleError::UnknownIdentifier(_))
        ));
    }
}
