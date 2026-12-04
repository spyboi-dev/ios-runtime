//! SwiftUI round 10: view-builder conditional
//! flattening, scroll-position anchor preservation,
//! matched-geometry pairing, and drag-gesture
//! translation clamping.
//!
//! Four models that build on the earlier rounds instead
//! of restating them:
//!
//! * View-builder flattening. A `BuilderNode10` tree
//!   mirrors what a SwiftUI `@ViewBuilder` closure
//!   produces: leaves, groups, `if`/`else` conditionals,
//!   `switch` cases, `ForEach` expansions, optionals,
//!   and `EmptyView`. Flattening evaluates the builder
//!   the way the runtime does: only the selected
//!   conditional branch and the selected switch case
//!   contribute, groups and `ForEach` splice their
//!   children in place, and the surviving leaves come
//!   out in declaration order with their structural
//!   paths. The report also counts every construct it
//!   visited, the branches it skipped, and any leaf id
//!   that appears more than once. Round 4 flattened
//!   already-built view-spec trees; this round flattens
//!   the builder constructs that produce such trees,
//!   where branch selection decides what exists at all.
//! * Scroll-position tracking with anchor preservation.
//!   `ScrollTracker10` lays items out along one axis
//!   with spacing and content insets, clamps the offset
//!   to the resting range, and reports which items are
//!   visible and by how much. When the content changes
//!   (items inserted, removed, or resized) or the
//!   viewport resizes, the offset moves so the anchored
//!   item keeps its viewport-relative position: the
//!   anchor is the item under a fixed viewport
//!   fraction, recorded with the fraction of the item
//!   that sits under that point. A removed anchor falls
//!   back to the next surviving item, then the previous
//!   one, then a plain clamp. Round 8 snapped offsets
//!   to targets; this round keeps content stable under
//!   the viewport while the content itself changes.
//! * Matched-geometry pairing. Entries carrying the
//!   same (`namespace`, `id`) pair one source with its
//!   destinations, the way `matchedGeometryEffect`
//!   links two views across a hierarchy change.
//!   Duplicate sources are reported as conflicts (the
//!   first source wins), and unpaired sources and
//!   destinations are listed. Interpolation follows the
//!   SwiftUI property model: position moves the anchor
//!   point from the source's to the destination's, size
//!   grows the frame from the source size to the
//!   destination size, and the anchor (a unit point)
//!   decides which point of the frame the size change
//!   is pinned to. The runtime in `lib.rs` only records
//!   matched pairs; this round pairs and interpolates
//!   them.
//! * Drag-gesture translation clamping. A
//!   `DragTracker10` follows a drag from its start
//!   location: the gesture activates once the
//!   translation reaches the minimum distance (10pt by
//!   default, as in SwiftUI) and stays active after
//!   that, velocity comes from the latest sample pair,
//!   and the reported translation is axis-locked,
//!   clamped to bounds, and rubber-banded past them
//!   with the classic scroll-view resistance curve
//!   instead of stopping dead. Ending the drag
//!   hard-clamps the final translation and predicts
//!   where momentum would carry it: velocity decays
//!   exponentially with a time constant, so the total
//!   predicted travel is `velocity * tau`, reported
//!   both raw and clamped with the bounds it hits.

use coregraphics::{CGPoint, CGRect};
use std::collections::HashMap;

/// Default minimum drag distance before a drag gesture
/// activates, matching SwiftUI's `DragGesture` default.
pub const DRAG_MINIMUM_DISTANCE10: f64 = 10.0;
/// Default rubber-band coefficient: how strongly
/// overshoot past a bound is resisted.
pub const RUBBER_BAND_COEFFICIENT10: f64 = 0.55;
/// Default velocity-decay time constant, in seconds,
/// for predicted-end drag travel.
pub const VELOCITY_DECAY_TAU10: f64 = 0.25;
/// Offsets closer than this count as equal when a
/// scroll change reports whether clamping moved it.
pub const SCROLL_EPSILON10: f64 = 1e-9;

fn finite_nonnegative10(value: f64) -> f64 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

fn clamp_unit10(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn lerp10(from: f64, to: f64, t: f64) -> f64 {
    from + (to - from) * t
}

// ---------------------------------------------------------------------
// 1. View-builder conditional flattening
// ---------------------------------------------------------------------

/// One leaf view a builder can produce: a stable `id`
/// and a `kind` (`"Text"`, `"Button"`, ...).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeafSpec10 {
    pub id: String,
    pub kind: String,
}

impl LeafSpec10 {
    pub fn new10(id: &str, kind: &str) -> Self {
        Self {
            id: id.to_string(),
            kind: kind.to_string(),
        }
    }
}

/// One node of a view-builder tree. `Conditional` is
/// an `if` with an optional `else`; `Switch` keeps one
/// selected case; `ForEach` and `Group` splice their
/// children in place; `Optional` is a builder result
/// that may be absent; `Empty` is `EmptyView`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuilderNode10 {
    Leaf(LeafSpec10),
    Group(Vec<BuilderNode10>),
    Conditional {
        condition: bool,
        then_branch: Box<BuilderNode10>,
        else_branch: Option<Box<BuilderNode10>>,
    },
    Switch {
        selected: usize,
        cases: Vec<BuilderNode10>,
    },
    ForEach(Vec<BuilderNode10>),
    Optional(Option<Box<BuilderNode10>>),
    Empty,
}

impl BuilderNode10 {
    pub fn leaf10(id: &str, kind: &str) -> Self {
        Self::Leaf(LeafSpec10::new10(id, kind))
    }

    pub fn group10(children: Vec<BuilderNode10>) -> Self {
        Self::Group(children)
    }

    /// An `if`/`else`: exactly one branch contributes.
    pub fn if_else10(condition: bool, then_branch: BuilderNode10, else_branch: BuilderNode10) -> Self {
        Self::Conditional {
            condition,
            then_branch: Box::new(then_branch),
            else_branch: Some(Box::new(else_branch)),
        }
    }

    /// An `if` without an `else`: a false condition
    /// contributes nothing.
    pub fn if_only10(condition: bool, then_branch: BuilderNode10) -> Self {
        Self::Conditional {
            condition,
            then_branch: Box::new(then_branch),
            else_branch: None,
        }
    }

    pub fn switch10(selected: usize, cases: Vec<BuilderNode10>) -> Self {
        Self::Switch { selected, cases }
    }

    pub fn for_each10(items: Vec<BuilderNode10>) -> Self {
        Self::ForEach(items)
    }

    pub fn optional10(value: Option<BuilderNode10>) -> Self {
        Self::Optional(value.map(Box::new))
    }

    pub fn some10(node: BuilderNode10) -> Self {
        Self::Optional(Some(Box::new(node)))
    }

    pub fn none10() -> Self {
        Self::Optional(None)
    }

    pub fn empty10() -> Self {
        Self::Empty
    }

    /// How many leaves this node contributes.
    pub fn leaf_count10(&self) -> usize {
        count_leaves10(self)
    }
}

/// One leaf that survived flattening, in declaration
/// order. `path` is the structural builder path
/// (`root/0/then/1` style) and `depth` its nesting
/// depth below the root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlatLeaf10 {
    pub id: String,
    pub kind: String,
    pub index: usize,
    pub path: String,
    pub depth: usize,
}

/// The result of flattening a builder tree: the
/// surviving leaves in order, plus a census of the
/// constructs evaluation visited.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BuilderReport10 {
    pub leaves: Vec<FlatLeaf10>,
    pub group_count: usize,
    pub conditional_count: usize,
    pub switch_count: usize,
    pub foreach_count: usize,
    pub optional_count: usize,
    pub empty_count: usize,
    /// Branches evaluation did not take: the untaken
    /// side of each conditional, every unselected
    /// switch case, and each absent optional.
    pub skipped_branch_count: usize,
    /// Deepest nesting level evaluation reached.
    pub max_depth: usize,
    /// Leaf ids that appear more than once, in the
    /// order their second occurrence was seen.
    pub duplicate_ids: Vec<String>,
}

impl BuilderReport10 {
    pub fn leaf_count10(&self) -> usize {
        self.leaves.len()
    }

    pub fn is_empty10(&self) -> bool {
        self.leaves.is_empty()
    }

    /// Surviving leaf ids in declaration order.
    pub fn ids10(&self) -> Vec<&str> {
        self.leaves.iter().map(|leaf| leaf.id.as_str()).collect()
    }

    /// Surviving leaf kinds in declaration order.
    pub fn kinds10(&self) -> Vec<&str> {
        self.leaves.iter().map(|leaf| leaf.kind.as_str()).collect()
    }

    pub fn leaf10(&self, id: &str) -> Option<&FlatLeaf10> {
        self.leaves.iter().find(|leaf| leaf.id == id)
    }

    pub fn contains10(&self, id: &str) -> bool {
        self.leaf10(id).is_some()
    }

    pub fn has_duplicates10(&self) -> bool {
        !self.duplicate_ids.is_empty()
    }
}

/// How many leaves `node` contributes, without
/// building paths: only selected branches count.
pub fn count_leaves10(node: &BuilderNode10) -> usize {
    match node {
        BuilderNode10::Leaf(_) => 1,
        BuilderNode10::Group(children) | BuilderNode10::ForEach(children) => {
            children.iter().map(count_leaves10).sum()
        }
        BuilderNode10::Conditional {
            condition,
            then_branch,
            else_branch,
        } => {
            if *condition {
                count_leaves10(then_branch)
            } else {
                else_branch.as_deref().map(count_leaves10).unwrap_or(0)
            }
        }
        BuilderNode10::Switch { selected, cases } => cases
            .get(*selected)
            .map(count_leaves10)
            .unwrap_or(0),
        BuilderNode10::Optional(value) => value.as_deref().map(count_leaves10).unwrap_or(0),
        BuilderNode10::Empty => 0,
    }
}

fn flatten_node10(
    node: &BuilderNode10,
    path: &str,
    depth: usize,
    report: &mut BuilderReport10,
    seen: &mut HashMap<String, usize>,
) {
    report.max_depth = report.max_depth.max(depth);
    match node {
        BuilderNode10::Leaf(spec) => {
            let index = report.leaves.len();
            let count = seen.entry(spec.id.clone()).or_default();
            *count += 1;
            if *count == 2 {
                report.duplicate_ids.push(spec.id.clone());
            }
            report.leaves.push(FlatLeaf10 {
                id: spec.id.clone(),
                kind: spec.kind.clone(),
                index,
                path: path.to_string(),
                depth,
            });
        }
        BuilderNode10::Group(children) => {
            report.group_count += 1;
            for (index, child) in children.iter().enumerate() {
                flatten_node10(child, &format!("{path}/{index}"), depth + 1, report, seen);
            }
        }
        BuilderNode10::ForEach(items) => {
            report.foreach_count += 1;
            for (index, item) in items.iter().enumerate() {
                flatten_node10(item, &format!("{path}/{index}"), depth + 1, report, seen);
            }
        }
        BuilderNode10::Conditional {
            condition,
            then_branch,
            else_branch,
        } => {
            report.conditional_count += 1;
            if *condition {
                if else_branch.is_some() {
                    report.skipped_branch_count += 1;
                }
                flatten_node10(then_branch, &format!("{path}/then"), depth + 1, report, seen);
            } else {
                report.skipped_branch_count += 1;
                if let Some(else_branch) = else_branch {
                    flatten_node10(else_branch, &format!("{path}/else"), depth + 1, report, seen);
                }
            }
        }
        BuilderNode10::Switch { selected, cases } => {
            report.switch_count += 1;
            match cases.get(*selected) {
                Some(case) => {
                    report.skipped_branch_count += cases.len() - 1;
                    flatten_node10(
                        case,
                        &format!("{path}/case[{selected}]"),
                        depth + 1,
                        report,
                        seen,
                    );
                }
                None => {
                    report.skipped_branch_count += cases.len();
                }
            }
        }
        BuilderNode10::Optional(value) => {
            report.optional_count += 1;
            match value {
                Some(inner) => {
                    flatten_node10(inner, &format!("{path}/some"), depth + 1, report, seen);
                }
                None => {
                    report.skipped_branch_count += 1;
                }
            }
        }
        BuilderNode10::Empty => {
            report.empty_count += 1;
        }
    }
}

