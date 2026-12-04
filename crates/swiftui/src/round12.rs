//! SwiftUI round 12: environment transactions,
//! contextual toolbar resolution, tab restoration, and
//! scoped search.
//!
//! Rounds 3, 4, and 9 resolve environment values down a
//! tree. What they do not model is change: when an
//! override lands on one node, exactly which readers
//! invalidate (and which are shielded by a nearer
//! override), how `transformEnvironment` rewrites the
//! inherited value instead of replacing it, and how
//! derived values (a dark-mode flag from `colorScheme`,
//! layout direction from `locale`) follow their source.
//! `EnvGraph12` resolves through set/transform
//! directives root-to-leaf, computes derived keys from
//! their sources, and reports the invalidation set of
//! every directive change.
//!
//! Round 8 lays out a static toolbar. Toolbars are
//! contextual: edit mode swaps the item set, selection
//! reveals actions, compact width drops items into an
//! overflow menu. `resolve_toolbar12` filters items by
//! context and hands the survivors to round 8's layout,
//! reporting hidden items and the overflow menu in
//! declaration order.
//!
//! Tab selection is state worth restoring: selection
//! is keyed by tab identity, survives tab-set changes
//! with a nearest-survivor fallback, badges and
//! per-tab navigation stacks persist, and reselecting
//! the current tab pops its stack to the root, the way
//! `TabView` behaves. `TabState12` models that with a
//! snapshot encode/decode round-trip.
//!
//! `.searchable` with scopes filters by field:
//! `filter_search12` tokenizes the query (quoted
//! phrases stay whole), folds case and diacritics,
//! prefix-matches the last token the way as-you-type
//! search does, and ranks hits by match quality and
//! field weight inside the selected scope.

use crate::round11::{NavElement11, NavStack11};
use crate::round8::{
    resolve_toolbar_ctx8, Placement8, TitleDisplayMode8, ToolbarContext8, ToolbarItem8,
    ToolbarLayout8,
};
use std::collections::HashMap;

// ---------------------------------------------------------------------
// Environment graph with transactions
// ---------------------------------------------------------------------

/// A `transformEnvironment` rewrite of the inherited
/// value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvTransform12 {
    /// Append to a comma-joined list value.
    Append(String),
    /// Add to a numeric value.
    Increment(i64),
    /// Flip a boolean value (`true`/`false`).
    ToggleBool,
    /// Replace only when the inherited value equals
    /// this; otherwise keep it.
    ReplaceIf { equals: String, with: String },
}

/// One environment directive at one node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvDirective12 {
    /// `.environment(key, value)`.
    Set(String),
    /// `.transformEnvironment(key) { ... }`.
    Transform(EnvTransform12),
}

/// How a derived key computes from its source key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DerivedMapping12 {
    /// `colorScheme` -> `true` when dark.
    DarkFlag,
    /// `locale` -> `rightToLeft` for RTL languages.
    DirectionFromLocale,
    /// `sizeCategory` -> its rank, 0..=11.
    SizeCategoryRank,
    /// Boolean negation.
    NegateBool,
    /// Uppercase the source.
    Uppercase,
}

fn apply_transform12(current: Option<String>, transform: &EnvTransform12) -> Option<String> {
    match transform {
        EnvTransform12::Append(text) => Some(match current {
            Some(existing) if !existing.is_empty() => format!("{existing},{text}"),
            _ => text.clone(),
        }),
        EnvTransform12::Increment(delta) => {
            let base = current
                .as_deref()
                .and_then(|v| v.parse::<i64>().ok())
                .unwrap_or(0);
            Some((base + delta).to_string())
        }
        EnvTransform12::ToggleBool => {
            Some(if current.as_deref() == Some("true") {
                "false".to_string()
            } else {
                "true".to_string()
            })
        }
        EnvTransform12::ReplaceIf { equals, with } => {
            if current.as_deref() == Some(equals.as_str()) {
                Some(with.clone())
            } else {
                current
            }
        }
    }
}

fn derive12(mapping: DerivedMapping12, source: Option<&str>) -> Option<String> {
    match mapping {
        DerivedMapping12::DarkFlag => Some(
            if source == Some("dark") { "true" } else { "false" }.to_string(),
        ),
        DerivedMapping12::DirectionFromLocale => {
            let language = source?
                .split(['_', '-'])
                .next()
                .unwrap_or("")
                .to_lowercase();
            Some(
                if matches!(language.as_str(), "ar" | "he" | "fa" | "ur") {
                    "rightToLeft"
                } else {
                    "leftToRight"
                }
                .to_string(),
            )
        }
        DerivedMapping12::SizeCategoryRank => {
            let rank = match source? {
                "xSmall" => 0,
                "small" => 1,
                "medium" => 2,
                "large" => 3,
                "xLarge" => 4,
                "xxLarge" => 5,
                "xxxLarge" => 6,
                "accessibilityMedium" => 7,
                "accessibilityLarge" => 8,
                "accessibilityExtraLarge" => 9,
                "accessibilityExtraExtraLarge" => 10,
                "accessibilityExtraExtraExtraLarge" => 11,
                _ => return None,
            };
            Some(rank.to_string())
        }
        DerivedMapping12::NegateBool => Some(
            if source == Some("true") { "false" } else { "true" }.to_string(),
        ),
        DerivedMapping12::Uppercase => source.map(|s| s.to_uppercase()),
    }
}

#[derive(Debug, Clone)]
struct EnvNode12 {
    name: String,
    parent: Option<usize>,
    directives: Vec<(String, EnvDirective12)>,
    observed: Vec<String>,
}

/// One node's resolved-value change from a transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvValueChange12 {
    pub node: usize,
    pub key: String,
    pub from: Option<String>,
    pub to: Option<String>,
}

/// The invalidation report of one environment change.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Invalidation12 {
    /// Every (node, key) whose resolved value changed.
    pub changes: Vec<EnvValueChange12>,
    /// Observing nodes that must re-render, ascending.
    pub invalidated: Vec<usize>,
    /// Observing nodes whose value did not change
    /// (shielded by a nearer override or an equal
    /// rewrite), ascending.
    pub shielded: Vec<usize>,
}

