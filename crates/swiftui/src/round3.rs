//! SwiftUI round 12: typed navigation destinations with a
//! persistable path, sheet detent presentation, list edit
//! mode and selection, tab badges, environment propagation
//! down a view tree, and `withAnimation` transaction
//! recording with curve interpolation.
//!
//! Round 11 (round2.rs) modeled navigation as title strings
//! and tabs as raw badge counts. This round models the typed
//! state real apps bind to: a `NavigationStack` whose path
//! holds destination values registered through
//! `navigationDestination(for:)`, sheets that snap between
//! detents, edit-mode multi-selection, badges that clear
//! when their tab is visited, environment values resolved
//! from the nearest ancestor that sets them, and animation
//! transactions that record which changes an animation
//! covers. State here is the model the renderer binds to;
//! rendering itself stays in lib.rs.

use crate::{Animation, AnimationCurve, ColorScheme, PresentationDetent};
use std::collections::{HashMap, HashSet};

// ---------------------------------------------------------------------
// Typed navigation destinations
// ---------------------------------------------------------------------

/// One navigation destination value. `Custom` carries any
/// other hashable destination an app defines, by type tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavDestination4 {
    Detail { id: u64 },
    Settings,
    Profile { name: String },
    Custom { tag: String, value: String },
}

fn escape_field(text: &str) -> String {
    text.replace('%', "%25").replace(':', "%3A").replace('/', "%2F")
}

fn unescape_field(text: &str) -> String {
    text.replace("%2F", "/").replace("%3A", ":").replace("%25", "%")
}

impl NavDestination4 {
    /// The type tag `navigationDestination(for:)` registers
    /// against.
    pub fn type_tag(&self) -> &str {
        match self {
            Self::Detail { .. } => "Detail",
            Self::Settings => "Settings",
            Self::Profile { .. } => "Profile",
            Self::Custom { tag, .. } => tag.as_str(),
        }
    }

    pub fn title(&self) -> String {
        match self {
            Self::Detail { id } => format!("Detail {id}"),
            Self::Settings => "Settings".to_string(),
            Self::Profile { name } => name.clone(),
            Self::Custom { value, .. } => value.clone(),
        }
    }

    /// Encode for path persistence (`NavigationPath` is
    /// Codable in SwiftUI; a restored path rebuilds the
    /// stack). String payloads escape `%`, `:`, and `/`.
    pub fn encode(&self) -> String {
        match self {
            Self::Detail { id } => format!("Detail:{id}"),
            Self::Settings => "Settings".to_string(),
            Self::Profile { name } => format!("Profile:{}", escape_field(name)),
            Self::Custom { tag, value } => {
                format!("Custom:{}:{}", escape_field(tag), escape_field(value))
            }
        }
    }

    pub fn decode(text: &str) -> Option<Self> {
        if text == "Settings" {
            return Some(Self::Settings);
        }
        let (head, rest) = text.split_once(':')?;
        match head {
            "Detail" => rest.parse::<u64>().ok().map(|id| Self::Detail { id }),
            "Profile" => Some(Self::Profile {
                name: unescape_field(rest),
            }),
            "Custom" => {
                let (tag, value) = rest.split_once(':')?;
                Some(Self::Custom {
                    tag: unescape_field(tag),
                    value: unescape_field(value),
                })
            }
            _ => None,
        }
    }
}

/// A navigation stack over typed destinations. Pushing a
/// destination whose type has no registered builder is
/// refused (SwiftUI shows a missing-destination warning and
/// does not navigate), and counted in `dropped_pushes`.
#[derive(Debug, Clone)]
pub struct NavigationStack4 {
    root_title: String,
    path: Vec<NavDestination4>,
    builders: HashMap<String, String>,
    pushes: u32,
    pops: u32,
    dropped_pushes: u32,
}

impl NavigationStack4 {
    pub fn new(root_title: &str) -> Self {
        Self {
            root_title: root_title.to_string(),
            path: Vec::new(),
            builders: HashMap::new(),
            pushes: 0,
            pops: 0,
            dropped_pushes: 0,
        }
    }

    /// `navigationDestination(for:)` registration: the view
    /// builder name for a destination type tag.
    pub fn register_destination(&mut self, type_tag: &str, builder: &str) {
        self.builders
            .insert(type_tag.to_string(), builder.to_string());
    }

    pub fn builder_for(&self, destination: &NavDestination4) -> Option<&str> {
        self.builders
            .get(destination.type_tag())
            .map(|s| s.as_str())
    }

    /// Push a destination. Returns false (and counts a
    /// dropped push) when no builder is registered for its
    /// type.
    pub fn push(&mut self, destination: NavDestination4) -> bool {
        if self.builder_for(&destination).is_none() {
            self.dropped_pushes += 1;
            return false;
        }
        self.path.push(destination);
        self.pushes += 1;
        true
    }

    pub fn pop(&mut self) -> Option<NavDestination4> {
        let popped = self.path.pop();
        if popped.is_some() {
            self.pops += 1;
        }
        popped
    }