/// Flatten one builder tree into its surviving leaves,
/// in declaration order.
pub fn flatten_builder10(root: &BuilderNode10) -> BuilderReport10 {
    let mut report = BuilderReport10::default();
    let mut seen: HashMap<String, usize> = HashMap::new();
    flatten_node10(root, "root", 0, &mut report, &mut seen);
    report
}

/// Flatten a forest of builder trees as one report:
/// leaves keep forest order and paths are rooted at
/// `root/<tree index>`.
pub fn flatten_builders10(roots: &[BuilderNode10]) -> BuilderReport10 {
    let mut report = BuilderReport10::default();
    let mut seen: HashMap<String, usize> = HashMap::new();
    for (index, root) in roots.iter().enumerate() {
        flatten_node10(root, &format!("root/{index}"), 1, &mut report, &mut seen);
    }
    report
}

// ---------------------------------------------------------------------
// 2. Scroll-position tracking with anchor preservation
// ---------------------------------------------------------------------

/// One scrollable item: an id and its extent along
/// the scroll axis. Non-finite or negative lengths
/// sanitize to zero.
#[derive(Debug, Clone, PartialEq)]
pub struct ScrollItem10 {
    pub id: String,
    pub length: f64,
}

impl ScrollItem10 {
    pub fn new10(id: &str, length: f64) -> Self {
        Self {
            id: id.to_string(),
            length: finite_nonnegative10(length),
        }
    }
}

/// Where one item sits in content coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemLayout10 {
    pub id: String,
    pub index: usize,
    pub start: f64,
    pub length: f64,
    pub end: f64,
}

/// Lay items out from zero with `spacing` between
/// consecutive items (no trailing spacing).
pub fn layout_scroll_items10(items: &[ScrollItem10], spacing: f64) -> Vec<ItemLayout10> {
    let spacing = finite_nonnegative10(spacing);
    let mut layouts = Vec::with_capacity(items.len());
    let mut cursor = 0.0;
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            cursor += spacing;
        }
        let length = finite_nonnegative10(item.length);
        layouts.push(ItemLayout10 {
            id: item.id.clone(),
            index,
            start: cursor,
            length,
            end: cursor + length,
        });
        cursor += length;
    }
    layouts
}

/// Total content extent: the last item's end, or
/// zero for no items.
pub fn scroll_content_length10(items: &[ScrollItem10], spacing: f64) -> f64 {
    layout_scroll_items10(items, spacing)
        .last()
        .map(|layout| layout.end)
        .unwrap_or(0.0)
}

/// The item anchoring a scroll position: the item
/// under the point `offset + viewport_fraction *
/// viewport`, the fraction of that item the point
/// sits at, and the anchored point's distance below
/// the viewport's leading edge. When the point falls
/// in a spacing gap, the anchor is the next item at
/// fraction zero, so its start keeps its place.
#[derive(Debug, Clone, PartialEq)]
pub struct ScrollAnchor10 {
    pub item_id: String,
    pub item_index: usize,
    pub fraction: f64,
    pub viewport_fraction: f64,
    pub viewport_position: f64,
}

/// How a content change resolved its anchor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnchorFallback10 {
    /// The anchor item survived; its anchored point
    /// kept its viewport position.
    Preserved,
    /// The anchor item was removed; the next
    /// surviving item kept its start's position.
    NextSurviving,
    /// The anchor and everything after it were
    /// removed; the previous surviving item kept its
    /// start's position.
    PreviousSurviving,
    /// No item survived to anchor to; the old offset
    /// was clamped into the new range.
    OffsetClamped,
    /// There were no items to anchor to.
    NoItems,
}

/// What a content or viewport change did to the
/// scroll offset.
#[derive(Debug, Clone, PartialEq)]
pub struct ScrollChangeReport10 {
    pub old_offset: f64,
    pub new_offset: f64,
    pub offset_delta: f64,
    /// The item the new offset anchors to, when one
    /// survived.
    pub anchor_id: Option<String>,
    pub fallback: AnchorFallback10,
    /// True when the resting range cut the anchored
    /// offset short.
    pub clamped: bool,
    pub old_content_length: f64,
    pub new_content_length: f64,
}

/// One item's intersection with the viewport window,
/// in content coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct VisibleItem10 {
    pub id: String,
    pub index: usize,
    pub visible_start: f64,
    pub visible_end: f64,
    pub visible_length: f64,
    /// Visible share of the item: 0 to 1. A
    /// zero-length item inside the window counts as
    /// fully visible.
    pub fraction_visible: f64,
}

/// A one-axis scroll position over laid-out items,
/// with anchor preservation across content and
/// viewport changes. The resting range runs from
/// `-inset_before` to `content + inset_after -
/// viewport`, never inverted.
#[derive(Debug, Clone, PartialEq)]
pub struct ScrollTracker10 {
    pub viewport_length: f64,
    pub items: Vec<ScrollItem10>,
    pub spacing: f64,
    pub inset_before: f64,
    pub inset_after: f64,
    pub offset: f64,
    /// Where in the viewport the anchor point sits:
    /// 0 is the leading edge, 1 the trailing edge.
    pub anchor_viewport_fraction: f64,
}

impl ScrollTracker10 {
    pub fn new10(viewport_length: f64, items: Vec<ScrollItem10>) -> Self {
        let mut tracker = Self {
            viewport_length: finite_nonnegative10(viewport_length),
            items,
            spacing: 0.0,
            inset_before: 0.0,
            inset_after: 0.0,
            offset: 0.0,
            anchor_viewport_fraction: 0.0,
        };
        tracker.offset = tracker.min_offset10();
        tracker
    }

    pub fn with_spacing10(mut self, spacing: f64) -> Self {
        self.spacing = finite_nonnegative10(spacing);
        self.offset = self.clamp_offset10(self.offset);
        self
    }

    pub fn with_insets10(mut self, before: f64, after: f64) -> Self {
        // A tracker still resting at its old minimum
        // rests at the new minimum; any other offset
        // is preserved, clamped.
        let resting = self.offset == self.min_offset10();
        self.inset_before = finite_nonnegative10(before);
        self.inset_after = finite_nonnegative10(after);
        self.offset = if resting {
            self.min_offset10()
        } else {
            self.clamp_offset10(self.offset)
        };
        self
    }

    pub fn with_anchor_fraction10(mut self, fraction: f64) -> Self {
        self.anchor_viewport_fraction = clamp_unit10(fraction);
        self
    }

    pub fn layout10(&self) -> Vec<ItemLayout10> {
        layout_scroll_items10(&self.items, self.spacing)
    }

    pub fn content_length10(&self) -> f64 {
        scroll_content_length10(&self.items, self.spacing)
    }

    pub fn min_offset10(&self) -> f64 {
        -self.inset_before
    }

    pub fn max_offset10(&self) -> f64 {
        (self.content_length10() + self.inset_after - self.viewport_length).max(self.min_offset10())
    }

    /// Clamp `offset` into the resting range. A
    /// non-finite offset lands on the minimum.
    pub fn clamp_offset10(&self, offset: f64) -> f64 {
        if !offset.is_finite() {
            return self.min_offset10();
        }
        offset.clamp(self.min_offset10(), self.max_offset10())
    }

    /// Set the offset, clamped; returns the resting
    /// offset.
    pub fn set_offset10(&mut self, offset: f64) -> f64 {
        self.offset = self.clamp_offset10(offset);
        self.offset
    }

    pub fn scroll_by10(&mut self, delta: f64) -> f64 {
        let delta = if delta.is_finite() { delta } else { 0.0 };
        self.set_offset10(self.offset + delta)
    }

    /// The first item with `id`, laid out.
    pub fn item_layout10(&self, id: &str) -> Option<ItemLayout10> {
        self.layout10().into_iter().find(|layout| layout.id == id)
    }

    /// The resting offset that puts `item_fraction`
    /// of item `id` at `viewport_fraction` of the
    /// viewport, clamped; `None` for an unknown id.
    pub fn offset_for_item10(
        &self,
        id: &str,
        item_fraction: f64,
        viewport_fraction: f64,
    ) -> Option<f64> {
        let layout = self.item_layout10(id)?;
        let target = layout.start + clamp_unit10(item_fraction) * layout.length
            - clamp_unit10(viewport_fraction) * self.viewport_length;
        Some(self.clamp_offset10(target))
    }

    /// Scroll so item `id` sits as `offset_for_item10`
    /// describes; returns the resting offset, or
    /// `None` (offset unchanged) for an unknown id.
    pub fn scroll_to_item10(
        &mut self,
        id: &str,
        item_fraction: f64,
        viewport_fraction: f64,
    ) -> Option<f64> {
        let target = self.offset_for_item10(id, item_fraction, viewport_fraction)?;
        self.offset = target;
        Some(target)
    }

    /// The anchor at the current offset.
    pub fn anchor10(&self) -> Option<ScrollAnchor10> {
        self.anchor_at10(self.offset, self.anchor_viewport_fraction)
    }

    /// The anchor an offset would have: the first
    /// item whose end passes the anchor point, or the
    /// last item at fraction 1 when the point lies
    /// past every item.
    pub fn anchor_at10(&self, offset: f64, viewport_fraction: f64) -> Option<ScrollAnchor10> {
        let layouts = self.layout10();
        if layouts.is_empty() {
            return None;
        }
        let viewport_fraction = clamp_unit10(viewport_fraction);
        let offset = if offset.is_finite() { offset } else { 0.0 };
        let point = offset + viewport_fraction * self.viewport_length;
        let layout = layouts
            .iter()
            .find(|layout| layout.end > point)
            .unwrap_or_else(|| layouts.last().unwrap());
        let fraction = if layout.length > 0.0 {
            ((point - layout.start) / layout.length).clamp(0.0, 1.0)
        } else {
            0.0
        };
        Some(ScrollAnchor10 {
            item_id: layout.id.clone(),
            item_index: layout.index,
            fraction,
            viewport_fraction,
            viewport_position: layout.start + fraction * layout.length - offset,
        })
    }

    /// The content window the viewport shows.
    pub fn visible_range10(&self) -> (f64, f64) {
        (self.offset, self.offset + self.viewport_length)
    }

    /// Every item intersecting the viewport window,
    /// in order, with its visible share.
    pub fn visible_items10(&self) -> Vec<VisibleItem10> {
        let (window_start, window_end) = self.visible_range10();
        self.layout10()
            .into_iter()
            .filter_map(|layout| {
                let visible = if layout.length > 0.0 {
                    layout.end > window_start && layout.start < window_end
                } else {
                    layout.start >= window_start && layout.start < window_end
                };
                if !visible {
                    return None;
                }
                let visible_start = layout.start.max(window_start);
                let visible_end = layout.end.min(window_end);
                let visible_length = (visible_end - visible_start).max(0.0);
                let fraction_visible = if layout.length > 0.0 {
                    visible_length / layout.length
                } else {
                    1.0
                };
                Some(VisibleItem10 {
                    id: layout.id,
                    index: layout.index,
                    visible_start,
                    visible_end,
                    visible_length,
                    fraction_visible,
                })
            })
            .collect()
    }

