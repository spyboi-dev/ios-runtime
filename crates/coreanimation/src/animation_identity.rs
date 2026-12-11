//! Animation identity pairing across view rebuilds.
//!
//! SwiftUI-style diffing rebuilds a view tree and must pair the
//! old tree's animated values with the new tree's so a changed
//! value animates instead of snapping. Pairing keys are
//! `role@<structural index path>`: the role alone (or role plus
//! depth) collides when two wrappers of the same role sit at
//! one depth — two `.offset` wrappers both key `offset@6` — and
//! a duplicate-key guard that aborts on collision drops the
//! whole rebuild's animations. Structural index paths are
//! unique by construction, and a duplicate identity here skips
//! only that one pairing, never the rebuild.
//!
//! Old values are snapshotted only for subtrees rendered under
//! an animation context (the `.animation(_:value:)` rule): a
//! value outside any animation context snaps to its new value.
//! Applying a rebuild is two-phase: phase one writes the old
//! values as the presentation state and commits, phase two
//! starts animations from those committed values toward the
//! new ones. Skipping phase one starts interpolation from the
//! new value and runs it backwards.

use std::collections::{BTreeMap, HashMap};

use crate::CALayer;

/// Animatable scalar values by property name (`opacity`,
/// `position.x`, `position.y`, `cornerRadius`, ...).
pub type AnimatableValues = BTreeMap<String, f32>;

/// An animation spec attached to a subtree root: every
/// descendant value change under it animates over `duration`
/// seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnimationSpec {
    pub duration: f64,
}

impl AnimationSpec {
    pub fn new(duration: f64) -> Self {
        Self {
            duration: duration.max(0.0),
        }
    }
}

/// One node of a host-side view tree snapshot: the shape
/// SwiftUI diffing hands to the layer layer on each rebuild.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewNode {
    pub role: String,
    pub values: AnimatableValues,
    /// Set when this node carries `.animation(_:value:)`; the
    /// animation context covers this node and its descendants.
    pub animation: Option<AnimationSpec>,
    pub children: Vec<ViewNode>,
}

impl ViewNode {
    pub fn new(role: &str) -> Self {
        Self {
            role: role.to_string(),
            values: AnimatableValues::new(),
            animation: None,
            children: Vec::new(),
        }
    }

    pub fn with_value(mut self, property: &str, value: f32) -> Self {
        self.values.insert(property.to_string(), value);
        self
    }

    pub fn with_animation(mut self, duration: f64) -> Self {
        self.animation = Some(AnimationSpec::new(duration));
        self
    }

    pub fn with_child(mut self, child: ViewNode) -> Self {
        self.children.push(child);
        self
    }
}

/// A structural index path from the tree root: `[]` is the
/// root, `[2, 0]` is the first child of the third child.
pub type StructuralPath = Vec<u32>;

/// The pairing key for one animated node: role plus structural
/// index path, rendered `role@0.2.1`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IdentityKey {
    pub role: String,
    pub path: StructuralPath,
}

impl IdentityKey {
    pub fn new(role: &str, path: StructuralPath) -> Self {
        Self {
            role: role.to_string(),
            path,
        }
    }

    pub fn render(&self) -> String {
        let mut out = self.role.clone();
        out.push('@');
        for (i, index) in self.path.iter().enumerate() {
            if i > 0 {
                out.push('.');
            }
            out.push_str(&index.to_string());
        }
        out
    }
}

/// One paired value change: animate `property` of the node at
/// `key` from `from` to `to` over `duration` seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct PairedAnimation {
    pub key: IdentityKey,
    pub property: String,
    pub from: f32,
    pub to: f32,
    pub duration: f64,
}

/// The outcome of pairing one rebuild.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PairingResult {
    pub animations: Vec<PairedAnimation>,
    /// Pairings skipped because the identity was already
    /// claimed. A duplicate never aborts the rebuild.
    pub duplicates_skipped: usize,
    /// Values that snapped (outside any animation context, or
    /// unchanged values are not counted here).
    pub snapped: usize,
}

fn walk(
    node: &ViewNode,
    path: &mut StructuralPath,
    context: Option<AnimationSpec>,
    visit: &mut impl FnMut(&ViewNode, &StructuralPath, Option<AnimationSpec>),
) {
    let context = node.animation.or(context);
    visit(node, path, context);
    for (index, child) in node.children.iter().enumerate() {
        path.push(index as u32);
        walk(child, path, context, visit);
        path.pop();
    }
}

/// Snapshot the old values of every node rendered under an
/// animation context, keyed by identity. Nodes outside any
/// animation context contribute nothing: their values snap on
/// rebuild, matching `.animation(_:value:)`.
pub fn snapshot_old_values(root: &ViewNode) -> HashMap<IdentityKey, AnimatableValues> {
    let mut out = HashMap::new();
    walk(root, &mut Vec::new(), None, &mut |node, path, context| {
        if context.is_some() && !node.values.is_empty() {
            out.insert(
                IdentityKey::new(&node.role, path.clone()),
                node.values.clone(),
            );
        }
    });
    out
}

