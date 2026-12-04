//! SwiftUI round 11: preference-key reduction,
//! navigation-stack path reconciliation, sheet detent
//! resolution, and list swipe-action thresholds.
//!
//! Preferences are how SwiftUI children report values
//! upward: each key defines a reduction, contributions
//! combine in tree order, and ancestors read the
//! reduced value. `reduce_preferences11` walks a
//! preference tree post-order — children reduce before
//! their parent's own contribution — combining per key
//! kind (sum, max, last, concat, anchor-bounds union),
//! and `changed_preferences11` diffs two reductions
//! the way `onPreferenceChange` fires.
//!
//! `NavigationStack` is driven by a path value;
//! assigning a new path pops and pushes to reconcile.
//! `reconcile_nav_path11` computes the longest common
//! prefix, the popped suffix in pop order, and the
//! pushed suffix, and `NavStack11` applies path
//! assignments with a transition journal.
//!
//! Sheet detents resolve against the available height:
//! medium is half, large is full, fractions and fixed
//! heights clamp to what the container offers, and the
//! background dims only when the selected detent rises
//! past the largest undimmed one. `snap_detent11`
//! picks the detent a drag settles on, projecting the
//! current height by velocity.
//!
//! Swipe actions reveal with rubber-band resistance
//! past the action width, trigger a full swipe past a
//! fraction of the row (or on a hard fling), and
//! settle open or closed by offset and velocity.

use coregraphics::CGRect;
use std::collections::HashMap;

// ---------------------------------------------------------------------
// Preference reduction
// ---------------------------------------------------------------------

/// How a preference key combines contributions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReduceKind11 {
    /// Numeric sum.
    Sum,
    /// Numeric maximum.
    Max,
    /// Last contribution in reduction order wins.
    Last,
    /// Contributions concatenate in reduction order.
    Concat,
    /// Anchor bounds: the union of contributed frames.
    AnchorUnion,
}

/// One preference value. The variant must match the
/// key's reduce kind; mismatches are reported.
#[derive(Debug, Clone, PartialEq)]
pub enum PrefValue11 {
    Number(f64),
    Text(String),
    List(Vec<String>),
    Frame(CGRect),
}

/// A registered preference key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreferenceKeyDef11 {
    pub name: String,
    pub kind: ReduceKind11,
}

impl PreferenceKeyDef11 {
    pub fn new11(name: &str, kind: ReduceKind11) -> Self {
        Self {
            name: name.to_string(),
            kind,
        }
    }
}

/// One node of a preference tree: a view's own
/// contributions plus its children.
#[derive(Debug, Clone, PartialEq)]
pub struct PrefNode11 {
    pub id: String,
    pub contributions: Vec<(String, PrefValue11)>,
    pub children: Vec<PrefNode11>,
}

impl PrefNode11 {
    pub fn new11(id: &str) -> Self {
        Self {
            id: id.to_string(),
            contributions: Vec::new(),
            children: Vec::new(),
        }
    }

    pub fn contribute11(mut self, key: &str, value: PrefValue11) -> Self {
        self.contributions.push((key.to_string(), value));
        self
    }

    pub fn child11(mut self, child: PrefNode11) -> Self {
        self.children.push(child);
        self
    }
}

/// A contribution that could not reduce.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreferenceIssue11 {
    /// The key is not registered.
    UnknownKey { key: String, node: String },
    /// The value variant does not match the key kind.
    KindMismatch { key: String, node: String },
}

/// The reduced preferences for a tree.
#[derive(Debug, Clone, PartialEq)]
pub struct PreferenceReport11 {
    /// Reduced value per key, in key-registration
    /// order. Keys with no contributions are absent.
    pub values: Vec<(String, PrefValue11)>,
    /// How many contributions each key reduced.
    pub contribution_counts: Vec<(String, usize)>,
    pub issues: Vec<PreferenceIssue11>,
}

impl PreferenceReport11 {
    pub fn value11(&self, key: &str) -> Option<&PrefValue11> {
        self.values
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value)
    }
}