    /// Replace the items, moving the offset so the
    /// anchored item keeps its viewport position.
    /// Items are matched by id (first match wins).
    pub fn apply_items10(&mut self, new_items: Vec<ScrollItem10>) -> ScrollChangeReport10 {
        let old_offset = self.offset;
        let old_content_length = self.content_length10();
        let old_layouts = self.layout10();
        let anchor = self.anchor10();
        let new_layouts = layout_scroll_items10(&new_items, self.spacing);
        let new_content_length = new_layouts.last().map(|layout| layout.end).unwrap_or(0.0);
        let new_by_id: HashMap<&str, &ItemLayout10> = new_layouts
            .iter()
            .fold(HashMap::new(), |mut map, layout| {
                map.entry(layout.id.as_str()).or_insert(layout);
                map
            });

        let (target, anchor_id, fallback) = match &anchor {
            None => {
                let fallback = if new_layouts.is_empty() {
                    AnchorFallback10::NoItems
                } else {
                    AnchorFallback10::OffsetClamped
                };
                (old_offset, None, fallback)
            }
            Some(anchor) => {
                if let Some(layout) = new_by_id.get(anchor.item_id.as_str()) {
                    let target =
                        layout.start + anchor.fraction * layout.length - anchor.viewport_position;
                    (
                        target,
                        Some(anchor.item_id.clone()),
                        AnchorFallback10::Preserved,
                    )
                } else if let Some((old_layout, new_layout)) = old_layouts
                    .iter()
                    .skip(anchor.item_index + 1)
                    .find_map(|old| new_by_id.get(old.id.as_str()).map(|new| (old, *new)))
                {
                    let target = new_layout.start - (old_layout.start - old_offset);
                    (
                        target,
                        Some(new_layout.id.clone()),
                        AnchorFallback10::NextSurviving,
                    )
                } else if let Some((old_layout, new_layout)) = old_layouts
                    .iter()
                    .take(anchor.item_index)
                    .rev()
                    .find_map(|old| new_by_id.get(old.id.as_str()).map(|new| (old, *new)))
                {
                    let target = new_layout.start - (old_layout.start - old_offset);
                    (
                        target,
                        Some(new_layout.id.clone()),
                        AnchorFallback10::PreviousSurviving,
                    )
                } else {
                    (old_offset, None, AnchorFallback10::OffsetClamped)
                }
            }
        };

        self.items = new_items;
        let new_offset = self.clamp_offset10(target);
        self.offset = new_offset;
        ScrollChangeReport10 {
            old_offset,
            new_offset,
            offset_delta: new_offset - old_offset,
            anchor_id,
            fallback,
            clamped: (new_offset - target).abs() > SCROLL_EPSILON10,
            old_content_length,
            new_content_length,
        }
    }

    /// Insert items at `index` (clamped to the item
    /// count), preserving the anchor.
    pub fn insert_items10(
        &mut self,
        index: usize,
        inserted: Vec<ScrollItem10>,
    ) -> ScrollChangeReport10 {
        let mut items = self.items.clone();
        let at = index.min(items.len());
        items.splice(at..at, inserted);
        self.apply_items10(items)
    }

    /// Remove the first item with `id`, preserving
    /// the anchor; `None` for an unknown id.
    pub fn remove_item10(&mut self, id: &str) -> Option<ScrollChangeReport10> {
        let index = self.items.iter().position(|item| item.id == id)?;
        let mut items = self.items.clone();
        items.remove(index);
        Some(self.apply_items10(items))
    }

    /// Change the first item with `id` to
    /// `new_length`, preserving the anchor; `None`
    /// for an unknown id.
    pub fn resize_item10(
        &mut self,
        id: &str,
        new_length: f64,
    ) -> Option<ScrollChangeReport10> {
        let index = self.items.iter().position(|item| item.id == id)?;
        let mut items = self.items.clone();
        items[index].length = finite_nonnegative10(new_length);
        Some(self.apply_items10(items))
    }

    /// Resize the viewport, keeping the anchored
    /// point at the same viewport fraction.
    pub fn resize_viewport10(&mut self, new_viewport_length: f64) -> ScrollChangeReport10 {
        let old_offset = self.offset;
        let content_length = self.content_length10();
        let anchor = self.anchor10();
        self.viewport_length = finite_nonnegative10(new_viewport_length);
        let (target, anchor_id, fallback) = match &anchor {
            Some(anchor) => {
                let layout = self
                    .item_layout10(&anchor.item_id)
                    .expect("anchor item is in the layout");
                let target = layout.start + anchor.fraction * layout.length
                    - anchor.viewport_fraction * self.viewport_length;
                (
                    target,
                    Some(anchor.item_id.clone()),
                    AnchorFallback10::Preserved,
                )
            }
            None => (old_offset, None, AnchorFallback10::NoItems),
        };
        let new_offset = self.clamp_offset10(target);
        self.offset = new_offset;
        ScrollChangeReport10 {
            old_offset,
            new_offset,
            offset_delta: new_offset - old_offset,
            anchor_id,
            fallback,
            clamped: (new_offset - target).abs() > SCROLL_EPSILON10,
            old_content_length: content_length,
            new_content_length: content_length,
        }
    }
}

// ---------------------------------------------------------------------
// 3. Matched-geometry pairing
// ---------------------------------------------------------------------

/// A unit point inside a frame: 0 is the leading/top
/// edge, 1 the trailing/bottom edge. Coordinates
/// clamp to `0..=1` when used; a non-finite
/// coordinate counts as the center, 0.5.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnchorPoint10 {
    pub x: f64,
    pub y: f64,
}

impl AnchorPoint10 {
    pub fn new10(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn center10() -> Self {
        Self::new10(0.5, 0.5)
    }

    pub fn top_leading10() -> Self {
        Self::new10(0.0, 0.0)
    }

    pub fn bottom_trailing10() -> Self {
        Self::new10(1.0, 1.0)
    }

    fn clamped10(&self) -> (f64, f64) {
        fn axis10(value: f64) -> f64 {
            if value.is_finite() {
                value.clamp(0.0, 1.0)
            } else {
                0.5
            }
        }
        (axis10(self.x), axis10(self.y))
    }
}

/// Which geometry properties a matched view
/// interpolates, mirroring SwiftUI's
/// `MatchedGeometryProperties`: position moves the
/// anchor point, size grows the frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatchedProperties10 {
    pub position: bool,
    pub size: bool,
}

impl MatchedProperties10 {
    /// Position and size: the whole frame.
    pub fn frame10() -> Self {
        Self {
            position: true,
            size: true,
        }
    }

    pub fn position_only10() -> Self {
        Self {
            position: true,
            size: false,
        }
    }

    pub fn size_only10() -> Self {
        Self {
            position: false,
            size: true,
        }
    }

    /// Neither: the destination frame throughout.
    pub fn none10() -> Self {
        Self {
            position: false,
            size: false,
        }
    }
}

/// One view's matched-geometry declaration: its
/// (`namespace`, `id`) key, its frame, and whether
/// it is the source whose geometry the destinations
/// adopt. Interpolation uses each destination's own
/// `properties` and `anchor`.
#[derive(Debug, Clone, PartialEq)]
pub struct GeometryEntry10 {
    pub id: String,
    pub namespace: String,
    pub frame: CGRect,
    pub is_source: bool,
    pub properties: MatchedProperties10,
    pub anchor: AnchorPoint10,
}

impl GeometryEntry10 {
    pub fn source10(id: &str, namespace: &str, frame: CGRect) -> Self {
        Self {
            id: id.to_string(),
            namespace: namespace.to_string(),
            frame,
            is_source: true,
            properties: MatchedProperties10::frame10(),
            anchor: AnchorPoint10::center10(),
        }
    }

    pub fn destination10(id: &str, namespace: &str, frame: CGRect) -> Self {
        Self {
            is_source: false,
            ..Self::source10(id, namespace, frame)
        }
    }

    pub fn with_properties10(mut self, properties: MatchedProperties10) -> Self {
        self.properties = properties;
        self
    }

    pub fn with_anchor10(mut self, anchor: AnchorPoint10) -> Self {
        self.anchor = anchor;
        self
    }
}

/// One source paired with its destinations, in input
/// order.
#[derive(Debug, Clone, PartialEq)]
pub struct MatchedPair10 {
    pub id: String,
    pub namespace: String,
    pub source: GeometryEntry10,
    pub destinations: Vec<GeometryEntry10>,
}

impl MatchedPair10 {
    pub fn destination_count10(&self) -> usize {
        self.destinations.len()
    }

    /// The interpolated frame of destination `index`
    /// at `progress` (clamped to `0..=1`): the source
    /// frame at 0, the destination's own frame at 1.
    pub fn frame_for_destination10(&self, index: usize, progress: f64) -> Option<CGRect> {
        let destination = self.destinations.get(index)?;
        Some(interpolate_matched_frame10(
            self.source.frame,
            destination.frame,
            progress,
            destination.properties,
            destination.anchor,
        ))
    }

    /// The first destination's interpolated frame.
    pub fn frame_at10(&self, progress: f64) -> Option<CGRect> {
        self.frame_for_destination10(0, progress)
    }

    /// Every destination's interpolated frame, in
    /// destination order.
    pub fn frames_at10(&self, progress: f64) -> Vec<CGRect> {
        self.destinations
            .iter()
            .map(|destination| {
                interpolate_matched_frame10(
                    self.source.frame,
                    destination.frame,
                    progress,
                    destination.properties,
                    destination.anchor,
                )
            })
            .collect()
    }
}

/// A key declared by more than one source. Pairing
/// keeps the first source and reports the rest here
/// and as unpaired sources.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeometryConflict10 {
    pub id: String,
    pub namespace: String,
    pub source_count: usize,
    pub destination_count: usize,
}

/// The result of pairing matched-geometry entries:
/// pairs in first-seen key order, unpaired entries
/// in input order, and duplicate-source conflicts.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MatchedReport10 {
    pub pairs: Vec<MatchedPair10>,
    pub unpaired_sources: Vec<GeometryEntry10>,
    pub unpaired_destinations: Vec<GeometryEntry10>,
    pub conflicts: Vec<GeometryConflict10>,
}

impl MatchedReport10 {
    pub fn pair_count10(&self) -> usize {
        self.pairs.len()
    }

    pub fn pair_for10(&self, namespace: &str, id: &str) -> Option<&MatchedPair10> {
        self.pairs
            .iter()
            .find(|pair| pair.namespace == namespace && pair.id == id)
    }

    /// True when every entry paired and no key had a
    /// duplicate source.
    pub fn is_fully_paired10(&self) -> bool {
        self.unpaired_sources.is_empty()
            && self.unpaired_destinations.is_empty()
            && self.conflicts.is_empty()
    }
}

/// Pair entries by (`namespace`, `id`): one source
/// with one or more destinations forms a pair. A
/// source with no destination and a destination with
/// no source are unpaired; extra sources for one key
/// are a conflict, with the first source winning.
pub fn pair_matched_geometry10(entries: &[GeometryEntry10]) -> MatchedReport10 {
    let mut key_order: Vec<(String, String)> = Vec::new();
    let mut groups: HashMap<(String, String), Vec<&GeometryEntry10>> = HashMap::new();
    for entry in entries {
        let key = (entry.namespace.clone(), entry.id.clone());
        if !groups.contains_key(&key) {
            key_order.push(key.clone());
        }
        groups.entry(key).or_default().push(entry);
    }

    let mut report = MatchedReport10::default();
    for key in &key_order {
        let group = &groups[key];
        let sources: Vec<&GeometryEntry10> =
            group.iter().copied().filter(|entry| entry.is_source).collect();
        let destinations: Vec<&GeometryEntry10> =
            group.iter().copied().filter(|entry| !entry.is_source).collect();
        if sources.len() > 1 {
            report.conflicts.push(GeometryConflict10 {
                namespace: key.0.clone(),
                id: key.1.clone(),
                source_count: sources.len(),
                destination_count: destinations.len(),
            });
        }
        match sources.first() {
            Some(source) if !destinations.is_empty() => {
                report.pairs.push(MatchedPair10 {
                    namespace: key.0.clone(),
                    id: key.1.clone(),
                    source: (*source).clone(),
                    destinations: destinations.iter().map(|entry| (*entry).clone()).collect(),
                });
                report
                    .unpaired_sources
                    .extend(sources.iter().skip(1).map(|entry| (*entry).clone()));
            }
            _ => {
                report
                    .unpaired_sources
                    .extend(sources.iter().map(|entry| (*entry).clone()));
                report
                    .unpaired_destinations
                    .extend(destinations.iter().map(|entry| (*entry).clone()));
            }
        }
    }
    report
}

