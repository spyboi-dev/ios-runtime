//! SwiftUI round 4: identity, layout negotiation,
//! environment shadowing, and transaction merging.
//!
//! Four models beside the renderer:
//!
//! * View-identity diffing. A view spec tree flattens to
//!   identities: an explicit id when the view declares one,
//!   otherwise its structural path (parent path, index, and
//!   kind). Diffing two trees classifies every identity as
//!   inserted, removed, updated (with the props that
//!   changed), replaced (same explicit id, different kind),
//!   moved (outside the longest common subsequence of the
//!   shared identities), or unchanged. Duplicate explicit
//!   ids are an error, as they are in SwiftUI.
//! * A state store keyed by identity: applying a diff
//!   preserves state for updated and moved views, drops it
//!   for removed and replaced ones, and creates defaults
//!   for inserted ones.
//! * Layout negotiation. Children declare ideal, min, and
//!   max sizes with a layout priority and a flexible flag
//!   (spacers). Extra space goes to flexible children up to
//!   their max, redistributing what capped children cannot
//!   take; a shortage shrinks the lowest-priority children
//!   toward their min first, and the stack never goes below
//!   the sum of the mins.
//! * Environment scopes: a root-to-leaf chain of key/value
//!   scopes where the nearest scope wins. Shadowing and
//!   the effective-value diff between two chains are
//!   computed directly.
//! * Transaction merging over round 3's records: consecutive
//!   records under the same animation merge into one (first
//!   `from`, last `to`, no-op changes dropped); an
//!   unanimated record is a barrier nothing merges across.

use crate::round2::{Alignment3, StackAxis3};
use crate::round3::{animated_value, PropertyChange4, TransactionRecord4};
use coregraphics::{CGPoint, CGRect, CGSize};
use std::collections::{HashMap, HashSet};

// ---------------------------------------------------------------------
// View identity diffing
// ---------------------------------------------------------------------

/// One declarative view in a spec tree.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewSpec5 {
    /// The `.id(...)` identity, when declared.
    pub explicit_id: Option<String>,
    pub kind: String,
    pub props: Vec<(String, String)>,
    pub children: Vec<ViewSpec5>,
}

impl ViewSpec5 {
    pub fn new(kind: &str) -> Self {
        Self {
            explicit_id: None,
            kind: kind.to_string(),
            props: Vec::new(),
            children: Vec::new(),
        }
    }

    pub fn id(mut self, id: &str) -> Self {
        self.explicit_id = Some(id.to_string());
        self
    }

    pub fn prop(mut self, key: &str, value: &str) -> Self {
        self.props.push((key.to_string(), value.to_string()));
        self
    }

    pub fn child(mut self, child: ViewSpec5) -> Self {
        self.children.push(child);
        self
    }
}

/// Why a diff could not be computed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewDiffError5 {
    /// Two views in one tree carry the same explicit id.
    DuplicateId(String),
}

impl std::fmt::Display for ViewDiffError5 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DuplicateId(id) => write!(f, "duplicate view id {id}"),
        }
    }
}

impl std::error::Error for ViewDiffError5 {}

/// One flattened view: its identity, kind, and props.
#[derive(Debug, Clone, PartialEq)]
pub struct FlatView5 {
    pub identity: String,
    pub explicit: bool,
    pub kind: String,
    pub props: Vec<(String, String)>,
}

/// Flatten a spec tree in preorder, assigning identities.
/// Explicit ids become `id:<id>`; structural identities are
/// the path of `index:kind` segments from the root.
pub fn flatten_views5(root: &ViewSpec5) -> Result<Vec<FlatView5>, ViewDiffError5> {
    let mut out = Vec::new();
    let mut explicit_seen: HashSet<String> = HashSet::new();
    flatten_into(root, "root".to_string(), &mut out, &mut explicit_seen)?;
    Ok(out)
}

