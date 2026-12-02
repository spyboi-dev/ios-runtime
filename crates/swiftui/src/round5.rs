//! SwiftUI round 5: preferences, matched geometry, scroll
//! position, and the focus chain.
//!
//! Round 4 diffs view identity and negotiates layout.
//! This round covers the data that flows the other way
//! and the interaction state around it. Preferences flow
//! up: children emit values under a key, each ancestor
//! reduces its subtree's values (sum, max, first, count),
//! and `onPreferenceChange` fires when the reduced value
//! at an observer changes between tree versions.
//! `PreferenceTree6` computes the reduced value at every
//! node and reports the changes an observer would see.
//!
//! `MatchedGeometry6` pairs views across two trees by
//! matched-geometry id: a source in the old tree and a
//! destination in the new one form a pair whose frame
//! animates; unpaired ids are reported, and an id claimed
//! by two views in one tree is an error, matching
//! SwiftUI's runtime warning made strict. `ScrollTracker6`
//! turns a scroll offset into the visible window over
//! variable-height rows, the topmost visible row, and
//! the anchor a `ScrollViewReader` scroll-to lands on.
//! `FocusChain6` orders the focusable views of a tree
//! (document order, disabled skipped) and moves focus
//! forward and backward with wraparound, the way
//! `FocusState` traversal behaves.

use crate::round4::ViewSpec5;

// ---------------------------------------------------------------------
// Preferences
// ---------------------------------------------------------------------

/// How a preference key combines child values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreferenceReduce6 {
    Sum,
    Max,
    Min,
    Count,
    First,
}

/// One preference emission: a view (by structural path)
/// contributing a value under a key.
#[derive(Debug, Clone, PartialEq)]
pub struct PreferenceEmission6 {
    pub path: String,
    pub key: String,
    pub value: f64,
}

/// Reduced preference values for a tree: per key, the
/// value at the root and at every emitting subtree.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PreferenceTree6 {
    /// (path, key) -> reduced value at that node.
    pub reduced: Vec<(String, String, f64)>,
}

fn reduce_values(values: &[f64], reduce: PreferenceReduce6) -> Option<f64> {
    match reduce {
        PreferenceReduce6::Sum => Some(values.iter().sum()),
        PreferenceReduce6::Max => values.iter().copied().reduce(f64::max),
        PreferenceReduce6::Min => values.iter().copied().reduce(f64::min),
        PreferenceReduce6::Count => Some(values.len() as f64),
        PreferenceReduce6::First => values.first().copied(),
    }
}

fn collect_emissions(
    node: &ViewSpec5,
    path: &str,
    out: &mut Vec<PreferenceEmission6>,
) {
    for (key, value) in &node.props {
        if let Some(pref_key) = key.strip_prefix("preference:") {
            if let Ok(v) = value.parse::<f64>() {
                out.push(PreferenceEmission6 {
                    path: path.to_string(),
                    key: pref_key.to_string(),
                    value: v,
                });
            }
        }
    }
    for (i, child) in node.children.iter().enumerate() {
        collect_emissions(child, &format!("{path}/{i}"), out);
    }
}

/// Every preference emission in a tree. A view emits via
/// a `preference:<key>` prop with a numeric value.
pub fn preference_emissions6(root: &ViewSpec5) -> Vec<PreferenceEmission6> {
    let mut out = Vec::new();
    collect_emissions(root, "root", &mut out);
    out
}