fn sanitize_frame10(frame: CGRect) -> (f64, f64, f64, f64) {
    fn component10(value: f32) -> f64 {
        if value.is_finite() {
            value as f64
        } else {
            0.0
        }
    }
    (
        component10(frame.origin.x),
        component10(frame.origin.y),
        component10(frame.size.width).max(0.0),
        component10(frame.size.height).max(0.0),
    )
}

/// Interpolate a matched frame at `progress`
/// (clamped to `0..=1`; non-finite counts as 0).
/// With position enabled the anchor point travels
/// from the source's to the destination's; with size
/// enabled the size grows from the source's to the
/// destination's; disabled properties keep the
/// destination's values. The origin is then the
/// interpolated anchor point minus the anchor's
/// share of the interpolated size, so at progress 0
/// with both properties enabled the result is the
/// source frame and at 1 the destination frame.
/// Non-finite frame components count as 0 and
/// negative sizes as 0.
pub fn interpolate_matched_frame10(
    source: CGRect,
    destination: CGRect,
    progress: f64,
    properties: MatchedProperties10,
    anchor: AnchorPoint10,
) -> CGRect {
    let t = clamp_unit10(progress);
    let (ax, ay) = anchor.clamped10();
    let (sx, sy, sw, sh) = sanitize_frame10(source);
    let (dx, dy, dw, dh) = sanitize_frame10(destination);
    let source_anchor = (sx + ax * sw, sy + ay * sh);
    let destination_anchor = (dx + ax * dw, dy + ay * dh);
    let anchor_point = if properties.position {
        (
            lerp10(source_anchor.0, destination_anchor.0, t),
            lerp10(source_anchor.1, destination_anchor.1, t),
        )
    } else {
        destination_anchor
    };
    let size = if properties.size {
        (lerp10(sw, dw, t), lerp10(sh, dh, t))
    } else {
        (dw, dh)
    };
    CGRect::new(
        (anchor_point.0 - ax * size.0) as f32,
        (anchor_point.1 - ay * size.1) as f32,
        size.0 as f32,
        size.1 as f32,
    )
}

/// One destination's interpolated frame at a sampled
/// progress.
#[derive(Debug, Clone, PartialEq)]
pub struct MatchedSample10 {
    pub namespace: String,
    pub id: String,
    pub destination_index: usize,
    pub frame: CGRect,
}

/// Sample every pair in a report at one progress:
/// one sample per destination, in pair order.
pub fn interpolated_frames10(report: &MatchedReport10, progress: f64) -> Vec<MatchedSample10> {
    let mut samples = Vec::new();
    for pair in &report.pairs {
        for (destination_index, frame) in pair.frames_at10(progress).into_iter().enumerate() {
            samples.push(MatchedSample10 {
                namespace: pair.namespace.clone(),
                id: pair.id.clone(),
                destination_index,
                frame,
            });
        }
    }
    samples
}

// ---------------------------------------------------------------------
// 4. Drag-gesture translation clamping
// ---------------------------------------------------------------------

/// A 2D vector in points: a location, a translation,
/// or a velocity, depending on context.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point10 {
    pub x: f64,
    pub y: f64,
}

impl Point10 {
    pub fn new10(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn zero10() -> Self {
        Self::new10(0.0, 0.0)
    }

    pub fn add10(&self, other: Point10) -> Point10 {
        Point10::new10(self.x + other.x, self.y + other.y)
    }

    pub fn sub10(&self, other: Point10) -> Point10 {
        Point10::new10(self.x - other.x, self.y - other.y)
    }

    pub fn scale10(&self, factor: f64) -> Point10 {
        Point10::new10(self.x * factor, self.y * factor)
    }

    pub fn length10(&self) -> f64 {
        (self.x * self.x + self.y * self.y).sqrt()
    }

    pub fn from_cgpoint10(point: CGPoint) -> Self {
        Self::new10(point.x as f64, point.y as f64)
    }

    pub fn to_cgpoint10(&self) -> CGPoint {
        CGPoint::new(self.x as f32, self.y as f32)
    }

    fn sanitized10(&self) -> Point10 {
        fn axis10(value: f64) -> f64 {
            if value.is_finite() {
                value
            } else {
                0.0
            }
        }
        Point10::new10(axis10(self.x), axis10(self.y))
    }
}

/// Which axes a drag moves along.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragAxis10 {
    Both,
    Horizontal,
    Vertical,
}

/// Zero the component `axis` locks out.
pub fn axis_locked10(point: Point10, axis: DragAxis10) -> Point10 {
    match axis {
        DragAxis10::Both => point,
        DragAxis10::Horizontal => Point10::new10(point.x, 0.0),
        DragAxis10::Vertical => Point10::new10(0.0, point.y),
    }
}

/// Translation bounds, per axis. A non-finite bound
/// is unbounded on that side; an inverted axis
/// (minimum above maximum) locks to its midpoint.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DragBounds10 {
    pub min_x: f64,
    pub max_x: f64,
    pub min_y: f64,
    pub max_y: f64,
}

impl DragBounds10 {
    pub fn new10(min_x: f64, max_x: f64, min_y: f64, max_y: f64) -> Self {
        Self {
            min_x,
            max_x,
            min_y,
            max_y,
        }
    }

    pub fn unbounded10() -> Self {
        Self::new10(
            f64::NEG_INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::INFINITY,
        )
    }

    /// The translations that keep `view` inside
    /// `container`: the view may move until its edges
    /// meet the container's. An axis where the view is
    /// larger than the container locks to the
    /// midpoint translation.
    pub fn from_container10(view: CGRect, container: CGRect) -> Self {
        let (vx, vy, vw, vh) = sanitize_frame10(view);
        let (cx, cy, cw, ch) = sanitize_frame10(container);
        Self::new10(
            cx - vx,
            cx + cw - (vx + vw),
            cy - vy,
            cy + ch - (vy + vh),
        )
    }

    fn clamp_axis10(value: f64, min: f64, max: f64) -> f64 {
        let value = if value.is_finite() { value } else { 0.0 };
        let min = if min.is_nan() { f64::NEG_INFINITY } else { min };
        let max = if max.is_nan() { f64::INFINITY } else { max };
        if min > max {
            (min + max) / 2.0
        } else {
            value.clamp(min, max)
        }
    }

    pub fn clamp10(&self, point: Point10) -> Point10 {
        Point10::new10(
            Self::clamp_axis10(point.x, self.min_x, self.max_x),
            Self::clamp_axis10(point.y, self.min_y, self.max_y),
        )
    }

    pub fn contains10(&self, point: Point10) -> bool {
        self.clamp10(point) == point.sanitized10()
    }

    /// How far past the bounds each component sits:
    /// negative below the minimum, positive above the
    /// maximum, zero inside.
    pub fn overshoot10(&self, point: Point10) -> Point10 {
        fn axis10(value: f64, min: f64, max: f64) -> f64 {
            let clamped = DragBounds10::clamp_axis10(value, min, max);
            let value = if value.is_finite() { value } else { 0.0 };
            value - clamped
        }
        Point10::new10(
            axis10(point.x, self.min_x, self.max_x),
            axis10(point.y, self.min_y, self.max_y),
        )
    }
}

/// Hard-clamp a translation into `bounds`.
pub fn clamp_translation10(translation: Point10, bounds: &DragBounds10) -> Point10 {
    bounds.clamp10(translation)
}

/// The scroll-view rubber-band curve: an overshoot
/// of `overshoot` points past a bound, resisted over
/// a `dimension`-point span with `coefficient`
/// strength, returns
/// `dimension * (1 - 1 / (overshoot * coefficient /
/// dimension + 1))`. The result grows with diminishing
/// returns and never reaches `dimension`. A
/// non-positive overshoot returns 0; a non-finite
/// overshoot returns the asymptote, `dimension`; a
/// non-positive or non-finite dimension falls back to
/// linear resistance, `overshoot * coefficient`; the
/// coefficient clamps to `0..=1` and a non-finite one
/// counts as `RUBBER_BAND_COEFFICIENT10`.
pub fn rubber_band10(overshoot: f64, dimension: f64, coefficient: f64) -> f64 {
    let coefficient = if coefficient.is_finite() {
        coefficient.clamp(0.0, 1.0)
    } else {
        RUBBER_BAND_COEFFICIENT10
    };
    if overshoot.is_nan() || overshoot <= 0.0 {
        return 0.0;
    }
    if !dimension.is_finite() || dimension <= 0.0 {
        return if overshoot.is_finite() {
            overshoot * coefficient
        } else {
            0.0
        };
    }
    if !overshoot.is_finite() {
        return dimension;
    }
    dimension * (1.0 - 1.0 / (overshoot * coefficient / dimension + 1.0))
}

/// Clamp a translation with rubber-banding: inside
/// the bounds it passes through, past them only the
/// banded share of the overshoot survives.
/// `dimension` is the resistance span per axis.
pub fn apply_rubber_band10(
    translation: Point10,
    bounds: &DragBounds10,
    dimension: Point10,
    coefficient: f64,
) -> Point10 {
    let clamped = bounds.clamp10(translation);
    let overshoot = bounds.overshoot10(translation);
    Point10::new10(
        clamped.x + overshoot.x.signum() * rubber_band10(overshoot.x.abs(), dimension.x, coefficient),
        clamped.y + overshoot.y.signum() * rubber_band10(overshoot.y.abs(), dimension.y, coefficient),
    )
}

/// Drag behaviour: bounds, axis lock, activation
/// distance, rubber-banding, and the momentum decay
/// used for predicted-end travel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DragConfig10 {
    pub bounds: DragBounds10,
    pub axis: DragAxis10,
    pub minimum_distance: f64,
    pub rubber_band_dimension: Point10,
    pub rubber_band_coefficient: f64,
    /// Exponential velocity-decay time constant, in
    /// seconds. Total predicted travel is
    /// `velocity * tau`.
    pub velocity_decay_tau: f64,
}

impl DragConfig10 {
    pub fn new10(bounds: DragBounds10) -> Self {
        Self {
            bounds,
            axis: DragAxis10::Both,
            minimum_distance: DRAG_MINIMUM_DISTANCE10,
            rubber_band_dimension: Point10::zero10(),
            rubber_band_coefficient: RUBBER_BAND_COEFFICIENT10,
            velocity_decay_tau: VELOCITY_DECAY_TAU10,
        }
    }

    pub fn with_axis10(mut self, axis: DragAxis10) -> Self {
        self.axis = axis;
        self
    }

    pub fn with_minimum_distance10(mut self, distance: f64) -> Self {
        self.minimum_distance = finite_nonnegative10(distance);
        self
    }