    pub fn pop_to_root(&mut self) -> usize {
        let popped = self.path.len();
        self.pops += popped as u32;
        self.path.clear();
        popped
    }

    /// Pop until `destination` is on top. False when it is
    /// not in the path (path unchanged).
    pub fn pop_to(&mut self, destination: &NavDestination4) -> bool {
        match self.path.iter().rposition(|d| d == destination) {
            Some(index) => {
                let popped = self.path.len() - index - 1;
                self.pops += popped as u32;
                self.path.truncate(index + 1);
                true
            }
            None => false,
        }
    }

    /// Replace the top destination (deep-link retargeting).
    /// False at the root or for an unregistered type.
    pub fn replace_top(&mut self, destination: NavDestination4) -> bool {
        if self.path.is_empty() || self.builder_for(&destination).is_none() {
            return false;
        }
        *self.path.last_mut().unwrap() = destination;
        true
    }

    pub fn current(&self) -> Option<&NavDestination4> {
        self.path.last()
    }

    pub fn current_title(&self) -> String {
        self.path
            .last()
            .map(|d| d.title())
            .unwrap_or_else(|| self.root_title.clone())
    }

    pub fn depth(&self) -> usize {
        self.path.len()
    }

    pub fn can_pop(&self) -> bool {
        !self.path.is_empty()
    }

    pub fn titles(&self) -> Vec<String> {
        let mut titles = vec![self.root_title.clone()];
        titles.extend(self.path.iter().map(|d| d.title()));
        titles
    }

    pub fn push_count(&self) -> u32 {
        self.pushes
    }

    pub fn pop_count(&self) -> u32 {
        self.pops
    }

    pub fn dropped_push_count(&self) -> u32 {
        self.dropped_pushes
    }

    /// The path as one persistable string.
    pub fn encode_path(&self) -> String {
        self.path
            .iter()
            .map(|d| d.encode())
            .collect::<Vec<_>>()
            .join("/")
    }

    /// Restore a persisted path atomically: every segment
    /// must decode and name a registered destination type,
    /// or the stack is left unchanged and the segment index
    /// that failed is returned.
    pub fn restore_path(&mut self, encoded: &str) -> Result<usize, usize> {
        if encoded.is_empty() {
            let cleared = self.path.len();
            self.path.clear();
            return Ok(cleared);
        }
        let mut restored = Vec::new();
        for (index, segment) in encoded.split('/').enumerate() {
            let Some(destination) = NavDestination4::decode(segment) else {
                return Err(index);
            };
            if self.builder_for(&destination).is_none() {
                return Err(index);
            }
            restored.push(destination);
        }
        let count = restored.len();
        self.path = restored;
        Ok(count)
    }
}

// ---------------------------------------------------------------------
// Sheet presentation with detents
// ---------------------------------------------------------------------

/// A sheet presentation: detents it can rest at, the item it
/// presents, and whether interactive dismissal is disabled.
#[derive(Debug, Clone)]
pub struct SheetPresentation4 {
    detents: Vec<PresentationDetent>,
    container_height: f32,
    selected: Option<usize>,
    item: Option<String>,
    interactive_dismiss_disabled: bool,
    presentations: u32,
    dismissals: u32,
}

impl SheetPresentation4 {
    /// Detents are deduplicated by height fraction and kept
    /// in ascending order. An empty detent list means the
    /// SwiftUI default: `.large` only.
    pub fn new(detents: Vec<PresentationDetent>, container_height: f32) -> Self {
        let mut sheet = Self {
            detents: Vec::new(),
            container_height: container_height.max(1.0),
            selected: None,
            item: None,
            interactive_dismiss_disabled: false,
            presentations: 0,
            dismissals: 0,
        };
        let mut seen: Vec<f32> = Vec::new();
        for detent in detents {
            let fraction = sheet.fraction_of(detent);
            if !seen.iter().any(|f| (*f - fraction).abs() < f32::EPSILON) {
                seen.push(fraction);
                sheet.detents.push(detent);
            }
        }
        let mut keyed: Vec<(u32, PresentationDetent)> = sheet
            .detents
            .iter()
            .map(|d| (sheet.fraction_of(*d).to_bits(), *d))
            .collect();
        keyed.sort_by_key(|(key, _)| *key);
        sheet.detents = keyed.into_iter().map(|(_, d)| d).collect();
        if sheet.detents.is_empty() {
            sheet.detents.push(PresentationDetent::Large);
        }
        sheet
    }

    /// The height fraction a detent rests at: medium is half
    /// the container, large is all of it, `Height` is points
    /// over the container height.
    pub fn fraction_of(&self, detent: PresentationDetent) -> f32 {
        match detent {
            PresentationDetent::Medium => 0.5,
            PresentationDetent::Large => 1.0,
            PresentationDetent::Fraction(f) => f.clamp(0.0, 1.0),
            PresentationDetent::Height(h) => (h / self.container_height).clamp(0.0, 1.0),
        }
    }