/// Reduce one key over a tree: the value at the root and
/// at each node whose subtree emits the key. A node's
/// reduced value covers its whole subtree, itself
/// included.
pub fn reduce_preference6(
    root: &ViewSpec5,
    key: &str,
    reduce: PreferenceReduce6,
) -> PreferenceTree6 {
    fn walk(
        node: &ViewSpec5,
        path: &str,
        key: &str,
        reduce: PreferenceReduce6,
        out: &mut Vec<(String, String, f64)>,
    ) -> Vec<f64> {
        let mut values: Vec<f64> = node
            .props
            .iter()
            .filter(|(k, _)| k.strip_prefix("preference:") == Some(key))
            .filter_map(|(_, v)| v.parse::<f64>().ok())
            .collect();
        for (i, child) in node.children.iter().enumerate() {
            values.extend(walk(child, &format!("{path}/{i}"), key, reduce, out));
        }
        if let Some(reduced) = reduce_values(&values, reduce) {
            out.push((path.to_string(), key.to_string(), reduced));
        }
        values
    }
    let mut reduced = Vec::new();
    walk(root, "root", key, reduce, &mut reduced);
    PreferenceTree6 { reduced }
}

impl PreferenceTree6 {
    /// The reduced value at the root, when any view emits.
    pub fn root_value(&self, key: &str) -> Option<f64> {
        self.reduced
            .iter()
            .find(|(path, k, _)| path == "root" && k == key)
            .map(|(_, _, v)| *v)
    }

    pub fn value_at(&self, path: &str, key: &str) -> Option<f64> {
        self.reduced
            .iter()
            .find(|(p, k, _)| p == path && k == key)
            .map(|(_, _, v)| *v)
    }
}

/// One `onPreferenceChange` firing: the observer path,
/// the key, and the old and new root values.
#[derive(Debug, Clone, PartialEq)]
pub struct PreferenceChange6 {
    pub key: String,
    pub old: Option<f64>,
    pub new: Option<f64>,
}

/// Compare two tree versions for one key: the change an
/// observer at the root would be called with, or `None`
/// when the reduced value held.
pub fn preference_change6(
    old_root: &ViewSpec5,
    new_root: &ViewSpec5,
    key: &str,
    reduce: PreferenceReduce6,
) -> Option<PreferenceChange6> {
    let old = reduce_preference6(old_root, key, reduce).root_value(key);
    let new = reduce_preference6(new_root, key, reduce).root_value(key);
    if old == new {
        None
    } else {
        Some(PreferenceChange6 { key: key.to_string(), old, new })
    }
}

// ---------------------------------------------------------------------
// Matched geometry
// ---------------------------------------------------------------------

/// One matched-geometry pair across two trees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeometryPair6 {
    pub id: String,
    pub source_path: String,
    pub destination_path: String,
}

/// Why pairing failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GeometryError6 {
    /// One tree claims the same id twice.
    DuplicateId { id: String, tree: &'static str },
}

impl std::fmt::Display for GeometryError6 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DuplicateId { id, tree } => {
                write!(f, "matched geometry id {id} claimed twice in {tree} tree")
            }
        }
    }
}

impl std::error::Error for GeometryError6 {}

fn geometry_ids(root: &ViewSpec5) -> Vec<(String, String)> {
    fn walk(node: &ViewSpec5, path: &str, out: &mut Vec<(String, String)>) {
        for (key, value) in &node.props {
            if key == "matchedGeometry" {
                out.push((value.clone(), path.to_string()));
            }
        }
        for (i, child) in node.children.iter().enumerate() {
            walk(child, &format!("{path}/{i}"), out);
        }
    }
    let mut out = Vec::new();
    walk(root, "root", &mut out);
    out
}