fn flatten_into(
    view: &ViewSpec5,
    path: String,
    out: &mut Vec<FlatView5>,
    explicit_seen: &mut HashSet<String>,
) -> Result<(), ViewDiffError5> {
    let (identity, explicit) = match &view.explicit_id {
        Some(id) => {
            if !explicit_seen.insert(id.clone()) {
                return Err(ViewDiffError5::DuplicateId(id.clone()));
            }
            (format!("id:{id}"), true)
        }
        None => (path.clone(), false),
    };
    out.push(FlatView5 {
        identity,
        explicit,
        kind: view.kind.clone(),
        props: view.props.clone(),
    });
    for (index, child) in view.children.iter().enumerate() {
        flatten_into(
            child,
            format!("{path}/{index}:{}", child.kind),
            out,
            explicit_seen,
        )?;
    }
    Ok(())
}

/// One prop that differs between two versions of a view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropChange5 {
    pub key: String,
    pub from: Option<String>,
    pub to: Option<String>,
}

/// A view present in both trees with changed props.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewUpdate5 {
    pub identity: String,
    pub prop_changes: Vec<PropChange5>,
}

/// The diff between two spec trees.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ViewDiff5 {
    /// Identities only in the new tree, in new order.
    pub inserted: Vec<String>,
    /// Identities only in the old tree, in old order.
    pub removed: Vec<String>,
    /// Identities in both with prop changes, in new order.
    pub updated: Vec<ViewUpdate5>,
    /// Explicit identities whose kind changed: the old view
    /// is torn down and a new one built in its place.
    pub replaced: Vec<String>,
    /// Shared identities whose relative order changed.
    pub moved: Vec<String>,
    /// Shared identities with no change at all.
    pub unchanged: usize,
}

impl ViewDiff5 {
    pub fn is_empty(&self) -> bool {
        self.inserted.is_empty()
            && self.removed.is_empty()
            && self.updated.is_empty()
            && self.replaced.is_empty()
            && self.moved.is_empty()
    }

    /// Insert + remove + update + replace counts: the views
    /// a renderer would touch.
    pub fn touched(&self) -> usize {
        self.inserted.len() + self.removed.len() + self.updated.len() + self.replaced.len()
    }
}

fn prop_changes(old: &FlatView5, new: &FlatView5) -> Vec<PropChange5> {
    let old_props: HashMap<&str, &str> = old
        .props
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let new_props: HashMap<&str, &str> = new
        .props
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let mut keys: Vec<&str> = Vec::new();
    for (key, _) in old.props.iter().chain(new.props.iter()) {
        if !keys.contains(&key.as_str()) {
            keys.push(key.as_str());
        }
    }
    let mut changes = Vec::new();
    for key in keys {
        let from = old_props.get(key).map(|v| v.to_string());
        let to = new_props.get(key).map(|v| v.to_string());
        if from != to {
            changes.push(PropChange5 {
                key: key.to_string(),
                from,
                to,
            });
        }
    }
    changes
}