    pub fn detents(&self) -> &[PresentationDetent] {
        &self.detents
    }

    /// Present `item` at the smallest detent. False when a
    /// sheet is already presented.
    pub fn present(&mut self, item: &str) -> bool {
        if self.item.is_some() {
            return false;
        }
        self.item = Some(item.to_string());
        self.selected = Some(0);
        self.presentations += 1;
        true
    }

    /// Programmatic dismissal; always works. Returns the
    /// dismissed item.
    pub fn dismiss(&mut self) -> Option<String> {
        let item = self.item.take()?;
        self.selected = None;
        self.dismissals += 1;
        Some(item)
    }

    pub fn set_interactive_dismiss_disabled(&mut self, disabled: bool) {
        self.interactive_dismiss_disabled = disabled;
    }

    /// A swipe-to-dismiss attempt: refused when interactive
    /// dismissal is disabled.
    pub fn interactive_dismiss(&mut self) -> bool {
        if self.interactive_dismiss_disabled {
            return false;
        }
        self.dismiss().is_some()
    }

    pub fn is_presented(&self) -> bool {
        self.item.is_some()
    }

    pub fn presented_item(&self) -> Option<&str> {
        self.item.as_deref()
    }

    pub fn selected_detent(&self) -> Option<PresentationDetent> {
        self.selected.and_then(|i| self.detents.get(i).copied())
    }

    pub fn current_fraction(&self) -> Option<f32> {
        self.selected_detent().map(|d| self.fraction_of(d))
    }

    /// Select a detent programmatically. False when not
    /// presented or the detent is not offered.
    pub fn select_detent(&mut self, detent: PresentationDetent) -> bool {
        if self.item.is_none() {
            return false;
        }
        let target = self.fraction_of(detent);
        match self
            .detents
            .iter()
            .position(|d| (self.fraction_of(*d) - target).abs() < f32::EPSILON)
        {
            Some(index) => {
                self.selected = Some(index);
                true
            }
            None => false,
        }
    }

    /// A drag ending at `fraction`: the sheet snaps to the
    /// nearest detent, ties going to the larger one. Returns
    /// the detent it settled at, or `None` when not
    /// presented.
    pub fn drag_to(&mut self, fraction: f32) -> Option<PresentationDetent> {
        if self.item.is_none() {
            return None;
        }
        let fraction = fraction.clamp(0.0, 1.0);
        let mut best = 0usize;
        let mut best_distance = f32::MAX;
        for (index, detent) in self.detents.iter().enumerate() {
            let distance = (self.fraction_of(*detent) - fraction).abs();
            if distance <= best_distance {
                best = index;
                best_distance = distance;
            }
        }
        self.selected = Some(best);
        self.detents.get(best).copied()
    }

    pub fn presentation_count(&self) -> u32 {
        self.presentations
    }

    pub fn dismissal_count(&self) -> u32 {
        self.dismissals
    }
}

// ---------------------------------------------------------------------
// List edit mode and selection
// ---------------------------------------------------------------------

/// List edit state: outside edit mode selection is single;
/// in edit mode taps toggle membership. Deleting removes
/// the selected items; moving reorders with `onMove`
/// semantics.
#[derive(Debug, Clone)]
pub struct ListEditState4 {
    items: Vec<String>,
    editing: bool,
    selection: HashSet<String>,
}

impl ListEditState4 {
    pub fn new(items: Vec<String>) -> Self {
        Self {
            items,
            editing: false,
            selection: HashSet::new(),
        }
    }

    pub fn items(&self) -> &[String] {
        &self.items
    }

    pub fn is_editing(&self) -> bool {
        self.editing
    }

    pub fn set_editing(&mut self, editing: bool) {
        self.editing = editing;
    }

    /// Tap behavior: outside edit mode the tap selects only
    /// that item; in edit mode it toggles the item. False
    /// for an unknown id.
    pub fn tap(&mut self, id: &str) -> bool {
        if !self.items.iter().any(|item| item == id) {
            return false;
        }
        if self.editing {
            if !self.selection.remove(id) {
                self.selection.insert(id.to_string());
            }
        } else {
            self.selection.clear();
            self.selection.insert(id.to_string());
        }
        true
    }

    /// Select every item. Edit mode only, as in SwiftUI's
    /// edit-mode select-all.
    pub fn select_all(&mut self) -> bool {
        if !self.editing {
            return false;
        }
        self.selection = self.items.iter().cloned().collect();
        true
    }

    pub fn clear_selection(&mut self) {
        self.selection.clear();
    }

    pub fn is_selected(&self, id: &str) -> bool {
        self.selection.contains(id)
    }

    pub fn selection_count(&self) -> usize {
        self.selection.len()
    }

    /// Selected ids in list order.
    pub fn selected_in_order(&self) -> Vec<String> {
        self.items
            .iter()
            .filter(|item| self.selection.contains(item.as_str()))
            .cloned()
            .collect()
    }

    pub fn can_delete(&self) -> bool {
        !self.selection.is_empty()
    }