/// Pair matched-geometry ids between an old and a new
/// tree. Ids present in both pair up; ids only in the
/// old tree are leaving, only in the new tree entering.
pub fn match_geometry6(
    old_root: &ViewSpec5,
    new_root: &ViewSpec5,
) -> Result<(Vec<GeometryPair6>, Vec<String>, Vec<String>), GeometryError6> {
    let old_ids = geometry_ids(old_root);
    let new_ids = geometry_ids(new_root);
    for (ids, tree) in [(&old_ids, "old"), (&new_ids, "new")] {
        let mut seen: Vec<&str> = Vec::new();
        for (id, _) in ids {
            if seen.contains(&id.as_str()) {
                return Err(GeometryError6::DuplicateId {
                    id: id.clone(),
                    tree,
                });
            }
            seen.push(id);
        }
    }
    let mut pairs = Vec::new();
    let mut leaving = Vec::new();
    for (id, source_path) in &old_ids {
        match new_ids.iter().find(|(nid, _)| nid == id) {
            Some((_, dest_path)) => pairs.push(GeometryPair6 {
                id: id.clone(),
                source_path: source_path.clone(),
                destination_path: dest_path.clone(),
            }),
            None => leaving.push(id.clone()),
        }
    }
    let entering: Vec<String> = new_ids
        .iter()
        .filter(|(id, _)| !old_ids.iter().any(|(oid, _)| oid == id))
        .map(|(id, _)| id.clone())
        .collect();
    Ok((pairs, leaving, entering))
}

/// Interpolate a frame between a pair's endpoints at
/// progress `t` (0 = source, 1 = destination).
pub fn interpolate_frame6(
    source: (f64, f64, f64, f64),
    destination: (f64, f64, f64, f64),
    t: f64,
) -> (f64, f64, f64, f64) {
    let t = t.clamp(0.0, 1.0);
    let mix = |a: f64, b: f64| a + (b - a) * t;
    (
        mix(source.0, destination.0),
        mix(source.1, destination.1),
        mix(source.2, destination.2),
        mix(source.3, destination.3),
    )
}

// ---------------------------------------------------------------------
// Scroll position
// ---------------------------------------------------------------------

/// Scroll state over variable-height rows.
#[derive(Debug, Clone, PartialEq)]
pub struct ScrollTracker6 {
    pub row_heights: Vec<f64>,
    pub viewport_height: f64,
    pub offset: f64,
}

impl ScrollTracker6 {
    pub fn new(row_heights: Vec<f64>, viewport_height: f64) -> Self {
        Self {
            row_heights,
            viewport_height,
            offset: 0.0,
        }
    }

    pub fn content_height(&self) -> f64 {
        self.row_heights.iter().sum()
    }

    pub fn max_offset(&self) -> f64 {
        (self.content_height() - self.viewport_height).max(0.0)
    }

    /// Scroll to an offset, clamped to the scrollable
    /// range. Returns the applied offset.
    pub fn scroll_to_offset(&mut self, offset: f64) -> f64 {
        self.offset = offset.clamp(0.0, self.max_offset());
        self.offset
    }

    /// The top edge of row `index`.
    pub fn row_top(&self, index: usize) -> Option<f64> {
        if index >= self.row_heights.len() {
            return None;
        }
        Some(self.row_heights[..index].iter().sum())
    }

    /// Rows intersecting the viewport, as (first, last)
    /// inclusive indices.
    pub fn visible_range(&self) -> Option<(usize, usize)> {
        if self.row_heights.is_empty() {
            return None;
        }
        let view_end = self.offset + self.viewport_height;
        let mut first = None;
        let mut last = None;
        let mut top = 0.0;
        for (i, height) in self.row_heights.iter().enumerate() {
            let bottom = top + height;
            if bottom > self.offset && top < view_end {
                if first.is_none() {
                    first = Some(i);
                }
                last = Some(i);
            }
            top = bottom;
        }
        match (first, last) {
            (Some(f), Some(l)) => Some((f, l)),
            _ => None,
        }
    }

    /// The first partially-or-fully visible row.
    pub fn topmost_visible_row(&self) -> Option<usize> {
        self.visible_range().map(|(first, _)| first)
    }

    /// The offset a `scrollTo` lands on for a row and
    /// anchor (0 = top, 0.5 = center, 1 = bottom),
    /// clamped to the scrollable range.
    pub fn offset_for_row(&self, index: usize, anchor: f64) -> Option<f64> {
        let top = self.row_top(index)?;
        let height = self.row_heights[index];
        let target = top + height * anchor - self.viewport_height * anchor;
        Some(target.clamp(0.0, self.max_offset()))
    }