/// Shared identities outside the longest common subsequence
/// of the two orderings: the ones that moved.
fn moved_identities(common_old: &[String], common_new: &[String]) -> Vec<String> {
    let n = common_old.len();
    let m = common_new.len();
    if n == 0 || m == 0 {
        return Vec::new();
    }
    let mut dp = vec![vec![0usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if common_old[i] == common_new[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let mut in_lcs = vec![false; m];
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if common_old[i] == common_new[j] {
            in_lcs[j] = true;
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    common_new
        .iter()
        .zip(in_lcs)
        .filter(|(_, kept)| !kept)
        .map(|(id, _)| id.clone())
        .collect()
}

/// Diff two spec trees by identity.
pub fn diff_views5(old: &ViewSpec5, new: &ViewSpec5) -> Result<ViewDiff5, ViewDiffError5> {
    let old_flat = flatten_views5(old)?;
    let new_flat = flatten_views5(new)?;
    let old_by_id: HashMap<&str, &FlatView5> = old_flat
        .iter()
        .map(|v| (v.identity.as_str(), v))
        .collect();
    let new_ids: HashSet<&str> = new_flat.iter().map(|v| v.identity.as_str()).collect();

    let mut diff = ViewDiff5::default();
    for view in &old_flat {
        if !new_ids.contains(view.identity.as_str()) {
            diff.removed.push(view.identity.clone());
        }
    }
    let mut common_old: Vec<String> = Vec::new();
    let mut common_new: Vec<String> = Vec::new();
    for view in &old_flat {
        if new_ids.contains(view.identity.as_str()) {
            common_old.push(view.identity.clone());
        }
    }
    for view in &new_flat {
        match old_by_id.get(view.identity.as_str()) {
            None => diff.inserted.push(view.identity.clone()),
            Some(previous) => {
                common_new.push(view.identity.clone());
                if previous.kind != view.kind {
                    diff.replaced.push(view.identity.clone());
                } else {
                    let changes = prop_changes(previous, view);
                    if !changes.is_empty() {
                        diff.updated.push(ViewUpdate5 {
                            identity: view.identity.clone(),
                            prop_changes: changes,
                        });
                    }
                }
            }
        }
    }
    diff.moved = moved_identities(&common_old, &common_new);
    let touched: HashSet<&str> = diff
        .updated
        .iter()
        .map(|u| u.identity.as_str())
        .chain(diff.replaced.iter().map(|r| r.as_str()))
        .chain(diff.moved.iter().map(|m| m.as_str()))
        .collect();
    diff.unchanged = common_new
        .iter()
        .filter(|id| !touched.contains(id.as_str()))
        .count();
    Ok(diff)
}

// ---------------------------------------------------------------------
// State store
// ---------------------------------------------------------------------

/// What applying a diff did to the state store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StateReport5 {
    pub preserved: usize,
    pub dropped: usize,
    pub created: usize,
}

/// Per-identity view state, carried across diffs.
#[derive(Debug, Default)]
pub struct StateStore5 {
    values: HashMap<String, String>,
}

impl StateStore5 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&mut self, identity: &str, value: &str) {
        self.values.insert(identity.to_string(), value.to_string());
    }

    pub fn get(&self, identity: &str) -> Option<&str> {
        self.values.get(identity).map(|v| v.as_str())
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// Apply a diff: state survives for updated, moved, and
    /// unchanged identities; removed and replaced
    /// identities lose theirs; inserted identities get a
    /// default from `default_for`.
    pub fn apply_diff5(
        &mut self,
        diff: &ViewDiff5,
        default_for: impl Fn(&str) -> String,
    ) -> StateReport5 {
        let mut report = StateReport5::default();
        for identity in diff.removed.iter().chain(diff.replaced.iter()) {
            if self.values.remove(identity).is_some() {
                report.dropped += 1;
            }
        }
        for identity in &diff.inserted {
            self.values
                .insert(identity.clone(), default_for(identity));
            report.created += 1;
        }
        report.preserved = self.values.len() - report.created;
        report
    }
}

// ---------------------------------------------------------------------
// Layout negotiation
// ---------------------------------------------------------------------

/// One child in a stack negotiation.
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutChild5 {
    pub name: String,
    pub ideal: CGSize,
    pub min: CGSize,
    pub max: CGSize,
    /// Higher priority keeps its size longer when space is
    /// short.
    pub priority: f32,
    /// Flexible children (spacers, flexible frames) absorb
    /// extra space.
    pub flexible: bool,
}

impl LayoutChild5 {
    pub fn fixed(name: &str, size: CGSize) -> Self {
        Self {
            name: name.to_string(),
            ideal: size,
            min: size,
            max: size,
            priority: 0.0,
            flexible: false,
        }
    }

    pub fn spacer(name: &str, min_length: f32) -> Self {
        Self {
            name: name.to_string(),
            ideal: CGSize::new(min_length, min_length),
            min: CGSize::new(min_length, min_length),
            max: CGSize::new(f32::INFINITY, f32::INFINITY),
            priority: -1.0,
            flexible: true,
        }
    }

    fn main(&self, axis: StackAxis3, which: SizeKind) -> f32 {
        let size = match which {
            SizeKind::Ideal => self.ideal,
            SizeKind::Min => self.min,
            SizeKind::Max => self.max,
        };
        match axis {
            StackAxis3::Horizontal => size.width,
            StackAxis3::Vertical => size.height,
        }
    }

    fn cross_ideal(&self, axis: StackAxis3) -> f32 {
        match axis {
            StackAxis3::Horizontal => self.ideal.height,
            StackAxis3::Vertical => self.ideal.width,
        }
    }

    fn cross_max(&self, axis: StackAxis3) -> f32 {
        match axis {
            StackAxis3::Horizontal => self.max.height,
            StackAxis3::Vertical => self.max.width,
        }
    }
}

#[derive(Clone, Copy)]
enum SizeKind {
    Ideal,
    Min,
    Max,
}

/// The outcome of negotiating one axis.
#[derive(Debug, Clone, PartialEq)]
pub struct NegotiatedAxis5 {
    /// Each child's main-axis size, in child order.
    pub sizes: Vec<f32>,
    pub total: f32,
    /// How far the total exceeds the proposal (0 when it
    /// fits): the stack is wider than proposed because the
    /// children cannot shrink below their mins.
    pub overflow: f32,
}

/// Negotiate main-axis sizes for `children` against
/// `proposed` (spacing already subtracted by the caller).
pub fn negotiate_axis5(
    children: &[LayoutChild5],
    axis: StackAxis3,
    proposed: f32,
) -> NegotiatedAxis5 {
    let mut sizes: Vec<f32> = children
        .iter()
        .map(|c| {
            c.main(axis, SizeKind::Ideal)
                .clamp(c.main(axis, SizeKind::Min), c.main(axis, SizeKind::Max))
        })
        .collect();
    let total: f32 = sizes.iter().sum();
    if proposed > total {
        // Grow: flexible children share the extra evenly,
        // capped at their max; what capped children cannot
        // take redistributes to the rest.
        let mut extra = proposed - total;
        loop {
            let takers: Vec<usize> = children
                .iter()
                .enumerate()
                .filter(|(i, c)| c.flexible && sizes[*i] < c.main(axis, SizeKind::Max))
                .map(|(i, _)| i)
                .collect();
            if takers.is_empty() || extra <= f32::EPSILON {
                break;
            }
            let share = extra / takers.len() as f32;
            let mut consumed = 0.0;
            for i in &takers {
                let room = children[*i].main(axis, SizeKind::Max) - sizes[*i];
                let take = share.min(room);
                sizes[*i] += take;
                consumed += take;
            }
            extra -= consumed;
            if consumed <= f32::EPSILON {
                break;
            }
        }
    } else if proposed < total {
        // Shrink: lowest priority first. Within one priority
        // tier, shrink proportionally to shrinkable room.
        let mut shortage = total - proposed;
        let mut tiers: Vec<f32> = children.iter().map(|c| c.priority).collect();
        tiers.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        tiers.dedup();
        for tier in tiers {
            if shortage <= f32::EPSILON {
                break;
            }
            let members: Vec<usize> = children
                .iter()
                .enumerate()
                .filter(|(i, c)| {
                    c.priority == tier && sizes[*i] > c.main(axis, SizeKind::Min)
                })
                .map(|(i, _)| i)
                .collect();
            let room: f32 = members
                .iter()
                .map(|i| sizes[*i] - children[*i].main(axis, SizeKind::Min))
                .sum();
            if room <= f32::EPSILON {
                continue;
            }
            let cut = shortage.min(room);
            for i in &members {
                let share = (sizes[*i] - children[*i].main(axis, SizeKind::Min)) / room;
                sizes[*i] -= cut * share;
            }
            shortage -= cut;
        }
    }
    let total: f32 = sizes.iter().sum();
    NegotiatedAxis5 {
        sizes,
        total,
        overflow: (total - proposed).max(0.0),
    }
}

/// Lay out a stack: negotiate the main axis, place children
/// in order with `spacing`, and align each child on the
/// cross axis inside the proposal. When the negotiated
/// total is smaller than the proposal, the leftover is
/// placed by `alignment` (leading, center, trailing).
pub fn layout_stack5(
    children: &[LayoutChild5],
    axis: StackAxis3,
    proposal: CGSize,
    spacing: f32,
    alignment: Alignment3,
) -> Vec<CGRect> {
    if children.is_empty() {
        return Vec::new();
    }
    let (proposed_main, proposed_cross) = match axis {
        StackAxis3::Horizontal => (proposal.width, proposal.height),
        StackAxis3::Vertical => (proposal.height, proposal.width),
    };
    let spacing_total = spacing * (children.len() - 1) as f32;
    let negotiated = negotiate_axis5(children, axis, (proposed_main - spacing_total).max(0.0));
    let content_main = negotiated.total + spacing_total;
    let mut cursor = match alignment {
        Alignment3::Leading => 0.0,
        Alignment3::Center => ((proposed_main - content_main) / 2.0).max(0.0),
        Alignment3::Trailing => (proposed_main - content_main).max(0.0),
    };
    let mut frames = Vec::new();
    for (child, main_size) in children.iter().zip(negotiated.sizes.iter()) {
        let cross_size = child
            .cross_ideal(axis)
            .min(child.cross_max(axis))
            .min(proposed_cross);
        let cross_offset = match alignment {
            Alignment3::Leading => 0.0,
            Alignment3::Center => ((proposed_cross - cross_size) / 2.0).max(0.0),
            Alignment3::Trailing => (proposed_cross - cross_size).max(0.0),
        };
        let frame = match axis {
            StackAxis3::Horizontal => CGRect {
                origin: CGPoint::new(cursor, cross_offset),
                size: CGSize::new(*main_size, cross_size),
            },
            StackAxis3::Vertical => CGRect {
                origin: CGPoint::new(cross_offset, cursor),
                size: CGSize::new(cross_size, *main_size),
            },
        };
        frames.push(frame);
        cursor += main_size + spacing;
    }
    frames
}

// ---------------------------------------------------------------------
// Environment scopes
// ---------------------------------------------------------------------

/// A root-to-leaf chain of environment scopes. The nearest
/// scope defining a key wins; outer definitions of the
/// same key are shadowed.
#[derive(Debug, Clone, Default)]
pub struct EnvChain5 {
    scopes: Vec<HashMap<String, String>>,
}

impl EnvChain5 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Append a scope at the leaf end.
    pub fn push_scope(&mut self, entries: Vec<(String, String)>) {
        self.scopes.push(entries.into_iter().collect());
    }

    /// Append a single-key override scope, the
    /// `.environment(key, value)` shape.
    pub fn with(mut self, key: &str, value: &str) -> Self {
        self.push_scope(vec![(key.to_string(), value.to_string())]);
        self
    }

    pub fn resolve(&self, key: &str) -> Option<&str> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(key).map(|v| v.as_str()))
    }

    /// The effective value of every key in the chain.
    pub fn effective_values(&self) -> HashMap<String, String> {
        let mut out = HashMap::new();
        for scope in &self.scopes {
            for (key, value) in scope {
                out.insert(key.clone(), value.clone());
            }
        }
        out
    }

    /// Keys defined in more than one scope, sorted: the
    /// outer definitions are shadowed.
    pub fn shadowed_keys(&self) -> Vec<String> {
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for scope in &self.scopes {
            for key in scope.keys() {
                *counts.entry(key.as_str()).or_default() += 1;
            }
        }
        let mut shadowed: Vec<String> = counts
            .into_iter()
            .filter(|(_, count)| *count > 1)
            .map(|(key, _)| key.to_string())
            .collect();
        shadowed.sort();
        shadowed
    }

    pub fn scope_count(&self) -> usize {
        self.scopes.len()
    }
}

