//! SwiftUI round 9: combined environment/preference
//! propagation, reparenting identity diffs, bezier and
//! spring animation sampling, and priority layout
//! distribution.
//!
//! Four models that build on the earlier rounds instead
//! of restating them:
//!
//! * One tree evaluation resolves the environment
//!   downward (nearest ancestor override wins, defaults
//!   underneath, shadowing reported) and reduces
//!   preferences upward per key (sum, max, min, first,
//!   last, count, average, product) at every node.
//!   Observers attached to a structural or named path
//!   receive a change event only when a key they observe
//!   actually changes between two tree versions: an
//!   environment key they read, or the preference value
//!   reduced over their own subtree. Round 4 resolved
//!   environment chains without a tree, and round 5
//!   reduced one preference key at a time with root-only
//!   change reporting; this round evaluates both
//!   directions together and scopes observers to their
//!   subtree.
//! * Identity diffing over nested explicit-id subtrees.
//!   An explicit id is the identity when declared;
//!   otherwise the identity is the structural path
//!   anchored at the nearest explicit ancestor (or the
//!   root), so structural descendants of a reparented
//!   explicit subtree keep their identity and state.
//!   The diff reports inserts, removes, prop updates,
//!   replacements (kind changed under one identity),
//!   and moves, distinguishing reparenting (the parent
//!   identity changed) from sibling reordering (outside
//!   the per-parent longest common subsequence).
//!   Duplicate explicit ids are refused. A state store
//!   carries state through surviving identities,
//!   including reparented ones, and a reconstruction
//!   check proves the diff rebuilds the new identity
//!   set from the old one.
//! * Animation sampling. Timing curves are cubic
//!   beziers solved numerically (Newton iteration with
//!   a bisection fallback), covering linear, ease-in,
//!   ease-out, ease-in-out, and custom control points
//!   with validated x coordinates. Springs accept both
//!   the `response`/`dampingFraction` form and the
//!   physical stiffness/damping/mass form, report value,
//!   velocity, and acceleration, and compute settle
//!   time, overshoot (analytic for a resting start,
//!   scan-refined otherwise), and retargeting that
//!   preserves value and velocity exactly. This
//!   replaces round 3's quadratic easings and extends
//!   round 6's `Spring6` with parameter validation,
//!   both parameterizations, and running-animation
//!   retargeting.
//! * Layout distribution over a stack's main axis with
//!   cross-axis sizing and alignment. Extra space is
//!   distributed by priority tier first (highest tier
//!   fills toward its maximums before lower tiers grow)
//!   and by flexibility weight inside a tier; shortages
//!   shrink the lowest priority tier first, in
//!   proportion to shrinkable room, down to each
//!   child's minimum. Fixed children never change size,
//!   spacers absorb what capped children cannot, and
//!   the result carries frames, main/cross offsets,
//!   overflow when minimums exceed the proposal, and
//!   leftover when maximums cap growth.

use crate::round4::ViewSpec5;
use crate::round6::Spring6;
use coregraphics::{CGPoint, CGRect, CGSize};
use std::collections::{HashMap, HashSet};

/// Preference values closer than this count as equal
/// for observer change detection.
pub const PREFERENCE_EPSILON9: f64 = 1e-9;
/// Bezier solver tolerance on the x coordinate.
pub const BEZIER_TOLERANCE9: f64 = 1e-7;

// ---------------------------------------------------------------------
// The shared view tree
// ---------------------------------------------------------------------

/// One node of the round 9 view tree. The same tree
/// drives environment/preference evaluation and
/// identity diffing: `env` holds environment overrides
/// set at this node, `prefs` holds preference emissions
/// made by this node, and `explicit_id` is the
/// `.id(...)` identity when declared.
#[derive(Debug, Clone, PartialEq)]
pub struct Node9 {
    pub name: String,
    pub kind: String,
    pub explicit_id: Option<String>,
    pub props: Vec<(String, String)>,
    pub env: Vec<(String, String)>,
    pub prefs: Vec<(String, f64)>,
    pub children: Vec<Node9>,
}

impl Node9 {
    pub fn new9(name: &str, kind: &str) -> Self {
        Self {
            name: name.to_string(),
            kind: kind.to_string(),
            explicit_id: None,
            props: Vec::new(),
            env: Vec::new(),
            prefs: Vec::new(),
            children: Vec::new(),
        }
    }

    pub fn id9(mut self, id: &str) -> Self {
        self.explicit_id = Some(id.to_string());
        self
    }

    pub fn prop9(mut self, key: &str, value: &str) -> Self {
        self.props.push((key.to_string(), value.to_string()));
        self
    }

    /// Set an environment override at this node.
    pub fn env9(mut self, key: &str, value: &str) -> Self {
        self.env.push((key.to_string(), value.to_string()));
        self
    }

    /// Emit a preference value from this node.
    pub fn pref9(mut self, key: &str, value: f64) -> Self {
        self.prefs.push((key.to_string(), value));
        self
    }

    pub fn child9(mut self, child: Node9) -> Self {
        self.children.push(child);
        self
    }

    pub fn children9(mut self, children: Vec<Node9>) -> Self {
        self.children.extend(children);
        self
    }
}

/// Convert a round 4 `ViewSpec5` tree into a round 9
/// tree, so existing spec trees evaluate and diff
/// under round 9 rules. A `preference:<key>` prop with
/// a numeric value becomes a preference emission (the
/// round 5 convention), an `env:<key>` prop becomes an
/// environment override, and every other prop carries
/// over unchanged. The node name is the spec kind, so
/// structural paths are the primary addressing form.
pub fn node_from_view_spec9(spec: &ViewSpec5) -> Node9 {
    let mut node = Node9::new9(&spec.kind, &spec.kind);
    node.explicit_id = spec.explicit_id.clone();
    for (key, value) in &spec.props {
        if let Some(pref_key) = key.strip_prefix("preference:") {
            if let Ok(parsed) = value.parse::<f64>() {
                node.prefs.push((pref_key.to_string(), parsed));
                continue;
            }
        }
        if let Some(env_key) = key.strip_prefix("env:") {
            node.env.push((env_key.to_string(), value.clone()));
            continue;
        }
        node.props.push((key.clone(), value.clone()));
    }
    node.children = spec.children.iter().map(node_from_view_spec9).collect();
    node
}

/// Structural path of a child: `root/0/1` style.
fn child_path9(parent: &str, index: usize) -> String {
    format!("{parent}/{index}")
}

/// Named path of a child: `root/<name>/<name>` style.
fn child_name_path9(parent: &str, name: &str) -> String {
    format!("{parent}/{name}")
}

/// True when `observer` addresses the node at
/// `path`/`name_path` (either addressing form works).
fn path_matches9(observer: &str, path: &str, name_path: &str) -> bool {
    observer == path || observer == name_path
}

// ---------------------------------------------------------------------
// 1. Environment + preference propagation
// ---------------------------------------------------------------------

/// How one preference key combines the values emitted
/// in a subtree. `First`/`Last` follow preorder
/// emission order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreferenceReducer9 {
    Sum,
    Max,
    Min,
    First,
    Last,
    Count,
    Average,
    Product,
}

/// Reduce `values` (preorder) with `reducer`. `None`
/// for an empty input: a subtree that emits nothing
/// has no reduced value, not a zero.
pub fn reduce_values9(values: &[f64], reducer: PreferenceReducer9) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    Some(match reducer {
        PreferenceReducer9::Sum => values.iter().sum(),
        PreferenceReducer9::Max => values.iter().copied().reduce(f64::max).unwrap(),
        PreferenceReducer9::Min => values.iter().copied().reduce(f64::min).unwrap(),
        PreferenceReducer9::First => values[0],
        PreferenceReducer9::Last => values[values.len() - 1],
        PreferenceReducer9::Count => values.len() as f64,
        PreferenceReducer9::Average => values.iter().sum::<f64>() / values.len() as f64,
        PreferenceReducer9::Product => values.iter().product(),
    })
}

/// An observer attached to one node, addressed by
/// structural path (`root/0/1`) or named path
/// (`root/Header/Title`). It observes the listed
/// environment keys (resolved at its node) and the
/// listed preference keys (reduced over its subtree).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observer9 {
    pub path: String,
    pub env_keys: Vec<String>,
    pub pref_keys: Vec<String>,
}

impl Observer9 {
    pub fn new9(path: &str) -> Self {
        Self {
            path: path.to_string(),
            env_keys: Vec::new(),
            pref_keys: Vec::new(),
        }
    }

    pub fn env9(mut self, key: &str) -> Self {
        self.env_keys.push(key.to_string());
        self
    }

    pub fn pref9(mut self, key: &str) -> Self {
        self.pref_keys.push(key.to_string());
        self
    }
}

/// Inputs for one propagation evaluation.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PropagationConfig9 {
    /// Environment defaults underneath every override.
    pub defaults: Vec<(String, String)>,
    /// Environment keys reported per node. Empty means
    /// every key that appears in the defaults or any
    /// override, sorted.
    pub env_keys: Vec<String>,
    /// Reducer per preference key. A key emitted
    /// without a configured reducer reduces by `Sum`.
    pub reducers: Vec<(String, PreferenceReducer9)>,
    pub observers: Vec<Observer9>,
}

impl PropagationConfig9 {
    pub fn new9() -> Self {
        Self::default()
    }

    pub fn default9(mut self, key: &str, value: &str) -> Self {
        self.defaults.push((key.to_string(), value.to_string()));
        self
    }

    pub fn env_key9(mut self, key: &str) -> Self {
        self.env_keys.push(key.to_string());
        self
    }

    pub fn reducer9(mut self, key: &str, reducer: PreferenceReducer9) -> Self {
        self.reducers.push((key.to_string(), reducer));
        self
    }

    pub fn observer9(mut self, observer: Observer9) -> Self {
        self.observers.push(observer);
        self
    }

    fn reducer_for9(&self, key: &str) -> PreferenceReducer9 {
        self.reducers
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, r)| *r)
            .unwrap_or(PreferenceReducer9::Sum)
    }
}

/// One resolved environment key at one node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvEntry9 {
    pub key: String,
    /// The effective value, or `None` when no override
    /// and no default defines the key.
    pub value: Option<String>,
    /// Structural path of the node whose override
    /// supplies the value; `None` for a default or a
    /// missing key.
    pub provider_path: Option<String>,
    /// True when the value comes from the defaults.
    pub from_default: bool,
    /// True when more than one override on the path
    /// defines the key, so an outer definition is
    /// shadowed by a nearer one.
    pub shadowed: bool,
}

/// The effective environment at one node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeEnvReport9 {
    pub path: String,
    pub name_path: String,
    pub name: String,
    pub depth: usize,
    /// One entry per reported key, in report order.
    pub env: Vec<EnvEntry9>,
}

impl NodeEnvReport9 {
    pub fn value9(&self, key: &str) -> Option<&str> {
        self.env
            .iter()
            .find(|e| e.key == key)
            .and_then(|e| e.value.as_deref())
    }

    pub fn entry9(&self, key: &str) -> Option<&EnvEntry9> {
        self.env.iter().find(|e| e.key == key)
    }

    /// Keys whose outer definition is shadowed here.
    pub fn shadowed_keys9(&self) -> Vec<&str> {
        self.env
            .iter()
            .filter(|e| e.shadowed)
            .map(|e| e.key.as_str())
            .collect()
    }
}

/// One preference emission, in preorder.
#[derive(Debug, Clone, PartialEq)]
pub struct PreferenceEmission9 {
    pub path: String,
    pub name_path: String,
    pub key: String,
    pub value: f64,
    /// Global preorder emission index.
    pub index: usize,
}

/// The reduced value of one key over one subtree.
#[derive(Debug, Clone, PartialEq)]
pub struct ReducedPreference9 {
    pub path: String,
    pub name_path: String,
    pub key: String,
    pub value: f64,
    /// Emissions of this key inside the subtree.
    pub emission_count: usize,
    pub reducer: PreferenceReducer9,
}

/// One preference key as one observer sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct ObserverPreference9 {
    pub key: String,
    /// Reduced over the observer's subtree; `None`
    /// when the subtree emits nothing or the observer
    /// path does not resolve.
    pub value: Option<f64>,
    pub emission_count: usize,
}

/// What one observer sees in one tree version.
#[derive(Debug, Clone, PartialEq)]
pub struct ObserverValue9 {
    pub observer_path: String,
    pub resolved_path: Option<String>,
    pub resolved_name_path: Option<String>,
    pub env: Vec<EnvEntry9>,
    pub preferences: Vec<ObserverPreference9>,
}

impl ObserverValue9 {
    pub fn env_value9(&self, key: &str) -> Option<&str> {
        self.env
            .iter()
            .find(|e| e.key == key)
            .and_then(|e| e.value.as_deref())
    }

    pub fn preference_value9(&self, key: &str) -> Option<f64> {
        self.preferences
            .iter()
            .find(|p| p.key == key)
            .and_then(|p| p.value)
    }
}

/// The result of evaluating one tree: per-node
/// effective environment, every preference emission,
/// every reduced preference entry, and what each
/// observer sees.
#[derive(Debug, Clone, PartialEq)]
pub struct PropagationReport9 {
    pub nodes: Vec<NodeEnvReport9>,
    pub emissions: Vec<PreferenceEmission9>,
    pub reduced: Vec<ReducedPreference9>,
    pub observers: Vec<ObserverValue9>,
}

impl PropagationReport9 {
    /// How many preference emissions the tree made.
    pub fn preference_count9(&self) -> usize {
        self.emissions.len()
    }

    /// How many (node, key) reduced entries exist.
    pub fn reduced_count9(&self) -> usize {
        self.reduced.len()
    }

    pub fn node9(&self, path: &str) -> Option<&NodeEnvReport9> {
        self.nodes
            .iter()
            .find(|n| path_matches9(path, &n.path, &n.name_path))
    }

    pub fn env_at9(&self, path: &str, key: &str) -> Option<&str> {
        self.node9(path).and_then(|n| n.value9(key))
    }

    /// The reduced value at the root for `key`.
    pub fn root_preference9(&self, key: &str) -> Option<f64> {
        self.preference_at9("root", key)
    }

    /// The reduced value over the subtree at `path`
    /// (structural or named) for `key`.
    pub fn preference_at9(&self, path: &str, key: &str) -> Option<f64> {
        self.reduced
            .iter()
            .find(|r| r.key == key && path_matches9(path, &r.path, &r.name_path))
            .map(|r| r.value)
    }

    /// Every reduced entry for `key`, in node preorder.
    pub fn reduced_for9(&self, key: &str) -> Vec<&ReducedPreference9> {
        self.reduced.iter().filter(|r| r.key == key).collect()
    }

    pub fn observer9(&self, path: &str) -> Option<&ObserverValue9> {
        self.observers.iter().find(|o| o.observer_path == path)
    }
}

fn collect_env_keys9(root: &Node9, config: &PropagationConfig9) -> Vec<String> {
    if !config.env_keys.is_empty() {
        let mut keys: Vec<String> = Vec::new();
        for key in config
            .env_keys
            .iter()
            .chain(config.observers.iter().flat_map(|o| o.env_keys.iter()))
        {
            if !keys.contains(key) {
                keys.push(key.clone());
            }
        }
        return keys;
    }
    let mut keys: Vec<String> = config.defaults.iter().map(|(k, _)| k.clone()).collect();
    fn walk9(node: &Node9, keys: &mut Vec<String>) {
        for (key, _) in &node.env {
            if !keys.contains(key) {
                keys.push(key.clone());
            }
        }
        for child in &node.children {
            walk9(child, keys);
        }
    }
    walk9(root, &mut keys);
    keys.sort();
    keys.dedup();
    keys
}

