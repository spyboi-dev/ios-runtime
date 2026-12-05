//! SwiftUI round 13: preference propagation, geometry
//! coordinate conversion, focus management, and gesture
//! composition.
//!
//! Four mechanisms move information around a view tree
//! in directions layout does not. Preferences flow up:
//! each view contributes a value, parents reduce children
//! in tree order, and an ancestor reads the reduced
//! result. Geometry proxies convert points between the
//! local, global, and named coordinate spaces of nested
//! views. Focus state moves through a declared order
//! with submit and next-field behavior. Gestures compose:
//! simultaneous gestures both fire, sequential gestures
//! wait for the first to succeed, and exclusive gestures
//! race with the first to recognize winning. This round
//! models all four over a small view-tree description.

use std::collections::BTreeMap;

/// One node in a view tree for preference propagation.
#[derive(Debug, Clone, PartialEq)]
pub struct PrefNode13 {
    pub id: u64,
    /// The node's own contributed preference values by key.
    pub values: BTreeMap<String, i64>,
    pub children: Vec<PrefNode13>,
}

/// Reduce a preference key up the tree: children reduce
/// left to right, then the node's own value folds in
/// last. `reduce` combines the accumulated value with
/// the next contribution. Nodes without the key
/// contribute nothing.
fn reduce_subtree13(
    node: &PrefNode13,
    key: &str,
    initial: i64,
    reduce: &dyn Fn(i64, i64) -> i64,
) -> Option<i64> {
    let mut acc: Option<i64> = None;
    let fold = |acc: Option<i64>, value: i64| -> Option<i64> {
        Some(match acc {
            None => reduce(initial, value),
            Some(a) => reduce(a, value),
        })
    };
    for child in &node.children {
        if let Some(child_value) = reduce_subtree13(child, key, initial, reduce) {
            acc = fold(acc, child_value);
        }
    }
    if let Some(v) = node.values.get(key) {
        acc = fold(acc, *v);
    }
    acc
}

pub fn reduce_preference13(
    node: &PrefNode13,
    key: &str,
    initial: i64,
    reduce: &dyn Fn(i64, i64) -> i64,
) -> i64 {
    reduce_subtree13(node, key, initial, reduce).unwrap_or(initial)
}

/// The reduced value each node observes from its subtree,
/// keyed by node id: what `onPreferenceChange` would see
/// at that node.
pub fn preference_by_node13(
    node: &PrefNode13,
    key: &str,
    initial: i64,
    reduce: &dyn Fn(i64, i64) -> i64,
) -> BTreeMap<u64, i64> {
    let mut out = BTreeMap::new();
    fn walk(
        node: &PrefNode13,
        key: &str,
        initial: i64,
        reduce: &dyn Fn(i64, i64) -> i64,
        out: &mut BTreeMap<u64, i64>,
    ) -> Option<i64> {
        let mut acc: Option<i64> = None;
        for child in &node.children {
            if let Some(child_value) = walk(child, key, initial, reduce, out) {
                acc = Some(match acc {
                    None => reduce(initial, child_value),
                    Some(a) => reduce(a, child_value),
                });
            }
        }
        if let Some(v) = node.values.get(key) {
            acc = Some(match acc {
                None => reduce(initial, *v),
                Some(a) => reduce(a, *v),
            });
        }
        out.insert(node.id, acc.unwrap_or(initial));
        acc
    }
    walk(node, key, initial, reduce, &mut out);
    out
}

/// A named coordinate space: origin in global coordinates
/// plus the size of the view that declared it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CoordSpace13 {
    pub origin_x: f64,
    pub origin_y: f64,
    pub width: f64,
    pub height: f64,
}

/// Convert a point from one space to another through
/// global coordinates.
pub fn convert_point13(
    x: f64,
    y: f64,
    from: &CoordSpace13,
    to: &CoordSpace13,
) -> (f64, f64) {
    (x + from.origin_x - to.origin_x, y + from.origin_y - to.origin_y)
}

/// A view's frame in a target space: its local rect
/// converted, as `GeometryProxy.frame(in:)` reports.
pub fn frame_in_space13(
    local: &CoordSpace13,
    target: &CoordSpace13,
) -> (f64, f64, f64, f64) {
    let (x, y) = convert_point13(0.0, 0.0, local, target);
    (x, y, local.width, local.height)
}

/// Focus order over focusable fields.
#[derive(Debug, Clone)]
pub struct FocusOrder13 {
    fields: Vec<String>,
    focused: Option<usize>,
}

impl FocusOrder13 {
    pub fn new(fields: Vec<String>) -> Self {
        FocusOrder13 { fields, focused: None }
    }

    pub fn focus13(&mut self, field: &str) -> bool {
        if let Some(i) = self.fields.iter().position(|f| f == field) {
            self.focused = Some(i);
            true
        } else {
            false
        }
    }

    pub fn focused13(&self) -> Option<&str> {
        self.focused.map(|i| self.fields[i].as_str())
    }

    /// Submit behavior: advance to the next field, or
    /// resign focus after the last one. Returns the newly
    /// focused field, if any.
    pub fn submit13(&mut self) -> Option<&str> {
        match self.focused {
            Some(i) if i + 1 < self.fields.len() => {
                self.focused = Some(i + 1);
                self.focused13()
            }
            Some(_) => {
                self.focused = None;
                None
            }
            None => None,
        }
    }

    pub fn resign13(&mut self) {
        self.focused = None;
    }
}