fn union_rect11(a: CGRect, b: CGRect) -> CGRect {
    let x = a.origin.x.min(b.origin.x);
    let y = a.origin.y.min(b.origin.y);
    let max_x = (a.origin.x + a.size.width).max(b.origin.x + b.size.width);
    let max_y = (a.origin.y + a.size.height).max(b.origin.y + b.size.height);
    CGRect::new(x, y, max_x - x, max_y - y)
}

fn kind_matches11(kind: ReduceKind11, value: &PrefValue11) -> bool {
    matches!(
        (kind, value),
        (ReduceKind11::Sum, PrefValue11::Number(_))
            | (ReduceKind11::Max, PrefValue11::Number(_))
            | (ReduceKind11::Last, PrefValue11::Text(_))
            | (ReduceKind11::Last, PrefValue11::Number(_))
            | (ReduceKind11::Concat, PrefValue11::Text(_))
            | (ReduceKind11::Concat, PrefValue11::List(_))
            | (ReduceKind11::AnchorUnion, PrefValue11::Frame(_))
    )
}

fn combine11(kind: ReduceKind11, acc: Option<PrefValue11>, next: PrefValue11) -> PrefValue11 {
    match (kind, acc, next) {
        (ReduceKind11::Sum, Some(PrefValue11::Number(a)), PrefValue11::Number(b)) => {
            PrefValue11::Number(a + b)
        }
        (ReduceKind11::Max, Some(PrefValue11::Number(a)), PrefValue11::Number(b)) => {
            PrefValue11::Number(a.max(b))
        }
        (ReduceKind11::Last, _, next) => next,
        (ReduceKind11::Concat, Some(PrefValue11::List(mut list)), PrefValue11::Text(text)) => {
            list.push(text);
            PrefValue11::List(list)
        }
        (ReduceKind11::Concat, Some(PrefValue11::List(mut list)), PrefValue11::List(more)) => {
            list.extend(more);
            PrefValue11::List(list)
        }
        (ReduceKind11::Concat, None, PrefValue11::Text(text)) => {
            PrefValue11::List(vec![text])
        }
        (ReduceKind11::AnchorUnion, Some(PrefValue11::Frame(a)), PrefValue11::Frame(b)) => {
            PrefValue11::Frame(union_rect11(a, b))
        }
        (_, _, next) => next,
    }
}

/// Reduce a preference tree against registered keys.
/// Reduction order is post-order: children reduce
/// before their parent's own contributions, siblings
/// in declaration order — so a `Last` key takes the
/// parent's value over its children's, and `Concat`
/// collects leaves before ancestors.
pub fn reduce_preferences11(
    root: &PrefNode11,
    keys: &[PreferenceKeyDef11],
) -> PreferenceReport11 {
    let kinds: HashMap<&str, ReduceKind11> =
        keys.iter().map(|k| (k.name.as_str(), k.kind)).collect();
    let mut reduced: HashMap<String, PrefValue11> = HashMap::new();
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut issues = Vec::new();

    fn walk11(
        node: &PrefNode11,
        kinds: &HashMap<&str, ReduceKind11>,
        reduced: &mut HashMap<String, PrefValue11>,
        counts: &mut HashMap<String, usize>,
        issues: &mut Vec<PreferenceIssue11>,
    ) {
        for child in &node.children {
            walk11(child, kinds, reduced, counts, issues);
        }
        for (key, value) in &node.contributions {
            let Some(kind) = kinds.get(key.as_str()) else {
                issues.push(PreferenceIssue11::UnknownKey {
                    key: key.clone(),
                    node: node.id.clone(),
                });
                continue;
            };
            if !kind_matches11(*kind, value) {
                issues.push(PreferenceIssue11::KindMismatch {
                    key: key.clone(),
                    node: node.id.clone(),
                });
                continue;
            }
            *counts.entry(key.clone()).or_insert(0) += 1;
            let acc = reduced.remove(key);
            reduced.insert(key.clone(), combine11(*kind, acc, value.clone()));
        }
    }
    walk11(root, &kinds, &mut reduced, &mut counts, &mut issues);

    let values: Vec<(String, PrefValue11)> = keys
        .iter()
        .filter_map(|k| reduced.remove(&k.name).map(|v| (k.name.clone(), v)))
        .collect();
    let contribution_counts: Vec<(String, usize)> = keys
        .iter()
        .filter_map(|k| counts.get(&k.name).map(|n| (k.name.clone(), *n)))
        .collect();
    PreferenceReport11 {
        values,
        contribution_counts,
        issues,
    }
}