fn collect_pref_keys9(root: &Node9, config: &PropagationConfig9) -> Vec<String> {
    let mut keys: Vec<String> = config.reducers.iter().map(|(k, _)| k.clone()).collect();
    let mut emitted: Vec<String> = Vec::new();
    fn walk9(node: &Node9, emitted: &mut Vec<String>) {
        for (key, value) in &node.prefs {
            if value.is_finite() && !emitted.contains(key) {
                emitted.push(key.clone());
            }
        }
        for child in &node.children {
            walk9(child, emitted);
        }
    }
    walk9(root, &mut emitted);
    emitted.sort();
    for key in emitted {
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys
}

struct EnvScope9 {
    /// key -> (value, provider path)
    values: HashMap<String, (String, Option<String>)>,
    /// key -> number of override definitions on the path
    definitions: HashMap<String, usize>,
}

/// Evaluate one tree: resolve the environment downward
/// and reduce preferences upward in a single walk.
/// Non-finite preference emissions are ignored (they
/// are neither counted nor reduced).
pub fn evaluate_propagation9(root: &Node9, config: &PropagationConfig9) -> PropagationReport9 {
    let env_keys = collect_env_keys9(root, config);
    let pref_keys = collect_pref_keys9(root, config);
    let defaults: HashMap<String, String> = config.defaults.iter().cloned().collect();

    let mut nodes: Vec<NodeEnvReport9> = Vec::new();
    let mut emissions: Vec<PreferenceEmission9> = Vec::new();
    // (path, name_path, key) -> subtree values, filled post-order.
    let mut subtree_values: HashMap<(String, String), Vec<f64>> = HashMap::new();
    let mut node_order: Vec<(String, String)> = Vec::new();

    fn walk9(
        node: &Node9,
        path: &str,
        name_path: &str,
        depth: usize,
        env_keys: &[String],
        defaults: &HashMap<String, String>,
        scope: &mut EnvScope9,
        nodes: &mut Vec<NodeEnvReport9>,
        emissions: &mut Vec<PreferenceEmission9>,
        subtree_values: &mut HashMap<(String, String), Vec<f64>>,
        node_order: &mut Vec<(String, String)>,
    ) -> HashMap<String, Vec<f64>> {
        // Apply this node's overrides over the inherited
        // scope, remembering what to restore afterwards.
        let mut saved: Vec<(String, Option<(String, Option<String>)>, usize)> = Vec::new();
        for (key, value) in &node.env {
            if !saved.iter().any(|(k, _, _)| k == key) {
                saved.push((
                    key.clone(),
                    scope.values.get(key).cloned(),
                    scope.definitions.get(key).copied().unwrap_or(0),
                ));
            }
            scope
                .values
                .insert(key.clone(), (value.clone(), Some(path.to_string())));
            *scope.definitions.entry(key.clone()).or_default() += 1;
        }

        let env: Vec<EnvEntry9> = env_keys
            .iter()
            .map(|key| {
                let shadowed = scope.definitions.get(key).copied().unwrap_or(0) > 1;
                match scope.values.get(key) {
                    Some((value, provider)) => EnvEntry9 {
                        key: key.clone(),
                        value: Some(value.clone()),
                        provider_path: provider.clone(),
                        from_default: false,
                        shadowed,
                    },
                    None => match defaults.get(key) {
                        Some(value) => EnvEntry9 {
                            key: key.clone(),
                            value: Some(value.clone()),
                            provider_path: None,
                            from_default: true,
                            shadowed,
                        },
                        None => EnvEntry9 {
                            key: key.clone(),
                            value: None,
                            provider_path: None,
                            from_default: false,
                            shadowed,
                        },
                    },
                }
            })
            .collect();
        nodes.push(NodeEnvReport9 {
            path: path.to_string(),
            name_path: name_path.to_string(),
            name: node.name.clone(),
            depth,
            env,
        });
        node_order.push((path.to_string(), name_path.to_string()));

        let mut own: HashMap<String, Vec<f64>> = HashMap::new();
        for (key, value) in &node.prefs {
            if !value.is_finite() {
                continue;
            }
            let index = emissions.len();
            emissions.push(PreferenceEmission9 {
                path: path.to_string(),
                name_path: name_path.to_string(),
                key: key.clone(),
                value: *value,
                index,
            });
            own.entry(key.clone()).or_default().push(*value);
        }

        let mut subtree = own;
        for (index, child) in node.children.iter().enumerate() {
            let child_values = walk9(
                child,
                &child_path9(path, index),
                &child_name_path9(name_path, &child.name),
                depth + 1,
                env_keys,
                defaults,
                scope,
                nodes,
                emissions,
                subtree_values,
                node_order,
            );
            for (key, values) in child_values {
                subtree.entry(key).or_default().extend(values);
            }
        }
        for (key, values) in &subtree {
            subtree_values.insert((path.to_string(), key.clone()), values.clone());
        }

        // Restore the inherited scope for siblings.
        for (key, previous, definitions) in saved {
            match previous {
                Some(value) => {
                    scope.values.insert(key.clone(), value);
                }
                None => {
                    scope.values.remove(&key);
                }
            }
            if definitions == 0 {
                scope.definitions.remove(&key);
            } else {
                scope.definitions.insert(key, definitions);
            }
        }
        subtree
    }

    let mut scope = EnvScope9 {
        values: HashMap::new(),
        definitions: HashMap::new(),
    };
    walk9(
        root,
        "root",
        "root",
        0,
        &env_keys,
        &defaults,
        &mut scope,
        &mut nodes,
        &mut emissions,
        &mut subtree_values,
        &mut node_order,
    );

    let mut reduced: Vec<ReducedPreference9> = Vec::new();
    for (path, name_path) in &node_order {
        for key in &pref_keys {
            if let Some(values) = subtree_values.get(&(path.clone(), key.clone())) {
                let reducer = config.reducer_for9(key);
                if let Some(value) = reduce_values9(values, reducer) {
                    reduced.push(ReducedPreference9 {
                        path: path.clone(),
                        name_path: name_path.clone(),
                        key: key.clone(),
                        value,
                        emission_count: values.len(),
                        reducer,
                    });
                }
            }
        }
    }

    let observers: Vec<ObserverValue9> = config
        .observers
        .iter()
        .map(|observer| {
            let node = nodes
                .iter()
                .find(|n| path_matches9(&observer.path, &n.path, &n.name_path));
            let env: Vec<EnvEntry9> = observer
                .env_keys
                .iter()
                .map(|key| match node.and_then(|n| n.entry9(key)) {
                    Some(entry) => entry.clone(),
                    None => EnvEntry9 {
                        key: key.clone(),
                        value: None,
                        provider_path: None,
                        from_default: false,
                        shadowed: false,
                    },
                })
                .collect();
            let preferences: Vec<ObserverPreference9> = observer
                .pref_keys
                .iter()
                .map(|key| {
                    let entry = node.and_then(|n| {
                        reduced
                            .iter()
                            .find(|r| &r.key == key && r.path == n.path)
                    });
                    ObserverPreference9 {
                        key: key.clone(),
                        value: entry.map(|r| r.value),
                        emission_count: entry.map(|r| r.emission_count).unwrap_or(0),
                    }
                })
                .collect();
            ObserverValue9 {
                observer_path: observer.path.clone(),
                resolved_path: node.map(|n| n.path.clone()),
                resolved_name_path: node.map(|n| n.name_path.clone()),
                env,
                preferences,
            }
        })
        .collect();

    PropagationReport9 {
        nodes,
        emissions,
        reduced,
        observers,
    }
}

/// Which direction a change event came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind9 {
    Environment,
    Preference,
}

/// One observed value, tagged by direction.
#[derive(Debug, Clone, PartialEq)]
pub enum ObservedValue9 {
    Env(Option<String>),
    Pref(Option<f64>),
}

/// One observer notification: the observed key changed
/// between the two tree versions.
#[derive(Debug, Clone, PartialEq)]
pub struct ChangeEvent9 {
    pub observer_path: String,
    pub kind: ChangeKind9,
    pub key: String,
    pub old_env: Option<String>,
    pub new_env: Option<String>,
    pub old_preference: Option<f64>,
    pub new_preference: Option<f64>,
}

impl ChangeEvent9 {
    pub fn old_value9(&self) -> ObservedValue9 {
        match self.kind {
            ChangeKind9::Environment => ObservedValue9::Env(self.old_env.clone()),
            ChangeKind9::Preference => ObservedValue9::Pref(self.old_preference),
        }
    }

    pub fn new_value9(&self) -> ObservedValue9 {
        match self.kind {
            ChangeKind9::Environment => ObservedValue9::Env(self.new_env.clone()),
            ChangeKind9::Preference => ObservedValue9::Pref(self.new_preference),
        }
    }
}

fn preference_changed9(old: Option<f64>, new: Option<f64>) -> bool {
    match (old, new) {
        (None, None) => false,
        (Some(a), Some(b)) => (a - b).abs() > PREFERENCE_EPSILON9,
        _ => true,
    }
}

/// The change events between two evaluations: one per
/// (observer, observed key) whose value differs.
/// Observers are matched by their declared path, in
/// config order; environment events precede preference
/// events for each observer.
pub fn propagation_events9(
    old: &PropagationReport9,
    new: &PropagationReport9,
    observers: &[Observer9],
) -> Vec<ChangeEvent9> {
    let mut events = Vec::new();
    for observer in observers {
        let old_value = old.observer9(&observer.path);
        let new_value = new.observer9(&observer.path);
        for key in &observer.env_keys {
            let from = old_value.and_then(|o| o.env_value9(key)).map(str::to_string);
            let to = new_value.and_then(|o| o.env_value9(key)).map(str::to_string);
            if from != to {
                events.push(ChangeEvent9 {
                    observer_path: observer.path.clone(),
                    kind: ChangeKind9::Environment,
                    key: key.clone(),
                    old_env: from,
                    new_env: to,
                    old_preference: None,
                    new_preference: None,
                });
            }
        }
        for key in &observer.pref_keys {
            let from = old_value.and_then(|o| o.preference_value9(key));
            let to = new_value.and_then(|o| o.preference_value9(key));
            if preference_changed9(from, to) {
                events.push(ChangeEvent9 {
                    observer_path: observer.path.clone(),
                    kind: ChangeKind9::Preference,
                    key: key.clone(),
                    old_env: None,
                    new_env: None,
                    old_preference: from,
                    new_preference: to,
                });
            }
        }
    }
    events
}

/// Two evaluations plus the events between them.
#[derive(Debug, Clone, PartialEq)]
pub struct PropagationComparison9 {
    pub old: PropagationReport9,
    pub new: PropagationReport9,
    pub events: Vec<ChangeEvent9>,
}

impl PropagationComparison9 {
    pub fn event_count9(&self) -> usize {
        self.events.len()
    }

    pub fn events_for9(&self, observer_path: &str) -> Vec<&ChangeEvent9> {
        self.events
            .iter()
            .filter(|e| e.observer_path == observer_path)
            .collect()
    }
}

/// Evaluate two tree versions under one config and
/// report the observer change events between them.
pub fn compare_propagation9(
    old: &Node9,
    new: &Node9,
    config: &PropagationConfig9,
) -> PropagationComparison9 {
    let old_report = evaluate_propagation9(old, config);
    let new_report = evaluate_propagation9(new, config);
    let events = propagation_events9(&old_report, &new_report, &config.observers);
    PropagationComparison9 {
        old: old_report,
        new: new_report,
        events,
    }
}

// ---------------------------------------------------------------------
// 2. View identity diffing with reparenting
// ---------------------------------------------------------------------

/// Which tree a diff error came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeSide9 {
    Old,
    New,
    /// A single-tree flatten, not part of a diff.
    Tree,
}

/// Why a flatten or diff could not be computed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffError9 {
    /// Two views in one tree carry the same explicit id.
    DuplicateExplicitId {
        id: String,
        side: TreeSide9,
        first_path: String,
        second_path: String,
    },
}

impl std::fmt::Display for DiffError9 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DuplicateExplicitId {
                id,
                side,
                first_path,
                second_path,
            } => write!(
                f,
                "duplicate explicit id {id} in {side:?} tree at {first_path} and {second_path}"
            ),
        }
    }
}

impl std::error::Error for DiffError9 {}

/// One flattened node: its identity and where it sits.
///
/// Identity rules: an explicit id gives `id:<id>`;
/// the root without an id is `root`; any other node
/// without an id is `<anchor>/<index>:<kind>`, where
/// the anchor is the nearest explicit ancestor's
/// identity, or the structural identity chain from the
/// root when there is none. Structural descendants of
/// an explicit subtree therefore keep their identity
/// when the subtree is reparented.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlatNode9 {
    pub identity: String,
    pub explicit: bool,
    pub explicit_id: Option<String>,
    pub kind: String,
    pub name: String,
    pub path: String,
    pub name_path: String,
    pub parent_identity: Option<String>,
    pub parent_path: Option<String>,
    pub index_in_parent: usize,
    pub depth: usize,
    pub preorder_index: usize,
    pub props: Vec<(String, String)>,
}

/// Flatten a tree in preorder, assigning identities.
/// Duplicate explicit ids are refused.
pub fn flatten_nodes9(root: &Node9) -> Result<Vec<FlatNode9>, DiffError9> {
    flatten_side9(root, TreeSide9::Tree)
}

fn flatten_side9(root: &Node9, side: TreeSide9) -> Result<Vec<FlatNode9>, DiffError9> {
    let mut out: Vec<FlatNode9> = Vec::new();
    let mut seen: HashMap<String, String> = HashMap::new();
    fn walk9(
        node: &Node9,
        path: &str,
        name_path: &str,
        anchor: &str,
        parent_identity: Option<&str>,
        parent_path: Option<&str>,
        index_in_parent: usize,
        depth: usize,
        side: TreeSide9,
        seen: &mut HashMap<String, String>,
        out: &mut Vec<FlatNode9>,
    ) -> Result<(), DiffError9> {
        let (identity, explicit) = match &node.explicit_id {
            Some(id) => {
                if let Some(first_path) = seen.get(id) {
                    return Err(DiffError9::DuplicateExplicitId {
                        id: id.clone(),
                        side,
                        first_path: first_path.clone(),
                        second_path: path.to_string(),
                    });
                }
                seen.insert(id.clone(), path.to_string());
                (format!("id:{id}"), true)
            }
            None => {
                if depth == 0 {
                    ("root".to_string(), false)
                } else {
                    (format!("{anchor}/{index_in_parent}:{}", node.kind), false)
                }
            }
        };
        let preorder_index = out.len();
        out.push(FlatNode9 {
            identity: identity.clone(),
            explicit,
            explicit_id: node.explicit_id.clone(),
            kind: node.kind.clone(),
            name: node.name.clone(),
            path: path.to_string(),
            name_path: name_path.to_string(),
            parent_identity: parent_identity.map(str::to_string),
            parent_path: parent_path.map(str::to_string),
            index_in_parent,
            depth,
            preorder_index,
            props: node.props.clone(),
        });
        for (index, child) in node.children.iter().enumerate() {
            walk9(
                child,
                &child_path9(path, index),
                &child_name_path9(name_path, &child.name),
                &identity,
                Some(&identity),
                Some(path),
                index,
                depth + 1,
                side,
                seen,
                out,
            )?;
        }
        Ok(())
    }
    walk9(
        root,
        "root",
        "root",
        "root",
        None,
        None,
        0,
        0,
        side,
        &mut seen,
        &mut out,
    )?;
    Ok(out)
}

/// One prop that differs between two versions of a node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropChange9 {
    pub key: String,
    pub from: Option<String>,
    pub to: Option<String>,
}

/// A surviving node whose props changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeUpdate9 {
    pub identity: String,
    pub from_path: String,
    pub to_path: String,
    pub prop_changes: Vec<PropChange9>,
}

/// A surviving node that moved: either reparented
/// (its parent identity changed) or reordered among
/// its siblings (outside the per-parent longest
/// common subsequence).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeMove9 {
    pub identity: String,
    pub from_path: String,
    pub to_path: String,
    pub from_parent_identity: Option<String>,
    pub to_parent_identity: Option<String>,
    pub from_index: usize,
    pub to_index: usize,
    pub reparented: bool,
}

/// A node whose kind changed under one identity: the
/// old view is torn down and a new one built, so its
/// state does not carry over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeReplace9 {
    pub identity: String,
    pub old_kind: String,
    pub new_kind: String,
    pub from_path: String,
    pub to_path: String,
    pub reparented: bool,
}