/// How two gestures compose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GestureComposition13 {
    Simultaneous,
    Sequential,
    Exclusive,
}

/// One gesture's recognition outcome at a moment in time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GesturePhase13 {
    Possible,
    Recognized,
    Failed,
}

/// Which gestures fire under a composition, given each
/// gesture's phase. Simultaneous: every recognized
/// gesture fires. Sequential: the second fires only when
/// the first recognized; if the first failed, neither
/// fires. Exclusive: the first recognized gesture in
/// declaration order wins and the rest are suppressed.
pub fn gesture_winners13(
    composition: GestureComposition13,
    phases: &[GesturePhase13],
) -> Vec<usize> {
    match composition {
        GestureComposition13::Simultaneous => phases
            .iter()
            .enumerate()
            .filter(|(_, p)| **p == GesturePhase13::Recognized)
            .map(|(i, _)| i)
            .collect(),
        GestureComposition13::Sequential => {
            if phases.first() == Some(&GesturePhase13::Recognized) {
                phases
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| **p == GesturePhase13::Recognized)
                    .map(|(i, _)| i)
                    .collect()
            } else {
                Vec::new()
            }
        }
        GestureComposition13::Exclusive => phases
            .iter()
            .position(|p| *p == GesturePhase13::Recognized)
            .into_iter()
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: u64, values: &[(&str, i64)], children: Vec<PrefNode13>) -> PrefNode13 {
        PrefNode13 {
            id,
            values: values.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
            children,
        }
    }

    fn tree() -> PrefNode13 {
        node(1, &[("count", 1)], vec![
            node(2, &[("count", 2)], vec![node(4, &[("count", 4)], vec![])]),
            node(3, &[], vec![node(5, &[("count", 5)], vec![])]),
        ])
    }

    #[test]
    fn preferences_reduce_children_then_self() {
        let sum = reduce_preference13(&tree(), "count", 0, &|a, b| a + b);
        assert_eq!(sum, 12);
        let last = reduce_preference13(&tree(), "count", 0, &|_, b| b);
        assert_eq!(last, 1, "the root's own value folds in last");
    }

    #[test]
    fn missing_keys_contribute_nothing() {
        assert_eq!(reduce_preference13(&tree(), "absent", 7, &|a, b| a + b), 7);
    }

    #[test]
    fn per_node_preferences_see_their_subtrees() {
        let by_node = preference_by_node13(&tree(), "count", 0, &|a, b| a + b);
        assert_eq!(by_node[&4], 4);
        assert_eq!(by_node[&2], 6);
        assert_eq!(by_node[&3], 5);
        assert_eq!(by_node[&1], 12);
    }

    #[test]
    fn points_convert_through_global_coordinates() {
        let outer = CoordSpace13 { origin_x: 0.0, origin_y: 0.0, width: 400.0, height: 800.0 };
        let inner = CoordSpace13 { origin_x: 50.0, origin_y: 100.0, width: 200.0, height: 200.0 };
        assert_eq!(convert_point13(10.0, 20.0, &inner, &outer), (60.0, 120.0));
        assert_eq!(convert_point13(60.0, 120.0, &outer, &inner), (10.0, 20.0));
        assert_eq!(frame_in_space13(&inner, &outer), (50.0, 100.0, 200.0, 200.0));
    }

    #[test]
    fn focus_advances_on_submit_and_resigns_at_the_end() {
        let mut f = FocusOrder13::new(vec!["name".into(), "email".into(), "bio".into()]);
        assert!(f.focus13("name"));
        assert_eq!(f.submit13(), Some("email"));
        assert_eq!(f.submit13(), Some("bio"));
        assert_eq!(f.submit13(), None);
        assert_eq!(f.focused13(), None);
        assert_eq!(f.submit13(), None, "submit with no focus does nothing");
    }

    #[test]
    fn focusing_an_unknown_field_fails() {
        let mut f = FocusOrder13::new(vec!["name".into()]);
        assert!(!f.focus13("missing"));
        assert_eq!(f.focused13(), None);
    }

    #[test]
    fn simultaneous_gestures_all_fire() {
        let phases = vec![GesturePhase13::Recognized, GesturePhase13::Recognized, GesturePhase13::Possible];
        assert_eq!(gesture_winners13(GestureComposition13::Simultaneous, &phases), vec![0, 1]);
    }

    #[test]
    fn sequential_gestures_wait_for_the_first() {
        let waiting = vec![GesturePhase13::Possible, GesturePhase13::Recognized];
        assert!(gesture_winners13(GestureComposition13::Sequential, &waiting).is_empty());
        let failed = vec![GesturePhase13::Failed, GesturePhase13::Recognized];
        assert!(gesture_winners13(GestureComposition13::Sequential, &failed).is_empty());
        let done = vec![GesturePhase13::Recognized, GesturePhase13::Recognized];
        assert_eq!(gesture_winners13(GestureComposition13::Sequential, &done), vec![0, 1]);
    }

    #[test]
    fn exclusive_gestures_take_the_first_recognized() {
        let phases = vec![GesturePhase13::Possible, GesturePhase13::Recognized, GesturePhase13::Recognized];
        assert_eq!(gesture_winners13(GestureComposition13::Exclusive, &phases), vec![1]);
        let none = vec![GesturePhase13::Possible, GesturePhase13::Failed];
        assert!(gesture_winners13(GestureComposition13::Exclusive, &none).is_empty());
    }
}