/// Keys whose reduced value differs between two
/// reports (including keys appearing or vanishing) —
/// the set `onPreferenceChange` would fire for.
pub fn changed_preferences11(
    old: &PreferenceReport11,
    new: &PreferenceReport11,
) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for (name, _) in old.values.iter().chain(new.values.iter()) {
        if !names.contains(name) {
            names.push(name.clone());
        }
    }
    names
        .into_iter()
        .filter(|name| old.value11(name) != new.value11(name))
        .collect()
}

// ---------------------------------------------------------------------
// Navigation path reconciliation
// ---------------------------------------------------------------------

/// One element of a navigation path: a destination
/// plus the value that identifies the pushed screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavElement11 {
    pub destination: String,
    pub value: String,
}

impl NavElement11 {
    pub fn new11(destination: &str, value: &str) -> Self {
        Self {
            destination: destination.to_string(),
            value: value.to_string(),
        }
    }
}

/// The pop/push plan that turns one path into another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavReconcile11 {
    /// Leading elements both paths share.
    pub kept: usize,
    /// Elements to pop, top of stack first.
    pub popped: Vec<NavElement11>,
    /// Elements to push, in push order.
    pub pushed: Vec<NavElement11>,
}

/// Reconcile `old` into `new` by longest common
/// prefix (destination and value both equal).
pub fn reconcile_nav_path11(old: &[NavElement11], new: &[NavElement11]) -> NavReconcile11 {
    let mut kept = 0;
    while kept < old.len() && kept < new.len() && old[kept] == new[kept] {
        kept += 1;
    }
    let popped: Vec<NavElement11> = old[kept..].iter().rev().cloned().collect();
    let pushed: Vec<NavElement11> = new[kept..].to_vec();
    NavReconcile11 {
        kept,
        popped,
        pushed,
    }
}

/// A path problem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavIssue11 {
    /// The destination has no registered
    /// `navigationDestination`.
    UnregisteredDestination { index: usize, destination: String },
}

/// Check a path against the registered destinations.
pub fn validate_nav_path11(path: &[NavElement11], registered: &[&str]) -> Vec<NavIssue11> {
    path.iter()
        .enumerate()
        .filter(|(_, element)| !registered.contains(&element.destination.as_str()))
        .map(|(index, element)| NavIssue11::UnregisteredDestination {
            index,
            destination: element.destination.clone(),
        })
        .collect()
}

/// One recorded stack transition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavTransition11 {
    Pushed(NavElement11),
    Popped(NavElement11),
    PoppedToRoot,
}

/// A navigation stack driven by path assignment.
#[derive(Debug, Default)]
pub struct NavStack11 {
    path: Vec<NavElement11>,
    journal: Vec<NavTransition11>,
}

impl NavStack11 {
    pub fn new11() -> Self {
        Self::default()
    }

    pub fn path11(&self) -> &[NavElement11] {
        &self.path
    }

    pub fn journal11(&self) -> &[NavTransition11] {
        &self.journal
    }

    pub fn depth11(&self) -> usize {
        self.path.len()
    }

    /// Assign a new path, journaling the pops and
    /// pushes the reconciliation performs.
    pub fn set_path11(&mut self, new_path: Vec<NavElement11>) -> NavReconcile11 {
        let plan = reconcile_nav_path11(&self.path, &new_path);
        for element in &plan.popped {
            self.journal.push(NavTransition11::Popped(element.clone()));
        }
        for element in &plan.pushed {
            self.journal.push(NavTransition11::Pushed(element.clone()));
        }
        self.path = new_path;
        plan
    }

    pub fn push11(&mut self, element: NavElement11) {
        self.journal.push(NavTransition11::Pushed(element.clone()));
        self.path.push(element);
    }