/// The diff between two trees.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TreeDiff9 {
    /// Identities only in the new tree, in new order.
    pub inserted: Vec<String>,
    /// Identities only in the old tree, in old order.
    pub removed: Vec<String>,
    /// Surviving identities with prop changes, new order.
    pub updated: Vec<NodeUpdate9>,
    /// Identities whose kind changed, in new order.
    pub replaced: Vec<NodeReplace9>,
    /// Surviving identities that moved (reparented or
    /// reordered), in new order.
    pub moved: Vec<NodeMove9>,
    /// Surviving identities with no change at all.
    pub unchanged: Vec<String>,
    /// Identities present in both trees with the same
    /// kind: their state carries over.
    pub surviving: Vec<String>,
    /// Every old identity, in old preorder.
    pub old_identities: Vec<String>,
    /// Every new identity, in new preorder.
    pub new_identities: Vec<String>,
}

impl TreeDiff9 {
    pub fn is_empty9(&self) -> bool {
        self.inserted.is_empty()
            && self.removed.is_empty()
            && self.updated.is_empty()
            && self.replaced.is_empty()
            && self.moved.is_empty()
    }

    /// Views a renderer rebuilds: inserted, removed,
    /// updated, and replaced.
    pub fn touched9(&self) -> usize {
        self.inserted.len() + self.removed.len() + self.updated.len() + self.replaced.len()
    }

    /// Every change including moves.
    pub fn total_changes9(&self) -> usize {
        self.touched9() + self.moved.len()
    }

    pub fn surviving_count9(&self) -> usize {
        self.surviving.len()
    }

    pub fn unchanged_count9(&self) -> usize {
        self.unchanged.len()
    }

    /// Moves whose parent identity changed.
    pub fn reparented9(&self) -> Vec<&NodeMove9> {
        self.moved.iter().filter(|m| m.reparented).collect()
    }

    pub fn reparented_count9(&self) -> usize {
        self.moved.iter().filter(|m| m.reparented).count()
    }

    pub fn is_surviving9(&self, identity: &str) -> bool {
        self.surviving.iter().any(|s| s == identity)
    }
}

fn prop_changes9(old: &FlatNode9, new: &FlatNode9) -> Vec<PropChange9> {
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
    keys.into_iter()
        .filter_map(|key| {
            let from = old_props.get(key).map(|v| v.to_string());
            let to = new_props.get(key).map(|v| v.to_string());
            if from != to {
                Some(PropChange9 {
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

/// Identities in the longest common subsequence of two
/// sibling orderings: the ones that did not move.
fn lcs_kept9(old_order: &[String], new_order: &[String]) -> HashSet<String> {
    let (n, m) = (old_order.len(), new_order.len());
    let mut dp = vec![vec![0usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if old_order[i] == new_order[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let mut kept = HashSet::new();
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if old_order[i] == new_order[j] {
            kept.insert(old_order[i].clone());
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    kept
}

/// Diff two trees by identity, with reparenting.
pub fn diff_trees9(old: &Node9, new: &Node9) -> Result<TreeDiff9, DiffError9> {
    let old_flat = flatten_side9(old, TreeSide9::Old)?;
    let new_flat = flatten_side9(new, TreeSide9::New)?;
    let old_by_id: HashMap<&str, &FlatNode9> = old_flat
        .iter()
        .map(|n| (n.identity.as_str(), n))
        .collect();
    let new_ids: HashSet<&str> = new_flat.iter().map(|n| n.identity.as_str()).collect();

    let mut diff = TreeDiff9 {
        old_identities: old_flat.iter().map(|n| n.identity.clone()).collect(),
        new_identities: new_flat.iter().map(|n| n.identity.clone()).collect(),
        ..TreeDiff9::default()
    };
    for node in &old_flat {
        if !new_ids.contains(node.identity.as_str()) {
            diff.removed.push(node.identity.clone());
        }
    }

    // Surviving nodes whose parent identity is unchanged
    // are grouped per parent for the reorder check.
    let mut sibling_groups: HashMap<String, Vec<String>> = HashMap::new();
    let mut moved: Vec<NodeMove9> = Vec::new();
    for node in &new_flat {
        match old_by_id.get(node.identity.as_str()) {
            None => diff.inserted.push(node.identity.clone()),
            Some(previous) => {
                if previous.kind != node.kind {
                    diff.replaced.push(NodeReplace9 {
                        identity: node.identity.clone(),
                        old_kind: previous.kind.clone(),
                        new_kind: node.kind.clone(),
                        from_path: previous.path.clone(),
                        to_path: node.path.clone(),
                        reparented: previous.parent_identity != node.parent_identity,
                    });
                    continue;
                }
                diff.surviving.push(node.identity.clone());
                let changes = prop_changes9(previous, node);
                if !changes.is_empty() {
                    diff.updated.push(NodeUpdate9 {
                        identity: node.identity.clone(),
                        from_path: previous.path.clone(),
                        to_path: node.path.clone(),
                        prop_changes: changes,
                    });
                }
                if previous.parent_identity != node.parent_identity {
                    moved.push(NodeMove9 {
                        identity: node.identity.clone(),
                        from_path: previous.path.clone(),
                        to_path: node.path.clone(),
                        from_parent_identity: previous.parent_identity.clone(),
                        to_parent_identity: node.parent_identity.clone(),
                        from_index: previous.index_in_parent,
                        to_index: node.index_in_parent,
                        reparented: true,
                    });
                } else {
                    let parent_key = node
                        .parent_identity
                        .clone()
                        .unwrap_or_else(|| "<root>".to_string());
                    sibling_groups
                        .entry(parent_key)
                        .or_default()
                        .push(node.identity.clone());
                }
            }
        }
    }

    // Reorder check per parent: siblings outside the
    // LCS of the old/new sibling orders moved in place.
    let new_by_id: HashMap<&str, &FlatNode9> = new_flat
        .iter()
        .map(|n| (n.identity.as_str(), n))
        .collect();
    for (parent_key, new_order) in &sibling_groups {
        if new_order.len() < 2 {
            continue;
        }
        let mut old_order: Vec<String> = new_order.clone();
        old_order.sort_by_key(|id| old_by_id[id.as_str()].index_in_parent);
        let kept = lcs_kept9(&old_order, new_order);
        for identity in new_order {
            if !kept.contains(identity) {
                let previous = old_by_id[identity.as_str()];
                let node = new_by_id[identity.as_str()];
                let _ = parent_key;
                moved.push(NodeMove9 {
                    identity: identity.clone(),
                    from_path: previous.path.clone(),
                    to_path: node.path.clone(),
                    from_parent_identity: previous.parent_identity.clone(),
                    to_parent_identity: node.parent_identity.clone(),
                    from_index: previous.index_in_parent,
                    to_index: node.index_in_parent,
                    reparented: false,
                });
            }
        }
    }
    moved.sort_by_key(|m| new_by_id[m.identity.as_str()].preorder_index);
    diff.moved = moved;

    let changed: HashSet<&str> = diff
        .updated
        .iter()
        .map(|u| u.identity.as_str())
        .chain(diff.moved.iter().map(|m| m.identity.as_str()))
        .collect();
    diff.unchanged = diff
        .surviving
        .iter()
        .filter(|id| !changed.contains(id.as_str()))
        .cloned()
        .collect();
    Ok(diff)
}

/// What applying a diff did to a state store.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StateReport9 {
    /// Surviving identities whose stored state was kept,
    /// in new-tree order. Reparented identities appear
    /// here: their state follows the identity.
    pub preserved: Vec<String>,
    /// Identities whose stored state was discarded:
    /// removed views and replaced views (old kind).
    pub dropped: Vec<String>,
    /// Identities given a fresh default: inserted
    /// views, replaced views (new kind), and surviving
    /// views that had no stored state.
    pub created: Vec<String>,
}

impl StateReport9 {
    pub fn preserved_count9(&self) -> usize {
        self.preserved.len()
    }

    pub fn dropped_count9(&self) -> usize {
        self.dropped.len()
    }

    pub fn created_count9(&self) -> usize {
        self.created.len()
    }
}

/// Per-identity view state carried across diffs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StateStore9 {
    values: HashMap<String, String>,
}

impl StateStore9 {
    pub fn new9() -> Self {
        Self::default()
    }

    pub fn set9(&mut self, identity: &str, value: &str) {
        self.values.insert(identity.to_string(), value.to_string());
    }

    pub fn get9(&self, identity: &str) -> Option<&str> {
        self.values.get(identity).map(String::as_str)
    }

    pub fn remove9(&mut self, identity: &str) -> Option<String> {
        self.values.remove(identity)
    }

    pub fn len9(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty9(&self) -> bool {
        self.values.is_empty()
    }

    /// Stored identities, sorted.
    pub fn identities9(&self) -> Vec<String> {
        let mut identities: Vec<String> = self.values.keys().cloned().collect();
        identities.sort();
        identities
    }

    /// Seed defaults for every identity in a tree.
    pub fn seed_tree9(
        &mut self,
        root: &Node9,
        default_for: impl Fn(&str) -> String,
    ) -> Result<usize, DiffError9> {
        let flat = flatten_nodes9(root)?;
        for node in &flat {
            self.values
                .insert(node.identity.clone(), default_for(&node.identity));
        }
        Ok(flat.len())
    }

    /// Apply a diff: surviving identities keep their
    /// state (reparented ones included), removed and
    /// replaced identities lose theirs, and every new
    /// identity without kept state receives a default.
    /// After applying, the store holds exactly the new
    /// tree's identities.
    pub fn apply_diff9(
        &mut self,
        diff: &TreeDiff9,
        default_for: impl Fn(&str) -> String,
    ) -> StateReport9 {
        let mut report = StateReport9::default();
        for identity in diff
            .removed
            .iter()
            .chain(diff.replaced.iter().map(|r| &r.identity))
        {
            if self.values.remove(identity).is_some() {
                report.dropped.push(identity.clone());
            }
        }
        let surviving: HashSet<&str> = diff.surviving.iter().map(String::as_str).collect();
        for identity in &diff.new_identities {
            if surviving.contains(identity.as_str()) && self.values.contains_key(identity) {
                report.preserved.push(identity.clone());
            } else {
                self.values
                    .insert(identity.clone(), default_for(identity));
                report.created.push(identity.clone());
            }
        }
        report
    }
}

/// The outcome of rebuilding the new identity set
/// from the old set plus a diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reconstruction9 {
    /// Sorted identities after applying the diff to
    /// the old set.
    pub reconstructed: Vec<String>,
    /// Sorted identities of the new tree.
    pub expected: Vec<String>,
    /// In the new tree but not reconstructed.
    pub missing: Vec<String>,
    /// Reconstructed but not in the new tree.
    pub extra: Vec<String>,
    /// True when the reconstruction equals the new
    /// identity set and the diff's recorded new order
    /// matches the new tree's preorder.
    pub matches_new: bool,
}

/// Apply a diff to an old identity list as sets:
/// remove the removed identities, add the inserted
/// ones. Replaced identities keep their identity
/// string, so they stay in the set.
pub fn reconstruct_identities9(old_identities: &[String], diff: &TreeDiff9) -> Vec<String> {
    let removed: HashSet<&str> = diff.removed.iter().map(String::as_str).collect();
    let mut set: HashSet<String> = old_identities
        .iter()
        .filter(|id| !removed.contains(id.as_str()))
        .cloned()
        .collect();
    for identity in &diff.inserted {
        set.insert(identity.clone());
    }
    let mut out: Vec<String> = set.into_iter().collect();
    out.sort();
    out
}

/// Prove a diff rebuilds `new` from `old`: the
/// reconstructed identity set must equal the new
/// tree's set, and the diff's new preorder must match
/// the new tree's preorder.
pub fn verify_reconstruction9(
    old: &Node9,
    new: &Node9,
    diff: &TreeDiff9,
) -> Result<Reconstruction9, DiffError9> {
    let old_flat = flatten_side9(old, TreeSide9::Old)?;
    let new_flat = flatten_side9(new, TreeSide9::New)?;
    let old_ids: Vec<String> = old_flat.iter().map(|n| n.identity.clone()).collect();
    let reconstructed = reconstruct_identities9(&old_ids, diff);
    let mut expected: Vec<String> = new_flat.iter().map(|n| n.identity.clone()).collect();
    expected.sort();
    let reconstructed_set: HashSet<&str> =
        reconstructed.iter().map(String::as_str).collect();
    let expected_set: HashSet<&str> = expected.iter().map(String::as_str).collect();
    let missing: Vec<String> = expected
        .iter()
        .filter(|id| !reconstructed_set.contains(id.as_str()))
        .cloned()
        .collect();
    let extra: Vec<String> = reconstructed
        .iter()
        .filter(|id| !expected_set.contains(id.as_str()))
        .cloned()
        .collect();
    let new_preorder: Vec<String> = new_flat.iter().map(|n| n.identity.clone()).collect();
    let matches_new = missing.is_empty() && extra.is_empty() && diff.new_identities == new_preorder;
    Ok(Reconstruction9 {
        reconstructed,
        expected,
        missing,
        extra,
        matches_new,
    })
}

// ---------------------------------------------------------------------
// 3. Animation curves and springs
// ---------------------------------------------------------------------

/// Why an animation parameter set was refused.
#[derive(Debug, Clone, PartialEq)]
pub enum AnimationError9 {
    /// A bezier x control point outside `[0, 1]`: the
    /// x curve would not be a function of progress.
    InvalidBezierX { index: usize, value: f64 },
    /// A parameter that must be positive was not.
    NonPositive { name: &'static str, value: f64 },
    /// Damping below zero would add energy.
    NegativeDamping { value: f64 },
    /// A parameter was NaN or infinite.
    NonFinite { name: &'static str },
}

impl std::fmt::Display for AnimationError9 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidBezierX { index, value } => {
                write!(f, "bezier x{index} = {value} is outside [0, 1]")
            }
            Self::NonPositive { name, value } => {
                write!(f, "{name} = {value} must be positive")
            }
            Self::NegativeDamping { value } => {
                write!(f, "damping = {value} must not be negative")
            }
            Self::NonFinite { name } => write!(f, "{name} must be finite"),
        }
    }
}

impl std::error::Error for AnimationError9 {}

fn require_finite9(name: &'static str, value: f64) -> Result<f64, AnimationError9> {
    if value.is_finite() {
        Ok(value)
    } else {
        Err(AnimationError9::NonFinite { name })
    }
}

fn require_positive9(name: &'static str, value: f64) -> Result<f64, AnimationError9> {
    let value = require_finite9(name, value)?;
    if value <= 0.0 {
        return Err(AnimationError9::NonPositive { name, value });
    }
    Ok(value)
}

fn require_nonnegative_damping9(value: f64) -> Result<f64, AnimationError9> {
    let value = require_finite9("damping", value)?;
    if value < 0.0 {
        return Err(AnimationError9::NegativeDamping { value });
    }
    Ok(value)
}

/// A cubic-bezier timing curve from (0, 0) to (1, 1)
/// through control points (x1, y1) and (x2, y2), the
/// CSS/SwiftUI `timingCurve` shape. The x control
/// points must lie in `[0, 1]` so x(t) is monotonic
/// and progress maps to one parameter; y points may
/// leave `[0, 1]` to overshoot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CubicBezier9 {
    pub x1: f64,
    pub y1: f64,
    pub x2: f64,
    pub y2: f64,
}

impl CubicBezier9 {
    pub fn new9(x1: f64, y1: f64, x2: f64, y2: f64) -> Result<Self, AnimationError9> {
        require_finite9("x1", x1)?;
        require_finite9("y1", y1)?;
        require_finite9("x2", x2)?;
        require_finite9("y2", y2)?;
        if !(0.0..=1.0).contains(&x1) {
            return Err(AnimationError9::InvalidBezierX {
                index: 1,
                value: x1,
            });
        }
        if !(0.0..=1.0).contains(&x2) {
            return Err(AnimationError9::InvalidBezierX {
                index: 2,
                value: x2,
            });
        }
        Ok(Self { x1, y1, x2, y2 })
    }

    pub fn linear9() -> Self {
        Self {
            x1: 0.0,
            y1: 0.0,
            x2: 1.0,
            y2: 1.0,
        }
    }

    pub fn ease_in9() -> Self {
        Self {
            x1: 0.42,
            y1: 0.0,
            x2: 1.0,
            y2: 1.0,
        }
    }

    pub fn ease_out9() -> Self {
        Self {
            x1: 0.0,
            y1: 0.0,
            x2: 0.58,
            y2: 1.0,
        }
    }

    pub fn ease_in_out9() -> Self {
        Self {
            x1: 0.42,
            y1: 0.0,
            x2: 0.58,
            y2: 1.0,
        }
    }

    /// The x coordinate at parameter `t` in `[0, 1]`.
    pub fn x_at9(&self, t: f64) -> f64 {
        let t = t.clamp(0.0, 1.0);
        let u = 1.0 - t;
        3.0 * u * u * t * self.x1 + 3.0 * u * t * t * self.x2 + t * t * t
    }

    /// The y coordinate at parameter `t` in `[0, 1]`.
    pub fn y_at9(&self, t: f64) -> f64 {
        let t = t.clamp(0.0, 1.0);
        let u = 1.0 - t;
        3.0 * u * u * t * self.y1 + 3.0 * u * t * t * self.y2 + t * t * t
    }

    fn dx_dt9(&self, t: f64) -> f64 {
        let u = 1.0 - t;
        3.0 * u * u * self.x1 + 6.0 * u * t * (self.x2 - self.x1) + 3.0 * t * t * (1.0 - self.x2)
    }

    fn dy_dt9(&self, t: f64) -> f64 {
        let u = 1.0 - t;
        3.0 * u * u * self.y1 + 6.0 * u * t * (self.y2 - self.y1) + 3.0 * t * t * (1.0 - self.y2)
    }

    /// Solve x(t) = `progress` for t: Newton iteration
    /// from t = progress, falling back to bisection
    /// when the derivative vanishes or a step leaves
    /// `[0, 1]`. Progress outside `[0, 1]` clamps to
    /// the endpoints.
    pub fn parameter_for_x9(&self, progress: f64) -> f64 {
        if !progress.is_finite() || progress <= 0.0 {
            return 0.0;
        }
        if progress >= 1.0 {
            return 1.0;
        }
        let mut t = progress;
        for _ in 0..8 {
            let error = self.x_at9(t) - progress;
            if error.abs() <= BEZIER_TOLERANCE9 {
                return t;
            }
            let derivative = self.dx_dt9(t);
            if derivative.abs() <= 1e-9 {
                break;
            }
            t -= error / derivative;
            if !(0.0..=1.0).contains(&t) {
                break;
            }
        }
        // Bisection fallback: x(t) is monotonic because
        // both x control points lie in [0, 1].
        let (mut low, mut high) = (0.0, 1.0);
        for _ in 0..48 {
            t = (low + high) / 2.0;
            let x = self.x_at9(t);
            if (x - progress).abs() <= BEZIER_TOLERANCE9 {
                break;
            }
            if x < progress {
                low = t;
            } else {
                high = t;
            }
        }
        t
    }

    /// The eased progress for `progress` in `[0, 1]`:
    /// exactly 0 at 0 and exactly 1 at 1.
    pub fn sample9(&self, progress: f64) -> f64 {
        if !progress.is_finite() || progress <= 0.0 {
            return 0.0;
        }
        if progress >= 1.0 {
            return 1.0;
        }
        self.y_at9(self.parameter_for_x9(progress))
    }

    /// The eased progress and its derivative dy/dx at
    /// `progress`. The derivative is 0 where dx/dt
    /// vanishes (a vertical tangent at an endpoint of
    /// curves like ease-in at t = 1 reports the finite
    /// one-sided slope through the ratio limit when
    /// both derivatives vanish together is not
    /// attempted; the ratio is computed directly).
    pub fn sample_with_derivative9(&self, progress: f64) -> (f64, f64) {
        let t = self.parameter_for_x9(progress);
        let value = self.y_at9(t);
        let dx = self.dx_dt9(t);
        let derivative = if dx.abs() <= 1e-12 {
            0.0
        } else {
            self.dy_dt9(t) / dx
        };
        (value, derivative)
    }
}

/// A named timing curve, or a custom bezier.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TimingCurve9 {
    Linear,
    EaseIn,
    EaseOut,
    EaseInOut,
    Custom(CubicBezier9),
}

impl TimingCurve9 {
    pub fn bezier9(&self) -> CubicBezier9 {
        match self {
            Self::Linear => CubicBezier9::linear9(),
            Self::EaseIn => CubicBezier9::ease_in9(),
            Self::EaseOut => CubicBezier9::ease_out9(),
            Self::EaseInOut => CubicBezier9::ease_in_out9(),
            Self::Custom(bezier) => *bezier,
        }
    }

    pub fn sample9(&self, progress: f64) -> f64 {
        self.bezier9().sample9(progress)
    }
}

/// One timed-animation sample.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnimationSample9 {
    pub value: f64,
    /// Value units per second.
    pub velocity: f64,
    /// Raw time progress in `[0, 1]`.
    pub progress: f64,
    /// Eased progress.
    pub eased_progress: f64,
    pub finished: bool,
}

/// A bezier-timed animation with a duration and an
/// optional delay.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimedAnimation9 {
    pub curve: TimingCurve9,
    pub duration: f64,
    pub delay: f64,
}

impl TimedAnimation9 {
    pub fn new9(curve: TimingCurve9, duration: f64) -> Result<Self, AnimationError9> {
        Self::with_delay9(curve, duration, 0.0)
    }

    pub fn with_delay9(
        curve: TimingCurve9,
        duration: f64,
        delay: f64,
    ) -> Result<Self, AnimationError9> {
        let duration = require_positive9("duration", duration)?;
        let delay = require_finite9("delay", delay)?;
        if delay < 0.0 {
            return Err(AnimationError9::NonPositive {
                name: "delay",
                value: delay,
            });
        }
        Ok(Self {
            curve,
            duration,
            delay,
        })
    }

    /// Sample the motion from `from` to `to` at
    /// `elapsed` seconds after the animation starts.
    /// Before the delay the value holds at `from` with
    /// zero velocity; at or past delay + duration it
    /// is exactly `to`, finished.
    pub fn sample9(&self, from: f64, to: f64, elapsed: f64) -> AnimationSample9 {
        if !elapsed.is_finite() || elapsed <= self.delay {
            return AnimationSample9 {
                value: from,
                velocity: 0.0,
                progress: 0.0,
                eased_progress: 0.0,
                finished: false,
            };
        }
        let active = elapsed - self.delay;
        if active >= self.duration {
            return AnimationSample9 {
                value: to,
                velocity: 0.0,
                progress: 1.0,
                eased_progress: 1.0,
                finished: true,
            };
        }
        let progress = active / self.duration;
        let (eased, derivative) = self.curve.bezier9().sample_with_derivative9(progress);
        AnimationSample9 {
            value: from + (to - from) * eased,
            velocity: (to - from) * derivative / self.duration,
            progress,
            eased_progress: eased,
            finished: false,
        }
    }
}

/// The damping regime of a spring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpringRegime9 {
    /// Damping ratio 0: oscillates forever.
    Undamped,
    Underdamped,
    CriticallyDamped,
    Overdamped,
}

/// Physical spring parameters: the canonical form
/// both parameterizations convert into. Damping may
/// be zero (an undamped oscillator that never
/// settles); stiffness and mass must be positive.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringParams9 {
    pub stiffness: f64,
    pub damping: f64,
    pub mass: f64,
}

impl SpringParams9 {
    pub fn from_physical9(
        stiffness: f64,
        damping: f64,
        mass: f64,
    ) -> Result<Self, AnimationError9> {
        Ok(Self {
            stiffness: require_positive9("stiffness", stiffness)?,
            damping: require_nonnegative_damping9(damping)?,
            mass: require_positive9("mass", mass)?,
        })
    }

    /// The SwiftUI form: unit mass, stiffness
    /// (2π/response)², damping 2·ζ·√stiffness.
    pub fn from_response9(
        response: f64,
        damping_fraction: f64,
    ) -> Result<Self, AnimationError9> {
        let response = require_positive9("response", response)?;
        let zeta = require_nonnegative_damping9(damping_fraction)?;
        let omega = 2.0 * std::f64::consts::PI / response;
        let stiffness = omega * omega;
        Ok(Self {
            stiffness,
            damping: 2.0 * zeta * stiffness.sqrt(),
            mass: 1.0,
        })
    }

    /// Undamped natural frequency ω₀ = √(k/m).
    pub fn natural_frequency9(&self) -> f64 {
        (self.stiffness / self.mass).sqrt()
    }

    /// Damping ratio ζ = c / (2√(km)).
    pub fn damping_ratio9(&self) -> f64 {
        self.damping / (2.0 * (self.stiffness * self.mass).sqrt())
    }

    pub fn response9(&self) -> f64 {
        2.0 * std::f64::consts::PI / self.natural_frequency9()
    }

    pub fn damping_fraction9(&self) -> f64 {
        self.damping_ratio9()
    }

    pub fn regime9(&self) -> SpringRegime9 {
        let zeta = self.damping_ratio9();
        if zeta == 0.0 {
            SpringRegime9::Undamped
        } else if (zeta - 1.0).abs() <= 1e-9 {
            SpringRegime9::CriticallyDamped
        } else if zeta < 1.0 {
            SpringRegime9::Underdamped
        } else {
            SpringRegime9::Overdamped
        }
    }

    /// The overshoot fraction past the target for a
    /// resting start (v0 = 0) in the underdamped
    /// regime: exp(−πζ/√(1−ζ²)). Zero in every other
    /// regime, and 1 for an undamped spring (it swings
    /// a full displacement past the target).
    pub fn resting_overshoot_fraction9(&self) -> f64 {
        match self.regime9() {
            SpringRegime9::Undamped => 1.0,
            SpringRegime9::Underdamped => {
                let zeta = self.damping_ratio9();
                (-std::f64::consts::PI * zeta / (1.0 - zeta * zeta).sqrt()).exp()
            }
            _ => 0.0,
        }
    }
}

/// One spring sample: value, velocity, acceleration.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringSample9 {
    pub value: f64,
    pub velocity: f64,
    pub acceleration: f64,
    /// Signed distance from the target.
    pub displacement: f64,
}