    /// Scroll progress 0..1 (0 when content fits).
    pub fn progress(&self) -> f64 {
        let max = self.max_offset();
        if max == 0.0 {
            0.0
        } else {
            (self.offset / max).clamp(0.0, 1.0)
        }
    }
}

// ---------------------------------------------------------------------
// Focus chain
// ---------------------------------------------------------------------

/// Focus traversal over a tree's focusable views.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FocusChain6 {
    /// Focusable view paths in traversal order.
    pub order: Vec<String>,
    pub current: Option<usize>,
}

/// Collect focusable paths: views with a `focusable`
/// prop, skipping `disabled` ones, in document order.
pub fn focus_order6(root: &ViewSpec5) -> Vec<String> {
    fn walk(node: &ViewSpec5, path: &str, out: &mut Vec<String>) {
        let focusable = node.props.iter().any(|(k, v)| k == "focusable" && v == "true");
        let disabled = node.props.iter().any(|(k, v)| k == "disabled" && v == "true");
        if focusable && !disabled {
            out.push(path.to_string());
        }
        for (i, child) in node.children.iter().enumerate() {
            walk(child, &format!("{path}/{i}"), out);
        }
    }
    let mut out = Vec::new();
    walk(root, "root", &mut out);
    out
}

impl FocusChain6 {
    pub fn from_tree(root: &ViewSpec5) -> Self {
        Self {
            order: focus_order6(root),
            current: None,
        }
    }

    pub fn focused(&self) -> Option<&str> {
        self.current.and_then(|i| self.order.get(i)).map(String::as_str)
    }

    /// Move focus forward, wrapping at the end. From no
    /// focus, lands on the first.
    pub fn focus_next(&mut self) -> Option<&str> {
        if self.order.is_empty() {
            return None;
        }
        self.current = Some(match self.current {
            Some(i) => (i + 1) % self.order.len(),
            None => 0,
        });
        self.focused()
    }

    /// Move focus backward, wrapping at the start. From
    /// no focus, lands on the last.
    pub fn focus_previous(&mut self) -> Option<&str> {
        if self.order.is_empty() {
            return None;
        }
        self.current = Some(match self.current {
            Some(0) | None => self.order.len() - 1,
            Some(i) => i - 1,
        });
        self.focused()
    }

    /// Focus a specific path; false when it is not in the
    /// chain (not focusable or disabled).
    pub fn focus_path(&mut self, path: &str) -> bool {
        match self.order.iter().position(|p| p == path) {
            Some(i) => {
                self.current = Some(i);
                true
            }
            None => false,
        }
    }