/// One key whose effective value differs between chains.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvChange5 {
    pub key: String,
    pub from: Option<String>,
    pub to: Option<String>,
}

/// The keys a subtree must re-render for when the chain
/// changes from `old` to `new`, sorted by key.
pub fn env_diff5(old: &EnvChain5, new: &EnvChain5) -> Vec<EnvChange5> {
    let old_values = old.effective_values();
    let new_values = new.effective_values();
    let mut keys: Vec<&str> = old_values
        .keys()
        .chain(new_values.keys())
        .map(|k| k.as_str())
        .collect();
    keys.sort();
    keys.dedup();
    keys.into_iter()
        .filter_map(|key| {
            let from = old_values.get(key).cloned();
            let to = new_values.get(key).cloned();
            if from != to {
                Some(EnvChange5 {
                    key: key.to_string(),
                    from,
                    to,
                })
            } else {
                None
            }
        })
        .collect()
}

// ---------------------------------------------------------------------
// Transaction merging
// ---------------------------------------------------------------------

/// Merge consecutive records that share one animation.
/// Within a merged record, a property keeps its first
/// `from` and its last `to`; a change that ends where it
/// started is dropped. Unanimated records never merge and
/// act as barriers. Property order is first occurrence;
/// the merged depth is the deepest of the run.
pub fn merge_transactions5(records: &[TransactionRecord4]) -> Vec<TransactionRecord4> {
    let mut merged: Vec<TransactionRecord4> = Vec::new();
    for record in records {
        let can_merge = match (merged.last(), record.animation) {
            (Some(previous), Some(animation)) => previous.animation == Some(animation),
            _ => false,
        };
        if can_merge {
            let previous = merged.last_mut().expect("checked above");
            previous.nested_depth = previous.nested_depth.max(record.nested_depth);
            for change in &record.changes {
                match previous
                    .changes
                    .iter_mut()
                    .find(|c| c.property == change.property)
                {
                    Some(existing) => existing.to = change.to.clone(),
                    None => previous.changes.push(change.clone()),
                }
            }
            previous.changes.retain(|c| c.from != c.to);
        } else {
            let mut fresh = record.clone();
            fresh.changes.retain(|c| c.from != c.to);
            merged.push(fresh);
        }
    }
    merged
}