/// A spring's kinematic state at one instant: what a
/// retarget carries over.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringState9 {
    pub value: f64,
    pub velocity: f64,
}

/// How far a spring swings past its target.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Overshoot9 {
    pub peak_value: f64,
    pub peak_time: f64,
    /// Distance past the target in the direction of
    /// travel; 0 when the target is never passed.
    pub amount: f64,
    /// `amount` over the travel distance |to − from|
    /// (0 when there is no travel distance).
    pub fraction: f64,
}

/// A physical spring sampler over `SpringParams9`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spring9 {
    pub params: SpringParams9,
}

impl Spring9 {
    pub fn new9(params: SpringParams9) -> Self {
        Self { params }
    }

    pub fn from_response9(
        response: f64,
        damping_fraction: f64,
    ) -> Result<Self, AnimationError9> {
        Ok(Self::new9(SpringParams9::from_response9(
            response,
            damping_fraction,
        )?))
    }

    pub fn from_physical9(
        stiffness: f64,
        damping: f64,
        mass: f64,
    ) -> Result<Self, AnimationError9> {
        Ok(Self::new9(SpringParams9::from_physical9(
            stiffness, damping, mass,
        )?))
    }

    /// Convert round 6's spring, validating its
    /// parameters instead of clamping them.
    pub fn from_spring6_9(spring: Spring6) -> Result<Self, AnimationError9> {
        Self::from_response9(spring.response, spring.damping_fraction)
    }

    /// The round 6 form of this spring (unit-mass
    /// response/dampingFraction).
    pub fn to_spring6_9(&self) -> Spring6 {
        Spring6 {
            response: self.params.response9(),
            damping_fraction: self.params.damping_fraction9(),
        }
    }

    /// Sample the motion from `from` toward `to` with
    /// initial velocity `v0` at time `t` seconds, in
    /// closed form for every damping regime.
    pub fn sample9(&self, from: f64, to: f64, v0: f64, t: f64) -> SpringSample9 {
        let omega = self.params.natural_frequency9();
        let zeta = self.params.damping_ratio9();
        let x0 = from - to;
        let (x, v) = if !t.is_finite() || t <= 0.0 {
            (x0, v0)
        } else if zeta == 0.0 {
            let (s, c) = (omega * t).sin_cos();
            let x = x0 * c + (v0 / omega) * s;
            let v = -x0 * omega * s + v0 * c;
            (x, v)
        } else if zeta < 1.0 {
            let wd = omega * (1.0 - zeta * zeta).sqrt();
            let a = x0;
            let b = (v0 + zeta * omega * x0) / wd;
            let e = (-zeta * omega * t).exp();
            let (s, c) = (wd * t).sin_cos();
            let x = e * (a * c + b * s);
            let v = e * ((b * wd - zeta * omega * a) * c - (a * wd + zeta * omega * b) * s);
            (x, v)
        } else if (zeta - 1.0).abs() <= 1e-9 {
            let e = (-omega * t).exp();
            let a = x0;
            let b = v0 + omega * x0;
            let x = e * (a + b * t);
            let v = e * (b - omega * (a + b * t));
            (x, v)
        } else {
            let disc = omega * (zeta * zeta - 1.0).sqrt();
            let r1 = -zeta * omega + disc;
            let r2 = -zeta * omega - disc;
            let a = (v0 - r2 * x0) / (r1 - r2);
            let b = x0 - a;
            let e1 = (r1 * t).exp();
            let e2 = (r2 * t).exp();
            (a * e1 + b * e2, a * r1 * e1 + b * r2 * e2)
        };
        let value = to + x;
        let acceleration =
            (-self.params.stiffness * x - self.params.damping * v) / self.params.mass;
        SpringSample9 {
            value,
            velocity: v,
            acceleration,
            displacement: x,
        }
    }

    pub fn state_at9(&self, from: f64, to: f64, v0: f64, t: f64) -> SpringState9 {
        let sample = self.sample9(from, to, v0, t);
        SpringState9 {
            value: sample.value,
            velocity: sample.velocity,
        }
    }

    /// Settled when both displacement and velocity are
    /// within their epsilons.
    pub fn is_settled9(
        &self,
        from: f64,
        to: f64,
        v0: f64,
        t: f64,
        position_epsilon: f64,
        velocity_epsilon: f64,
    ) -> bool {
        let sample = self.sample9(from, to, v0, t);
        sample.displacement.abs() <= position_epsilon
            && sample.velocity.abs() <= velocity_epsilon
    }

    /// The first time after which the motion stays
    /// settled (both epsilons) for the rest of the
    /// scan to `max_t`, scanning at 1 ms steps and
    /// refining the boundary by bisection on the
    /// settled predicate's last crossing. `None` when
    /// the motion is not settled at `max_t` (an
    /// undamped spring never settles unless it starts
    /// at rest on the target).
    pub fn settle_time9(
        &self,
        from: f64,
        to: f64,
        v0: f64,
        position_epsilon: f64,
        velocity_epsilon: f64,
        max_t: f64,
    ) -> Option<f64> {
        if !max_t.is_finite() || max_t < 0.0 {
            return None;
        }
        if !self.is_settled9(from, to, v0, max_t, position_epsilon, velocity_epsilon) {
            return None;
        }
        let steps = (max_t * 1000.0).ceil() as usize;
        let mut last_unsettled: Option<usize> = None;
        for step in 0..=steps {
            let t = (step as f64 / 1000.0).min(max_t);
            if !self.is_settled9(from, to, v0, t, position_epsilon, velocity_epsilon) {
                last_unsettled = Some(step);
            }
        }
        match last_unsettled {
            None => Some(0.0),
            Some(step) => {
                // Refine between the last unsettled scan
                // point and the next settled one. The
                // predicate is not monotone inside an
                // oscillation, but the final crossing
                // into the settled band is: after this
                // bracket the scan found no unsettled
                // point, and bisection on the envelope
                // crossing is approximated by narrowing
                // to the first settled sample.
                let mut low = (step as f64 / 1000.0).min(max_t);
                let mut high = ((step + 1) as f64 / 1000.0).min(max_t);
                for _ in 0..24 {
                    let mid = (low + high) / 2.0;
                    if self.is_settled9(
                        from,
                        to,
                        v0,
                        mid,
                        position_epsilon,
                        velocity_epsilon,
                    ) {
                        high = mid;
                    } else {
                        low = mid;
                    }
                }
                Some(high)
            }
        }
    }