    /// Delete the selected items, returning them in list
    /// order. Selection clears.
    pub fn delete_selected(&mut self) -> Vec<String> {
        let removed = self.selected_in_order();
        self.items.retain(|item| !self.selection.contains(item));
        self.selection.clear();
        removed
    }

    /// Move the item at `from` to `to` (`onMove` semantics:
    /// `to` is the destination index in the array before the
    /// move, so moving down lands after the item currently
    /// at `to - 1`). False when either index is out of
    /// bounds.
    pub fn move_item(&mut self, from: usize, to: usize) -> bool {
        if from >= self.items.len() || to > self.items.len() {
            return false;
        }
        if from == to || from + 1 == to {
            return true;
        }
        let item = self.items.remove(from);
        let insert_at = if to > from { to - 1 } else { to };
        self.items.insert(insert_at, item);
        true
    }
}

// ---------------------------------------------------------------------
// Tab badges
// ---------------------------------------------------------------------

/// Badge text for a count: none at zero, the number up to
/// 99, `99+` beyond.
pub fn format_badge(count: u32) -> Option<String> {
    match count {
        0 => None,
        1..=99 => Some(count.to_string()),
        _ => Some("99+".to_string()),
    }
}

/// Per-tab badge counts. Visiting a tab clears its badge,
/// the way real tab bars behave; the total drives the app
/// icon badge.
#[derive(Debug, Clone, Default)]
pub struct TabBadgeCenter4 {
    badges: HashMap<String, u32>,
    selected: Option<String>,
}

impl TabBadgeCenter4 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_badge(&mut self, tab: &str, count: u32) {
        if count == 0 {
            self.badges.remove(tab);
        } else {
            self.badges.insert(tab.to_string(), count);
        }
    }

    pub fn increment(&mut self, tab: &str, by: u32) {
        let next = self.badge(tab).saturating_add(by);
        self.set_badge(tab, next);
    }

    pub fn badge(&self, tab: &str) -> u32 {
        self.badges.get(tab).copied().unwrap_or(0)
    }

    pub fn badge_text(&self, tab: &str) -> Option<String> {
        format_badge(self.badge(tab))
    }

    /// Select a tab; its badge clears.
    pub fn select(&mut self, tab: &str) {
        self.selected = Some(tab.to_string());
        self.badges.remove(tab);
    }

    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub fn total(&self) -> u32 {
        self.badges.values().sum()
    }

    pub fn total_text(&self) -> Option<String> {
        format_badge(self.total())
    }

    pub fn clear_all(&mut self) {
        self.badges.clear();
    }
}

// ---------------------------------------------------------------------
// Environment propagation
// ---------------------------------------------------------------------

/// Typed environment keys this round resolves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EnvKey4 {
    ColorScheme,
    Locale,
    SizeCategory,
    LayoutDirection,
    IsEnabled,
}

impl EnvKey4 {
    pub fn name(self) -> &'static str {
        match self {
            Self::ColorScheme => "colorScheme",
            Self::Locale => "locale",
            Self::SizeCategory => "sizeCategory",
            Self::LayoutDirection => "layoutDirection",
            Self::IsEnabled => "isEnabled",
        }
    }

    pub fn all() -> [EnvKey4; 5] {
        [
            Self::ColorScheme,
            Self::Locale,
            Self::SizeCategory,
            Self::LayoutDirection,
            Self::IsEnabled,
        ]
    }
}

#[derive(Debug, Clone)]
struct EnvNode4 {
    name: String,
    parent: Option<usize>,
    overrides: HashMap<EnvKey4, String>,
}

/// A view tree with per-node environment overrides. A node's
/// value for a key is its own override when set, else the
/// nearest ancestor's, else the tree default — the way
/// SwiftUI environment values propagate to children.
#[derive(Debug, Clone)]
pub struct EnvironmentTree4 {
    nodes: Vec<EnvNode4>,
    defaults: HashMap<EnvKey4, String>,
}

impl EnvironmentTree4 {
    /// A tree whose root is node 0, with SwiftUI's defaults:
    /// light, en_US, large, leftToRight, enabled.
    pub fn new(root_name: &str) -> Self {
        let mut defaults = HashMap::new();
        defaults.insert(EnvKey4::ColorScheme, "light".to_string());
        defaults.insert(EnvKey4::Locale, "en_US".to_string());
        defaults.insert(EnvKey4::SizeCategory, "large".to_string());
        defaults.insert(EnvKey4::LayoutDirection, "leftToRight".to_string());
        defaults.insert(EnvKey4::IsEnabled, "true".to_string());
        Self {
            nodes: vec![EnvNode4 {
                name: root_name.to_string(),
                parent: None,
                overrides: HashMap::new(),
            }],
            defaults,
        }
    }

    pub fn add_child(&mut self, parent: usize, name: &str) -> Option<usize> {
        if parent >= self.nodes.len() {
            return None;
        }
        self.nodes.push(EnvNode4 {
            name: name.to_string(),
            parent: Some(parent),
            overrides: HashMap::new(),
        });
        Some(self.nodes.len() - 1)
    }