/// A view tree with environment directives, derived
/// keys, and reader tracking.
#[derive(Debug, Clone, Default)]
pub struct EnvGraph12 {
    nodes: Vec<EnvNode12>,
    defaults: HashMap<String, String>,
    derived: Vec<(String, String, DerivedMapping12)>,
    directives_applied: usize,
}

impl EnvGraph12 {
    pub fn new12() -> Self {
        Self::default()
    }

    /// Add a node; the first node added is the root.
    pub fn add_node12(&mut self, parent: Option<usize>, name: &str) -> usize {
        self.nodes.push(EnvNode12 {
            name: name.to_string(),
            parent,
            directives: Vec::new(),
            observed: Vec::new(),
        });
        self.nodes.len() - 1
    }

    pub fn node_name12(&self, node: usize) -> Option<&str> {
        self.nodes.get(node).map(|n| n.name.as_str())
    }

    pub fn set_default12(&mut self, key: &str, value: &str) {
        self.defaults.insert(key.to_string(), value.to_string());
    }

    /// Register `key` as derived from `source`. A direct
    /// directive for `key` on the path wins over the
    /// derivation.
    pub fn register_derived12(&mut self, key: &str, source: &str, mapping: DerivedMapping12) {
        self.derived
            .retain(|(k, _, _)| k != key);
        self.derived
            .push((key.to_string(), source.to_string(), mapping));
    }

    /// Mark a node as reading `key`.
    pub fn observe12(&mut self, node: usize, key: &str) {
        if let Some(node) = self.nodes.get_mut(node) {
            if !node.observed.iter().any(|k| k == key) {
                node.observed.push(key.to_string());
            }
        }
    }

    /// Directives applied over the graph's life.
    pub fn override_count12(&self) -> usize {
        self.directives_applied
    }

    fn path12(&self, node: usize) -> Vec<usize> {
        let mut path = Vec::new();
        let mut current = Some(node);
        while let Some(index) = current {
            let Some(entry) = self.nodes.get(index) else {
                break;
            };
            path.push(index);
            current = entry.parent;
        }
        path.reverse();
        path
    }

    fn has_directive12(&self, node: usize, key: &str) -> bool {
        self.path12(node).iter().any(|&index| {
            self.nodes[index]
                .directives
                .iter()
                .any(|(k, _)| k == key)
        })
    }

    /// Resolve `key` at `node` without derivation.
    fn resolve_direct12(&self, node: usize, key: &str) -> Option<String> {
        let mut value = self.defaults.get(key).cloned();
        for index in self.path12(node) {
            for (directive_key, directive) in &self.nodes[index].directives {
                if directive_key != key {
                    continue;
                }
                value = match directive {
                    EnvDirective12::Set(set) => Some(set.clone()),
                    EnvDirective12::Transform(transform) => apply_transform12(value, transform),
                };
            }
        }
        value
    }

    /// Resolve `key` at `node`: directives root-to-leaf,
    /// then derivation when no directive defines the key.
    pub fn resolve12(&self, node: usize, key: &str) -> Option<String> {
        self.resolve_depth12(node, key, 0)
    }

    fn resolve_depth12(&self, node: usize, key: &str, depth: usize) -> Option<String> {
        if depth > 8 {
            return None;
        }
        if self.has_directive12(node, key) {
            return self.resolve_direct12(node, key);
        }
        if let Some((_, source, mapping)) = self.derived.iter().find(|(k, _, _)| k == key) {
            let source_value = self.resolve_depth12(node, source, depth + 1);
            return derive12(*mapping, source_value.as_deref());
        }
        self.resolve_direct12(node, key)
    }

    /// Keys whose resolved values a change to `key` can
    /// move: `key` itself plus derived keys depending
    /// on it, transitively.
    fn affected_keys12(&self, key: &str) -> Vec<String> {
        let mut affected = vec![key.to_string()];
        let mut frontier = vec![key.to_string()];
        while let Some(current) = frontier.pop() {
            for (derived_key, source, _) in &self.derived {
                if *source == current && !affected.contains(derived_key) {
                    affected.push(derived_key.clone());
                    frontier.push(derived_key.clone());
                }
            }
        }
        affected
    }

    fn snapshot12(&self, keys: &[String]) -> Vec<(usize, String, Option<String>)> {
        let mut out = Vec::new();
        for node in 0..self.nodes.len() {
            for key in keys {
                out.push((node, key.clone(), self.resolve12(node, key)));
            }
        }
        out
    }

    fn diff12(
        &self,
        keys: &[String],
        before: &[(usize, String, Option<String>)],
    ) -> Invalidation12 {
        let after = self.snapshot12(keys);
        let mut changes = Vec::new();
        for ((node, key, from), (_, _, to)) in before.iter().zip(after.iter()) {
            if from != to {
                changes.push(EnvValueChange12 {
                    node: *node,
                    key: key.clone(),
                    from: from.clone(),
                    to: to.clone(),
                });
            }
        }
        let mut invalidated: Vec<usize> = Vec::new();
        let mut shielded: Vec<usize> = Vec::new();
        for (index, node) in self.nodes.iter().enumerate() {
            let observes_affected = node.observed.iter().any(|k| keys.contains(k));
            if !observes_affected {
                continue;
            }
            let changed = changes.iter().any(|c| {
                c.node == index && node.observed.contains(&c.key)
            });
            if changed {
                invalidated.push(index);
            } else {
                shielded.push(index);
            }
        }
        Invalidation12 {
            changes,
            invalidated,
            shielded,
        }
    }

    /// Apply one directive and report who invalidates.
    pub fn apply_directive12(
        &mut self,
        node: usize,
        key: &str,
        directive: EnvDirective12,
    ) -> Invalidation12 {
        let keys = self.affected_keys12(key);
        let before = self.snapshot12(&keys);
        if let Some(entry) = self.nodes.get_mut(node) {
            entry.directives.push((key.to_string(), directive));
            self.directives_applied += 1;
        }
        self.diff12(&keys, &before)
    }