    pub fn pop11(&mut self) -> Option<NavElement11> {
        let element = self.path.pop()?;
        self.journal.push(NavTransition11::Popped(element.clone()));
        Some(element)
    }

    /// Pop everything above the root.
    pub fn pop_to_root11(&mut self) -> usize {
        let count = self.path.len();
        if count > 0 {
            self.path.clear();
            self.journal.push(NavTransition11::PoppedToRoot);
        }
        count
    }
}

// ---------------------------------------------------------------------
// Sheet detents
// ---------------------------------------------------------------------

/// A presentation detent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Detent11 {
    Medium,
    Large,
    Fraction(f64),
    Height(f64),
}

/// Resolve a detent to a sheet height: medium is half
/// the available height, large is all of it, fractions
/// clamp into 0..=1, and fixed heights clamp to what
/// the container offers. A detent never resolves above
/// the available height or below zero.
pub fn resolve_detent11(detent: Detent11, available_height: f64) -> f64 {
    let available = available_height.max(0.0);
    let height = match detent {
        Detent11::Medium => available * 0.5,
        Detent11::Large => available,
        Detent11::Fraction(f) => f.clamp(0.0, 1.0) * available,
        Detent11::Height(h) => h,
    };
    height.clamp(0.0, available)
}

/// Whether the background dims behind a sheet at
/// `selected`: it dims when the selected detent rises
/// above the largest undimmed detent (or above medium
/// when none is set, matching SwiftUI's default).
pub fn background_dims11(
    selected: Detent11,
    largest_undimmed: Option<Detent11>,
    available_height: f64,
) -> bool {
    let threshold = largest_undimmed
        .map(|d| resolve_detent11(d, available_height))
        .unwrap_or_else(|| resolve_detent11(Detent11::Medium, available_height));
    resolve_detent11(selected, available_height) > threshold
}

/// Pick the detent a sheet drag settles on: project
/// the current height by velocity over a quarter
/// second, then take the nearest detent height; ties
/// break toward the direction of travel.
pub fn snap_detent11(
    detents: &[Detent11],
    current_height: f64,
    velocity: f64,
    available_height: f64,
) -> Option<Detent11> {
    if detents.is_empty() {
        return None;
    }
    let projected = current_height + velocity * 0.25;
    let mut best: Option<(Detent11, f64, f64)> = None; // (detent, height, distance)
    for detent in detents {
        let height = resolve_detent11(*detent, available_height);
        let distance = (height - projected).abs();
        let better = match best {
            None => true,
            Some((_, best_height, best_distance)) => {
                distance < best_distance - 1e-9
                    || ((distance - best_distance).abs() <= 1e-9
                        && ((velocity > 0.0 && height > best_height)
                            || (velocity < 0.0 && height < best_height)))
            }
        };
        if better {
            best = Some((*detent, height, distance));
        }
    }
    best.map(|(detent, _, _)| detent)
}

// ---------------------------------------------------------------------
// Swipe actions
// ---------------------------------------------------------------------

/// Swipe-action configuration for one row edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SwipeConfig11 {
    /// Width of the revealed action area, points.
    pub action_width: f64,
    /// Fraction of the row width past which a full
    /// swipe triggers the first action.
    pub full_swipe_fraction: f64,
    pub allows_full_swipe: bool,
    /// Fling speed (points/sec) that triggers a full
    /// swipe from past half the action width.
    pub fling_velocity: f64,
}

impl SwipeConfig11 {
    pub fn standard11(action_width: f64) -> Self {
        Self {
            action_width,
            full_swipe_fraction: 0.5,
            allows_full_swipe: true,
            fling_velocity: 500.0,
        }
    }
}

/// What a swipe is doing right now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SwipeOutcome11 {
    /// No reveal.
    Closed,
    /// Actions revealed by this offset (points,
    /// rubber-banded past the action width).
    Revealed { offset: f64 },
    /// The full-swipe threshold is crossed; releasing
    /// triggers the first action.
    FullSwipeTriggered,
}

/// Rubber-band resistance past the action width.
pub const SWIPE_RUBBER_BAND11: f64 = 0.3;