    pub fn resign(&mut self) {
        self.current = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaf(kind: &str, props: &[(&str, &str)]) -> ViewSpec5 {
        let mut view = ViewSpec5::new(kind);
        for (k, v) in props {
            view = view.prop(k, v);
        }
        view
    }

    #[test]
    fn preferences_reduce_up_the_tree() {
        let tree = ViewSpec5::new("VStack")
            .child(
                ViewSpec5::new("HStack")
                    .child(leaf("Text", &[("preference:width", "30")]))
                    .child(leaf("Text", &[("preference:width", "12")])),
            )
            .child(leaf("Text", &[("preference:width", "8"), ("preference:height", "5")]));
        let widths = reduce_preference6(&tree, "width", PreferenceReduce6::Sum);
        assert_eq!(widths.root_value("width"), Some(50.0));
        assert_eq!(widths.value_at("root/0", "width"), Some(42.0));
        let maxes = reduce_preference6(&tree, "width", PreferenceReduce6::Max);
        assert_eq!(maxes.root_value("width"), Some(30.0));
        let counts = reduce_preference6(&tree, "width", PreferenceReduce6::Count);
        assert_eq!(counts.root_value("width"), Some(3.0));

        let changed = ViewSpec5::new("VStack")
            .child(leaf("Text", &[("preference:width", "60")]));
        let change = preference_change6(&tree, &changed, "width", PreferenceReduce6::Sum).unwrap();
        assert_eq!(change.old, Some(50.0));
        assert_eq!(change.new, Some(60.0));
        assert!(preference_change6(&tree, &tree, "width", PreferenceReduce6::Sum).is_none());
    }

    #[test]
    fn matched_geometry_pairs_across_trees() {
        let old = ViewSpec5::new("List")
            .child(leaf("Image", &[("matchedGeometry", "hero")]))
            .child(leaf("Text", &[("matchedGeometry", "title")]));
        let new = ViewSpec5::new("Detail")
            .child(
                ViewSpec5::new("VStack")
                    .child(leaf("Image", &[("matchedGeometry", "hero")])),
            )
            .child(leaf("Badge", &[("matchedGeometry", "badge")]));
        let (pairs, leaving, entering) = match_geometry6(&old, &new).unwrap();
        assert_eq!(pairs.len(), 1);
        assert_eq!(pairs[0].id, "hero");
        assert_eq!(pairs[0].source_path, "root/0");
        assert_eq!(pairs[0].destination_path, "root/0/0");
        assert_eq!(leaving, vec!["title".to_string()]);
        assert_eq!(entering, vec!["badge".to_string()]);

        let dup = ViewSpec5::new("VStack")
            .child(leaf("Image", &[("matchedGeometry", "hero")]))
            .child(leaf("Image", &[("matchedGeometry", "hero")]));
        assert!(match_geometry6(&dup, &new).is_err());

        let mid = interpolate_frame6((0.0, 0.0, 10.0, 10.0), (100.0, 50.0, 20.0, 30.0), 0.5);
        assert_eq!(mid, (50.0, 25.0, 15.0, 20.0));
    }

    #[test]
    fn scroll_tracker_windows_and_anchors() {
        let mut tracker = ScrollTracker6::new(vec![100.0, 50.0, 200.0, 100.0], 150.0);
        assert_eq!(tracker.content_height(), 450.0);
        assert_eq!(tracker.max_offset(), 300.0);
        assert_eq!(tracker.visible_range(), Some((0, 1)));
        tracker.scroll_to_offset(120.0);
        assert_eq!(tracker.visible_range(), Some((1, 2)));
        assert_eq!(tracker.topmost_visible_row(), Some(1));
        assert_eq!(tracker.progress(), 0.4);
        // Row 2 spans 150..350; centered anchor lands at 200.
        assert_eq!(tracker.offset_for_row(2, 0.5), Some(175.0));
        assert_eq!(tracker.offset_for_row(3, 1.0), Some(300.0));
        assert_eq!(tracker.scroll_to_offset(10_000.0), 300.0);
    }

    #[test]
    fn focus_chain_traverses_and_wraps() {
        let tree = ViewSpec5::new("Form")
            .child(leaf("TextField", &[("focusable", "true")]))
            .child(leaf("TextField", &[("focusable", "true"), ("disabled", "true")]))
            .child(
                ViewSpec5::new("HStack")
                    .child(leaf("Button", &[("focusable", "true")])),
            );
        let mut chain = FocusChain6::from_tree(&tree);
        assert_eq!(chain.order, vec!["root/0".to_string(), "root/2/0".to_string()]);
        assert_eq!(chain.focus_next(), Some("root/0"));
        assert_eq!(chain.focus_next(), Some("root/2/0"));
        assert_eq!(chain.focus_next(), Some("root/0"));
        assert_eq!(chain.focus_previous(), Some("root/2/0"));
        assert!(chain.focus_path("root/0"));
        assert!(!chain.focus_path("root/1"));
        chain.resign();
        assert_eq!(chain.focused(), None);
        assert_eq!(chain.focus_previous(), Some("root/2/0"));
    }
}