    pub fn set_override(&mut self, node: usize, key: EnvKey4, value: &str) -> bool {
        match self.nodes.get_mut(node) {
            Some(n) => {
                n.overrides.insert(key, value.to_string());
                true
            }
            None => false,
        }
    }

    pub fn clear_override(&mut self, node: usize, key: EnvKey4) -> bool {
        match self.nodes.get_mut(node) {
            Some(n) => n.overrides.remove(&key).is_some(),
            None => false,
        }
    }

    pub fn set_default(&mut self, key: EnvKey4, value: &str) {
        self.defaults.insert(key, value.to_string());
    }

    /// Resolve `key` at `node`: nearest override on the path
    /// to the root, else the default.
    pub fn resolve(&self, node: usize, key: EnvKey4) -> Option<String> {
        let mut current = Some(node);
        while let Some(index) = current {
            let n = self.nodes.get(index)?;
            if let Some(value) = n.overrides.get(&key) {
                return Some(value.clone());
            }
            current = n.parent;
        }
        self.defaults.get(&key).cloned()
    }

    /// The node that provides the resolved value, when an
    /// override (not the default) supplies it.
    pub fn provider(&self, node: usize, key: EnvKey4) -> Option<usize> {
        let mut current = Some(node);
        while let Some(index) = current {
            let n = self.nodes.get(index)?;
            if n.overrides.contains_key(&key) {
                return Some(index);
            }
            current = n.parent;
        }
        None
    }

    pub fn resolve_all(&self, node: usize) -> Vec<(EnvKey4, String)> {
        EnvKey4::all()
            .into_iter()
            .filter_map(|key| self.resolve(node, key).map(|value| (key, value)))
            .collect()
    }

    pub fn color_scheme(&self, node: usize) -> ColorScheme {
        match self.resolve(node, EnvKey4::ColorScheme).as_deref() {
            Some("dark") => ColorScheme::Dark,
            _ => ColorScheme::Light,
        }
    }

    pub fn is_enabled(&self, node: usize) -> bool {
        self.resolve(node, EnvKey4::IsEnabled).as_deref() != Some("false")
    }

    pub fn depth(&self, node: usize) -> Option<usize> {
        let mut depth = 0;
        let mut current = Some(node);
        while let Some(index) = current {
            let n = self.nodes.get(index)?;
            current = n.parent;
            if current.is_some() {
                depth += 1;
            }
        }
        Some(depth)
    }

    /// Node names from the root down to `node`.
    pub fn path(&self, node: usize) -> Vec<String> {
        let mut names = Vec::new();
        let mut current = Some(node);
        while let Some(index) = current {
            let Some(n) = self.nodes.get(index) else {
                break;
            };
            names.push(n.name.clone());
            current = n.parent;
        }
        names.reverse();
        names
    }
}

// ---------------------------------------------------------------------
// Animation transactions
// ---------------------------------------------------------------------

/// One recorded state change inside a transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropertyChange4 {
    pub property: String,
    pub from: String,
    pub to: String,
}

/// One closed `withAnimation` scope (or a flush of
/// unanimated changes): the animation that covered the
/// changes and the changes it covered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransactionRecord4 {
    pub animation: Option<Animation>,
    pub changes: Vec<PropertyChange4>,
    pub nested_depth: usize,
}

#[derive(Debug, Clone)]
struct ScopeFrame {
    animation: Option<Animation>,
    changes: Vec<PropertyChange4>,
}

/// Records `withAnimation` transactions. Changes made
/// inside a scope belong to that scope's animation; nested
/// scopes override the outer animation for their own
/// changes; `without_animation` disables animation inside
/// its scope. Closing a scope emits one record.
#[derive(Debug, Default)]
pub struct AnimationRecorder4 {
    stack: Vec<ScopeFrame>,
    records: Vec<TransactionRecord4>,
}

impl AnimationRecorder4 {
    pub fn new() -> Self {
        Self {
            stack: vec![ScopeFrame {
                animation: None,
                changes: Vec::new(),
            }],
            records: Vec::new(),
        }
    }

    /// Run `body` inside a `withAnimation` scope.
    pub fn with_animation(&mut self, animation: Animation, body: impl FnOnce(&mut Self)) {
        self.stack.push(ScopeFrame {
            animation: Some(animation),
            changes: Vec::new(),
        });
        body(self);
        self.close_scope();
    }

    /// Run `body` with animation disabled, even inside an
    /// animated scope.
    pub fn without_animation(&mut self, body: impl FnOnce(&mut Self)) {
        self.stack.push(ScopeFrame {
            animation: None,
            changes: Vec::new(),
        });
        body(self);
        self.close_scope();
    }

    fn close_scope(&mut self) {
        let frame = self.stack.pop().expect("scope stack underflow");
        let depth = self.stack.len();
        self.records.push(TransactionRecord4 {
            animation: frame.animation,
            changes: frame.changes,
            nested_depth: depth,
        });
    }