    /// Overshoot past `to` in the direction of travel,
    /// scanned over a horizon of ten responses (at
    /// least one second) and refined around the peak
    /// sample by golden-section search on the signed
    /// excursion.
    pub fn overshoot9(&self, from: f64, to: f64, v0: f64) -> Overshoot9 {
        let travel = to - from;
        let direction = if travel != 0.0 {
            travel.signum()
        } else if v0 != 0.0 {
            v0.signum()
        } else {
            1.0
        };
        let horizon = (10.0 * self.params.response9()).max(1.0);
        let excursion = |t: f64| direction * (self.sample9(from, to, v0, t).value - to);
        let steps = 4000usize;
        let mut peak_time = 0.0;
        let mut peak_excursion = excursion(0.0);
        for step in 1..=steps {
            let t = horizon * step as f64 / steps as f64;
            let e = excursion(t);
            if e > peak_excursion {
                peak_excursion = e;
                peak_time = t;
            }
        }
        if peak_excursion > 0.0 {
            // Golden-section refinement around the peak.
            let step_size = horizon / steps as f64;
            let mut low = (peak_time - step_size).max(0.0);
            let mut high = (peak_time + step_size).min(horizon);
            let inv_phi = (5.0f64.sqrt() - 1.0) / 2.0;
            let mut c = high - inv_phi * (high - low);
            let mut d = low + inv_phi * (high - low);
            for _ in 0..40 {
                if excursion(c) < excursion(d) {
                    low = c;
                    c = d;
                    d = low + inv_phi * (high - low);
                } else {
                    high = d;
                    d = c;
                    c = high - inv_phi * (high - low);
                }
            }
            peak_time = (low + high) / 2.0;
            peak_excursion = excursion(peak_time);
        }
        let amount = peak_excursion.max(0.0);
        Overshoot9 {
            peak_value: to + direction * amount,
            peak_time,
            amount,
            fraction: if travel != 0.0 {
                amount / travel.abs()
            } else {
                0.0
            },
        }
    }
}

/// A running spring animation on an absolute clock,
/// with retargeting that preserves value and velocity
/// exactly at the retarget instant.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringAnimation9 {
    pub spring: Spring9,
    pub from: f64,
    pub to: f64,
    pub initial_velocity: f64,
    pub start_time: f64,
}

impl SpringAnimation9 {
    pub fn new9(
        spring: Spring9,
        from: f64,
        to: f64,
        initial_velocity: f64,
        start_time: f64,
    ) -> Self {
        Self {
            spring,
            from,
            to,
            initial_velocity,
            start_time,
        }
    }

    pub fn sample_at9(&self, absolute_time: f64) -> SpringSample9 {
        let t = (absolute_time - self.start_time).max(0.0);
        self.spring.sample9(self.from, self.to, self.initial_velocity, t)
    }

    pub fn state_at9(&self, absolute_time: f64) -> SpringState9 {
        let sample = self.sample_at9(absolute_time);
        SpringState9 {
            value: sample.value,
            velocity: sample.velocity,
        }
    }

    /// Retarget to `new_to` at `absolute_time`: the new
    /// animation starts from the current value and
    /// velocity, so sampling either animation at the
    /// retarget instant gives the same state.
    pub fn retarget9(&self, absolute_time: f64, new_to: f64) -> Self {
        self.retarget_with_spring9(absolute_time, new_to, self.spring)
    }

    pub fn retarget_with_spring9(
        &self,
        absolute_time: f64,
        new_to: f64,
        new_spring: Spring9,
    ) -> Self {
        let state = self.state_at9(absolute_time);
        Self {
            spring: new_spring,
            from: state.value,
            to: new_to,
            initial_velocity: state.velocity,
            start_time: absolute_time,
        }
    }

    /// Absolute settle time within `max_duration`
    /// seconds after the start, or `None`.
    pub fn settle_time_at9(
        &self,
        position_epsilon: f64,
        velocity_epsilon: f64,
        max_duration: f64,
    ) -> Option<f64> {
        self.spring
            .settle_time9(
                self.from,
                self.to,
                self.initial_velocity,
                position_epsilon,
                velocity_epsilon,
                max_duration,
            )
            .map(|t| self.start_time + t)
    }

    pub fn overshoot9(&self) -> Overshoot9 {
        self.spring.overshoot9(self.from, self.to, self.initial_velocity)
    }
}

// ---------------------------------------------------------------------
// 4. Layout priority distribution
// ---------------------------------------------------------------------

/// The axis a stack lays children along.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis9 {
    Horizontal,
    Vertical,
}

/// Where content sits when it is smaller than its
/// container, on either axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alignment9 {
    Leading,
    Center,
    Trailing,
}

impl Alignment9 {
    /// The offset of a `size` inside a `container`
    /// under this alignment; 0 when the content is at
    /// least as large as the container.
    pub fn offset9(&self, container: f32, size: f32) -> f32 {
        let slack = (container - size).max(0.0);
        match self {
            Alignment9::Leading => 0.0,
            Alignment9::Center => slack / 2.0,
            Alignment9::Trailing => slack,
        }
    }
}

/// One child in a stack distribution. Sizes are
/// two-axis: the main axis is negotiated, the cross
/// axis takes the clamped ideal. `flexibility` is the
/// weight with which the child absorbs extra main-axis
/// space inside its priority tier (0 = rigid: it never
/// grows past ideal). A spacer is a flexible child
/// with an unbounded maximum and the lowest priority.
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutChild9 {
    pub name: String,
    pub min: CGSize,
    pub ideal: CGSize,
    pub max: CGSize,
    /// Higher tiers grow first and shrink last.
    pub priority: f32,
    pub flexibility: f32,
    pub is_spacer: bool,
    /// Cross-axis alignment override for this child.
    pub cross_alignment: Option<Alignment9>,
}

impl LayoutChild9 {
    pub fn new9(
        name: &str,
        min: CGSize,
        ideal: CGSize,
        max: CGSize,
        priority: f32,
        flexibility: f32,
    ) -> Self {
        Self {
            name: name.to_string(),
            min,
            ideal,
            max,
            priority,
            flexibility,
            is_spacer: false,
            cross_alignment: None,
        }
    }

    /// A child that never changes size.
    pub fn fixed9(name: &str, size: CGSize) -> Self {
        Self::new9(name, size, size, size, 0.0, 0.0)
    }

    /// A child that can grow from `ideal` to `max`
    /// with the given flexibility weight.
    pub fn flexible9(
        name: &str,
        min: CGSize,
        ideal: CGSize,
        max: CGSize,
        priority: f32,
        flexibility: f32,
    ) -> Self {
        Self::new9(name, min, ideal, max, priority, flexibility)
    }

    /// A spacer of at least `min_length` on the main
    /// axis, absorbing leftover space.
    pub fn spacer9(name: &str, min_length: f32) -> Self {
        let min_length = if min_length.is_finite() {
            min_length.max(0.0)
        } else {
            0.0
        };
        Self {
            name: name.to_string(),
            min: CGSize::new(min_length, min_length),
            ideal: CGSize::new(min_length, min_length),
            max: CGSize::new(f32::INFINITY, f32::INFINITY),
            priority: -1.0,
            flexibility: 1.0,
            is_spacer: true,
            cross_alignment: None,
        }
    }

    pub fn with_cross_alignment9(mut self, alignment: Alignment9) -> Self {
        self.cross_alignment = Some(alignment);
        self
    }

    fn axis_spec9(&self, axis: Axis9) -> (f32, f32, f32) {
        let (min, ideal, max) = match axis {
            Axis9::Horizontal => (self.min.width, self.ideal.width, self.max.width),
            Axis9::Vertical => (self.min.height, self.ideal.height, self.max.height),
        };
        sanitize_axis9(min, ideal, max)
    }

    fn priority9(&self) -> f32 {
        if self.priority.is_finite() {
            self.priority
        } else {
            0.0
        }
    }

    fn flexibility9(&self) -> f32 {
        if self.flexibility.is_finite() {
            self.flexibility.max(0.0)
        } else {
            0.0
        }
    }
}

/// Clamp one axis spec into a usable (min, ideal, max)
/// triple: min is finite and non-negative, max is at
/// least min (infinity allowed), ideal sits inside.
fn sanitize_axis9(min: f32, ideal: f32, max: f32) -> (f32, f32, f32) {
    let min = if min.is_finite() { min.max(0.0) } else { 0.0 };
    let max = if max.is_nan() {
        min
    } else {
        max.max(min)
    };
    let ideal = if ideal.is_nan() {
        min
    } else {
        ideal.clamp(min, max)
    };
    (min, ideal, max)
}

/// The result of distributing one axis.
#[derive(Debug, Clone, PartialEq)]
pub struct AxisDistribution9 {
    /// Each child's size on the axis, in input order.
    pub sizes: Vec<f32>,
    pub total: f32,
    /// Space handed to the distribution (spacing
    /// already subtracted by the caller).
    pub available: f32,
    /// How far the total exceeds `available` because
    /// minimums do not fit; 0 when it fits.
    pub overflow: f32,
    /// Space no child could take because every
    /// flexible child is at its maximum; 0 when the
    /// distribution fills or overflows.
    pub leftover: f32,
}

/// Distribute `available` points on one axis.
///
/// Children start at their clamped ideal. Extra space
/// goes to priority tiers from highest to lowest: a
/// tier grows toward its maximums before any lower
/// tier grows, and inside a tier the growth is shared
/// in proportion to flexibility weight, capped at
/// each child's maximum with capped shares
/// redistributed inside the tier. A shortage shrinks
/// tiers from lowest priority upward, each tier
/// shrinking in proportion to shrinkable room
/// (size − min) down to the minimums; when even the
/// minimums exceed `available`, sizes rest at their
/// minimums and the excess is reported as overflow.
/// A non-finite `available` means unconstrained:
/// sizes stay at ideal.
pub fn distribute_axis9(
    children: &[LayoutChild9],
    axis: Axis9,
    available: f32,
) -> AxisDistribution9 {
    let specs: Vec<(f32, f32, f32)> = children.iter().map(|c| c.axis_spec9(axis)).collect();
    let mut sizes: Vec<f32> = specs.iter().map(|(_, ideal, _)| *ideal).collect();
    let ideal_total: f32 = sizes.iter().sum();
    if !available.is_finite() {
        return AxisDistribution9 {
            sizes,
            total: ideal_total,
            available: ideal_total,
            overflow: 0.0,
            leftover: 0.0,
        };
    }
    let available = available.max(0.0);
    let mut tiers: Vec<f32> = children.iter().map(|c| c.priority9()).collect();
    tiers.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    tiers.dedup();

    if ideal_total < available {
        let mut extra = available - ideal_total;
        // Highest priority tier first.
        for tier in tiers.iter().rev() {
            if extra <= f32::EPSILON {
                break;
            }
            let members: Vec<usize> = children
                .iter()
                .enumerate()
                .filter(|(i, c)| {
                    c.priority9() == *tier && c.flexibility9() > 0.0 && sizes[*i] < specs[*i].2
                })
                .map(|(i, _)| i)
                .collect();
            if members.is_empty() {
                continue;
            }
            let tier_headroom: f32 = members.iter().map(|i| specs[*i].2 - sizes[*i]).sum();
            let mut tier_extra = extra.min(tier_headroom);
            // Water-fill inside the tier by flexibility
            // weight, redistributing capped shares.
            loop {
                let active: Vec<usize> = members
                    .iter()
                    .copied()
                    .filter(|i| sizes[*i] < specs[*i].2 - f32::EPSILON)
                    .collect();
                if active.is_empty() || tier_extra <= f32::EPSILON {
                    break;
                }
                let total_weight: f32 =
                    active.iter().map(|i| children[*i].flexibility9()).sum();
                if total_weight <= 0.0 {
                    break;
                }
                let mut consumed = 0.0;
                for i in &active {
                    let share = tier_extra * children[*i].flexibility9() / total_weight;
                    let take = share.min(specs[*i].2 - sizes[*i]);
                    sizes[*i] += take;
                    consumed += take;
                }
                tier_extra -= consumed;
                if consumed <= f32::EPSILON {
                    break;
                }
            }
            extra = (available - sizes.iter().sum::<f32>()).max(0.0);
        }
    } else if ideal_total > available {
        let mut shortage = ideal_total - available;
        // Lowest priority tier shrinks first.
        for tier in &tiers {
            if shortage <= f32::EPSILON {
                break;
            }
            let members: Vec<usize> = children
                .iter()
                .enumerate()
                .filter(|(i, c)| c.priority9() == *tier && sizes[*i] > specs[*i].0)
                .map(|(i, _)| i)
                .collect();
            let room: f32 = members.iter().map(|i| sizes[*i] - specs[*i].0).sum();
            if room <= f32::EPSILON {
                continue;
            }
            let cut = shortage.min(room);
            for i in &members {
                let share = (sizes[*i] - specs[*i].0) / room;
                sizes[*i] -= cut * share;
            }
            shortage -= cut;
        }
    }

    let total: f32 = sizes.iter().sum();
    AxisDistribution9 {
        sizes,
        total,
        available,
        overflow: (total - available).max(0.0),
        leftover: (available - total).max(0.0),
    }
}

/// The inputs a stack layout is resolved against.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayoutContext9 {
    pub axis: Axis9,
    pub proposal: CGSize,
    pub spacing: f32,
    /// Where leftover main-axis space goes.
    pub main_alignment: Alignment9,
    /// Where each child sits on the cross axis (a
    /// child's own override wins).
    pub cross_alignment: Alignment9,
}

impl LayoutContext9 {
    pub fn new9(axis: Axis9, proposal: CGSize) -> Self {
        Self {
            axis,
            proposal,
            spacing: 0.0,
            main_alignment: Alignment9::Leading,
            cross_alignment: Alignment9::Center,
        }
    }

    pub fn spacing9(mut self, spacing: f32) -> Self {
        self.spacing = spacing;
        self
    }

    pub fn main_alignment9(mut self, alignment: Alignment9) -> Self {
        self.main_alignment = alignment;
        self
    }

    pub fn cross_alignment9(mut self, alignment: Alignment9) -> Self {
        self.cross_alignment = alignment;
        self
    }
}

/// One laid-out child: its frame plus the main/cross
/// offsets and sizes the frame was built from.
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutFrame9 {
    pub name: String,
    pub index: usize,
    pub frame: CGRect,
    pub main_offset: f32,
    pub main_size: f32,
    pub cross_offset: f32,
    pub cross_size: f32,
    pub is_spacer: bool,
}

/// A resolved stack layout.
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutResult9 {
    pub frames: Vec<LayoutFrame9>,
    /// Tight content size: main total (sizes plus
    /// spacing) by the largest cross size.
    pub content_size: CGSize,
    /// Main-axis space the children were distributed
    /// over (proposal minus spacing).
    pub available_main: f32,
    pub spacing_total: f32,
    /// Content beyond the proposal on the main axis
    /// because minimums (plus spacing) do not fit.
    pub overflow_main: f32,
    /// Largest cross size beyond the cross proposal
    /// because a cross minimum does not fit.
    pub overflow_cross: f32,
    /// Proposal space left empty on the main axis
    /// because maximums cap growth.
    pub leftover_main: f32,
}

impl LayoutResult9 {
    pub fn frame_for9(&self, name: &str) -> Option<&LayoutFrame9> {
        self.frames.iter().find(|f| f.name == name)
    }

    pub fn main_sizes9(&self) -> Vec<f32> {
        self.frames.iter().map(|f| f.main_size).collect()
    }

    pub fn is_overflowing9(&self) -> bool {
        self.overflow_main > 0.0 || self.overflow_cross > 0.0
    }
}

fn cross_axis9(axis: Axis9) -> Axis9 {
    match axis {
        Axis9::Horizontal => Axis9::Vertical,
        Axis9::Vertical => Axis9::Horizontal,
    }
}

fn axis_value9(size: CGSize, axis: Axis9) -> f32 {
    match axis {
        Axis9::Horizontal => size.width,
        Axis9::Vertical => size.height,
    }
}