    /// `.environment(key, value)` at a node.
    pub fn set_override12(&mut self, node: usize, key: &str, value: &str) -> Invalidation12 {
        self.apply_directive12(node, key, EnvDirective12::Set(value.to_string()))
    }

    /// `.transformEnvironment(key)` at a node.
    pub fn transform12(
        &mut self,
        node: usize,
        key: &str,
        transform: EnvTransform12,
    ) -> Invalidation12 {
        self.apply_directive12(node, key, EnvDirective12::Transform(transform))
    }

    /// Remove a node's directives for `key`, reverting
    /// its subtree to the inherited value.
    pub fn clear_directives12(&mut self, node: usize, key: &str) -> Invalidation12 {
        let keys = self.affected_keys12(key);
        let before = self.snapshot12(&keys);
        if let Some(entry) = self.nodes.get_mut(node) {
            entry.directives.retain(|(k, _)| k != key);
        }
        self.diff12(&keys, &before)
    }
}

// ---------------------------------------------------------------------
// Contextual toolbar resolution
// ---------------------------------------------------------------------

/// The size class a toolbar resolves against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeClass12 {
    Compact,
    Regular,
}

/// When one toolbar item shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarVisibility12 {
    Always,
    EditingOnly,
    NotEditing,
    SelectionOnly,
    CompactOnly,
    RegularOnly,
}

/// One contextual toolbar item.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolbarItem12 {
    pub id: String,
    pub placement: Placement8,
    pub width: f64,
    pub priority: i32,
    pub group: Option<String>,
    pub visibility: ToolbarVisibility12,
    pub badge: Option<u32>,
}

impl ToolbarItem12 {
    pub fn new12(id: &str, placement: Placement8, width: f64, priority: i32) -> Self {
        Self {
            id: id.to_string(),
            placement,
            width,
            priority,
            group: None,
            visibility: ToolbarVisibility12::Always,
            badge: None,
        }
    }

    pub fn visible_when12(mut self, visibility: ToolbarVisibility12) -> Self {
        self.visibility = visibility;
        self
    }

    pub fn in_group12(mut self, group: &str) -> Self {
        self.group = Some(group.to_string());
        self
    }

    pub fn with_badge12(mut self, badge: u32) -> Self {
        self.badge = Some(badge);
        self
    }

    fn shows12(&self, context: &ToolbarContext12) -> bool {
        match self.visibility {
            ToolbarVisibility12::Always => true,
            ToolbarVisibility12::EditingOnly => context.editing,
            ToolbarVisibility12::NotEditing => !context.editing,
            ToolbarVisibility12::SelectionOnly => context.selection_count > 0,
            ToolbarVisibility12::CompactOnly => context.size_class == SizeClass12::Compact,
            ToolbarVisibility12::RegularOnly => context.size_class == SizeClass12::Regular,
        }
    }
}

/// The context a toolbar resolves against.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToolbarContext12 {
    pub available_width: f64,
    pub title_width: f64,
    pub editing: bool,
    pub selection_count: usize,
    pub size_class: SizeClass12,
    pub keyboard_visible: bool,
    pub title_mode: TitleDisplayMode8,
}

impl ToolbarContext12 {
    pub fn new12(available_width: f64, title_width: f64) -> Self {
        Self {
            available_width,
            title_width,
            editing: false,
            selection_count: 0,
            size_class: SizeClass12::Regular,
            keyboard_visible: false,
            title_mode: TitleDisplayMode8::Inline,
        }
    }
}

/// A resolved contextual toolbar.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolbarPlan12 {
    pub layout: ToolbarLayout8,
    /// Items the context hid, in declaration order.
    pub hidden: Vec<String>,
    /// Overflowed items as a menu: declaration order.
    pub overflow_menu: Vec<String>,
    /// Placed items per group, groups in first-seen
    /// order.
    pub groups: Vec<(String, Vec<String>)>,
    /// Badges on placed items.
    pub badges: Vec<(String, u32)>,
    /// True when a principal item replaced the title.
    pub principal_replaces_title: bool,
}

impl ToolbarPlan12 {
    pub fn placed_ids12(&self) -> Vec<&str> {
        let mut ids: Vec<&str> = self
            .layout
            .leading
            .iter()
            .chain(self.layout.trailing.iter())
            .chain(self.layout.bottom_bar.iter())
            .chain(self.layout.keyboard.iter())
            .map(|p| p.id.as_str())
            .collect();
        if let Some(principal) = &self.layout.principal {
            ids.push(principal.id.as_str());
        }
        ids
    }
}

/// Resolve a toolbar for one context: filter by
/// visibility, lay out through round 8, and report the
/// overflow menu and groups.
pub fn resolve_toolbar12(items: &[ToolbarItem12], context: &ToolbarContext12) -> ToolbarPlan12 {
    let mut hidden: Vec<String> = Vec::new();
    let mut visible: Vec<&ToolbarItem12> = Vec::new();
    for item in items {
        if item.shows12(context) {
            visible.push(item);
        } else {
            hidden.push(item.id.clone());
        }
    }
    let round8_items: Vec<ToolbarItem8> = visible
        .iter()
        .map(|item| ToolbarItem8::new8(&item.id, item.placement, item.width, item.priority))
        .collect();
    let round8_context = ToolbarContext8 {
        available_width: context.available_width,
        title_width: context.title_width,
        keyboard_visible: context.keyboard_visible,
        title_mode: context.title_mode,
    };
    let layout = resolve_toolbar_ctx8(&round8_items, &round8_context);
    let overflow_ids: Vec<&str> = layout.overflow_ids8();
    let overflow_menu: Vec<String> = visible
        .iter()
        .filter(|item| overflow_ids.contains(&item.id.as_str()))
        .map(|item| item.id.clone())
        .collect();
    let placed: Vec<&str> = {
        let mut ids: Vec<&str> = layout
            .leading
            .iter()
            .chain(layout.trailing.iter())
            .chain(layout.bottom_bar.iter())
            .chain(layout.keyboard.iter())
            .map(|p| p.id.as_str())
            .collect();
        if let Some(principal) = &layout.principal {
            ids.push(principal.id.as_str());
        }
        ids
    };
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for item in &visible {
        if let Some(group) = &item.group {
            if placed.contains(&item.id.as_str()) {
                match groups.iter_mut().find(|(g, _)| g == group) {
                    Some((_, ids)) => ids.push(item.id.clone()),
                    None => groups.push((group.clone(), vec![item.id.clone()])),
                }
            }
        }
    }
    let badges: Vec<(String, u32)> = visible
        .iter()
        .filter(|item| placed.contains(&item.id.as_str()))
        .filter_map(|item| item.badge.map(|badge| (item.id.clone(), badge)))
        .collect();
    ToolbarPlan12 {
        principal_replaces_title: layout.principal.is_some(),
        layout,
        hidden,
        overflow_menu,
        groups,
        badges,
    }
}