/// Evaluate a swipe in progress. `translation` is the
/// drag distance toward the actions (positive opens);
/// `velocity` is signed the same way.
pub fn evaluate_swipe11(
    config: &SwipeConfig11,
    translation: f64,
    row_width: f64,
    velocity: f64,
) -> SwipeOutcome11 {
    if translation <= 0.0 {
        return SwipeOutcome11::Closed;
    }
    if config.allows_full_swipe {
        let past_fraction = translation >= config.full_swipe_fraction * row_width;
        let flung = velocity >= config.fling_velocity
            && translation > config.action_width * 0.5;
        if past_fraction || flung {
            return SwipeOutcome11::FullSwipeTriggered;
        }
    }
    let offset = if translation <= config.action_width {
        translation
    } else {
        config.action_width + (translation - config.action_width) * SWIPE_RUBBER_BAND11
    };
    SwipeOutcome11::Revealed { offset }
}

/// What a released swipe settles into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwipeSettle11 {
    Closed,
    Open,
    Triggered,
}

/// Decide the settle state on release: a triggered
/// full swipe fires; otherwise the row opens when the
/// offset passes half the action width or the release
/// velocity still moves toward open, and closes
/// otherwise.
pub fn settle_swipe11(
    config: &SwipeConfig11,
    translation: f64,
    row_width: f64,
    velocity: f64,
) -> SwipeSettle11 {
    match evaluate_swipe11(config, translation, row_width, velocity) {
        SwipeOutcome11::FullSwipeTriggered => SwipeSettle11::Triggered,
        SwipeOutcome11::Closed => SwipeSettle11::Closed,
        SwipeOutcome11::Revealed { offset } => {
            if velocity < -config.fling_velocity {
                SwipeSettle11::Closed
            } else if offset >= config.action_width * 0.5 || velocity > 0.0 {
                SwipeSettle11::Open
            } else {
                SwipeSettle11::Closed
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys11() -> Vec<PreferenceKeyDef11> {
        vec![
            PreferenceKeyDef11::new11("total", ReduceKind11::Sum),
            PreferenceKeyDef11::new11("peak", ReduceKind11::Max),
            PreferenceKeyDef11::new11("title", ReduceKind11::Last),
            PreferenceKeyDef11::new11("tags", ReduceKind11::Concat),
            PreferenceKeyDef11::new11("bounds", ReduceKind11::AnchorUnion),
        ]
    }

    #[test]
    fn preferences_reduce_in_post_order() {
        // Children reduce before the parent: the
        // parent's Last value wins, concat collects
        // leaves first.
        let tree = PrefNode11::new11("root")
            .contribute11("title", PrefValue11::Text("root".into()))
            .contribute11("total", PrefValue11::Number(1.0))
            .child11(
                PrefNode11::new11("left")
                    .contribute11("title", PrefValue11::Text("left".into()))
                    .contribute11("tags", PrefValue11::Text("a".into()))
                    .contribute11("total", PrefValue11::Number(2.0)),
            )
            .child11(
                PrefNode11::new11("right")
                    .contribute11("tags", PrefValue11::Text("b".into()))
                    .contribute11("peak", PrefValue11::Number(7.0))
                    .contribute11("total", PrefValue11::Number(4.0)),
            );
        let report = reduce_preferences11(&tree, &keys11());
        assert!(report.issues.is_empty(), "{:?}", report.issues);
        assert_eq!(report.value11("total"), Some(&PrefValue11::Number(7.0)));
        assert_eq!(report.value11("peak"), Some(&PrefValue11::Number(7.0)));
        assert_eq!(
            report.value11("title"),
            Some(&PrefValue11::Text("root".into()))
        );
        assert_eq!(
            report.value11("tags"),
            Some(&PrefValue11::List(vec!["a".into(), "b".into()]))
        );
        assert!(report
            .contribution_counts
            .contains(&("total".to_string(), 3)));
    }

    #[test]
    fn preferences_anchor_union_and_issues() {
        let tree = PrefNode11::new11("root")
            .child11(
                PrefNode11::new11("a").contribute11(
                    "bounds",
                    PrefValue11::Frame(CGRect::new(0.0, 0.0, 10.0, 10.0)),
                ),
            )
            .child11(
                PrefNode11::new11("b")
                    .contribute11(
                        "bounds",
                        PrefValue11::Frame(CGRect::new(20.0, 5.0, 10.0, 10.0)),
                    )
                    .contribute11("mystery", PrefValue11::Number(1.0))
                    .contribute11("total", PrefValue11::Text("not a number".into())),
            );
        let report = reduce_preferences11(&tree, &keys11());
        assert_eq!(
            report.value11("bounds"),
            Some(&PrefValue11::Frame(CGRect::new(0.0, 0.0, 30.0, 15.0)))
        );
        assert_eq!(report.issues.len(), 2);
        assert!(report.issues.contains(&PreferenceIssue11::UnknownKey {
            key: "mystery".into(),
            node: "b".into(),
        }));
        assert!(report.issues.contains(&PreferenceIssue11::KindMismatch {
            key: "total".into(),
            node: "b".into(),
        }));
        // The mismatched contribution did not reduce.
        assert_eq!(report.value11("total"), None);
    }

    #[test]
    fn changed_preferences_diff_reports() {
        let make = |total: f64| {
            reduce_preferences11(
                &PrefNode11::new11("root")
                    .contribute11("total", PrefValue11::Number(total))
                    .contribute11("title", PrefValue11::Text("same".into())),
                &keys11(),
            )
        };
        let old = make(3.0);
        let new = make(4.0);
        assert_eq!(changed_preferences11(&old, &new), ["total"]);
        assert!(changed_preferences11(&old, &old).is_empty());
    }

    #[test]
    fn nav_reconcile_common_prefix() {
        let el = |d: &str, v: &str| NavElement11::new11(d, v);
        let old = vec![el("list", "1"), el("detail", "2"), el("edit", "3")];
        let new = vec![el("list", "1"), el("detail", "2"), el("share", "4")];
        let plan = reconcile_nav_path11(&old, &new);
        assert_eq!(plan.kept, 2);
        assert_eq!(plan.popped, [el("edit", "3")]);
        assert_eq!(plan.pushed, [el("share", "4")]);

        // Same destination, different value: not kept.
        let new = vec![el("list", "1"), el("detail", "9")];
        let plan = reconcile_nav_path11(&old, &new);
        assert_eq!(plan.kept, 1);
        assert_eq!(plan.popped, [el("edit", "3"), el("detail", "2")]);
        assert_eq!(plan.pushed, [el("detail", "9")]);

        // Identical paths reconcile to nothing.
        let plan = reconcile_nav_path11(&old, &old);
        assert_eq!(plan.kept, 3);
        assert!(plan.popped.is_empty() && plan.pushed.is_empty());
    }

    #[test]
    fn nav_stack_journals_transitions() {
        let el = |d: &str, v: &str| NavElement11::new11(d, v);
        let mut stack = NavStack11::new11();
        stack.push11(el("list", "1"));
        stack.push11(el("detail", "2"));
        assert_eq!(stack.depth11(), 2);
        let plan = stack.set_path11(vec![el("list", "1"), el("settings", "3")]);
        assert_eq!(plan.kept, 1);
        assert_eq!(stack.path11(), [el("list", "1"), el("settings", "3")]);
        assert_eq!(stack.pop11(), Some(el("settings", "3")));
        assert_eq!(stack.pop_to_root11(), 1);
        assert_eq!(stack.depth11(), 0);
        assert_eq!(
            stack.journal11().last(),
            Some(&NavTransition11::PoppedToRoot)
        );
        // Validation names unregistered destinations.
        let issues = validate_nav_path11(
            &[el("list", "1"), el("mystery", "2")],
            &["list", "detail"],
        );
        assert_eq!(
            issues,
            [NavIssue11::UnregisteredDestination {
                index: 1,
                destination: "mystery".into(),
            }]
        );
    }

    #[test]
    fn detents_resolve_and_dim() {
        let available = 800.0;
        assert_eq!(resolve_detent11(Detent11::Medium, available), 400.0);
        assert_eq!(resolve_detent11(Detent11::Large, available), 800.0);
        assert_eq!(resolve_detent11(Detent11::Fraction(0.25), available), 200.0);
        assert_eq!(resolve_detent11(Detent11::Fraction(1.5), available), 800.0);
        assert_eq!(resolve_detent11(Detent11::Height(300.0), available), 300.0);
        assert_eq!(resolve_detent11(Detent11::Height(900.0), available), 800.0);
        // Default undimmed ceiling is medium.
        assert!(!background_dims11(Detent11::Medium, None, available));
        assert!(background_dims11(Detent11::Large, None, available));
        // A large undimmed detent keeps the background
        // visible at large.
        assert!(!background_dims11(
            Detent11::Large,
            Some(Detent11::Large),
            available
        ));
        assert!(background_dims11(
            Detent11::Large,
            Some(Detent11::Fraction(0.75)),
            available
        ));
    }

    #[test]
    fn detent_snap_projects_by_velocity() {
        let detents = [Detent11::Medium, Detent11::Large];
        // At rest nearer medium: stays medium.
        assert_eq!(
            snap_detent11(&detents, 450.0, 0.0, 800.0),
            Some(Detent11::Medium)
        );
        // A fast upward fling from 450 projects to
        // 450 + 1600*0.25 = 850: large.
        assert_eq!(
            snap_detent11(&detents, 450.0, 1600.0, 800.0),
            Some(Detent11::Large)
        );
        // Exact tie at 600 with upward velocity breaks
        // toward large; downward toward medium.
        assert_eq!(
            snap_detent11(&detents, 600.0, 1.0, 800.0),
            Some(Detent11::Large)
        );
        assert_eq!(
            snap_detent11(&detents, 600.0, -1.0, 800.0),
            Some(Detent11::Medium)
        );
        assert_eq!(snap_detent11(&[], 100.0, 0.0, 800.0), None);
    }

    #[test]
    fn swipe_reveal_rubber_bands_past_actions() {
        let config = SwipeConfig11::standard11(120.0);
        assert_eq!(
            evaluate_swipe11(&config, 0.0, 400.0, 0.0),
            SwipeOutcome11::Closed
        );
        assert_eq!(
            evaluate_swipe11(&config, -10.0, 400.0, 0.0),
            SwipeOutcome11::Closed
        );
        assert_eq!(
            evaluate_swipe11(&config, 60.0, 400.0, 0.0),
            SwipeOutcome11::Revealed { offset: 60.0 }
        );
        // Past the action width, resistance applies:
        // 120 + 40*0.3 = 132.
        assert_eq!(
            evaluate_swipe11(&config, 160.0, 400.0, 0.0),
            SwipeOutcome11::Revealed { offset: 132.0 }
        );
    }

    #[test]
    fn swipe_full_trigger_and_settle() {
        let config = SwipeConfig11::standard11(120.0);
        // Half the row width triggers a full swipe.
        assert_eq!(
            evaluate_swipe11(&config, 200.0, 400.0, 0.0),
            SwipeOutcome11::FullSwipeTriggered
        );
        // A fling past half the action width triggers.
        assert_eq!(
            evaluate_swipe11(&config, 80.0, 400.0, 600.0),
            SwipeOutcome11::FullSwipeTriggered
        );
        // Full swipe disabled: never triggers.
        let mut no_full = config;
        no_full.allows_full_swipe = false;
        assert!(matches!(
            evaluate_swipe11(&no_full, 390.0, 400.0, 900.0),
            SwipeOutcome11::Revealed { .. }
        ));
        // Settle: past half the action width opens;
        // a hard closing fling closes.
        assert_eq!(settle_swipe11(&config, 70.0, 400.0, 0.0), SwipeSettle11::Open);
        assert_eq!(
            settle_swipe11(&config, 30.0, 400.0, 0.0),
            SwipeSettle11::Closed
        );
        assert_eq!(
            settle_swipe11(&config, 100.0, 400.0, -600.0),
            SwipeSettle11::Closed
        );
        assert_eq!(
            settle_swipe11(&config, 250.0, 400.0, 0.0),
            SwipeSettle11::Triggered
        );
    }
}