    /// Enable rubber-banding over `dimension` points
    /// per axis. A zero dimension keeps hard clamping
    /// on that axis.
    pub fn with_rubber_band10(mut self, dimension: Point10, coefficient: f64) -> Self {
        self.rubber_band_dimension = dimension;
        self.rubber_band_coefficient = coefficient;
        self
    }

    pub fn with_decay_tau10(mut self, tau: f64) -> Self {
        self.velocity_decay_tau = if tau.is_finite() && tau > 0.0 {
            tau
        } else {
            VELOCITY_DECAY_TAU10
        };
        self
    }

    fn minimum_distance10(&self) -> f64 {
        finite_nonnegative10(self.minimum_distance)
    }

    fn tau10(&self) -> f64 {
        if self.velocity_decay_tau.is_finite() && self.velocity_decay_tau > 0.0 {
            self.velocity_decay_tau
        } else {
            VELOCITY_DECAY_TAU10
        }
    }

    fn resolve10(&self, locked_raw: Point10) -> Point10 {
        if self.rubber_band_dimension.x > 0.0 || self.rubber_band_dimension.y > 0.0 {
            apply_rubber_band10(
                locked_raw,
                &self.bounds,
                self.rubber_band_dimension,
                self.rubber_band_coefficient,
            )
        } else {
            self.bounds.clamp10(locked_raw)
        }
    }
}

/// Where momentum carries a released drag: the raw
/// predicted end and its clamped resting place, with
/// the bounds the raw end crosses.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DragPrediction10 {
    pub raw_end: Point10,
    pub end: Point10,
    pub hits_min_x: bool,
    pub hits_max_x: bool,
    pub hits_min_y: bool,
    pub hits_max_y: bool,
}

fn prediction10(raw_end: Point10, bounds: &DragBounds10) -> DragPrediction10 {
    let overshoot = bounds.overshoot10(raw_end);
    DragPrediction10 {
        raw_end,
        end: bounds.clamp10(raw_end),
        hits_min_x: overshoot.x < 0.0,
        hits_max_x: overshoot.x > 0.0,
        hits_min_y: overshoot.y < 0.0,
        hits_max_y: overshoot.y > 0.0,
    }
}

/// Predict the end of a drag released at
/// `translation` with `velocity`: velocity decays
/// exponentially with time constant `tau`, so the
/// total travel is `velocity * tau`. A non-positive
/// or non-finite `tau` predicts no travel.
pub fn predicted_end10(
    translation: Point10,
    velocity: Point10,
    tau: f64,
    bounds: &DragBounds10,
) -> DragPrediction10 {
    let travel = if tau.is_finite() && tau > 0.0 {
        velocity.sanitized10().scale10(tau)
    } else {
        Point10::zero10()
    };
    prediction10(translation.sanitized10().add10(travel), bounds)
}

/// Predict the position `horizon` seconds after
/// release under the same exponential decay: travel
/// is `velocity * tau * (1 - exp(-horizon / tau))`.
/// A non-positive horizon predicts no travel.
pub fn predicted_end_at_horizon10(
    translation: Point10,
    velocity: Point10,
    tau: f64,
    horizon: f64,
    bounds: &DragBounds10,
) -> DragPrediction10 {
    let travel = if tau.is_finite() && tau > 0.0 && horizon.is_finite() && horizon > 0.0 {
        velocity
            .sanitized10()
            .scale10(tau * (1.0 - (-horizon / tau).exp()))
    } else {
        Point10::zero10()
    };
    prediction10(translation.sanitized10().add10(travel), bounds)
}

/// One drag sample resolved: whether the gesture is
/// active, the axis-locked raw translation, the
/// clamped (and possibly banded) translation to
/// apply, and the current velocity in points per
/// second.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DragUpdate10 {
    pub active: bool,
    pub location: Point10,
    pub raw_translation: Point10,
    pub translation: Point10,
    pub velocity: Point10,
    pub clamped_x: bool,
    pub clamped_y: bool,
    /// True when rubber-banding let part of the
    /// overshoot through instead of hard-clamping.
    pub banded_x: bool,
    pub banded_y: bool,
}

/// How a drag ended: the final hard-clamped
/// translation, the release velocity, and the
/// momentum prediction from the final translation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DragEnd10 {
    pub translation: Point10,
    pub velocity: Point10,
    pub predicted: DragPrediction10,
    pub was_active: bool,
}

/// A drag in progress. `begin10` starts it at a
/// location and time; `update10` feeds samples;
/// `end10` releases it. An `update10` before any
/// `begin10` starts the drag at that sample. The
/// gesture activates when the axis-locked translation
/// first reaches the minimum distance and stays
/// active until it ends; before activation the
/// reported translation is zero. Velocity is the
/// latest sample pair's rate; a sample that does not
/// advance time keeps the previous velocity.
#[derive(Debug, Clone, PartialEq)]
pub struct DragTracker10 {
    pub config: DragConfig10,
    start_location: Option<Point10>,
    last_location: Point10,
    last_time: f64,
    velocity: Point10,
    active: bool,
    last_raw: Point10,
}

impl DragTracker10 {
    pub fn new10(config: DragConfig10) -> Self {
        Self {
            config,
            start_location: None,
            last_location: Point10::zero10(),
            last_time: 0.0,
            velocity: Point10::zero10(),
            active: false,
            last_raw: Point10::zero10(),
        }
    }

    pub fn is_tracking10(&self) -> bool {
        self.start_location.is_some()
    }

    pub fn is_active10(&self) -> bool {
        self.active
    }

    pub fn velocity10(&self) -> Point10 {
        self.velocity
    }

    /// The translation currently in effect: zero
    /// before activation, clamped/banded after.
    pub fn current_translation10(&self) -> Point10 {
        if self.active {
            self.config.resolve10(self.last_raw)
        } else {
            Point10::zero10()
        }
    }

    fn sample10(&self, location: Point10) -> DragUpdate10 {
        let hard_clamped = self.config.bounds.clamp10(self.last_raw);
        let translation = self.current_translation10();
        let overshoot = self.config.bounds.overshoot10(self.last_raw);
        DragUpdate10 {
            active: self.active,
            location,
            raw_translation: self.last_raw,
            translation,
            velocity: self.velocity,
            clamped_x: overshoot.x != 0.0,
            clamped_y: overshoot.y != 0.0,
            banded_x: self.active && translation.x != hard_clamped.x,
            banded_y: self.active && translation.y != hard_clamped.y,
        }
    }

    /// Start a drag at `location`, `time` seconds.
    /// Starting over an in-progress drag restarts it.
    pub fn begin10(&mut self, location: Point10, time: f64) -> DragUpdate10 {
        let location = location.sanitized10();
        self.start_location = Some(location);
        self.last_location = location;
        self.last_time = if time.is_finite() { time } else { 0.0 };
        self.velocity = Point10::zero10();
        self.last_raw = Point10::zero10();
        self.active = self.config.minimum_distance10() <= 0.0;
        self.sample10(location)
    }

    /// Feed a drag sample at `location`, `time`
    /// seconds.
    pub fn update10(&mut self, location: Point10, time: f64) -> DragUpdate10 {
        let Some(start) = self.start_location else {
            return self.begin10(location, time);
        };
        let location = location.sanitized10();
        let time = if time.is_finite() { time } else { self.last_time };
        if time > self.last_time {
            let dt = time - self.last_time;
            self.velocity = axis_locked10(
                location.sub10(self.last_location).scale10(1.0 / dt),
                self.config.axis,
            );
        }
        self.last_location = location;
        self.last_time = time;
        self.last_raw = axis_locked10(location.sub10(start), self.config.axis);
        if !self.active && self.last_raw.length10() >= self.config.minimum_distance10() {
            self.active = true;
        }
        self.sample10(location)
    }

    /// Release the drag: the final translation is
    /// hard-clamped (rubber-banding is a while-dragging
    /// effect), and the prediction decays from it at
    /// the release velocity. An inactive drag ends at
    /// zero. Ending an idle tracker ends at zero.
    pub fn end10(&mut self) -> DragEnd10 {
        let was_active = self.active;
        let translation = if was_active {
            self.config.bounds.clamp10(self.last_raw)
        } else {
            Point10::zero10()
        };
        let predicted = predicted_end10(
            translation,
            self.velocity,
            self.config.tau10(),
            &self.config.bounds,
        );
        let end = DragEnd10 {
            translation,
            velocity: self.velocity,
            predicted,
            was_active,
        };
        self.start_location = None;
        self.active = false;
        self.last_raw = Point10::zero10();
        self.velocity = Point10::zero10();
        end
    }