// ---------------------------------------------------------------------
// Tab selection and restoration
// ---------------------------------------------------------------------

/// One tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tab12 {
    pub id: String,
    pub title: String,
    pub badge: u32,
}

impl Tab12 {
    pub fn new12(id: &str, title: &str) -> Self {
        Self {
            id: id.to_string(),
            title: title.to_string(),
            badge: 0,
        }
    }
}

/// What a tab interaction did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TabEvent12 {
    Selected { from: Option<String>, to: String },
    /// The current tab was tapped again; its stack
    /// popped to the root.
    Reselected { tab: String, popped: usize },
    /// Selection fell back after the selected tab was
    /// removed.
    FellBack { from: String, to: Option<String> },
    UnknownTab { id: String },
}

/// A restorable tab snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TabSnapshot12 {
    pub selected: Option<String>,
    pub badges: Vec<(String, u32)>,
    pub paths: Vec<(String, Vec<NavElement11>)>,
}

impl TabSnapshot12 {
    /// Encode as one line: `v1|<selected>|<tab>=<badge>:<dest>=<value>>...;...`.
    /// Identifiers must not contain `|`, `;`, `=`, or
    /// `>`; the encoder refuses those.
    pub fn encode12(&self) -> Option<String> {
        let clean = |text: &str| !text.chars().any(|c| matches!(c, '|' | ';' | '=' | '>'));
        let selected = self.selected.as_deref().unwrap_or("");
        if !clean(selected) {
            return None;
        }
        let mut tabs: Vec<String> = Vec::new();
        for (id, badge) in &self.badges {
            if !clean(id) {
                return None;
            }
            let path = self
                .paths
                .iter()
                .find(|(p, _)| p == id)
                .map(|(_, path)| path.as_slice())
                .unwrap_or(&[]);
            let mut elements: Vec<String> = Vec::new();
            for element in path {
                if !clean(&element.destination) || !clean(&element.value) {
                    return None;
                }
                elements.push(format!("{}={}", element.destination, element.value));
            }
            tabs.push(format!("{id}={badge}:{}", elements.join(">")));
        }
        Some(format!("v1|{selected}|{}", tabs.join(";")))
    }

    pub fn decode12(text: &str) -> Option<TabSnapshot12> {
        let mut parts = text.splitn(3, '|');
        if parts.next()? != "v1" {
            return None;
        }
        let selected = parts.next()?;
        let tabs_part = parts.next()?;
        let mut snapshot = TabSnapshot12 {
            selected: (!selected.is_empty()).then(|| selected.to_string()),
            badges: Vec::new(),
            paths: Vec::new(),
        };
        if tabs_part.is_empty() {
            return Some(snapshot);
        }
        for tab in tabs_part.split(';') {
            let (id, rest) = tab.split_once('=')?;
            let (badge, path) = rest.split_once(':')?;
            snapshot.badges.push((id.to_string(), badge.parse().ok()?));
            let mut elements = Vec::new();
            if !path.is_empty() {
                for element in path.split('>') {
                    let (destination, value) = element.split_once('=')?;
                    elements.push(NavElement11::new11(destination, value));
                }
            }
            snapshot.paths.push((id.to_string(), elements));
        }
        Some(snapshot)
    }
}

/// Tab selection state with per-tab navigation stacks.
#[derive(Debug, Default)]
pub struct TabState12 {
    tabs: Vec<Tab12>,
    selected: Option<String>,
    stacks: HashMap<String, NavStack11>,
    journal: Vec<TabEvent12>,
}

impl TabState12 {
    pub fn new12(tabs: Vec<Tab12>) -> Self {
        let selected = tabs.first().map(|t| t.id.clone());
        let stacks = tabs
            .iter()
            .map(|t| (t.id.clone(), NavStack11::new11()))
            .collect();
        Self {
            tabs,
            selected,
            stacks,
            journal: Vec::new(),
        }
    }

    pub fn tabs12(&self) -> &[Tab12] {
        &self.tabs
    }

    pub fn selected12(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub fn journal12(&self) -> &[TabEvent12] {
        &self.journal
    }

    pub fn badge12(&self, id: &str) -> u32 {
        self.tabs
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.badge)
            .unwrap_or(0)
    }

    pub fn set_badge12(&mut self, id: &str, badge: u32) -> bool {
        match self.tabs.iter_mut().find(|t| t.id == id) {
            Some(tab) => {
                tab.badge = badge;
                true
            }
            None => false,
        }
    }

    pub fn stack12(&self, id: &str) -> Option<&NavStack11> {
        self.stacks.get(id)
    }

    /// Push onto the selected tab's stack.
    pub fn push12(&mut self, element: NavElement11) -> bool {
        let Some(selected) = self.selected.clone() else {
            return false;
        };
        match self.stacks.get_mut(&selected) {
            Some(stack) => {
                stack.push11(element);
                true
            }
            None => false,
        }
    }