/// Pair a rebuild: for every new-tree node under an animation
/// context whose identity has an old snapshot, each changed
/// property becomes one animation. Changed values outside an
/// animation context snap (counted, not animated). A duplicate
/// identity in the new tree skips only that node's pairing.
pub fn pair_rebuild(old: &ViewNode, new: &ViewNode) -> PairingResult {
    let snapshot = snapshot_old_values(old);
    let mut result = PairingResult::default();
    let mut claimed: std::collections::HashSet<IdentityKey> = std::collections::HashSet::new();
    walk(new, &mut Vec::new(), None, &mut |node, path, context| {
        let key = IdentityKey::new(&node.role, path.clone());
        if !claimed.insert(key.clone()) {
            result.duplicates_skipped += 1;
            return;
        }
        let Some(old_values) = snapshot.get(&key) else {
            return;
        };
        for (property, &to) in &node.values {
            let Some(&from) = old_values.get(property) else {
                continue;
            };
            if (from - to).abs() <= f32::EPSILON {
                continue;
            }
            match context {
                Some(spec) => result.animations.push(PairedAnimation {
                    key: key.clone(),
                    property: property.clone(),
                    from,
                    to,
                    duration: spec.duration,
                }),
                None => result.snapped += 1,
            }
        }
    });
    result
}

/// A running set of paired animations with two-phase apply.
///
/// Phase one (`begin`) commits the old values as the current
/// presentation state. Phase two (`tick`) interpolates from
/// those committed values toward the targets. `current` always
/// reports phase one's values until the first tick, so a frame
/// rendered between the phases shows the old state, and
/// interpolation moves monotonically toward each target.
#[derive(Debug, Clone, Default)]
pub struct AnimationEngine {
    animations: Vec<PairedAnimation>,
    elapsed: f64,
    /// Presentation values committed by phase one, by
    /// (identity, property).
    committed: BTreeMap<(String, String), f32>,
}

impl AnimationEngine {
    /// Phase one: commit old values, arm the animations.
    pub fn begin(pairing: PairingResult) -> Self {
        let mut committed = BTreeMap::new();
        for animation in &pairing.animations {
            committed.insert(
                (animation.key.render(), animation.property.clone()),
                animation.from,
            );
        }
        Self {
            animations: pairing.animations,
            elapsed: 0.0,
            committed,
        }
    }

    pub fn animations(&self) -> &[PairedAnimation] {
        &self.animations
    }

    /// Advance the clock; returns true while any animation is
    /// still running.
    pub fn tick(&mut self, dt: f64) -> bool {
        self.elapsed += dt.max(0.0);
        self.animations
            .iter()
            .any(|a| a.duration > 0.0 && self.elapsed < a.duration)
    }

    /// The presentation value of one animated property now.
    pub fn current(&self, key: &IdentityKey, property: &str) -> Option<f32> {
        let animation = self
            .animations
            .iter()
            .find(|a| &a.key == key && a.property == property)?;
        if animation.duration <= 0.0 {
            return Some(animation.to);
        }
        let t = (self.elapsed / animation.duration).clamp(0.0, 1.0) as f32;
        Some(animation.from + (animation.to - animation.from) * t)
    }

    /// The phase-one committed value, before any tick.
    pub fn committed(&self, key: &IdentityKey, property: &str) -> Option<f32> {
        self.committed
            .get(&(key.render(), property.to_string()))
            .copied()
    }

    /// Write current presentation values into the layer tree:
    /// each identity path walks `sublayers` by index and sets
    /// the named property (`opacity`, `position.x`,
    /// `position.y`, `cornerRadius`).
    pub fn apply_to_layer_tree(&self, root: &mut CALayer) {
        for animation in &self.animations {
            let Some(value) = self.current(&animation.key, &animation.property) else {
                continue;
            };
            let Some(layer) = layer_at_path(root, &animation.key.path) else {
                continue;
            };
            match animation.property.as_str() {
                "opacity" => layer.opacity = value.clamp(0.0, 1.0),
                "position.x" => {
                    let y = layer.position.y;
                    layer.set_position_anchor(
                        coregraphics::CGPoint::new(value, y),
                        layer.anchor_point,
                    );
                }
                "position.y" => {
                    let x = layer.position.x;
                    layer.set_position_anchor(
                        coregraphics::CGPoint::new(x, value),
                        layer.anchor_point,
                    );
                }
                "cornerRadius" => layer.corner_radius = value.max(0.0),
                _ => {}
            }
        }
    }
}

fn layer_at_path<'a>(root: &'a mut CALayer, path: &[u32]) -> Option<&'a mut CALayer> {
    let mut current = root;
    for &index in path {
        current = current.sublayers.get_mut(index as usize)?;
    }
    Some(current)
}

#[cfg(test)]
mod tests {
    use super::*;
    use coregraphics::CGRect;

    fn offset_pair(x0: f32, x1: f32) -> ViewNode {
        ViewNode::new("stack")
            .with_child(
                ViewNode::new("offset")
                    .with_value("position.x", x0)
                    .with_animation(0.3),
            )
            .with_child(
                ViewNode::new("offset")
                    .with_value("position.x", x1)
                    .with_animation(0.3),
            )
    }