    /// Record one state change in the current scope.
    pub fn record_change(&mut self, property: &str, from: &str, to: &str) {
        self.stack
            .last_mut()
            .expect("root scope always present")
            .changes
            .push(PropertyChange4 {
                property: property.to_string(),
                from: from.to_string(),
                to: to.to_string(),
            });
    }

    /// The animation covering changes right now.
    pub fn current_animation(&self) -> Option<Animation> {
        self.stack.last().and_then(|frame| frame.animation)
    }

    /// Flush root-level (unanimated) changes into a record.
    pub fn flush(&mut self) {
        let root = &mut self.stack[0];
        if !root.changes.is_empty() {
            let changes = std::mem::take(&mut root.changes);
            self.records.push(TransactionRecord4 {
                animation: None,
                changes,
                nested_depth: 0,
            });
        }
    }

    pub fn records(&self) -> &[TransactionRecord4] {
        &self.records
    }

    /// Changes recorded under an animation, across all
    /// closed scopes.
    pub fn animated_change_count(&self) -> usize {
        self.records
            .iter()
            .filter(|r| r.animation.is_some())
            .map(|r| r.changes.len())
            .sum()
    }
}

/// Interpolate `from` to `to` under `animation` at
/// `elapsed_ms`. Curves: linear, ease-in (t²), ease-out
/// (1−(1−t)²), ease-in-out (piecewise quadratic), spring
/// (ease-out-back, which overshoots before settling). At or
/// past the duration the value is exactly `to`.
pub fn animated_value(from: f64, to: f64, animation: Animation, elapsed_ms: u64) -> f64 {
    if animation.duration_ms == 0 || elapsed_ms >= animation.duration_ms {
        return to;
    }
    let t = elapsed_ms as f64 / animation.duration_ms as f64;
    let eased = match animation.curve {
        AnimationCurve::Linear => t,
        AnimationCurve::EaseIn => t * t,
        AnimationCurve::EaseOut => 1.0 - (1.0 - t) * (1.0 - t),
        AnimationCurve::EaseInOut => {
            if t < 0.5 {
                2.0 * t * t
            } else {
                1.0 - 2.0 * (1.0 - t) * (1.0 - t)
            }
        }
        AnimationCurve::Spring => {
            let c1 = 1.70158;
            let c3 = c1 + 1.0;
            let u = t - 1.0;
            1.0 + c3 * u * u * u + c1 * u * u
        }
    };
    from + (to - from) * eased
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_stack() -> NavigationStack4 {
        let mut stack = NavigationStack4::new("Home");
        stack.register_destination("Detail", "DetailView");
        stack.register_destination("Settings", "SettingsView");
        stack.register_destination("Profile", "ProfileView");
        stack
    }

    #[test]
    fn navigation_push_pop_and_titles() {
        let mut stack = make_stack();
        assert!(stack.push(NavDestination4::Detail { id: 42 }));
        assert!(stack.push(NavDestination4::Profile {
            name: "ada".to_string()
        }));
        assert_eq!(stack.depth(), 2);
        assert_eq!(stack.current_title(), "ada");
        assert_eq!(stack.titles(), vec!["Home", "Detail 42", "ada"]);
        assert!(stack.pop_to(&NavDestination4::Detail { id: 42 }));
        assert_eq!(stack.depth(), 1);
        assert_eq!(stack.pop(), Some(NavDestination4::Detail { id: 42 }));
        assert_eq!(stack.pop(), None);
        assert!(!stack.can_pop());
        assert_eq!(stack.push_count(), 2);
        assert_eq!(stack.pop_count(), 2);
    }

    #[test]
    fn navigation_refuses_unregistered_and_restores_path() {
        let mut stack = make_stack();
        let unregistered = NavDestination4::Custom {
            tag: "Map".to_string(),
            value: "pin".to_string(),
        };
        assert!(!stack.push(unregistered));
        assert_eq!(stack.dropped_push_count(), 1);
        assert_eq!(stack.depth(), 0);
        stack.push(NavDestination4::Detail { id: 7 });
        stack.push(NavDestination4::Profile {
            name: "a:b/c".to_string(),
        });
        let encoded = stack.encode_path();
        assert_eq!(encoded, "Detail:7/Profile:a%3Ab%2Fc");
        let mut restored = make_stack();
        assert_eq!(restored.restore_path(&encoded), Ok(2));
        assert_eq!(restored.titles(), stack.titles());
        // A bad segment fails atomically.
        assert_eq!(restored.restore_path("Detail:1/Bogus:2"), Err(1));
        assert_eq!(restored.depth(), 2);
        assert_eq!(restored.restore_path(""), Ok(2));
        assert_eq!(restored.depth(), 0);
        // replace_top needs a non-empty stack and a builder.
        assert!(!restored.replace_top(NavDestination4::Settings));
        restored.push(NavDestination4::Settings);
        assert!(restored.replace_top(NavDestination4::Detail { id: 1 }));
        assert_eq!(restored.current(), Some(&NavDestination4::Detail { id: 1 }));
    }

    #[test]
    fn destination_encode_decode_round_trips() {
        for dest in [
            NavDestination4::Detail { id: 0 },
            NavDestination4::Settings,
            NavDestination4::Profile {
                name: "100%:done".to_string(),
            },
            NavDestination4::Custom {
                tag: "Map".to_string(),
                value: "x/y".to_string(),
            },
        ] {
            assert_eq!(NavDestination4::decode(&dest.encode()), Some(dest));
        }
        assert_eq!(NavDestination4::decode("Detail:abc"), None);
        assert_eq!(NavDestination4::decode("Nope"), None);
    }

    #[test]
    fn sheet_detents_snap_and_dismiss() {
        let mut sheet = SheetPresentation4::new(
            vec![
                PresentationDetent::Large,
                PresentationDetent::Medium,
                PresentationDetent::Fraction(0.25),
                PresentationDetent::Medium, // duplicate, deduped
            ],
            800.0,
        );
        assert_eq!(sheet.detents().len(), 3);
        assert!(sheet.present("item-1"));
        assert!(!sheet.present("item-2"));
        assert_eq!(sheet.current_fraction(), Some(0.25));
        // Drag near the middle snaps to medium; a tie at 0.75
        // goes to the larger detent.
        assert_eq!(sheet.drag_to(0.6), Some(PresentationDetent::Medium));
        assert_eq!(sheet.drag_to(0.75), Some(PresentationDetent::Large));
        assert_eq!(sheet.drag_to(0.1), Some(PresentationDetent::Fraction(0.25)));
        assert!(sheet.select_detent(PresentationDetent::Height(400.0)));
        assert_eq!(sheet.current_fraction(), Some(0.5));
        assert!(!sheet.select_detent(PresentationDetent::Fraction(0.9)));
        // Interactive dismissal can be disabled; programmatic
        // dismissal still works.
        sheet.set_interactive_dismiss_disabled(true);
        assert!(!sheet.interactive_dismiss());
        assert!(sheet.is_presented());
        assert_eq!(sheet.dismiss().as_deref(), Some("item-1"));
        assert_eq!(sheet.presentation_count(), 1);
        assert_eq!(sheet.dismissal_count(), 1);
        assert_eq!(sheet.drag_to(0.5), None);
        // No detents means large only.
        let sheet = SheetPresentation4::new(Vec::new(), 800.0);
        assert_eq!(sheet.detents(), &[PresentationDetent::Large]);
    }

    #[test]
    fn list_edit_mode_selection_and_delete() {
        let mut list = ListEditState4::new(vec![
            "a".to_string(),
            "b".to_string(),
            "c".to_string(),
            "d".to_string(),
        ]);
        // Outside edit mode: single selection.
        assert!(list.tap("b"));
        assert!(list.tap("c"));
        assert_eq!(list.selected_in_order(), vec!["c".to_string()]);
        assert!(!list.select_all());
        // In edit mode: toggles accumulate.
        list.set_editing(true);
        assert!(list.tap("a"));
        assert_eq!(list.selected_in_order(), vec!["a".to_string(), "c".to_string()]);
        assert!(list.tap("c"));
        assert_eq!(list.selected_in_order(), vec!["a".to_string()]);
        assert!(list.select_all());
        assert_eq!(list.selection_count(), 4);
        assert!(list.tap("b"));
        assert_eq!(list.delete_selected(), vec!["a".to_string(), "c".to_string(), "d".to_string()]);
        assert_eq!(list.items(), &["b".to_string()]);
        assert!(!list.can_delete());
        assert!(!list.tap("missing"));
    }

    #[test]
    fn list_move_uses_onmove_semantics() {
        let mut list = ListEditState4::new(vec![
            "a".to_string(),
            "b".to_string(),
            "c".to_string(),
            "d".to_string(),
        ]);
        // Move a (0) to destination 3: lands after c.
        assert!(list.move_item(0, 3));
        assert_eq!(
            list.items(),
            &["b".to_string(), "c".to_string(), "a".to_string(), "d".to_string()]
        );
        // Move d (3) to 0: lands first.
        assert!(list.move_item(3, 0));
        assert_eq!(
            list.items(),
            &["d".to_string(), "b".to_string(), "c".to_string(), "a".to_string()]
        );
        // No-op moves and bounds.
        assert!(list.move_item(1, 2));
        assert!(!list.move_item(9, 0));
        assert!(!list.move_item(0, 9));
        assert_eq!(list.items().len(), 4);
    }

    #[test]
    fn tab_badges_clear_on_visit_and_format() {
        let mut center = TabBadgeCenter4::new();
        center.set_badge("home", 3);
        center.increment("home", 2);
        center.set_badge("alerts", 150);
        assert_eq!(center.badge("home"), 5);
        assert_eq!(center.badge_text("home").as_deref(), Some("5"));
        assert_eq!(center.badge_text("alerts").as_deref(), Some("99+"));
        assert_eq!(center.total(), 155);
        assert_eq!(center.total_text().as_deref(), Some("99+"));
        center.select("home");
        assert_eq!(center.badge("home"), 0);
        assert_eq!(center.badge_text("home"), None);
        assert_eq!(center.selected(), Some("home"));
        center.set_badge("alerts", 0);
        assert_eq!(center.total_text(), None);
        assert_eq!(format_badge(99).as_deref(), Some("99"));
        assert_eq!(format_badge(100).as_deref(), Some("99+"));
    }

    #[test]
    fn environment_resolves_from_nearest_ancestor() {
        let mut tree = EnvironmentTree4::new("Root");
        let section = tree.add_child(0, "Section").unwrap();
        let row = tree.add_child(section, "Row").unwrap();
        let other = tree.add_child(0, "Other").unwrap();
        tree.set_override(section, EnvKey4::ColorScheme, "dark");
        tree.set_override(0, EnvKey4::Locale, "hi_IN");
        // Row inherits dark from Section, locale from Root.
        assert_eq!(tree.color_scheme(row), ColorScheme::Dark);
        assert_eq!(tree.provider(row, EnvKey4::ColorScheme), Some(section));
        assert_eq!(tree.resolve(row, EnvKey4::Locale).as_deref(), Some("hi_IN"));
        // Other branch keeps the light default.
        assert_eq!(tree.color_scheme(other), ColorScheme::Light);
        assert_eq!(tree.provider(other, EnvKey4::ColorScheme), None);
        // A row-level override wins over the section's.
        tree.set_override(row, EnvKey4::ColorScheme, "light");
        assert_eq!(tree.color_scheme(row), ColorScheme::Light);
        assert!(tree.clear_override(row, EnvKey4::ColorScheme));
        assert_eq!(tree.color_scheme(row), ColorScheme::Dark);
        // Disabled state propagates.
        tree.set_override(section, EnvKey4::IsEnabled, "false");
        assert!(!tree.is_enabled(row));
        assert!(tree.is_enabled(other));
        assert_eq!(tree.depth(row), Some(2));
        assert_eq!(tree.path(row), vec!["Root", "Section", "Row"]);
        assert_eq!(tree.resolve_all(row).len(), 5);
        assert!(tree.add_child(99, "Nope").is_none());
    }

    #[test]
    fn animation_transactions_record_scopes() {
        let mut recorder = AnimationRecorder4::new();
        recorder.record_change("opacity", "0", "1");
        recorder.with_animation(Animation::ease_in_out(300), |rec| {
            rec.record_change("offset", "0", "10");
            rec.with_animation(Animation::spring(500), |inner| {
                inner.record_change("scale", "1", "2");
            });
            rec.without_animation(|inner| {
                inner.record_change("hidden", "false", "true");
            });
            rec.record_change("offset", "10", "20");
        });
        recorder.flush();
        let records = recorder.records();
        // Inner scopes close first, then the outer, then flush.
        assert_eq!(records.len(), 4);
        assert_eq!(records[0].animation, Some(Animation::spring(500)));
        assert_eq!(records[0].changes.len(), 1);
        assert_eq!(records[0].nested_depth, 2);
        assert_eq!(records[1].animation, None);
        assert_eq!(records[1].changes[0].property, "hidden");
        assert_eq!(records[2].animation, Some(Animation::ease_in_out(300)));
        assert_eq!(records[2].changes.len(), 2);
        assert_eq!(records[3].animation, None);
        assert_eq!(records[3].changes[0].property, "opacity");
        assert_eq!(recorder.animated_change_count(), 3);
    }

    #[test]
    fn animated_value_interpolates_curves() {
        let linear = Animation::linear(1000);
        assert_eq!(animated_value(0.0, 100.0, linear, 250), 25.0);
        assert_eq!(animated_value(0.0, 100.0, linear, 1000), 100.0);
        assert_eq!(animated_value(0.0, 100.0, linear, 5000), 100.0);
        let ease_in = Animation {
            duration_ms: 1000,
            curve: AnimationCurve::EaseIn,
        };
        assert_eq!(animated_value(0.0, 100.0, ease_in, 500), 25.0);
        let ease_out = Animation {
            duration_ms: 1000,
            curve: AnimationCurve::EaseOut,
        };
        assert_eq!(animated_value(0.0, 100.0, ease_out, 500), 75.0);
        let ease_in_out = Animation::ease_in_out(1000);
        assert_eq!(animated_value(0.0, 100.0, ease_in_out, 500), 50.0);
        assert_eq!(animated_value(10.0, 20.0, ease_in_out, 0), 10.0);
        // Spring overshoots before settling exactly at the end.
        let spring = Animation::spring(1000);
        let mid = animated_value(0.0, 100.0, spring, 700);
        assert!(mid > 100.0, "spring should overshoot, got {mid}");
        assert_eq!(animated_value(0.0, 100.0, spring, 1000), 100.0);
        // Zero duration lands immediately.
        assert_eq!(animated_value(0.0, 100.0, Animation::linear(0), 0), 100.0);
    }
}