    /// Cancel the drag: returns the final hard-clamped
    /// translation and resets the tracker, with no
    /// momentum prediction.
    pub fn cancel10(&mut self) -> Point10 {
        let translation = if self.active {
            self.config.bounds.clamp10(self.last_raw)
        } else {
            Point10::zero10()
        };
        self.start_location = None;
        self.active = false;
        self.last_raw = Point10::zero10();
        self.velocity = Point10::zero10();
        translation
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx10(actual: f64, expected: f64, tolerance: f64) -> bool {
        (actual - expected).abs() <= tolerance
    }

    fn leaf10(id: &str) -> BuilderNode10 {
        BuilderNode10::leaf10(id, "Text")
    }

    // -- Builder flattening ----------------------------------------

    #[test]
    fn flatten_nested_groups_preserve_order10() {
        let tree = BuilderNode10::group10(vec![
            leaf10("a"),
            BuilderNode10::group10(vec![
                leaf10("b"),
                BuilderNode10::group10(vec![leaf10("c")]),
            ]),
            leaf10("d"),
        ]);
        let report = flatten_builder10(&tree);
        assert_eq!(report.ids10(), vec!["a", "b", "c", "d"]);
        assert_eq!(report.leaf_count10(), 4);
        assert_eq!(report.group_count, 3);
        assert_eq!(report.max_depth, 3);
        assert_eq!(report.leaf10("a").unwrap().path, "root/0");
        assert_eq!(report.leaf10("b").unwrap().path, "root/1/0");
        assert_eq!(report.leaf10("c").unwrap().path, "root/1/1/0");
        assert_eq!(report.leaf10("c").unwrap().depth, 3);
        assert_eq!(report.leaf10("d").unwrap().index, 3);
        assert!(report.contains10("b"));
        assert!(!report.contains10("missing"));
        assert!(!report.has_duplicates10());
    }

    #[test]
    fn flatten_conditional_branches10() {
        let tree = BuilderNode10::group10(vec![
            BuilderNode10::if_else10(true, leaf10("t1"), leaf10("e1")),
            BuilderNode10::if_else10(false, leaf10("t2"), leaf10("e2")),
            BuilderNode10::if_only10(false, leaf10("never")),
            BuilderNode10::if_only10(true, leaf10("yes")),
        ]);
        let report = flatten_builder10(&tree);
        assert_eq!(report.ids10(), vec!["t1", "e2", "yes"]);
        assert_eq!(report.conditional_count, 4);
        // Untaken: e1, t2, and the false if-only body.
        assert_eq!(report.skipped_branch_count, 3);
        assert_eq!(report.leaf10("t1").unwrap().path, "root/0/then");
        assert_eq!(report.leaf10("e2").unwrap().path, "root/1/else");
        assert_eq!(report.leaf10("yes").unwrap().path, "root/3/then");
    }

    #[test]
    fn flatten_switch_and_optional10() {
        let tree = BuilderNode10::group10(vec![
            BuilderNode10::switch10(
                1,
                vec![
                    leaf10("s0"),
                    BuilderNode10::group10(vec![leaf10("s1a"), leaf10("s1b")]),
                    leaf10("s2"),
                ],
            ),
            BuilderNode10::switch10(5, vec![leaf10("x")]),
            BuilderNode10::some10(leaf10("o1")),
            BuilderNode10::none10(),
            BuilderNode10::empty10(),
        ]);
        let report = flatten_builder10(&tree);
        assert_eq!(report.ids10(), vec!["s1a", "s1b", "o1"]);
        assert_eq!(report.switch_count, 2);
        assert_eq!(report.optional_count, 2);
        assert_eq!(report.empty_count, 1);
        assert_eq!(report.group_count, 2);
        // Two unselected cases, the out-of-range
        // switch's only case, and the absent optional.
        assert_eq!(report.skipped_branch_count, 4);
        assert_eq!(report.leaf10("s1a").unwrap().path, "root/0/case[1]/0");
        assert_eq!(report.leaf10("o1").unwrap().path, "root/2/some");
        assert_eq!(count_leaves10(&tree), 3);
        assert_eq!(
            count_leaves10(&BuilderNode10::switch10(9, vec![leaf10("x")])),
            0
        );
    }

    #[test]
    fn flatten_foreach_nested_and_counts10() {
        let tree = BuilderNode10::for_each10(vec![
            leaf10("f0"),
            BuilderNode10::if_else10(
                true,
                BuilderNode10::for_each10(vec![leaf10("f1a"), leaf10("f1b")]),
                leaf10("no"),
            ),
            BuilderNode10::group10(vec![]),
        ]);
        let report = flatten_builder10(&tree);
        assert_eq!(report.ids10(), vec!["f0", "f1a", "f1b"]);
        assert_eq!(report.foreach_count, 2);
        assert_eq!(report.conditional_count, 1);
        assert_eq!(report.group_count, 1);
        assert_eq!(report.skipped_branch_count, 1);
        assert_eq!(report.max_depth, 3);
        assert_eq!(report.leaf10("f1b").unwrap().path, "root/1/then/1");
        assert_eq!(tree.leaf_count10(), report.leaf_count10());
    }

    #[test]
    fn count_leaves_agrees_and_duplicates10() {
        let tree = BuilderNode10::group10(vec![
            BuilderNode10::leaf10("dup", "Text"),
            BuilderNode10::group10(vec![
                BuilderNode10::leaf10("dup", "Button"),
                leaf10("solo"),
            ]),
            BuilderNode10::if_only10(false, BuilderNode10::leaf10("dup", "Image")),
        ]);
        let report = flatten_builder10(&tree);
        assert_eq!(report.ids10(), vec!["dup", "dup", "solo"]);
        assert_eq!(report.kinds10(), vec!["Text", "Button", "Text"]);
        assert_eq!(report.duplicate_ids, vec!["dup".to_string()]);
        assert!(report.has_duplicates10());
        // The first occurrence is the one lookup finds.
        assert_eq!(report.leaf10("dup").unwrap().index, 0);
        assert_eq!(count_leaves10(&tree), report.leaf_count10());
        assert_eq!(count_leaves10(&BuilderNode10::empty10()), 0);
        assert_eq!(
            count_leaves10(&BuilderNode10::if_only10(false, leaf10("x"))),
            0
        );
    }

    #[test]
    fn flatten_empty_and_forest10() {
        let empty = flatten_builder10(&BuilderNode10::empty10());
        assert!(empty.is_empty10());
        assert_eq!(empty.empty_count, 1);
        assert_eq!(empty.max_depth, 0);

        let empty_group = flatten_builder10(&BuilderNode10::group10(vec![]));
        assert!(empty_group.is_empty10());
        assert_eq!(empty_group.group_count, 1);

        let forest = flatten_builders10(&[
            leaf10("a"),
            BuilderNode10::if_only10(true, leaf10("b")),
        ]);
        assert_eq!(forest.ids10(), vec!["a", "b"]);
        assert_eq!(forest.leaf10("a").unwrap().path, "root/0");
        assert_eq!(forest.leaf10("b").unwrap().path, "root/1/then");
        assert_eq!(forest.max_depth, 2);
    }

    // -- Scroll anchoring ------------------------------------------

    fn items10(specs: &[(&str, f64)]) -> Vec<ScrollItem10> {
        specs
            .iter()
            .map(|(id, length)| ScrollItem10::new10(id, *length))
            .collect()
    }

    #[test]
    fn scroll_layout_and_clamp10() {
        let items = items10(&[("a", 100.0), ("b", 50.0), ("c", 100.0)]);
        let layouts = layout_scroll_items10(&items, 10.0);
        assert_eq!(layouts[0].start, 0.0);
        assert_eq!(layouts[1].start, 110.0);
        assert_eq!(layouts[1].end, 160.0);
        assert_eq!(layouts[2].start, 170.0);
        assert_eq!(scroll_content_length10(&items, 10.0), 270.0);
        assert_eq!(scroll_content_length10(&[], 10.0), 0.0);

        let mut tracker = ScrollTracker10::new10(100.0, items)
            .with_spacing10(10.0)
            .with_insets10(20.0, 30.0);
        assert_eq!(tracker.min_offset10(), -20.0);
        assert_eq!(tracker.max_offset10(), 200.0);
        assert_eq!(tracker.offset, -20.0);
        assert_eq!(tracker.set_offset10(500.0), 200.0);
        assert_eq!(tracker.set_offset10(-100.0), -20.0);
        assert_eq!(tracker.scroll_by10(50.0), 30.0);
        assert_eq!(tracker.set_offset10(f64::NAN), -20.0);

        // Content shorter than the viewport rests at
        // the minimum offset.
        let mut short = ScrollTracker10::new10(500.0, items10(&[("a", 100.0)]));
        assert_eq!(short.max_offset10(), 0.0);
        assert_eq!(short.set_offset10(50.0), 0.0);
    }

    #[test]
    fn scroll_anchor_preserved_on_insert_before10() {
        let mut tracker =
            ScrollTracker10::new10(150.0, items10(&[("a", 100.0), ("b", 100.0), ("c", 100.0)]));
        tracker.set_offset10(120.0);
        let anchor = tracker.anchor10().unwrap();
        assert_eq!(anchor.item_id, "b");
        assert!(approx10(anchor.fraction, 0.2, 1e-9));
        assert!(approx10(anchor.viewport_position, 0.0, 1e-9));

        let report = tracker.insert_items10(0, items10(&[("x", 50.0)]));
        assert_eq!(report.fallback, AnchorFallback10::Preserved);
        assert_eq!(report.anchor_id.as_deref(), Some("b"));
        assert_eq!(report.new_offset, 170.0);
        assert_eq!(report.offset_delta, 50.0);
        assert!(!report.clamped);
        // The anchored point of b is back at the
        // viewport's leading edge.
        let anchor = tracker.anchor10().unwrap();
        assert_eq!(anchor.item_id, "b");
        assert!(approx10(anchor.fraction, 0.2, 1e-9));
        assert!(approx10(anchor.viewport_position, 0.0, 1e-9));

        // Inserting after the anchor does not move
        // the offset.
        let report = tracker.insert_items10(4, items10(&[("z", 50.0)]));
        assert_eq!(report.new_offset, 170.0);
        assert_eq!(report.offset_delta, 0.0);

        // Resizing an item before the anchor shifts
        // the offset by the growth.
        let mut tracker =
            ScrollTracker10::new10(150.0, items10(&[("a", 100.0), ("b", 100.0), ("c", 100.0)]));
        tracker.set_offset10(120.0);
        let report = tracker.resize_item10("a", 150.0).unwrap();
        assert_eq!(report.new_offset, 170.0);

        // An anchor point inside a spacing gap pins
        // the next item's start.
        let mut tracker = ScrollTracker10::new10(100.0, items10(&[("a", 100.0), ("b", 100.0)]))
            .with_spacing10(10.0);
        tracker.set_offset10(105.0);
        let anchor = tracker.anchor10().unwrap();
        assert_eq!(anchor.item_id, "b");
        assert_eq!(anchor.fraction, 0.0);
        assert_eq!(anchor.viewport_position, 5.0);
        let report = tracker.insert_items10(0, items10(&[("x", 50.0)]));
        assert_eq!(report.new_offset, 165.0);
        assert_eq!(tracker.anchor10().unwrap().viewport_position, 5.0);
    }

    #[test]
    fn scroll_anchor_fallback_when_removed10() {
        let mut tracker =
            ScrollTracker10::new10(150.0, items10(&[("a", 100.0), ("b", 100.0), ("c", 100.0)]));
        tracker.set_offset10(120.0);
        let report = tracker.remove_item10("b").unwrap();
        assert_eq!(report.fallback, AnchorFallback10::NextSurviving);
        assert_eq!(report.anchor_id.as_deref(), Some("c"));
        // c's start was 80pt into the viewport and
        // stays there: 100 - 20 = 80.
        assert_eq!(report.new_offset, 20.0);
        assert!(!report.clamped);
        assert!(tracker.remove_item10("missing").is_none());

        // Anchor and everything after it removed: the
        // previous item anchors, and the shrunken
        // range clamps the result.
        let mut tracker = ScrollTracker10::new10(
            100.0,
            items10(&[("a", 100.0), ("b", 100.0), ("c", 100.0), ("d", 100.0), ("e", 100.0)]),
        );
        tracker.set_offset10(320.0);
        assert_eq!(tracker.anchor10().unwrap().item_id, "d");
        let report = tracker.apply_items10(items10(&[("a", 100.0), ("b", 100.0), ("c", 100.0)]));
        assert_eq!(report.fallback, AnchorFallback10::PreviousSurviving);
        assert_eq!(report.anchor_id.as_deref(), Some("c"));
        assert_eq!(report.new_offset, 200.0);
        assert!(report.clamped);

        // Nothing survives: plain clamp.
        let report = tracker.apply_items10(vec![]);
        assert_eq!(report.fallback, AnchorFallback10::OffsetClamped);
        assert_eq!(report.anchor_id, None);
        assert_eq!(report.new_offset, 0.0);

        // No items before or after is its own case.
        let report = tracker.apply_items10(vec![]);
        assert_eq!(report.fallback, AnchorFallback10::NoItems);
        let report = tracker.apply_items10(items10(&[("a", 100.0)]));
        assert_eq!(report.fallback, AnchorFallback10::OffsetClamped);
        assert_eq!(report.new_offset, 0.0);
    }

    #[test]
    fn scroll_resize_viewport_and_item10() {
        let mut tracker = ScrollTracker10::new10(
            150.0,
            items10(&[("a", 100.0), ("b", 100.0), ("c", 100.0), ("d", 100.0)]),
        )
        .with_anchor_fraction10(0.5);
        tracker.set_offset10(120.0);
        let anchor = tracker.anchor10().unwrap();
        assert_eq!(anchor.item_id, "b");
        assert!(approx10(anchor.fraction, 0.95, 1e-9));
        assert_eq!(anchor.viewport_position, 75.0);

        let report = tracker.resize_viewport10(200.0);
        assert_eq!(report.fallback, AnchorFallback10::Preserved);
        assert_eq!(report.new_offset, 95.0);
        assert!(!report.clamped);
        let anchor = tracker.anchor10().unwrap();
        assert!(approx10(anchor.fraction, 0.95, 1e-9));
        assert_eq!(anchor.viewport_position, 100.0);

        // Resizing the anchor item itself keeps the
        // anchored fraction point in place.
        let mut tracker =
            ScrollTracker10::new10(150.0, items10(&[("a", 100.0), ("b", 100.0), ("c", 100.0)]));
        tracker.set_offset10(120.0);
        let report = tracker.resize_item10("b", 200.0).unwrap();
        assert_eq!(report.new_offset, 140.0);
        assert!(approx10(tracker.anchor10().unwrap().fraction, 0.2, 1e-9));

        // A viewport grown past the content clamps.
        let mut tracker =
            ScrollTracker10::new10(150.0, items10(&[("a", 100.0), ("b", 100.0), ("c", 100.0)]));
        tracker.set_offset10(150.0);
        let report = tracker.resize_viewport10(400.0);
        assert_eq!(report.new_offset, 0.0);
        assert!(report.clamped);
        assert_eq!(report.old_content_length, report.new_content_length);
    }

    #[test]
    fn scroll_to_and_visible_items10() {
        let mut tracker =
            ScrollTracker10::new10(150.0, items10(&[("a", 100.0), ("b", 100.0), ("c", 100.0)]));
        assert_eq!(tracker.offset_for_item10("c", 0.0, 0.0), Some(150.0));
        assert_eq!(tracker.scroll_to_item10("b", 0.5, 0.5), Some(75.0));
        assert_eq!(tracker.scroll_to_item10("missing", 0.0, 0.0), None);
        assert_eq!(tracker.offset, 75.0);

        tracker.set_offset10(120.0);
        assert_eq!(tracker.visible_range10(), (120.0, 270.0));
        let visible = tracker.visible_items10();
        assert_eq!(visible.len(), 2);
        assert_eq!(visible[0].id, "b");
        assert_eq!(visible[0].visible_start, 120.0);
        assert_eq!(visible[0].visible_length, 80.0);
        assert!(approx10(visible[0].fraction_visible, 0.8, 1e-9));
        assert_eq!(visible[1].id, "c");
        assert_eq!(visible[1].visible_length, 70.0);
        assert!(approx10(visible[1].fraction_visible, 0.7, 1e-9));

        // A zero-length item inside the window is
        // fully visible; one on the trailing edge is
        // outside.
        let mut tracker = ScrollTracker10::new10(
            100.0,
            items10(&[("a", 100.0), ("z", 0.0), ("b", 100.0)]),
        );
        let visible = tracker.visible_items10();
        assert_eq!(visible.len(), 1);
        tracker.set_offset10(50.0);
        let visible = tracker.visible_items10();
        let ids: Vec<&str> = visible.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids, vec!["a", "z", "b"]);
        assert_eq!(visible[1].fraction_visible, 1.0);
        assert_eq!(visible[1].visible_length, 0.0);
    }