/// Sample a merged record's property at `elapsed_ms`: the
/// numeric interpolation of its `from`/`to` under the
/// record's animation. `None` when the property is absent,
/// non-numeric, or the record is unanimated.
pub fn sample_transaction5(
    record: &TransactionRecord4,
    property: &str,
    elapsed_ms: u64,
) -> Option<f64> {
    let animation = record.animation?;
    let change = record.changes.iter().find(|c| c.property == property)?;
    let from: f64 = change.from.parse().ok()?;
    let to: f64 = change.to.parse().ok()?;
    Some(animated_value(from, to, animation, elapsed_ms))
}

/// Build one property change (test and caller convenience).
pub fn property_change5(property: &str, from: &str, to: &str) -> PropertyChange4 {
    PropertyChange4 {
        property: property.to_string(),
        from: from.to_string(),
        to: to.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Animation;

    fn tree() -> ViewSpec5 {
        ViewSpec5::new("VStack")
            .child(ViewSpec5::new("Text").id("title").prop("text", "Hello"))
            .child(ViewSpec5::new("Button").id("go").prop("label", "Go"))
            .child(ViewSpec5::new("Text").prop("text", "Footer"))
    }

    #[test]
    fn diff_classifies_insert_update_replace_remove() {
        let old = tree();
        let new = ViewSpec5::new("VStack")
            .child(ViewSpec5::new("Text").id("title").prop("text", "Hello again"))
            .child(ViewSpec5::new("Toggle").id("go").prop("label", "Go"))
            .child(ViewSpec5::new("Image").id("badge"));
        let diff = diff_views5(&old, &new).unwrap();
        assert_eq!(diff.inserted, vec!["id:badge"]);
        // The structural footer is gone.
        assert_eq!(diff.removed, vec!["root/2:Text"]);
        assert_eq!(diff.updated.len(), 1);
        assert_eq!(diff.updated[0].identity, "id:title");
        assert_eq!(
            diff.updated[0].prop_changes,
            vec![PropChange5 {
                key: "text".to_string(),
                from: Some("Hello".to_string()),
                to: Some("Hello again".to_string()),
            }]
        );
        // Same id, Button became Toggle: replaced, not updated.
        assert_eq!(diff.replaced, vec!["id:go"]);
        assert_eq!(diff.unchanged, 1); // the VStack itself
        assert_eq!(diff.touched(), 4);
    }

    #[test]
    fn reorder_moves_only_what_left_the_lcs() {
        let old = ViewSpec5::new("VStack")
            .child(ViewSpec5::new("Text").id("a"))
            .child(ViewSpec5::new("Text").id("b"))
            .child(ViewSpec5::new("Text").id("c"));
        let new = ViewSpec5::new("VStack")
            .child(ViewSpec5::new("Text").id("c"))
            .child(ViewSpec5::new("Text").id("a"))
            .child(ViewSpec5::new("Text").id("b"));
        let diff = diff_views5(&old, &new).unwrap();
        assert_eq!(diff.moved, vec!["id:c"]);
        assert!(diff.inserted.is_empty());
        assert_eq!(diff.unchanged, 3); // root, a, b
    }

    #[test]
    fn duplicate_explicit_ids_are_an_error() {
        let bad = ViewSpec5::new("VStack")
            .child(ViewSpec5::new("Text").id("x"))
            .child(ViewSpec5::new("Text").id("x"));
        assert_eq!(
            diff_views5(&tree(), &bad),
            Err(ViewDiffError5::DuplicateId("x".to_string()))
        );
    }

    #[test]
    fn state_survives_updates_and_dies_with_replacements() {
        let old = tree();
        let mut store = StateStore5::new();
        for flat in flatten_views5(&old).unwrap() {
            store.set(&flat.identity, "state");
        }
        let new = ViewSpec5::new("VStack")
            .child(ViewSpec5::new("Text").id("title").prop("text", "Changed"))
            .child(ViewSpec5::new("Toggle").id("go"))
            .child(ViewSpec5::new("Image").id("badge"));
        let diff = diff_views5(&old, &new).unwrap();
        let report = store.apply_diff5(&diff, |_| "fresh".to_string());
        // Footer removed, go replaced: 2 dropped. Badge: 1
        // created. Root + title preserved.
        assert_eq!(report.dropped, 2);
        assert_eq!(report.created, 1);
        assert_eq!(report.preserved, 2);
        assert_eq!(store.get("id:title"), Some("state"));
        assert_eq!(store.get("id:badge"), Some("fresh"));
        assert_eq!(store.get("id:go"), None);
    }

    #[test]
    fn spacers_absorb_extra_and_caps_redistribute() {
        let mut capped = LayoutChild5::spacer("capped", 0.0);
        capped.max = CGSize::new(30.0, 30.0);
        let children = vec![
            LayoutChild5::fixed("label", CGSize::new(100.0, 20.0)),
            capped,
            LayoutChild5::spacer("spacer", 10.0),
        ];
        let negotiated = negotiate_axis5(&children, StackAxis3::Horizontal, 300.0);
        // Extra 190: even share 95 each, capped takes 30,
        // the remaining 65 redistributes to the spacer.
        assert_eq!(negotiated.sizes, vec![100.0, 30.0, 170.0]);
        assert_eq!(negotiated.total, 300.0);
        assert_eq!(negotiated.overflow, 0.0);
    }

    #[test]
    fn shortage_shrinks_lowest_priority_first() {
        let mut low = LayoutChild5::fixed("low", CGSize::new(100.0, 20.0));
        low.min = CGSize::new(40.0, 20.0);
        low.priority = 0.0;
        let mut high = LayoutChild5::fixed("high", CGSize::new(100.0, 20.0));
        high.min = CGSize::new(40.0, 20.0);
        high.priority = 10.0;
        let children = vec![low, high];
        let negotiated = negotiate_axis5(&children, StackAxis3::Horizontal, 150.0);
        // Shortage 50 comes entirely out of the low child.
        assert_eq!(negotiated.sizes, vec![50.0, 100.0]);
        // Below the combined mins, both sit at min and the
        // stack overflows the proposal.
        let negotiated = negotiate_axis5(&children, StackAxis3::Horizontal, 60.0);
        assert_eq!(negotiated.sizes, vec![40.0, 40.0]);
        assert_eq!(negotiated.overflow, 20.0);
    }

    #[test]
    fn stack_frames_place_children_with_alignment() {
        let children = vec![
            LayoutChild5::fixed("a", CGSize::new(50.0, 10.0)),
            LayoutChild5::spacer("s", 0.0),
            LayoutChild5::fixed("b", CGSize::new(50.0, 30.0)),
        ];
        let frames = layout_stack5(
            &children,
            StackAxis3::Horizontal,
            CGSize::new(200.0, 40.0),
            0.0,
            Alignment3::Center,
        );
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0].origin.x, 0.0);
        assert_eq!(frames[0].origin.y, 15.0); // centered cross-axis
        assert_eq!(frames[1].size.width, 100.0); // spacer took the slack
        assert_eq!(frames[2].origin.x, 150.0);
        assert_eq!(frames[2].origin.y, 5.0);
    }

    #[test]
    fn environment_shadowing_and_diff() {
        let root = EnvChain5::new()
            .with("colorScheme", "light")
            .with("fontSize", "17");
        let leaf = root.clone().with("colorScheme", "dark");
        assert_eq!(leaf.resolve("colorScheme"), Some("dark"));
        assert_eq!(leaf.resolve("fontSize"), Some("17"));
        assert_eq!(leaf.resolve("missing"), None);
        assert_eq!(leaf.shadowed_keys(), vec!["colorScheme"]);
        let changed = leaf.clone().with("fontSize", "20").with("locale", "en_IN");
        let diff = env_diff5(&leaf, &changed);
        assert_eq!(
            diff,
            vec![
                EnvChange5 {
                    key: "fontSize".to_string(),
                    from: Some("17".to_string()),
                    to: Some("20".to_string()),
                },
                EnvChange5 {
                    key: "locale".to_string(),
                    from: None,
                    to: Some("en_IN".to_string()),
                },
            ]
        );
    }

    #[test]
    fn transactions_merge_across_one_animation_only() {
        let animation = Animation::ease_in_out(300);
        let records = vec![
            TransactionRecord4 {
                animation: Some(animation),
                changes: vec![
                    property_change5("opacity", "0", "0.5"),
                    property_change5("scale", "1", "2"),
                ],
                nested_depth: 1,
            },
            TransactionRecord4 {
                animation: Some(animation),
                changes: vec![
                    property_change5("opacity", "0.5", "1"),
                    property_change5("scale", "2", "1"),
                ],
                nested_depth: 2,
            },
            TransactionRecord4 {
                animation: None,
                changes: vec![property_change5("opacity", "1", "0.25")],
                nested_depth: 0,
            },
            TransactionRecord4 {
                animation: Some(animation),
                changes: vec![property_change5("opacity", "0.25", "0.75")],
                nested_depth: 1,
            },
        ];
        let merged = merge_transactions5(&records);
        // The unanimated record is a barrier: 3 records out.
        assert_eq!(merged.len(), 3);
        // First from, last to; scale ends where it started
        // and drops out.
        assert_eq!(
            merged[0].changes,
            vec![property_change5("opacity", "0", "1")]
        );
        assert_eq!(merged[0].nested_depth, 2);
        assert_eq!(merged[1].animation, None);
        assert_eq!(
            sample_transaction5(&merged[0], "opacity", 300),
            Some(1.0)
        );
        assert_eq!(sample_transaction5(&merged[0], "opacity", 0), Some(0.0));
        assert_eq!(sample_transaction5(&merged[1], "opacity", 0), None);
        assert_eq!(sample_transaction5(&merged[0], "missing", 0), None);
    }
}