/// Lay out a stack against a full context: negotiate
/// the main axis with `distribute_axis9`, size each
/// child on the cross axis at its clamped ideal
/// (shrunk to the cross proposal when that fits above
/// its cross minimum), and place frames with spacing,
/// main-axis leftover placement, and per-child cross
/// alignment.
pub fn layout_stack_ctx9(children: &[LayoutChild9], ctx: &LayoutContext9) -> LayoutResult9 {
    let axis = ctx.axis;
    let cross = cross_axis9(axis);
    let spacing = if ctx.spacing.is_finite() {
        ctx.spacing.max(0.0)
    } else {
        0.0
    };
    let proposed_main = axis_value9(ctx.proposal, axis);
    let proposed_cross = axis_value9(ctx.proposal, cross);
    let spacing_total = if children.is_empty() {
        0.0
    } else {
        spacing * (children.len() - 1) as f32
    };
    let available_main = if proposed_main.is_finite() {
        (proposed_main - spacing_total).max(0.0)
    } else {
        f32::INFINITY
    };
    let distribution = distribute_axis9(children, axis, available_main);

    // Cross sizes and the cross container.
    let mut cross_sizes: Vec<f32> = Vec::with_capacity(children.len());
    let mut overflow_cross = 0.0f32;
    for child in children {
        let (min, ideal, _) = child.axis_spec9(cross);
        let mut size = ideal;
        if proposed_cross.is_finite() && size > proposed_cross {
            size = if min > proposed_cross {
                overflow_cross = overflow_cross.max(min - proposed_cross);
                min
            } else {
                proposed_cross
            };
        }
        cross_sizes.push(size);
    }
    let content_cross = cross_sizes.iter().copied().fold(0.0f32, f32::max);
    let cross_container = if proposed_cross.is_finite() {
        proposed_cross.max(0.0)
    } else {
        content_cross
    };

    let content_main = distribution.total + spacing_total;
    let overflow_main = if proposed_main.is_finite() {
        (content_main - proposed_main).max(0.0)
    } else {
        0.0
    };
    let leftover_main = if proposed_main.is_finite() {
        (proposed_main - content_main).max(0.0)
    } else {
        0.0
    };
    let mut cursor = if proposed_main.is_finite() {
        ctx.main_alignment.offset9(proposed_main, content_main)
    } else {
        0.0
    };

    let mut frames: Vec<LayoutFrame9> = Vec::with_capacity(children.len());
    for (index, child) in children.iter().enumerate() {
        let main_size = distribution.sizes[index];
        let cross_size = cross_sizes[index];
        let alignment = child.cross_alignment.unwrap_or(ctx.cross_alignment);
        let cross_offset = alignment.offset9(cross_container, cross_size);
        let frame = match axis {
            Axis9::Horizontal => CGRect {
                origin: CGPoint::new(cursor, cross_offset),
                size: CGSize::new(main_size, cross_size),
            },
            Axis9::Vertical => CGRect {
                origin: CGPoint::new(cross_offset, cursor),
                size: CGSize::new(cross_size, main_size),
            },
        };
        frames.push(LayoutFrame9 {
            name: child.name.clone(),
            index,
            frame,
            main_offset: cursor,
            main_size,
            cross_offset,
            cross_size,
            is_spacer: child.is_spacer,
        });
        cursor += main_size + spacing;
    }

    let content_size = match axis {
        Axis9::Horizontal => CGSize::new(content_main, content_cross),
        Axis9::Vertical => CGSize::new(content_cross, content_main),
    };
    LayoutResult9 {
        frames,
        content_size,
        available_main: distribution.available,
        spacing_total,
        overflow_main,
        overflow_cross,
        leftover_main,
    }
}