    #[test]
    fn scroll_clamp_when_content_shrinks10() {
        let mut tracker =
            ScrollTracker10::new10(150.0, items10(&[("a", 100.0), ("b", 100.0), ("c", 100.0)]));
        tracker.set_offset10(150.0);
        let report = tracker.remove_item10("c").unwrap();
        assert_eq!(report.fallback, AnchorFallback10::Preserved);
        assert_eq!(report.anchor_id.as_deref(), Some("b"));
        assert_eq!(report.old_content_length, 300.0);
        assert_eq!(report.new_content_length, 200.0);
        assert_eq!(report.new_offset, 50.0);
        assert!(report.clamped);
        assert_eq!(tracker.offset, tracker.max_offset10());
    }

    // -- Matched geometry ------------------------------------------

    fn frame10(x: f32, y: f32, width: f32, height: f32) -> CGRect {
        CGRect::new(x, y, width, height)
    }

    #[test]
    fn matched_pairing_by_namespace_and_id10() {
        let entries = vec![
            GeometryEntry10::source10("hero", "main", frame10(0.0, 0.0, 100.0, 100.0)),
            GeometryEntry10::destination10("hero", "main", frame10(200.0, 100.0, 50.0, 50.0)),
            GeometryEntry10::source10("hero", "detail", frame10(0.0, 0.0, 10.0, 10.0)),
            GeometryEntry10::destination10("hero", "detail", frame10(50.0, 50.0, 20.0, 20.0)),
            GeometryEntry10::source10("lonely", "main", frame10(0.0, 0.0, 5.0, 5.0)),
            GeometryEntry10::destination10("orphan", "main", frame10(9.0, 9.0, 5.0, 5.0)),
        ];
        let report = pair_matched_geometry10(&entries);
        assert_eq!(report.pair_count10(), 2);
        assert_eq!(
            report.pair_for10("main", "hero").unwrap().destination_count10(),
            1
        );
        assert!(report.pair_for10("detail", "hero").is_some());
        assert!(report.pair_for10("main", "missing").is_none());
        assert_eq!(report.unpaired_sources.len(), 1);
        assert_eq!(report.unpaired_sources[0].id, "lonely");
        assert_eq!(report.unpaired_destinations.len(), 1);
        assert_eq!(report.unpaired_destinations[0].id, "orphan");
        assert!(report.conflicts.is_empty());
        assert!(!report.is_fully_paired10());

        let clean = pair_matched_geometry10(&entries[..2]);
        assert!(clean.is_fully_paired10());
        assert_eq!(clean.pair_count10(), 1);
    }

    #[test]
    fn matched_interpolation_frame10() {
        let source = frame10(0.0, 0.0, 100.0, 100.0);
        let destination = frame10(200.0, 100.0, 50.0, 50.0);
        let props = MatchedProperties10::frame10();
        let anchor = AnchorPoint10::center10();
        assert_eq!(interpolate_matched_frame10(source, destination, 0.0, props, anchor), source);
        assert_eq!(
            interpolate_matched_frame10(source, destination, 1.0, props, anchor),
            destination
        );
        assert_eq!(
            interpolate_matched_frame10(source, destination, 0.5, props, anchor),
            frame10(100.0, 50.0, 75.0, 75.0)
        );
        // Progress clamps; non-finite progress is 0.
        assert_eq!(
            interpolate_matched_frame10(source, destination, 2.0, props, anchor),
            destination
        );
        assert_eq!(
            interpolate_matched_frame10(source, destination, -1.0, props, anchor),
            source
        );
        assert_eq!(
            interpolate_matched_frame10(source, destination, f64::NAN, props, anchor),
            source
        );

        let report = pair_matched_geometry10(&[
            GeometryEntry10::source10("hero", "main", source),
            GeometryEntry10::destination10("hero", "main", destination),
        ]);
        let pair = report.pair_for10("main", "hero").unwrap();
        assert_eq!(pair.frame_at10(0.5), Some(frame10(100.0, 50.0, 75.0, 75.0)));
        let samples = interpolated_frames10(&report, 0.5);
        assert_eq!(samples.len(), 1);
        assert_eq!(samples[0].frame, frame10(100.0, 50.0, 75.0, 75.0));
        assert_eq!(samples[0].destination_index, 0);
        assert_eq!(samples[0].id, "hero");
    }

    #[test]
    fn matched_properties_and_anchor10() {
        let source = frame10(0.0, 0.0, 100.0, 100.0);
        let destination = frame10(200.0, 100.0, 50.0, 50.0);
        let center = AnchorPoint10::center10();

        // Position only: destination size, anchor
        // point travelling from source center (50, 50)
        // to destination center (225, 125).
        let position_only = MatchedProperties10::position_only10();
        assert_eq!(
            interpolate_matched_frame10(source, destination, 0.5, position_only, center),
            frame10(112.5, 62.5, 50.0, 50.0)
        );
        assert_eq!(
            interpolate_matched_frame10(source, destination, 0.0, position_only, center),
            frame10(25.0, 25.0, 50.0, 50.0)
        );

        // Size only: the destination anchor point is
        // pinned while the size grows from the source.
        let size_only = MatchedProperties10::size_only10();
        assert_eq!(
            interpolate_matched_frame10(source, destination, 0.5, size_only, center),
            frame10(187.5, 87.5, 75.0, 75.0)
        );
        assert_eq!(
            interpolate_matched_frame10(source, destination, 0.0, size_only, center),
            frame10(175.0, 75.0, 100.0, 100.0)
        );
        assert_eq!(
            interpolate_matched_frame10(
                source,
                destination,
                0.5,
                size_only,
                AnchorPoint10::top_leading10()
            ),
            frame10(200.0, 100.0, 75.0, 75.0)
        );

        // Neither property: the destination frame.
        assert_eq!(
            interpolate_matched_frame10(source, destination, 0.25, MatchedProperties10::none10(), center),
            destination
        );

        // Anchor coordinates clamp to the unit square.
        assert_eq!(
            interpolate_matched_frame10(
                source,
                destination,
                0.5,
                MatchedProperties10::frame10(),
                AnchorPoint10::new10(2.0, -1.0)
            ),
            frame10(100.0, 50.0, 75.0, 75.0)
        );

        // Negative sizes sanitize to zero.
        assert_eq!(
            interpolate_matched_frame10(
                frame10(0.0, 0.0, -50.0, 100.0),
                destination,
                0.0,
                MatchedProperties10::frame10(),
                center
            ),
            frame10(0.0, 0.0, 0.0, 100.0)
        );
    }

    #[test]
    fn matched_conflicts_and_multi_destination10() {
        let entries = vec![
            GeometryEntry10::source10("hero", "main", frame10(0.0, 0.0, 100.0, 100.0)),
            GeometryEntry10::source10("hero", "main", frame10(10.0, 10.0, 10.0, 10.0)),
            GeometryEntry10::destination10("hero", "main", frame10(200.0, 100.0, 50.0, 50.0)),
            GeometryEntry10::destination10("hero", "main", frame10(300.0, 0.0, 20.0, 20.0)),
        ];
        let report = pair_matched_geometry10(&entries);
        assert_eq!(report.conflicts.len(), 1);
        assert_eq!(report.conflicts[0].source_count, 2);
        assert_eq!(report.conflicts[0].destination_count, 2);
        let pair = report.pair_for10("main", "hero").unwrap();
        // The first source wins.
        assert_eq!(pair.source.frame, frame10(0.0, 0.0, 100.0, 100.0));
        assert_eq!(pair.destination_count10(), 2);
        assert_eq!(report.unpaired_sources.len(), 1);
        assert_eq!(report.unpaired_sources[0].frame, frame10(10.0, 10.0, 10.0, 10.0));
        assert_eq!(
            pair.frames_at10(1.0),
            vec![frame10(200.0, 100.0, 50.0, 50.0), frame10(300.0, 0.0, 20.0, 20.0)]
        );
        assert_eq!(
            pair.frames_at10(0.0),
            vec![frame10(0.0, 0.0, 100.0, 100.0), frame10(0.0, 0.0, 100.0, 100.0)]
        );
        assert_eq!(pair.frame_for_destination10(2, 0.5), None);
        assert_eq!(interpolated_frames10(&report, 1.0).len(), 2);
    }

    // -- Drag clamping ---------------------------------------------