    /// Select a tab. Reselecting the current tab pops
    /// its stack to the root.
    pub fn select12(&mut self, id: &str) -> TabEvent12 {
        if !self.tabs.iter().any(|t| t.id == id) {
            let event = TabEvent12::UnknownTab { id: id.to_string() };
            self.journal.push(event.clone());
            return event;
        }
        if self.selected.as_deref() == Some(id) {
            let popped = self
                .stacks
                .get_mut(id)
                .map(|stack| stack.pop_to_root11())
                .unwrap_or(0);
            let event = TabEvent12::Reselected {
                tab: id.to_string(),
                popped,
            };
            self.journal.push(event.clone());
            return event;
        }
        let from = self.selected.take();
        self.selected = Some(id.to_string());
        let event = TabEvent12::Selected {
            from,
            to: id.to_string(),
        };
        self.journal.push(event.clone());
        event
    }

    /// Replace the tab set. Selection follows identity;
    /// a removed selection falls back to the nearest
    /// surviving tab by old order (next, else previous,
    /// else the first new tab). Badges and stacks of
    /// surviving tabs persist.
    pub fn set_tabs12(&mut self, new_tabs: Vec<Tab12>) -> Option<TabEvent12> {
        let old_order: Vec<String> = self.tabs.iter().map(|t| t.id.clone()).collect();
        let old_badges: HashMap<String, u32> =
            self.tabs.iter().map(|t| (t.id.clone(), t.badge)).collect();
        let new_ids: Vec<String> = new_tabs.iter().map(|t| t.id.clone()).collect();
        let mut tabs = new_tabs;
        for tab in &mut tabs {
            if let Some(badge) = old_badges.get(&tab.id) {
                tab.badge = *badge;
            }
        }
        self.stacks.retain(|id, _| new_ids.contains(id));
        for tab in &tabs {
            self.stacks.entry(tab.id.clone()).or_default();
        }
        let mut event = None;
        if let Some(selected) = self.selected.clone() {
            if !new_ids.contains(&selected) {
                let old_index = old_order.iter().position(|id| *id == selected).unwrap_or(0);
                let fallback = old_order[old_index + 1..]
                    .iter()
                    .find(|id| new_ids.contains(id))
                    .cloned()
                    .or_else(|| {
                        old_order[..old_index]
                            .iter()
                            .rev()
                            .find(|id| new_ids.contains(id))
                            .cloned()
                    })
                    .or_else(|| new_ids.first().cloned());
                self.selected = fallback.clone();
                let fallback_event = TabEvent12::FellBack {
                    from: selected,
                    to: fallback,
                };
                self.journal.push(fallback_event.clone());
                event = Some(fallback_event);
            }
        } else {
            self.selected = new_ids.first().cloned();
        }
        self.tabs = tabs;
        event
    }

    pub fn snapshot12(&self) -> TabSnapshot12 {
        TabSnapshot12 {
            selected: self.selected.clone(),
            badges: self.tabs.iter().map(|t| (t.id.clone(), t.badge)).collect(),
            paths: self
                .tabs
                .iter()
                .map(|t| {
                    (
                        t.id.clone(),
                        self.stacks
                            .get(&t.id)
                            .map(|s| s.path11().to_vec())
                            .unwrap_or_default(),
                    )
                })
                .collect(),
        }
    }

    /// Restore a snapshot onto the current tab set:
    /// badges and paths land on surviving tabs, and a
    /// vanished selection falls back as in `set_tabs12`.
    pub fn restore12(&mut self, snapshot: &TabSnapshot12) {
        for (id, badge) in &snapshot.badges {
            self.set_badge12(id, *badge);
        }
        for (id, path) in &snapshot.paths {
            if let Some(stack) = self.stacks.get_mut(id) {
                stack.set_path11(path.clone());
            }
        }
        if let Some(selected) = &snapshot.selected {
            if self.tabs.iter().any(|t| &t.id == selected) {
                self.selected = Some(selected.clone());
            } else {
                let tabs = self.tabs.clone();
                self.selected = Some(selected.clone());
                self.set_tabs12(tabs);
            }
        }
    }
}

// ---------------------------------------------------------------------
// Scoped search
// ---------------------------------------------------------------------

/// One searchable item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchItem12 {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub keywords: Vec<String>,
}

impl SearchItem12 {
    pub fn new12(id: &str, title: &str) -> Self {
        Self {
            id: id.to_string(),
            title: title.to_string(),
            subtitle: String::new(),
            keywords: Vec::new(),
        }
    }
}

/// A field a scope can search.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchField12 {
    Title,
    Subtitle,
    Keywords,
}

impl SearchField12 {
    pub fn weight12(&self) -> f64 {
        match self {
            SearchField12::Title => 3.0,
            SearchField12::Keywords => 2.0,
            SearchField12::Subtitle => 1.0,
        }
    }
}

/// A named search scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchScope12 {
    pub name: String,
    pub fields: Vec<SearchField12>,
}

impl SearchScope12 {
    pub fn all12() -> Self {
        Self {
            name: "All".to_string(),
            fields: vec![
                SearchField12::Title,
                SearchField12::Subtitle,
                SearchField12::Keywords,
            ],
        }
    }

    pub fn title12() -> Self {
        Self {
            name: "Title".to_string(),
            fields: vec![SearchField12::Title],
        }
    }
}

/// One search hit.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit12 {
    pub id: String,
    pub score: f64,
    pub matched_fields: Vec<SearchField12>,
}

/// Fold case and Latin diacritics for matching.
pub fn fold_search_text12(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        for lowered in ch.to_lowercase() {
            match lowered {
                'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => out.push('a'),
                'è' | 'é' | 'ê' | 'ë' => out.push('e'),
                'ì' | 'í' | 'î' | 'ï' => out.push('i'),
                'ò' | 'ó' | 'ô' | 'õ' | 'ö' => out.push('o'),
                'ù' | 'ú' | 'û' | 'ü' => out.push('u'),
                'ý' | 'ÿ' => out.push('y'),
                'ñ' => out.push('n'),
                'ç' => out.push('c'),
                'ß' => out.push_str("ss"),
                'æ' => out.push_str("ae"),
                'œ' => out.push_str("oe"),
                other => out.push(other),
            }
        }
    }
    out
}