    #[test]
    fn identity_keys_use_structural_paths() {
        let a = IdentityKey::new("offset", vec![0]);
        let b = IdentityKey::new("offset", vec![1]);
        assert_eq!(a.render(), "offset@0");
        assert_eq!(b.render(), "offset@1");
        assert_ne!(a, b);
        assert_eq!(
            IdentityKey::new("offset", vec![2, 0, 1]).render(),
            "offset@2.0.1"
        );
    }

    #[test]
    fn same_role_siblings_pair_independently() {
        let old = offset_pair(0.0, 10.0);
        let new = offset_pair(40.0, 90.0);
        let pairing = pair_rebuild(&old, &new);
        assert_eq!(pairing.animations.len(), 2);
        assert_eq!(pairing.duplicates_skipped, 0);
        let first = &pairing.animations[0];
        assert_eq!(first.key.render(), "offset@0");
        assert_eq!((first.from, first.to), (0.0, 40.0));
        let second = &pairing.animations[1];
        assert_eq!(second.key.render(), "offset@1");
        assert_eq!((second.from, second.to), (10.0, 90.0));
    }

    #[test]
    fn values_outside_animation_context_snap() {
        let old =
            ViewNode::new("stack").with_child(ViewNode::new("label").with_value("opacity", 1.0));
        // Old snapshot has no animation context, so nothing is
        // snapshotted and the rebuild cannot animate it.
        assert!(snapshot_old_values(&old).is_empty());
        let new =
            ViewNode::new("stack").with_child(ViewNode::new("label").with_value("opacity", 0.0));
        let pairing = pair_rebuild(&old, &new);
        assert!(pairing.animations.is_empty());
    }

    #[test]
    fn animation_context_covers_descendants() {
        let old = ViewNode::new("stack")
            .with_animation(0.25)
            .with_child(ViewNode::new("label").with_value("opacity", 1.0));
        let new = ViewNode::new("stack")
            .with_animation(0.25)
            .with_child(ViewNode::new("label").with_value("opacity", 0.25));
        let pairing = pair_rebuild(&old, &new);
        assert_eq!(pairing.animations.len(), 1);
        assert_eq!(pairing.animations[0].key.render(), "label@0");
        assert_eq!(pairing.animations[0].duration, 0.25);
    }

    #[test]
    fn two_phase_apply_starts_from_old_values() {
        let pairing = pair_rebuild(&offset_pair(0.0, 10.0), &offset_pair(40.0, 90.0));
        let mut engine = AnimationEngine::begin(pairing);
        let k0 = IdentityKey::new("offset", vec![0]);
        // Phase one committed the old value; before any tick
        // the presentation value is the old one, not the new.
        assert_eq!(engine.committed(&k0, "position.x"), Some(0.0));
        assert_eq!(engine.current(&k0, "position.x"), Some(0.0));
        assert!(engine.tick(0.15));
        let mid = engine.current(&k0, "position.x").unwrap();
        assert!((mid - 20.0).abs() < 0.01, "mid {mid}");
        assert!(!engine.tick(0.15));
        assert_eq!(engine.current(&k0, "position.x"), Some(40.0));
    }

    #[test]
    fn interpolation_never_runs_backwards() {
        let pairing = pair_rebuild(&offset_pair(0.0, 10.0), &offset_pair(40.0, 90.0));
        let mut engine = AnimationEngine::begin(pairing);
        let k1 = IdentityKey::new("offset", vec![1]);
        let mut last = engine.current(&k1, "position.x").unwrap();
        for _ in 0..6 {
            engine.tick(0.05);
            let now = engine.current(&k1, "position.x").unwrap();
            assert!(now >= last, "backwards: {last} -> {now}");
            last = now;
        }
        assert_eq!(last, 90.0);
    }

    #[test]
    fn engine_writes_layer_tree_by_path() {
        let pairing = pair_rebuild(&offset_pair(0.0, 10.0), &offset_pair(40.0, 90.0));
        let mut engine = AnimationEngine::begin(pairing);
        let mut root = CALayer::new(
            crate::LayerId(1),
            "root",
            CGRect::new(0.0, 0.0, 200.0, 100.0),
        );
        root.sublayers.push(CALayer::new(
            crate::LayerId(2),
            "a",
            CGRect::new(0.0, 0.0, 20.0, 20.0),
        ));
        root.sublayers.push(CALayer::new(
            crate::LayerId(3),
            "b",
            CGRect::new(10.0, 0.0, 20.0, 20.0),
        ));
        engine.apply_to_layer_tree(&mut root);
        assert_eq!(root.sublayers[0].position.x, 0.0);
        assert_eq!(root.sublayers[1].position.x, 10.0);
        engine.tick(0.3);
        engine.apply_to_layer_tree(&mut root);
        assert_eq!(root.sublayers[0].position.x, 40.0);
        assert_eq!(root.sublayers[1].position.x, 90.0);
    }
}