    #[test]
    fn drag_clamp_and_container_bounds10() {
        let bounds = DragBounds10::new10(-50.0, 50.0, -20.0, 20.0);
        assert_eq!(clamp_translation10(Point10::new10(80.0, -30.0), &bounds), Point10::new10(50.0, -20.0));
        assert!(bounds.contains10(Point10::new10(0.0, 0.0)));
        assert!(!bounds.contains10(Point10::new10(60.0, 0.0)));
        assert_eq!(bounds.overshoot10(Point10::new10(80.0, -30.0)), Point10::new10(30.0, -10.0));
        assert_eq!(bounds.overshoot10(Point10::new10(0.0, 0.0)), Point10::zero10());

        let container = DragBounds10::from_container10(
            frame10(100.0, 100.0, 50.0, 50.0),
            frame10(0.0, 0.0, 400.0, 300.0),
        );
        assert_eq!(container.min_x, -100.0);
        assert_eq!(container.max_x, 250.0);
        assert_eq!(container.min_y, -100.0);
        assert_eq!(container.max_y, 150.0);
        assert_eq!(container.clamp10(Point10::new10(-150.0, 200.0)), Point10::new10(-100.0, 150.0));

        // A view wider than its container locks the
        // axis to the midpoint translation.
        let oversized = DragBounds10::from_container10(
            frame10(0.0, 0.0, 500.0, 50.0),
            frame10(0.0, 0.0, 400.0, 300.0),
        );
        assert_eq!(oversized.clamp10(Point10::new10(10.0, 10.0)), Point10::new10(-50.0, 10.0));

        assert_eq!(axis_locked10(Point10::new10(5.0, 7.0), DragAxis10::Horizontal), Point10::new10(5.0, 0.0));
        assert_eq!(axis_locked10(Point10::new10(5.0, 7.0), DragAxis10::Vertical), Point10::new10(0.0, 7.0));
        assert_eq!(axis_locked10(Point10::new10(5.0, 7.0), DragAxis10::Both), Point10::new10(5.0, 7.0));

        let unbounded = DragBounds10::unbounded10();
        assert_eq!(unbounded.clamp10(Point10::new10(1234.0, -987.0)), Point10::new10(1234.0, -987.0));

        // A NaN bound is unbounded on that side.
        let nan_bound = DragBounds10::new10(f64::NAN, 50.0, f64::NEG_INFINITY, f64::INFINITY);
        assert_eq!(nan_bound.clamp10(Point10::new10(-1000.0, 5.0)), Point10::new10(-1000.0, 5.0));

        assert_eq!(Point10::new10(3.0, 4.0).length10(), 5.0);
        assert_eq!(Point10::from_cgpoint10(CGPoint::new(3.0, 4.0)), Point10::new10(3.0, 4.0));
        assert_eq!(Point10::new10(3.0, 4.0).to_cgpoint10(), CGPoint::new(3.0, 4.0));
    }

    #[test]
    fn drag_rubber_band10() {
        assert_eq!(rubber_band10(0.0, 300.0, 0.55), 0.0);
        assert_eq!(rubber_band10(-5.0, 300.0, 0.55), 0.0);
        assert!(approx10(rubber_band10(100.0, 300.0, 0.55), 46.4789, 1e-3));
        // Diminishing returns, bounded by the span.
        assert!(rubber_band10(200.0, 300.0, 0.55) < 2.0 * rubber_band10(100.0, 300.0, 0.55));
        assert!(rubber_band10(10_000.0, 300.0, 0.55) < 300.0);
        assert!(rubber_band10(10_000.0, 300.0, 0.55) > rubber_band10(1000.0, 300.0, 0.55));
        assert_eq!(rubber_band10(f64::INFINITY, 300.0, 0.55), 300.0);
        // No span: linear resistance. No coefficient:
        // no give at all.
        assert_eq!(rubber_band10(50.0, 0.0, 0.5), 25.0);
        assert_eq!(rubber_band10(50.0, 300.0, 0.0), 0.0);
        assert!(approx10(rubber_band10(50.0, 300.0, f64::NAN), 25.19, 1e-2));

        let bounds = DragBounds10::new10(-50.0, 50.0, -50.0, 50.0);
        let dimension = Point10::new10(200.0, 200.0);
        assert_eq!(
            apply_rubber_band10(Point10::new10(30.0, -10.0), &bounds, dimension, 0.55),
            Point10::new10(30.0, -10.0)
        );
        let banded = apply_rubber_band10(Point10::new10(80.0, 0.0), &bounds, dimension, 0.55);
        assert!(approx10(banded.x, 65.2424, 1e-3), "{banded:?}");
        assert_eq!(banded.y, 0.0);
        let banded = apply_rubber_band10(Point10::new10(-80.0, 0.0), &bounds, dimension, 0.55);
        assert!(approx10(banded.x, -65.2424, 1e-3), "{banded:?}");
    }

    #[test]
    fn drag_tracker_activation_and_velocity10() {
        let config = DragConfig10::new10(DragBounds10::new10(-50.0, 50.0, -50.0, 50.0))
            .with_rubber_band10(Point10::new10(200.0, 200.0), 0.55);
        let mut tracker = DragTracker10::new10(config);
        let update = tracker.begin10(Point10::new10(0.0, 0.0), 0.0);
        assert!(!update.active);
        assert_eq!(update.translation, Point10::zero10());

        // Below the 10pt minimum distance the gesture
        // is inactive and reports no translation.
        let update = tracker.update10(Point10::new10(5.0, 0.0), 0.1);
        assert!(!update.active);
        assert_eq!(update.raw_translation, Point10::new10(5.0, 0.0));
        assert_eq!(update.translation, Point10::zero10());
        assert!(approx10(update.velocity.x, 50.0, 1e-9), "{update:?}");
        assert_eq!(update.velocity.y, 0.0);

        let update = tracker.update10(Point10::new10(30.0, 0.0), 0.2);
        assert!(update.active);
        assert_eq!(update.translation, Point10::new10(30.0, 0.0));
        assert!(approx10(update.velocity.x, 250.0, 1e-9), "{update:?}");
        assert!(!update.clamped_x);

        let update = tracker.update10(Point10::new10(80.0, 0.0), 0.3);
        assert!(update.clamped_x);
        assert!(update.banded_x);
        assert!(approx10(update.translation.x, 65.2424, 1e-3), "{update:?}");
        assert!(approx10(update.velocity.x, 500.0, 1e-9), "{update:?}");

        // Returning inside the minimum distance does
        // not deactivate the gesture.
        let update = tracker.update10(Point10::new10(10.0, 0.0), 0.4);
        assert!(update.active);
        assert_eq!(update.translation, Point10::new10(10.0, 0.0));
        assert!(approx10(update.velocity.x, -700.0, 1e-9), "{update:?}");

        // A sample that does not advance time keeps
        // the previous velocity.
        let previous_velocity = update.velocity;
        let update = tracker.update10(Point10::new10(10.0, 0.0), 0.4);
        assert_eq!(update.velocity, previous_velocity);

        // Axis lock: vertical travel neither moves
        // nor activates a horizontal drag.
        let config = DragConfig10::new10(DragBounds10::unbounded10())
            .with_axis10(DragAxis10::Horizontal);
        let mut tracker = DragTracker10::new10(config);
        tracker.begin10(Point10::new10(0.0, 0.0), 0.0);
        let update = tracker.update10(Point10::new10(3.0, 40.0), 0.1);
        assert!(!update.active);
        let update = tracker.update10(Point10::new10(30.0, 40.0), 0.2);
        assert!(update.active);
        assert_eq!(update.translation, Point10::new10(30.0, 0.0));
        assert_eq!(update.velocity.y, 0.0);

        // Zero minimum distance activates on touch.
        let config = DragConfig10::new10(DragBounds10::unbounded10()).with_minimum_distance10(0.0);
        let mut tracker = DragTracker10::new10(config);
        assert!(tracker.begin10(Point10::new10(0.0, 0.0), 0.0).active);

        // An update before begin starts the drag.
        let mut tracker = DragTracker10::new10(DragConfig10::new10(DragBounds10::unbounded10()));
        let update = tracker.update10(Point10::new10(10.0, 10.0), 1.0);
        assert!(!update.active);
        assert_eq!(update.raw_translation, Point10::zero10());
        assert!(tracker.update10(Point10::new10(25.0, 10.0), 1.1).active);
    }

    #[test]
    fn drag_predicted_end_decay10() {
        let unbounded = DragBounds10::unbounded10();
        let prediction = predicted_end10(Point10::zero10(), Point10::new10(400.0, 0.0), 0.25, &unbounded);
        assert_eq!(prediction.raw_end, Point10::new10(100.0, 0.0));
        assert_eq!(prediction.end, Point10::new10(100.0, 0.0));
        assert!(!prediction.hits_max_x);

        let bounds = DragBounds10::new10(-50.0, 50.0, -50.0, 50.0);
        let prediction = predicted_end10(Point10::zero10(), Point10::new10(400.0, 0.0), 0.25, &bounds);
        assert_eq!(prediction.end, Point10::new10(50.0, 0.0));
        assert!(prediction.hits_max_x);
        assert!(!prediction.hits_min_x);

        // One time constant of travel: 1 - 1/e of the
        // total.
        let prediction =
            predicted_end_at_horizon10(Point10::zero10(), Point10::new10(400.0, 0.0), 0.25, 0.25, &unbounded);
        assert!(approx10(prediction.raw_end.x, 63.2121, 1e-3), "{prediction:?}");
        let prediction =
            predicted_end_at_horizon10(Point10::zero10(), Point10::new10(400.0, 0.0), 0.25, 0.0, &unbounded);
        assert_eq!(prediction.raw_end, Point10::zero10());
        let prediction =
            predicted_end_at_horizon10(Point10::zero10(), Point10::new10(400.0, 0.0), 0.25, 10.0, &unbounded);
        assert!(approx10(prediction.raw_end.x, 100.0, 1e-6));

        // A dead time constant predicts no travel.
        let prediction = predicted_end10(Point10::new10(5.0, 5.0), Point10::new10(400.0, 0.0), 0.0, &unbounded);
        assert_eq!(prediction.raw_end, Point10::new10(5.0, 5.0));

        // Ending a banded drag hard-clamps the final
        // translation and predicts from it.
        let config = DragConfig10::new10(bounds)
            .with_rubber_band10(Point10::new10(200.0, 200.0), 0.55)
            .with_decay_tau10(0.25);
        let mut tracker = DragTracker10::new10(config);
        tracker.begin10(Point10::new10(0.0, 0.0), 0.0);
        tracker.update10(Point10::new10(80.0, 0.0), 0.1);
        let end = tracker.end10();
        assert!(end.was_active);
        assert_eq!(end.translation, Point10::new10(50.0, 0.0));
        assert_eq!(end.velocity, Point10::new10(800.0, 0.0));
        assert_eq!(end.predicted.raw_end, Point10::new10(250.0, 0.0));
        assert_eq!(end.predicted.end, Point10::new10(50.0, 0.0));
        assert!(end.predicted.hits_max_x);
        assert!(!tracker.is_tracking10());
        assert_eq!(tracker.current_translation10(), Point10::zero10());
    }

    #[test]
    fn drag_end_and_cancel10() {
        let bounds = DragBounds10::new10(-50.0, 50.0, -50.0, 50.0);
        let mut tracker = DragTracker10::new10(DragConfig10::new10(bounds));
        // Ending an idle tracker ends at zero.
        let end = tracker.end10();
        assert!(!end.was_active);
        assert_eq!(end.translation, Point10::zero10());
        assert_eq!(end.predicted.raw_end, Point10::zero10());

        // A drag that never activated ends at zero;
        // its momentum prediction still uses the
        // release velocity.
        tracker.begin10(Point10::new10(0.0, 0.0), 0.0);
        tracker.update10(Point10::new10(5.0, 0.0), 0.1);
        let end = tracker.end10();
        assert!(!end.was_active);
        assert_eq!(end.translation, Point10::zero10());
        assert_eq!(end.predicted.raw_end, Point10::new10(12.5, 0.0));

        // Cancel returns the hard-clamped translation
        // and resets.
        tracker.begin10(Point10::new10(0.0, 0.0), 0.0);
        tracker.update10(Point10::new10(80.0, 0.0), 0.1);
        assert_eq!(tracker.cancel10(), Point10::new10(50.0, 0.0));
        assert!(!tracker.is_tracking10());
        assert_eq!(tracker.cancel10(), Point10::zero10());

        // Beginning again restarts the drag.
        tracker.begin10(Point10::new10(0.0, 0.0), 0.0);
        tracker.update10(Point10::new10(30.0, 0.0), 0.1);
        assert!(tracker.is_active10());
        let update = tracker.begin10(Point10::new10(100.0, 100.0), 1.0);
        assert!(!update.active);
        assert_eq!(update.raw_translation, Point10::zero10());
        assert_eq!(update.velocity, Point10::zero10());
    }
}