/// Split a query into folded tokens; double-quoted
/// phrases stay one token.
pub fn tokenize_search12(query: &str) -> Vec<String> {
    let folded = fold_search_text12(query);
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    for ch in folded.chars() {
        match ch {
            '"' => in_quotes = !in_quotes,
            ch if ch.is_whitespace() && !in_quotes => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            ch => current.push(ch),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn field_texts12(item: &SearchItem12, field: SearchField12) -> Vec<String> {
    match field {
        SearchField12::Title => vec![fold_search_text12(&item.title)],
        SearchField12::Subtitle => vec![fold_search_text12(&item.subtitle)],
        SearchField12::Keywords => item
            .keywords
            .iter()
            .map(|k| fold_search_text12(k))
            .collect(),
    }
}

/// Score one token against one field text: exact word
/// 100, word prefix 60, substring 30. The last query
/// token may prefix-match; earlier tokens need a
/// substring (a word prefix is a substring, so prefix
/// scoring still applies to them through the word
/// check).
fn token_score12(token: &str, text: &str, is_last: bool) -> f64 {
    if text.is_empty() || token.is_empty() {
        return 0.0;
    }
    let mut best: f64 = 0.0;
    for word in text.split(|c: char| !c.is_alphanumeric()) {
        if word == token {
            return 100.0;
        }
        if word.starts_with(token) {
            best = best.max(60.0);
        }
    }
    if best > 0.0 {
        return best;
    }
    if text.contains(token) {
        return 30.0;
    }
    let _ = is_last;
    0.0
}

/// Filter and rank items for a query inside a scope.
/// Every token must match some scoped field; an empty
/// query returns everything in input order.
pub fn filter_search12(
    items: &[SearchItem12],
    query: &str,
    scope: &SearchScope12,
) -> Vec<SearchHit12> {
    let tokens = tokenize_search12(query);
    if tokens.is_empty() {
        return items
            .iter()
            .map(|item| SearchHit12 {
                id: item.id.clone(),
                score: 0.0,
                matched_fields: Vec::new(),
            })
            .collect();
    }
    let mut hits: Vec<(SearchHit12, String)> = Vec::new();
    for item in items {
        let mut total = 0.0;
        let mut matched_fields: Vec<SearchField12> = Vec::new();
        let mut all_matched = true;
        for (index, token) in tokens.iter().enumerate() {
            let is_last = index + 1 == tokens.len();
            let mut token_best: f64 = 0.0;
            for field in &scope.fields {
                for text in field_texts12(item, *field) {
                    let score = token_score12(token, &text, is_last) * field.weight12();
                    if score > 0.0 && !matched_fields.contains(field) {
                        matched_fields.push(*field);
                    }
                    token_best = token_best.max(score);
                }
            }
            if token_best == 0.0 {
                all_matched = false;
                break;
            }
            total += token_best;
        }
        if all_matched {
            hits.push((
                SearchHit12 {
                    id: item.id.clone(),
                    score: total,
                    matched_fields,
                },
                item.title.clone(),
            ));
        }
    }
    // Rank by score, then by title density (fewer
    // title words first: the match covers more of the
    // title), then title, then id.
    hits.sort_by(|a, b| {
        b.0.score
            .partial_cmp(&a.0.score)
            .unwrap()
            .then_with(|| {
                a.1.split_whitespace()
                    .count()
                    .cmp(&b.1.split_whitespace().count())
            })
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.0.id.cmp(&b.0.id))
    });
    hits.into_iter().map(|(hit, _)| hit).collect()
}

/// Complete the query's last token from title words:
/// full suggested queries, most frequent completion
/// first.
pub fn search_suggestions12(items: &[SearchItem12], query: &str, limit: usize) -> Vec<String> {
    let tokens = tokenize_search12(query);
    let Some(last) = tokens.last() else {
        return Vec::new();
    };
    if last.is_empty() {
        return Vec::new();
    }
    let mut counts: HashMap<String, usize> = HashMap::new();
    for item in items {
        let title = fold_search_text12(&item.title);
        // Earlier tokens must match the title for its
        // words to complete the query: "cafe te" does
        // not suggest "cafe tea" from a tea house.
        let context_matches = tokens[..tokens.len() - 1]
            .iter()
            .all(|token| token_score12(token, &title, false) > 0.0);
        if !context_matches {
            continue;
        }
        for word in title.split(|c: char| !c.is_alphanumeric()) {
            if word.len() > last.len() && word.starts_with(last.as_str()) {
                *counts.entry(word.to_string()).or_default() += 1;
            }
        }
    }
    let mut completions: Vec<(String, usize)> = counts.into_iter().collect();
    completions.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let prefix = tokens[..tokens.len() - 1].join(" ");
    completions
        .into_iter()
        .take(limit)
        .map(|(word, _)| {
            if prefix.is_empty() {
                word
            } else {
                format!("{prefix} {word}")
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph12() -> (EnvGraph12, usize, usize, usize, usize) {
        let mut graph = EnvGraph12::new12();
        graph.set_default12("colorScheme", "light");
        graph.set_default12("locale", "en_US");
        graph.set_default12("sizeCategory", "large");
        graph.register_derived12("isDark", "colorScheme", DerivedMapping12::DarkFlag);
        graph.register_derived12(
            "layoutDirection",
            "locale",
            DerivedMapping12::DirectionFromLocale,
        );
        graph.register_derived12(
            "sizeRank",
            "sizeCategory",
            DerivedMapping12::SizeCategoryRank,
        );
        let root = graph.add_node12(None, "Root");
        let panel = graph.add_node12(Some(root), "Panel");
        let label = graph.add_node12(Some(panel), "Label");
        let sibling = graph.add_node12(Some(root), "Sibling");
        for node in [root, panel, label, sibling] {
            graph.observe12(node, "colorScheme");
            graph.observe12(node, "isDark");
        }
        (graph, root, panel, label, sibling)
    }

    #[test]
    fn overrides_propagate_and_shield() {
        let (mut graph, root, panel, label, sibling) = graph12();
        let report = graph.set_override12(root, "colorScheme", "dark");
        assert_eq!(graph.resolve12(label, "colorScheme").as_deref(), Some("dark"));
        assert_eq!(graph.resolve12(label, "isDark").as_deref(), Some("true"));
        assert_eq!(report.invalidated, vec![root, panel, label, sibling]);
        // A nearer override shields the label subtree
        // from the next root change.
        graph.set_override12(panel, "colorScheme", "light");
        let report = graph.set_override12(root, "colorScheme", "dark");
        assert!(report.shielded.contains(&panel));
        assert!(report.shielded.contains(&label));
        assert_eq!(graph.resolve12(label, "colorScheme").as_deref(), Some("light"));
        assert_eq!(graph.resolve12(sibling, "colorScheme").as_deref(), Some("dark"));
        // Clearing the shield re-exposes the subtree.
        let report = graph.clear_directives12(panel, "colorScheme");
        assert!(report.invalidated.contains(&label));
        assert_eq!(graph.resolve12(label, "colorScheme").as_deref(), Some("dark"));
    }

    #[test]
    fn equal_rewrites_invalidate_nobody() {
        let (mut graph, root, ..) = graph12();
        graph.set_override12(root, "colorScheme", "dark");
        let report = graph.set_override12(root, "colorScheme", "dark");
        assert!(report.invalidated.is_empty());
        assert!(report.changes.is_empty());
        assert_eq!(graph.override_count12(), 2);
    }

    #[test]
    fn transforms_rewrite_the_inherited_value() {
        let (mut graph, root, panel, label, _) = graph12();
        graph.set_default12("tags", "base");
        graph.set_default12("depth", "1");
        graph.transform12(root, "tags", EnvTransform12::Append("root".to_string()));
        graph.transform12(panel, "tags", EnvTransform12::Append("panel".to_string()));
        assert_eq!(graph.resolve12(label, "tags").as_deref(), Some("base,root,panel"));
        graph.transform12(panel, "depth", EnvTransform12::Increment(2));
        graph.transform12(label, "depth", EnvTransform12::Increment(3));
        assert_eq!(graph.resolve12(label, "depth").as_deref(), Some("6"));
        // A Set resets the chain for its subtree.
        graph.set_override12(panel, "tags", "fresh");
        assert_eq!(graph.resolve12(label, "tags").as_deref(), Some("fresh"));
        graph.transform12(
            label,
            "tags",
            EnvTransform12::ReplaceIf {
                equals: "fresh".to_string(),
                with: "replaced".to_string(),
            },
        );
        assert_eq!(graph.resolve12(label, "tags").as_deref(), Some("replaced"));
        graph.transform12(label, "isEnabled", EnvTransform12::ToggleBool);
        assert_eq!(graph.resolve12(label, "isEnabled").as_deref(), Some("true"));
    }

    #[test]
    fn derived_keys_follow_sources_and_yield_to_directives() {
        let (mut graph, root, _, label, _) = graph12();
        assert_eq!(graph.resolve12(label, "layoutDirection").as_deref(), Some("leftToRight"));
        graph.set_override12(root, "locale", "ar_EG");
        assert_eq!(graph.resolve12(label, "layoutDirection").as_deref(), Some("rightToLeft"));
        assert_eq!(graph.resolve12(label, "sizeRank").as_deref(), Some("3"));
        graph.set_override12(root, "sizeCategory", "accessibilityLarge");
        assert_eq!(graph.resolve12(label, "sizeRank").as_deref(), Some("8"));
        // A direct directive on the derived key wins.
        graph.set_override12(label, "isDark", "false");
        graph.set_override12(root, "colorScheme", "dark");
        assert_eq!(graph.resolve12(label, "isDark").as_deref(), Some("false"));
        // Derived-of-derived chains resolve.
        graph.register_derived12("isLight", "isDark", DerivedMapping12::NegateBool);
        assert_eq!(graph.resolve12(label, "isLight").as_deref(), Some("true"));
    }

    #[test]
    fn toolbar_filters_by_context_and_overflows_to_a_menu() {
        let items = vec![
            ToolbarItem12::new12("back", Placement8::NavigationBarLeading, 40.0, 10),
            ToolbarItem12::new12("title", Placement8::Principal, 100.0, 10),
            ToolbarItem12::new12("edit", Placement8::NavigationBarTrailing, 40.0, 5)
                .visible_when12(ToolbarVisibility12::NotEditing),
            ToolbarItem12::new12("done", Placement8::NavigationBarTrailing, 40.0, 9)
                .visible_when12(ToolbarVisibility12::EditingOnly),
            ToolbarItem12::new12("delete", Placement8::NavigationBarTrailing, 40.0, 8)
                .visible_when12(ToolbarVisibility12::SelectionOnly)
                .in_group12("actions"),
            ToolbarItem12::new12("share", Placement8::NavigationBarTrailing, 40.0, 1)
                .in_group12("actions")
                .with_badge12(3),
        ];
        let mut context = ToolbarContext12::new12(400.0, 120.0);
        let plan = resolve_toolbar12(&items, &context);
        assert_eq!(plan.hidden, vec!["done".to_string(), "delete".to_string()]);
        assert!(plan.principal_replaces_title);
        assert!(plan.placed_ids12().contains(&"edit"));
        assert_eq!(plan.badges, vec![("share".to_string(), 3)]);
        // Editing with a selection, in a narrow bar:
        // edit hides, done and delete show, and the
        // lowest-priority trailing item overflows.
        context.editing = true;
        context.selection_count = 2;
        context.available_width = 250.0;
        let plan = resolve_toolbar12(&items, &context);
        assert_eq!(plan.hidden, vec!["edit".to_string()]);
        assert!(plan.placed_ids12().contains(&"done"));
        assert!(plan.placed_ids12().contains(&"delete"));
        assert_eq!(plan.overflow_menu, vec!["share".to_string()]);
        assert_eq!(
            plan.groups,
            vec![("actions".to_string(), vec!["delete".to_string()])]
        );
    }

    #[test]
    fn toolbar_size_class_visibility() {
        let items = vec![
            ToolbarItem12::new12("wide", Placement8::NavigationBarTrailing, 40.0, 5)
                .visible_when12(ToolbarVisibility12::RegularOnly),
            ToolbarItem12::new12("narrow", Placement8::NavigationBarTrailing, 40.0, 5)
                .visible_when12(ToolbarVisibility12::CompactOnly),
        ];
        let mut context = ToolbarContext12::new12(400.0, 0.0);
        let plan = resolve_toolbar12(&items, &context);
        assert_eq!(plan.hidden, vec!["narrow".to_string()]);
        context.size_class = SizeClass12::Compact;
        let plan = resolve_toolbar12(&items, &context);
        assert_eq!(plan.hidden, vec!["wide".to_string()]);
    }

    fn tabs12() -> TabState12 {
        TabState12::new12(vec![
            Tab12::new12("home", "Home"),
            Tab12::new12("search", "Search"),
            Tab12::new12("profile", "Profile"),
        ])
    }

    #[test]
    fn reselecting_a_tab_pops_to_root() {
        let mut tabs = tabs12();
        tabs.push12(NavElement11::new11("detail", "42"));
        tabs.push12(NavElement11::new11("comments", "42"));
        let event = tabs.select12("home");
        assert_eq!(
            event,
            TabEvent12::Reselected {
                tab: "home".to_string(),
                popped: 2,
            }
        );
        assert_eq!(tabs.stack12("home").unwrap().depth11(), 0);
        let event = tabs.select12("search");
        assert!(matches!(event, TabEvent12::Selected { .. }));
        assert_eq!(tabs.selected12(), Some("search"));
        assert!(matches!(
            tabs.select12("nope"),
            TabEvent12::UnknownTab { .. }
        ));
    }

    #[test]
    fn selection_falls_back_to_the_nearest_survivor() {
        let mut tabs = tabs12();
        tabs.select12("search");
        tabs.set_badge12("profile", 5);
        let event = tabs.set_tabs12(vec![
            Tab12::new12("home", "Home"),
            Tab12::new12("profile", "Profile"),
        ]);
        assert_eq!(
            event,
            Some(TabEvent12::FellBack {
                from: "search".to_string(),
                to: Some("profile".to_string()),
            })
        );
        assert_eq!(tabs.selected12(), Some("profile"));
        assert_eq!(tabs.badge12("profile"), 5);
        // Removing the last tab falls back to the
        // previous survivor.
        let event = tabs.set_tabs12(vec![Tab12::new12("home", "Home")]);
        assert!(matches!(
            event,
            Some(TabEvent12::FellBack { to: Some(to), .. }) if to == "home"
        ));
    }

    #[test]
    fn snapshots_round_trip_through_text() {
        let mut tabs = tabs12();
        tabs.select12("profile");
        tabs.set_badge12("home", 2);
        tabs.push12(NavElement11::new11("settings", "root"));
        tabs.push12(NavElement11::new11("about", "v1"));
        let snapshot = tabs.snapshot12();
        let encoded = snapshot.encode12().unwrap();
        let decoded = TabSnapshot12::decode12(&encoded).unwrap();
        assert_eq!(decoded, snapshot);
        let mut restored = tabs12();
        restored.restore12(&decoded);
        assert_eq!(restored.selected12(), Some("profile"));
        assert_eq!(restored.badge12("home"), 2);
        assert_eq!(restored.stack12("profile").unwrap().depth11(), 2);
        // A snapshot naming a vanished tab falls back.
        let mut shrunk = TabState12::new12(vec![Tab12::new12("home", "Home")]);
        shrunk.restore12(&decoded);
        assert_eq!(shrunk.selected12(), Some("home"));
        assert!(TabSnapshot12::decode12("garbage").is_none());
    }

    fn items12() -> Vec<SearchItem12> {
        let mut cafe = SearchItem12::new12("1", "Café Terrace");
        cafe.subtitle = "Outdoor seating".to_string();
        cafe.keywords = vec!["coffee".to_string(), "brunch".to_string()];
        let mut cafe2 = SearchItem12::new12("2", "Cafe Racer Garage");
        cafe2.subtitle = "Motorcycles".to_string();
        let mut tea = SearchItem12::new12("3", "Tea House");
        tea.subtitle = "Cafe-style drinks".to_string();
        vec![cafe, cafe2, tea]
    }

    #[test]
    fn search_folds_diacritics_and_ranks_fields() {
        let hits = filter_search12(&items12(), "cafe", &SearchScope12::all12());
        let ids: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
        // Title matches outrank the subtitle match.
        assert_eq!(ids, vec!["1", "2", "3"]);
        assert!(hits[0].score > hits[2].score);
        assert!(hits[2].matched_fields.contains(&SearchField12::Subtitle));
    }

    #[test]
    fn scopes_restrict_the_fields_searched() {
        let hits = filter_search12(&items12(), "cafe", &SearchScope12::title12());
        let ids: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(ids, vec!["1", "2"]);
        let keywords = SearchScope12 {
            name: "Keywords".to_string(),
            fields: vec![SearchField12::Keywords],
        };
        let hits = filter_search12(&items12(), "brunch", &keywords);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "1");
        assert!(filter_search12(&items12(), "brunch", &SearchScope12::title12()).is_empty());
    }

    #[test]
    fn multi_token_and_phrase_queries() {
        let hits = filter_search12(&items12(), "cafe terrace", &SearchScope12::all12());
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "1");
        let hits = filter_search12(&items12(), "\"cafe racer\"", &SearchScope12::all12());
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "2");
        // As-you-type: the last token prefix-matches.
        let hits = filter_search12(&items12(), "terr", &SearchScope12::all12());
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "1");
        // Empty query returns everything.
        assert_eq!(filter_search12(&items12(), "", &SearchScope12::all12()).len(), 3);
        assert!(filter_search12(&items12(), "zzz", &SearchScope12::all12()).is_empty());
    }

    #[test]
    fn suggestions_complete_the_last_token() {
        let suggestions = search_suggestions12(&items12(), "ca", 5);
        assert_eq!(suggestions, vec!["cafe".to_string()]);
        let suggestions = search_suggestions12(&items12(), "cafe te", 5);
        assert_eq!(suggestions, vec!["cafe terrace".to_string()]);
        assert!(search_suggestions12(&items12(), "", 5).is_empty());
    }
}