/// Lay out a stack with one alignment used for both
/// leftover placement and cross alignment.
pub fn layout_stack9(
    children: &[LayoutChild9],
    axis: Axis9,
    proposal: CGSize,
    spacing: f32,
    alignment: Alignment9,
) -> LayoutResult9 {
    let ctx = LayoutContext9::new9(axis, proposal)
        .spacing9(spacing)
        .main_alignment9(alignment)
        .cross_alignment9(alignment);
    layout_stack_ctx9(children, &ctx)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx9(actual: f64, expected: f64, tolerance: f64) -> bool {
        (actual - expected).abs() <= tolerance
    }

    // -- Propagation ---------------------------------------------

    #[test]
    fn environment_shadowing_defaults_and_providers9() {
        let tree = Node9::new9("root", "VStack")
            .env9("locale", "hi_IN")
            .child9(
                Node9::new9("Header", "HStack")
                    .env9("colorScheme", "dark")
                    .child9(Node9::new9("Title", "Text").env9("colorScheme", "light"))
                    .child9(Node9::new9("Subtitle", "Text")),
            )
            .child9(Node9::new9("Body", "Text"));
        let config = PropagationConfig9::new9()
            .default9("colorScheme", "light")
            .default9("locale", "en_US")
            .default9("fontSize", "17")
            .env_key9("colorScheme")
            .env_key9("locale")
            .env_key9("fontSize")
            .env_key9("missingKey");
        let report = evaluate_propagation9(&tree, &config);

        let title = report.node9("root/0/0").unwrap();
        assert_eq!(title.value9("colorScheme"), Some("light"));
        let entry = title.entry9("colorScheme").unwrap();
        assert_eq!(entry.provider_path.as_deref(), Some("root/0/0"));
        assert!(entry.shadowed);
        assert_eq!(title.shadowed_keys9(), vec!["colorScheme"]);
        assert_eq!(title.value9("locale"), Some("hi_IN"));
        assert_eq!(
            title.entry9("locale").unwrap().provider_path.as_deref(),
            Some("root")
        );
        assert_eq!(title.value9("fontSize"), Some("17"));
        assert!(title.entry9("fontSize").unwrap().from_default);
        assert_eq!(title.value9("missingKey"), None);

        let subtitle = report.node9("root/Header/Subtitle").unwrap();
        assert_eq!(subtitle.value9("colorScheme"), Some("dark"));
        assert!(!subtitle.entry9("colorScheme").unwrap().shadowed);

        let body = report.node9("root/1").unwrap();
        assert_eq!(body.value9("colorScheme"), Some("light"));
        assert!(body.entry9("colorScheme").unwrap().from_default);
        assert_eq!(body.entry9("colorScheme").unwrap().provider_path, None);
        assert_eq!(report.env_at9("root/0", "colorScheme"), Some("dark"));
    }

    #[test]
    fn preference_reducers_cover_every_key9() {
        let tree = Node9::new9("root", "VStack")
            .child9(
                Node9::new9("A", "Text")
                    .pref9("sumKey", 10.0)
                    .pref9("maxKey", 3.0)
                    .pref9("firstKey", 7.0)
                    .pref9("countKey", 1.0)
                    .pref9("avgKey", 10.0)
                    .pref9("minKey", 5.0)
                    .pref9("lastKey", 1.0)
                    .pref9("productKey", 2.0)
                    .pref9("extraKey", 5.0),
            )
            .child9(
                Node9::new9("B", "Text")
                    .pref9("sumKey", 20.0)
                    .pref9("maxKey", 9.0)
                    .pref9("firstKey", 1.0)
                    .pref9("countKey", 1.0)
                    .pref9("avgKey", 20.0)
                    .pref9("minKey", 2.0)
                    .pref9("lastKey", 2.0)
                    .pref9("productKey", 3.0)
                    .pref9("extraKey", 6.0),
            )
            .child9(
                Node9::new9("C", "Text")
                    .pref9("sumKey", 12.0)
                    .pref9("maxKey", 4.0)
                    .pref9("countKey", 1.0)
                    .pref9("avgKey", 30.0)
                    .pref9("minKey", 8.0)
                    .pref9("lastKey", 3.0)
                    .pref9("productKey", 4.0),
            )
            .child9(Node9::new9("D", "Text").pref9("countKey", 1.0));
        let config = PropagationConfig9::new9()
            .reducer9("sumKey", PreferenceReducer9::Sum)
            .reducer9("maxKey", PreferenceReducer9::Max)
            .reducer9("firstKey", PreferenceReducer9::First)
            .reducer9("countKey", PreferenceReducer9::Count)
            .reducer9("avgKey", PreferenceReducer9::Average)
            .reducer9("minKey", PreferenceReducer9::Min)
            .reducer9("lastKey", PreferenceReducer9::Last)
            .reducer9("productKey", PreferenceReducer9::Product);
        let report = evaluate_propagation9(&tree, &config);
        assert_eq!(report.root_preference9("sumKey"), Some(42.0));
        assert_eq!(report.root_preference9("maxKey"), Some(9.0));
        assert_eq!(report.root_preference9("firstKey"), Some(7.0));
        assert_eq!(report.root_preference9("countKey"), Some(4.0));
        assert_eq!(report.root_preference9("avgKey"), Some(20.0));
        assert_eq!(report.root_preference9("minKey"), Some(2.0));
        assert_eq!(report.root_preference9("lastKey"), Some(3.0));
        assert_eq!(report.root_preference9("productKey"), Some(24.0));
        // An unconfigured key falls back to Sum.
        assert_eq!(report.root_preference9("extraKey"), Some(11.0));
        // Subtree values reduce over that subtree only.
        assert_eq!(report.preference_at9("root/1", "sumKey"), Some(20.0));
        assert_eq!(report.preference_at9("root/3", "sumKey"), None);
        // An empty input has no reduced value.
        assert_eq!(reduce_values9(&[], PreferenceReducer9::Sum), None);
        assert_eq!(reduce_values9(&[], PreferenceReducer9::Count), None);
        // Non-finite emissions are ignored entirely.
        let noisy = Node9::new9("root", "VStack")
            .child9(Node9::new9("A", "Text").pref9("k", f64::NAN).pref9("k", 3.0));
        let report = evaluate_propagation9(&noisy, &PropagationConfig9::new9());
        assert_eq!(report.preference_count9(), 1);
        assert_eq!(report.root_preference9("k"), Some(3.0));
    }

    fn observer_tree9(panel_theme: &str, panel_width: f64, other_width: f64, font: &str) -> Node9 {
        Node9::new9("root", "VStack")
            .env9("fontSize", font)
            .child9(
                Node9::new9("Panel", "VStack")
                    .env9("theme", panel_theme)
                    .child9(Node9::new9("Leaf", "Text").pref9("width", panel_width)),
            )
            .child9(Node9::new9("Other", "Text").pref9("width", other_width))
    }

    #[test]
    fn observers_only_fire_on_observed_changes9() {
        let config = PropagationConfig9::new9()
            .reducer9("width", PreferenceReducer9::Sum)
            .observer9(
                Observer9::new9("root/0")
                    .env9("theme")
                    .pref9("width"),
            )
            .observer9(Observer9::new9("root").pref9("width"));
        let old = observer_tree9("dark", 10.0, 100.0, "17");
        // Only the other branch and an unobserved key change.
        let new = observer_tree9("dark", 10.0, 200.0, "20");
        let comparison = compare_propagation9(&old, &new, &config);
        assert!(comparison.events_for9("root/0").is_empty());
        let root_events = comparison.events_for9("root");
        assert_eq!(root_events.len(), 1);
        assert_eq!(root_events[0].kind, ChangeKind9::Preference);
        assert_eq!(root_events[0].old_preference, Some(110.0));
        assert_eq!(root_events[0].new_preference, Some(210.0));

        // Now the panel's observed theme and width change.
        let newer = observer_tree9("light", 15.0, 200.0, "20");
        let comparison = compare_propagation9(&new, &newer, &config);
        let panel_events = comparison.events_for9("root/0");
        assert_eq!(panel_events.len(), 2);
        assert_eq!(panel_events[0].kind, ChangeKind9::Environment);
        assert_eq!(panel_events[0].key, "theme");
        assert_eq!(panel_events[0].old_env.as_deref(), Some("dark"));
        assert_eq!(panel_events[0].new_env.as_deref(), Some("light"));
        assert_eq!(panel_events[1].kind, ChangeKind9::Preference);
        assert_eq!(panel_events[1].old_preference, Some(10.0));
        assert_eq!(panel_events[1].new_preference, Some(15.0));
        assert_eq!(comparison.event_count9(), 3); // panel x2 + root width
        // Identical trees fire nothing.
        assert_eq!(compare_propagation9(&newer, &newer, &config).event_count9(), 0);
    }

    #[test]
    fn twenty_one_preferences_counted9() {
        let mut root = Node9::new9("root", "VStack");
        for section in 0..3 {
            let mut node = Node9::new9(&format!("Section{section}"), "VStack");
            for leaf in 0..7 {
                node = node.child9(
                    Node9::new9(&format!("Leaf{leaf}"), "Text")
                        .pref9("score", (section + 1) as f64),
                );
            }
            root = root.child9(node);
        }
        let config = PropagationConfig9::new9()
            .reducer9("score", PreferenceReducer9::Sum)
            .observer9(Observer9::new9("root").pref9("score"));
        let report = evaluate_propagation9(&root, &config);
        assert_eq!(report.preference_count9(), 21);
        assert_eq!(report.emissions.len(), 21);
        assert_eq!(report.emissions[0].index, 0);
        assert_eq!(report.emissions[20].index, 20);
        // Root + 3 sections + 21 leaves all reduce score.
        assert_eq!(report.reduced_count9(), 25);
        assert_eq!(report.reduced_for9("score").len(), 25);
        assert_eq!(report.root_preference9("score"), Some(42.0));
        assert_eq!(report.preference_at9("root/0", "score"), Some(7.0));
        assert_eq!(report.preference_at9("root/1", "score"), Some(14.0));
        assert_eq!(report.preference_at9("root/2", "score"), Some(21.0));
        let root_reduced = report
            .reduced
            .iter()
            .find(|r| r.path == "root" && r.key == "score")
            .unwrap();
        assert_eq!(root_reduced.emission_count, 21);
        assert_eq!(
            report.observer9("root").unwrap().preference_value9("score"),
            Some(42.0)
        );
    }

    #[test]
    fn observer_preference_is_subtree_scoped_and_named9() {
        let tree = observer_tree9("dark", 30.0, 100.0, "17");
        let config = PropagationConfig9::new9()
            .reducer9("width", PreferenceReducer9::Sum)
            .observer9(
                Observer9::new9("root/Panel")
                    .env9("theme")
                    .pref9("width"),
            )
            .observer9(Observer9::new9("root/9").pref9("width"));
        let report = evaluate_propagation9(&tree, &config);
        let panel = report.observer9("root/Panel").unwrap();
        assert_eq!(panel.resolved_path.as_deref(), Some("root/0"));
        assert_eq!(panel.env_value9("theme"), Some("dark"));
        // The panel sees its subtree sum, not the root sum.
        assert_eq!(panel.preference_value9("width"), Some(30.0));
        assert_eq!(report.root_preference9("width"), Some(130.0));
        // An unresolvable observer sees nothing.
        let missing = report.observer9("root/9").unwrap();
        assert_eq!(missing.resolved_path, None);
        assert_eq!(missing.preference_value9("width"), None);
    }

    #[test]
    fn view_spec_adapter_evaluates_and_diffs9() {
        let spec = ViewSpec5::new("VStack")
            .prop("env:colorScheme", "dark")
            .child(
                ViewSpec5::new("Text")
                    .id("title")
                    .prop("text", "Hi")
                    .prop("preference:width", "30"),
            )
            .child(ViewSpec5::new("Text").prop("preference:width", "12"));
        let tree = node_from_view_spec9(&spec);
        let config = PropagationConfig9::new9()
            .default9("colorScheme", "light")
            .reducer9("width", PreferenceReducer9::Sum)
            .observer9(Observer9::new9("root/0").env9("colorScheme").pref9("width"));
        let report = evaluate_propagation9(&tree, &config);
        assert_eq!(report.preference_count9(), 2);
        assert_eq!(report.root_preference9("width"), Some(42.0));
        assert_eq!(report.env_at9("root/0", "colorScheme"), Some("dark"));
        let observer = report.observer9("root/0").unwrap();
        assert_eq!(observer.preference_value9("width"), Some(30.0));
        // The converted tree diffs under round 9 identity
        // rules: the explicit title survives a move.
        let moved = Node9::new9("root", "VStack").child9(
            Node9::new9("Panel", "Panel")
                .id9("panel")
                .child9(Node9::new9("Text", "Text").id9("title").prop9("text", "Hi")),
        );
        let diff = diff_trees9(&tree, &moved).unwrap();
        assert!(diff.is_surviving9("id:title"));
        assert_eq!(diff.reparented_count9(), 1);
    }

    // -- Diffing ---------------------------------------------------

    fn reparent_trees9() -> (Node9, Node9) {
        let card = |title: &str| {
            Node9::new9("Card", "Card")
                .id9("card")
                .prop9("title", title)
                .child9(Node9::new9("Label", "Text").prop9("text", "Hi"))
                .child9(Node9::new9("Badge", "Image").id9("badge"))
        };
        let old = Node9::new9("root", "VStack")
            .child9(
                Node9::new9("Left", "Panel")
                    .id9("left")
                    .child9(card("Hello")),
            )
            .child9(Node9::new9("Right", "Panel").id9("right"));
        let new = Node9::new9("root", "VStack")
            .child9(Node9::new9("Left", "Panel").id9("left"))
            .child9(
                Node9::new9("Right", "Panel")
                    .id9("right")
                    .child9(card("Hello again")),
            );
        (old, new)
    }

    #[test]
    fn diff_reparent_explicit_subtree_preserves_state9() {
        let (old, new) = reparent_trees9();
        let diff = diff_trees9(&old, &new).unwrap();
        assert!(diff.inserted.is_empty());
        assert!(diff.removed.is_empty());
        assert_eq!(diff.reparented_count9(), 1);
        let mv = &diff.moved[0];
        assert_eq!(mv.identity, "id:card");
        assert!(mv.reparented);
        assert_eq!(mv.from_parent_identity.as_deref(), Some("id:left"));
        assert_eq!(mv.to_parent_identity.as_deref(), Some("id:right"));
        assert_eq!(mv.from_path, "root/0/0");
        assert_eq!(mv.to_path, "root/1/0");
        // The card also updated its title.
        assert_eq!(diff.updated.len(), 1);
        assert_eq!(diff.updated[0].identity, "id:card");
        // Structural descendants anchored to the card keep
        // their identity and do not count as reparented.
        assert!(diff.is_surviving9("id:card/0:Text"));
        assert!(diff.unchanged.contains(&"id:card/0:Text".to_string()));
        assert!(diff.unchanged.contains(&"id:badge".to_string()));

        let mut store = StateStore9::new9();
        store.seed_tree9(&old, |_| "seed".to_string()).unwrap();
        store.set9("id:card", "card-state");
        store.set9("id:card/0:Text", "label-state");
        let report = store.apply_diff9(&diff, |id| format!("fresh:{id}"));
        assert!(report.dropped.is_empty());
        assert!(report.created.is_empty());
        assert!(report.preserved.contains(&"id:card".to_string()));
        assert_eq!(store.get9("id:card"), Some("card-state"));
        assert_eq!(store.get9("id:card/0:Text"), Some("label-state"));
    }

    #[test]
    fn diff_insert_remove_update_replace9() {
        let old = Node9::new9("root", "VStack")
            .child9(Node9::new9("Title", "Text").id9("title").prop9("text", "Hello"))
            .child9(Node9::new9("Go", "Button").id9("go").prop9("label", "Go"))
            .child9(Node9::new9("Footer", "Text").prop9("text", "Footer"));
        let new = Node9::new9("root", "VStack")
            .child9(
                Node9::new9("Title", "Text")
                    .id9("title")
                    .prop9("text", "Hello again"),
            )
            .child9(Node9::new9("Go", "Toggle").id9("go").prop9("label", "Go"))
            .child9(Node9::new9("Badge", "Image").id9("badge"));
        let diff = diff_trees9(&old, &new).unwrap();
        assert_eq!(diff.inserted, vec!["id:badge".to_string()]);
        assert_eq!(diff.removed, vec!["root/2:Text".to_string()]);
        assert_eq!(diff.updated.len(), 1);
        assert_eq!(
            diff.updated[0].prop_changes,
            vec![PropChange9 {
                key: "text".to_string(),
                from: Some("Hello".to_string()),
                to: Some("Hello again".to_string()),
            }]
        );
        assert_eq!(diff.replaced.len(), 1);
        assert_eq!(diff.replaced[0].identity, "id:go");
        assert_eq!(diff.replaced[0].old_kind, "Button");
        assert_eq!(diff.replaced[0].new_kind, "Toggle");
        assert!(!diff.replaced[0].reparented);
        assert!(!diff.is_surviving9("id:go"));
        assert_eq!(diff.unchanged, vec!["root".to_string()]);

        let mut store = StateStore9::new9();
        store.seed_tree9(&old, |_| "seed".to_string()).unwrap();
        store.set9("id:go", "button-state");
        let report = store.apply_diff9(&diff, |id| format!("fresh:{id}"));
        assert!(report.dropped.contains(&"id:go".to_string()));
        assert!(report.dropped.contains(&"root/2:Text".to_string()));
        assert!(report.created.contains(&"id:badge".to_string()));
        assert!(report.created.contains(&"id:go".to_string()));
        // The replaced view starts over with fresh state.
        assert_eq!(store.get9("id:go"), Some("fresh:id:go"));
        assert_eq!(store.get9("root/2:Text"), None);
        assert_eq!(store.identities9(), {
            let mut ids = diff.new_identities.clone();
            ids.sort();
            ids
        });
    }

    #[test]
    fn diff_duplicate_explicit_ids_refused9() {
        let dup = Node9::new9("root", "VStack")
            .child9(Node9::new9("A", "Text").id9("x"))
            .child9(Node9::new9("B", "VStack").child9(Node9::new9("C", "Text").id9("x")));
        let clean = Node9::new9("root", "VStack").child9(Node9::new9("A", "Text").id9("x"));
        assert_eq!(
            flatten_nodes9(&dup),
            Err(DiffError9::DuplicateExplicitId {
                id: "x".to_string(),
                side: TreeSide9::Tree,
                first_path: "root/0".to_string(),
                second_path: "root/1/0".to_string(),
            })
        );
        assert!(matches!(
            diff_trees9(&clean, &dup),
            Err(DiffError9::DuplicateExplicitId {
                side: TreeSide9::New,
                ..
            })
        ));
        assert!(matches!(
            diff_trees9(&dup, &clean),
            Err(DiffError9::DuplicateExplicitId {
                side: TreeSide9::Old,
                ..
            })
        ));
    }

    #[test]
    fn diff_reorder_within_parent_moves_by_lcs9() {
        let panel = |order: &[&str]| {
            let mut node = Node9::new9("Panel", "VStack").id9("panel");
            for id in order {
                node = node.child9(Node9::new9(id, "Text").id9(id));
            }
            Node9::new9("root", "VStack").child9(node)
        };
        let diff = diff_trees9(&panel(&["x", "y", "z"]), &panel(&["z", "x", "y"])).unwrap();
        assert_eq!(diff.moved.len(), 1);
        assert_eq!(diff.moved[0].identity, "id:z");
        assert!(!diff.moved[0].reparented);
        assert_eq!(diff.moved[0].from_index, 2);
        assert_eq!(diff.moved[0].to_index, 0);
        assert!(diff.unchanged.contains(&"id:x".to_string()));
        assert!(diff.unchanged.contains(&"id:panel".to_string()));
        assert_eq!(diff.total_changes9(), 1);
        // Identical trees diff empty.
        let same = panel(&["x", "y"]);
        assert!(diff_trees9(&same, &same).unwrap().is_empty9());
    }

    #[test]
    fn diff_reconstruction_and_state_store_proof9() {
        let (old, mut new) = reparent_trees9();
        // Add an insert, a remove, and a replacement on top
        // of the reparent.
        new = new.child9(Node9::new9("Extra", "Image").id9("extra"));
        let old = old.child9(Node9::new9("Old", "Text").prop9("text", "gone"));
        let diff = diff_trees9(&old, &new).unwrap();
        let reconstruction = verify_reconstruction9(&old, &new, &diff).unwrap();
        assert!(reconstruction.matches_new);
        assert!(reconstruction.missing.is_empty());
        assert!(reconstruction.extra.is_empty());
        assert_eq!(reconstruction.reconstructed, reconstruction.expected);
        assert_eq!(
            reconstruct_identities9(&diff.old_identities, &diff),
            reconstruction.expected
        );
        let mut store = StateStore9::new9();
        store.seed_tree9(&old, |id| format!("state:{id}")).unwrap();
        store.apply_diff9(&diff, |id| format!("fresh:{id}"));
        let mut expected = diff.new_identities.clone();
        expected.sort();
        assert_eq!(store.identities9(), expected);
        assert_eq!(store.get9("id:card"), Some("state:id:card"));
        assert_eq!(store.get9("id:extra"), Some("fresh:id:extra"));
    }

    // -- Animation -------------------------------------------------

    #[test]
    fn bezier_endpoints_and_standard_curves9() {
        for curve in [
            TimingCurve9::Linear,
            TimingCurve9::EaseIn,
            TimingCurve9::EaseOut,
            TimingCurve9::EaseInOut,
        ] {
            assert_eq!(curve.sample9(0.0), 0.0);
            assert_eq!(curve.sample9(1.0), 1.0);
            assert_eq!(curve.sample9(-0.5), 0.0);
            assert_eq!(curve.sample9(1.5), 1.0);
            let mut previous = 0.0;
            for step in 0..=10 {
                let value = curve.sample9(step as f64 / 10.0);
                assert!(value >= previous - 1e-12, "{curve:?} not monotonic");
                previous = value;
            }
        }
        assert!(approx9(TimingCurve9::Linear.sample9(0.25), 0.25, 1e-6));
        assert!(approx9(TimingCurve9::EaseInOut.sample9(0.5), 0.5, 1e-9));
        let ease_out_mid = TimingCurve9::EaseOut.sample9(0.5);
        assert!(ease_out_mid > 0.6 && ease_out_mid < 0.75, "{ease_out_mid}");
        let ease_in_mid = TimingCurve9::EaseIn.sample9(0.5);
        assert!(ease_in_mid > 0.25 && ease_in_mid < 0.4, "{ease_in_mid}");
        // Ease-in starts slow, ease-out starts fast.
        assert!(TimingCurve9::EaseIn.sample9(0.1) < 0.1);
        assert!(TimingCurve9::EaseOut.sample9(0.1) > 0.1);
    }

    #[test]
    fn bezier_custom_curve_solver_accuracy9() {
        let curve = CubicBezier9::new9(0.2, 0.7, 0.3, 1.2).unwrap();
        for t in [0.1, 0.3, 0.5, 0.7, 0.9] {
            let x = curve.x_at9(t);
            let y = curve.y_at9(t);
            assert!(approx9(curve.sample9(x), y, 1e-5), "t={t}");
            assert!(approx9(curve.parameter_for_x9(x), t, 1e-5), "t={t}");
        }
        let (value, derivative) = curve.sample_with_derivative9(0.5);
        assert!(approx9(value, curve.sample9(0.5), 1e-12));
        assert!(derivative > 0.0);
        // A back curve leaves [0, 1] in y but keeps its
        // endpoints.
        let back = CubicBezier9::new9(0.68, -0.55, 0.27, 1.55).unwrap();
        assert_eq!(back.sample9(0.0), 0.0);
        assert_eq!(back.sample9(1.0), 1.0);
        let samples: Vec<f64> = (0..=20).map(|i| back.sample9(i as f64 / 20.0)).collect();
        assert!(samples.iter().any(|v| *v < 0.0));
        assert!(samples.iter().any(|v| *v > 1.0));
    }

    #[test]
    fn bezier_invalid_control_points_refused9() {
        assert_eq!(
            CubicBezier9::new9(-0.1, 0.0, 1.0, 1.0),
            Err(AnimationError9::InvalidBezierX {
                index: 1,
                value: -0.1
            })
        );
        assert_eq!(
            CubicBezier9::new9(0.0, 0.0, 1.5, 1.0),
            Err(AnimationError9::InvalidBezierX {
                index: 2,
                value: 1.5
            })
        );
        assert_eq!(
            CubicBezier9::new9(0.0, f64::NAN, 1.0, 1.0),
            Err(AnimationError9::NonFinite { name: "y1" })
        );
        // Boundary x values and out-of-range y are legal.
        assert!(CubicBezier9::new9(0.0, -0.5, 1.0, 1.5).is_ok());
        assert!(CubicBezier9::new9(1.0, 0.0, 0.0, 1.0).is_ok());
    }

    #[test]
    fn timed_animation_velocity_and_finish9() {
        let animation =
            TimedAnimation9::with_delay9(TimingCurve9::EaseOut, 2.0, 0.5).unwrap();
        let before = animation.sample9(10.0, 110.0, 0.25);
        assert_eq!(before.value, 10.0);
        assert_eq!(before.velocity, 0.0);
        assert!(!before.finished);
        let mid = animation.sample9(10.0, 110.0, 1.5);
        assert!(approx9(mid.progress, 0.5, 1e-12));
        assert!(approx9(
            mid.value,
            10.0 + 100.0 * TimingCurve9::EaseOut.sample9(0.5),
            1e-9
        ));
        assert!(mid.velocity > 0.0);
        let done = animation.sample9(10.0, 110.0, 2.5);
        assert_eq!(done.value, 110.0);
        assert!(done.finished);
        assert_eq!(done.velocity, 0.0);

        let linear = TimedAnimation9::new9(TimingCurve9::Linear, 1.0).unwrap();
        let sample = linear.sample9(0.0, 100.0, 0.25);
        assert!(approx9(sample.value, 25.0, 1e-4));
        assert!(approx9(sample.velocity, 100.0, 1e-3));

        assert_eq!(
            TimedAnimation9::new9(TimingCurve9::Linear, 0.0),
            Err(AnimationError9::NonPositive {
                name: "duration",
                value: 0.0
            })
        );
        assert!(TimedAnimation9::with_delay9(TimingCurve9::Linear, 1.0, -0.1).is_err());
    }

    #[test]
    fn spring_response_and_physical_forms_agree9() {
        let params = SpringParams9::from_response9(0.5, 0.5).unwrap();
        assert!(approx9(params.stiffness, 157.9137, 1e-3));
        assert!(approx9(params.damping, 12.5664, 1e-3));
        assert_eq!(params.mass, 1.0);
        assert!(approx9(params.response9(), 0.5, 1e-9));
        assert!(approx9(params.damping_fraction9(), 0.5, 1e-9));
        assert_eq!(params.regime9(), SpringRegime9::Underdamped);

        let physical = SpringParams9::from_physical9(200.0, 10.0, 2.0).unwrap();
        assert!(approx9(physical.natural_frequency9(), 10.0, 1e-12));
        assert!(approx9(physical.damping_ratio9(), 0.25, 1e-12));
        assert!(approx9(physical.response9(), 0.628319, 1e-5));

        // Round 9 samples match round 6's Spring6.
        let spring = Spring9::from_response9(0.5, 0.5).unwrap();
        let spring6 = Spring6::new(0.5, 0.5);
        for t in [0.1, 0.3, 0.7] {
            let ours = spring.sample9(0.0, 100.0, 0.0, t);
            let theirs = spring6.sample6(0.0, 100.0, 0.0, t);
            assert!(approx9(ours.value, theirs.value, 1e-9), "t={t}");
            assert!(approx9(ours.velocity, theirs.velocity, 1e-9), "t={t}");
        }
        let converted = Spring9::from_spring6_9(spring6).unwrap();
        assert!(approx9(converted.to_spring6_9().response, 0.5, 1e-9));
        // Acceleration at rest points at the target.
        let start = spring.sample9(0.0, 100.0, 0.0, 0.0);
        assert!(approx9(start.acceleration, 15791.37, 1.0));
        assert_eq!(start.displacement, -100.0);
    }

    #[test]
    fn spring_overshoot_settle_and_regimes9() {
        let under = Spring9::from_response9(0.5, 0.5).unwrap();
        let overshoot = under.overshoot9(0.0, 100.0, 0.0);
        assert!(approx9(overshoot.fraction, 0.16303, 0.005), "{overshoot:?}");
        assert!(approx9(overshoot.peak_value, 116.303, 0.5));
        assert!(approx9(overshoot.peak_time, 0.2887, 0.02));
        assert!(approx9(
            under.params.resting_overshoot_fraction9(),
            0.16303,
            1e-4
        ));
        let settle = under.settle_time9(0.0, 100.0, 0.0, 0.5, 0.5, 5.0).unwrap();
        assert!(settle > 0.5 && settle < 5.0, "{settle}");
        assert!(under.is_settled9(0.0, 100.0, 0.0, settle, 0.5, 0.5));
        assert!(under.is_settled9(0.0, 100.0, 0.0, settle + 0.25, 0.5, 0.5));
        // Well before settling, the spring is still moving.
        assert!(!under.is_settled9(0.0, 100.0, 0.0, 0.2, 0.5, 0.5));

        for zeta in [1.0, 1.5] {
            let spring = Spring9::from_response9(0.5, zeta).unwrap();
            let overshoot = spring.overshoot9(0.0, 100.0, 0.0);
            assert!(overshoot.amount <= 1e-6, "zeta {zeta}: {overshoot:?}");
            assert_eq!(spring.params.resting_overshoot_fraction9(), 0.0);
            assert!(spring.settle_time9(0.0, 100.0, 0.0, 0.5, 0.5, 5.0).is_some());
        }
        assert_eq!(
            Spring9::from_response9(0.5, 1.0).unwrap().params.regime9(),
            SpringRegime9::CriticallyDamped
        );
        assert_eq!(
            Spring9::from_response9(0.5, 1.5).unwrap().params.regime9(),
            SpringRegime9::Overdamped
        );

        // An undamped spring never settles mid-flight,
        // but a resting one is settled at time zero.
        let undamped = Spring9::from_response9(0.5, 0.0).unwrap();
        assert_eq!(undamped.params.regime9(), SpringRegime9::Undamped);
        assert_eq!(undamped.settle_time9(0.0, 100.0, 0.0, 0.5, 0.5, 2.0), None);
        assert_eq!(
            undamped.settle_time9(100.0, 100.0, 0.0, 0.5, 0.5, 2.0),
            Some(0.0)
        );
        assert_eq!(undamped.params.resting_overshoot_fraction9(), 1.0);
    }

    #[test]
    fn spring_retarget_preserves_value_and_velocity9() {
        let spring = Spring9::from_response9(0.4, 0.7).unwrap();
        let animation = SpringAnimation9::new9(spring, 0.0, 100.0, 0.0, 10.0);
        let mid = animation.sample_at9(10.15);
        assert!(mid.velocity > 0.0);
        assert!(mid.value > 0.0 && mid.value < 100.0);

        let retargeted = animation.retarget9(10.15, 0.0);
        let at_retarget = retargeted.sample_at9(10.15);
        assert!(approx9(at_retarget.value, mid.value, 1e-12));
        assert!(approx9(at_retarget.velocity, mid.velocity, 1e-12));
        assert_eq!(retargeted.from, mid.value);
        assert_eq!(retargeted.initial_velocity, mid.velocity);
        // The retargeted spring settles on the new target.
        let later = retargeted.sample_at9(13.15);
        assert!(later.value.abs() < 0.5, "{later:?}");
        assert!(retargeted.settle_time_at9(0.5, 0.5, 5.0).is_some());

        // Retargeting with a different spring is also
        // continuous.
        let stiffer = Spring9::from_response9(0.2, 1.0).unwrap();
        let swapped = animation.retarget_with_spring9(10.15, 50.0, stiffer);
        let swapped_sample = swapped.sample_at9(10.15);
        assert!(approx9(swapped_sample.value, mid.value, 1e-12));
        assert!(approx9(swapped_sample.velocity, mid.velocity, 1e-12));
    }

    #[test]
    fn spring_invalid_parameters_refused9() {
        assert_eq!(
            SpringParams9::from_response9(0.0, 0.5),
            Err(AnimationError9::NonPositive {
                name: "response",
                value: 0.0
            })
        );
        assert!(SpringParams9::from_response9(-1.0, 0.5).is_err());
        assert_eq!(
            SpringParams9::from_response9(0.5, -0.1),
            Err(AnimationError9::NegativeDamping { value: -0.1 })
        );
        assert_eq!(
            SpringParams9::from_physical9(0.0, 10.0, 1.0),
            Err(AnimationError9::NonPositive {
                name: "stiffness",
                value: 0.0
            })
        );
        assert_eq!(
            SpringParams9::from_physical9(100.0, 10.0, 0.0),
            Err(AnimationError9::NonPositive {
                name: "mass",
                value: 0.0
            })
        );
        assert!(SpringParams9::from_physical9(100.0, -1.0, 1.0).is_err());
        assert_eq!(
            SpringParams9::from_physical9(f64::NAN, 10.0, 1.0),
            Err(AnimationError9::NonFinite { name: "stiffness" })
        );
        // Zero damping is legal: the undamped regime.
        assert!(SpringParams9::from_physical9(100.0, 0.0, 1.0).is_ok());
    }

    // -- Layout ----------------------------------------------------

    fn size9(width: f32, height: f32) -> CGSize {
        CGSize::new(width, height)
    }

    #[test]
    fn layout_extra_space_priority_then_flexibility9() {
        let children = vec![
            LayoutChild9::flexible9("high", size9(10.0, 20.0), size9(50.0, 20.0), size9(90.0, 20.0), 10.0, 1.0),
            LayoutChild9::flexible9("lowA", size9(10.0, 20.0), size9(50.0, 20.0), size9(90.0, 20.0), 0.0, 1.0),
            LayoutChild9::flexible9("lowB", size9(10.0, 20.0), size9(50.0, 20.0), size9(200.0, 20.0), 0.0, 3.0),
        ];
        // Ideal total 150, extra 150. The priority-10
        // tier fills first (50 -> 90); the remaining 110
        // splits 1:3 in the priority-0 tier.
        let distribution = distribute_axis9(&children, Axis9::Horizontal, 300.0);
        assert_eq!(distribution.sizes, vec![90.0, 77.5, 132.5]);
        assert_eq!(distribution.leftover, 0.0);
        assert_eq!(distribution.overflow, 0.0);

        // Inside one tier, a capped child's share
        // redistributes to the uncapped child.
        let children = vec![
            LayoutChild9::flexible9("a", size9(0.0, 10.0), size9(50.0, 10.0), size9(60.0, 10.0), 0.0, 1.0),
            LayoutChild9::flexible9("b", size9(0.0, 10.0), size9(50.0, 10.0), size9(200.0, 10.0), 0.0, 1.0),
        ];
        let distribution = distribute_axis9(&children, Axis9::Horizontal, 200.0);
        assert_eq!(distribution.sizes, vec![60.0, 140.0]);
    }

    #[test]
    fn layout_shrink_lowest_priority_first_and_overflow9() {
        let children = vec![
            LayoutChild9::flexible9("low", size9(40.0, 20.0), size9(100.0, 20.0), size9(100.0, 20.0), 0.0, 1.0),
            LayoutChild9::flexible9("mid", size9(40.0, 20.0), size9(100.0, 20.0), size9(100.0, 20.0), 5.0, 1.0),
            LayoutChild9::flexible9("high", size9(40.0, 20.0), size9(100.0, 20.0), size9(100.0, 20.0), 10.0, 1.0),
        ];
        // Shortage 90: low gives up 60 (to its min),
        // mid gives up the remaining 30, high is intact.
        let distribution = distribute_axis9(&children, Axis9::Horizontal, 210.0);
        assert_eq!(distribution.sizes, vec![40.0, 70.0, 100.0]);
        // Below the combined minimums everything rests
        // at min and the excess is overflow.
        let distribution = distribute_axis9(&children, Axis9::Horizontal, 100.0);
        assert_eq!(distribution.sizes, vec![40.0, 40.0, 40.0]);
        assert_eq!(distribution.overflow, 20.0);

        let result = layout_stack9(
            &children,
            Axis9::Horizontal,
            size9(100.0, 20.0),
            0.0,
            Alignment9::Leading,
        );
        assert_eq!(result.overflow_main, 20.0);
        assert!(result.is_overflowing9());
        assert_eq!(result.main_sizes9(), vec![40.0, 40.0, 40.0]);

        // A fixed child never shrinks; the flexible one
        // absorbs the whole shortage.
        let children = vec![
            LayoutChild9::fixed9("fixed", size9(50.0, 20.0)),
            LayoutChild9::flexible9("flex", size9(10.0, 20.0), size9(100.0, 20.0), size9(100.0, 20.0), 0.0, 1.0),
        ];
        let distribution = distribute_axis9(&children, Axis9::Horizontal, 80.0);
        assert_eq!(distribution.sizes, vec![50.0, 30.0]);
    }

    #[test]
    fn layout_spacer_fixed_and_leftover_when_capped9() {
        let children = vec![
            LayoutChild9::fixed9("label", size9(50.0, 20.0)),
            LayoutChild9::spacer9("gap", 8.0),
            LayoutChild9::fixed9("button", size9(30.0, 20.0)),
        ];
        let result = layout_stack9(
            &children,
            Axis9::Horizontal,
            size9(200.0, 20.0),
            0.0,
            Alignment9::Leading,
        );
        assert_eq!(result.main_sizes9(), vec![50.0, 120.0, 30.0]);
        assert_eq!(result.leftover_main, 0.0);
        assert_eq!(result.frame_for9("gap").unwrap().main_offset, 50.0);
        assert_eq!(result.frame_for9("button").unwrap().frame.origin.x, 170.0);
        assert!(result.frame_for9("gap").unwrap().is_spacer);

        // When maximums cap growth, the leftover is
        // reported and placed by the main alignment.
        let children = vec![
            LayoutChild9::flexible9("a", size9(0.0, 20.0), size9(50.0, 20.0), size9(60.0, 20.0), 0.0, 1.0),
            LayoutChild9::fixed9("b", size9(50.0, 20.0)),
        ];
        let trailing = layout_stack9(
            &children,
            Axis9::Horizontal,
            size9(200.0, 20.0),
            0.0,
            Alignment9::Trailing,
        );
        assert_eq!(trailing.main_sizes9(), vec![60.0, 50.0]);
        assert_eq!(trailing.leftover_main, 90.0);
        assert_eq!(trailing.frame_for9("a").unwrap().main_offset, 90.0);
        assert_eq!(trailing.frame_for9("b").unwrap().main_offset, 150.0);
        let centered = layout_stack9(
            &children,
            Axis9::Horizontal,
            size9(200.0, 20.0),
            0.0,
            Alignment9::Center,
        );
        assert_eq!(centered.frame_for9("a").unwrap().main_offset, 45.0);

        // Spacing comes out of the proposal before
        // distribution and counts toward the content.
        let children = vec![
            LayoutChild9::fixed9("a", size9(40.0, 20.0)),
            LayoutChild9::fixed9("b", size9(40.0, 20.0)),
        ];
        let result = layout_stack9(
            &children,
            Axis9::Horizontal,
            size9(200.0, 20.0),
            10.0,
            Alignment9::Leading,
        );
        assert_eq!(result.spacing_total, 10.0);
        assert_eq!(result.available_main, 190.0);
        assert_eq!(result.leftover_main, 110.0);
        assert_eq!(result.frame_for9("b").unwrap().main_offset, 50.0);
        assert_eq!(result.content_size, size9(90.0, 20.0));
    }

    #[test]
    fn layout_alignment_frames_two_axis9() {
        let children = vec![
            LayoutChild9::fixed9("a", size9(30.0, 50.0)),
            LayoutChild9::flexible9("b", size9(20.0, 40.0), size9(60.0, 50.0), size9(80.0, 100.0), 0.0, 1.0)
                .with_cross_alignment9(Alignment9::Trailing),
            LayoutChild9::fixed9("c", size9(40.0, 50.0)),
        ];
        let ctx = LayoutContext9::new9(Axis9::Vertical, size9(100.0, 300.0))
            .main_alignment9(Alignment9::Center)
            .cross_alignment9(Alignment9::Center);
        let result = layout_stack_ctx9(&children, &ctx);
        // Main axis (height): ideal 150, extra 150, b
        // grows 50 to its max; leftover 100 centers the
        // content at y = 50.
        assert_eq!(result.main_sizes9(), vec![50.0, 100.0, 50.0]);
        assert_eq!(result.leftover_main, 100.0);
        assert_eq!(result.frame_for9("a").unwrap().frame.origin.y, 50.0);
        assert_eq!(result.frame_for9("b").unwrap().frame.origin.y, 100.0);
        assert_eq!(result.frame_for9("c").unwrap().frame.origin.y, 200.0);
        // Cross axis (width): a and c center, b's
        // override trails.
        assert_eq!(result.frame_for9("a").unwrap().frame.origin.x, 35.0);
        assert_eq!(result.frame_for9("b").unwrap().frame.origin.x, 40.0);
        assert_eq!(result.frame_for9("c").unwrap().frame.origin.x, 30.0);
        assert_eq!(result.content_size, size9(60.0, 200.0));

        // Horizontal with trailing on both axes.
        let children = vec![
            LayoutChild9::fixed9("a", size9(50.0, 10.0)),
            LayoutChild9::fixed9("b", size9(50.0, 30.0)),
        ];
        let result = layout_stack9(
            &children,
            Axis9::Horizontal,
            size9(200.0, 40.0),
            0.0,
            Alignment9::Trailing,
        );
        assert_eq!(result.frame_for9("a").unwrap().frame.origin, CGPoint::new(100.0, 30.0));
        assert_eq!(result.frame_for9("b").unwrap().frame.origin, CGPoint::new(150.0, 10.0));

        // A cross minimum wider than the proposal
        // overflows the cross axis.
        let children = vec![LayoutChild9::new9(
            "wide",
            size9(150.0, 20.0),
            size9(150.0, 20.0),
            size9(150.0, 20.0),
            0.0,
            0.0,
        )];
        let result = layout_stack9(
            &children,
            Axis9::Vertical,
            size9(100.0, 50.0),
            0.0,
            Alignment9::Leading,
        );
        assert_eq!(result.overflow_cross, 50.0);
        assert_eq!(result.frame_for9("wide").unwrap().cross_size, 150.0);
    }

    #[test]
    fn layout_empty_unconstrained_and_sanitized9() {
        let empty = layout_stack9(
            &[],
            Axis9::Horizontal,
            size9(200.0, 40.0),
            8.0,
            Alignment9::Center,
        );
        assert!(empty.frames.is_empty());
        assert_eq!(empty.content_size, size9(0.0, 0.0));
        assert_eq!(empty.leftover_main, 200.0);
        assert!(!empty.is_overflowing9());

        // An infinite proposal is unconstrained: ideal
        // sizes, no leftover, sequential frames.
        let children = vec![
            LayoutChild9::fixed9("a", size9(40.0, 20.0)),
            LayoutChild9::spacer9("s", 8.0),
            LayoutChild9::fixed9("b", size9(30.0, 20.0)),
        ];
        let result = layout_stack9(
            &children,
            Axis9::Horizontal,
            size9(f32::INFINITY, 20.0),
            0.0,
            Alignment9::Leading,
        );
        assert_eq!(result.main_sizes9(), vec![40.0, 8.0, 30.0]);
        assert_eq!(result.leftover_main, 0.0);
        assert_eq!(result.frame_for9("b").unwrap().main_offset, 48.0);

        // The vertical distribution reads heights: the
        // fixed children keep 20, the spacer rests at
        // its 8pt minimum, and the excess overflows.
        let distribution = distribute_axis9(&children, Axis9::Vertical, 20.0);
        assert_eq!(distribution.sizes, vec![20.0, 8.0, 20.0]);
        assert_eq!(distribution.overflow, 28.0);

        // Inverted specs sanitize: min wins, ideal
        // clamps inside, negative flexibility is rigid.
        let children = vec![
            LayoutChild9::new9("bad", size9(100.0, 10.0), size9(10.0, 10.0), size9(50.0, 10.0), 0.0, -5.0),
            LayoutChild9::flexible9("rigid", size9(0.0, 10.0), size9(50.0, 10.0), size9(100.0, 10.0), 0.0, -1.0),
        ];
        let distribution = distribute_axis9(&children, Axis9::Horizontal, 300.0);
        assert_eq!(distribution.sizes, vec![100.0, 50.0]);
        assert_eq!(distribution.leftover, 150.0);
    }
}
