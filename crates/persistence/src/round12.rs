//! Persistence round 12 (Milestone 108):
//! `UndoGroups12`, NSUndoManager-style undo with
//! nested groups folding into one step,
//! groups-by-event, and a levels-of-undo cap;
//! `FetchedProperty12`, fetched-property
//! derivation binding `$FETCH_SOURCE` into a
//! fetch predicate with an indexed join path;
//! `StoreHash12`, managed-object-model version
//! hashes with store compatibility verdicts
//! (compatible, lightweight migration, or
//! incompatible with named reasons); and
//! `Subquery12`, predicate evaluation with
//! ANY/ALL/NONE quantifiers and SUBQUERY count
//! comparisons over to-many collections.

use std::collections::HashMap;

// ---------------------------------------------------------------------
// Undo groups
// ---------------------------------------------------------------------

/// One undoable action: setting `target` from
/// `before` to `after` in the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoAction12 {
    pub target: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

#[derive(Debug, Clone)]
struct UndoGroup12 {
    name: Option<String>,
    actions: Vec<UndoAction12>,
}

/// What an undo or redo did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoReport12 {
    pub group_name: Option<String>,
    pub actions_applied: usize,
}

/// Undo over a string store. Actions registered
/// inside a group undo as one step; nested groups
/// fold into the outermost. Undoing applies
/// inverses in reverse order and records the
/// forward actions as the redo group. A new
/// action clears the redo stack. `levels` caps
/// the undo stack, trimming the oldest groups.
#[derive(Debug)]
pub struct UndoGroups12 {
    store: HashMap<String, String>,
    undo_stack: Vec<UndoGroup12>,
    redo_stack: Vec<UndoGroup12>,
    open_groups: Vec<UndoGroup12>,
    groups_by_event: bool,
    event_group_open: bool,
    levels: usize,
}

impl UndoGroups12 {
    pub fn new12(levels: usize) -> Self {
        UndoGroups12 {
            store: HashMap::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            open_groups: Vec::new(),
            groups_by_event: true,
            event_group_open: false,
            levels,
        }
    }

    pub fn set_groups_by_event12(&mut self, enabled: bool) {
        self.groups_by_event = enabled;
    }

    pub fn get12(&self, target: &str) -> Option<&str> {
        self.store.get(target).map(|s| s.as_str())
    }

    pub fn can_undo12(&self) -> bool {
        !self.undo_stack.is_empty() || self.open_groups.iter().any(|g| !g.actions.is_empty())
    }

    pub fn can_redo12(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn undo_depth12(&self) -> usize {
        self.undo_stack.len()
    }

    pub fn redo_depth12(&self) -> usize {
        self.redo_stack.len()
    }

    pub fn undo_group_name12(&self) -> Option<&str> {
        self.undo_stack.last().and_then(|g| g.name.as_deref())
    }

    fn apply12(store: &mut HashMap<String, String>, target: &str, value: &Option<String>) {
        match value {
            Some(v) => {
                store.insert(target.to_string(), v.clone());
            }
            None => {
                store.remove(target);
            }
        }
    }

    fn push_undo_group12(&mut self, group: UndoGroup12) {
        if group.actions.is_empty() {
            return;
        }
        self.undo_stack.push(group);
        while self.levels > 0 && self.undo_stack.len() > self.levels {
            self.undo_stack.remove(0);
        }
    }

    fn close_event_group12(&mut self) {
        if self.event_group_open {
            self.event_group_open = false;
            if let Some(group) = self.open_groups.pop() {
                self.push_undo_group12(group);
            }
        }
    }

    /// Applies a change and registers its inverse.
    /// Inside an explicit group the action joins
    /// it; otherwise groups-by-event collects
    /// actions until `event_tick12`.
    pub fn perform12(&mut self, target: &str, value: Option<String>) {
        let before = self.store.get(target).cloned();
        if before == value {
            return;
        }
        Self::apply12(&mut self.store, target, &value);
        let action = UndoAction12 {
            target: target.to_string(),
            before,
            after: value,
        };
        self.redo_stack.clear();
        if let Some(group) = self.open_groups.last_mut() {
            group.actions.push(action);
        } else if self.groups_by_event {
            self.open_groups.push(UndoGroup12 {
                name: None,
                actions: vec![action],
            });
            self.event_group_open = true;
        } else {
            self.push_undo_group12(UndoGroup12 {
                name: None,
                actions: vec![action],
            });
        }
    }

    /// Ends the current run-loop event: an open
    /// automatic group becomes one undo step.
    pub fn event_tick12(&mut self) {
        self.close_event_group12();
    }

    pub fn begin_group12(&mut self) {
        self.close_event_group12();
        self.open_groups.push(UndoGroup12 {
            name: None,
            actions: Vec::new(),
        });
    }

    /// Ends the innermost group. Nested groups
    /// fold into their parent; the outermost group
    /// becomes one undo step.
    pub fn end_group12(&mut self) {
        if let Some(group) = self.open_groups.pop() {
            match self.open_groups.last_mut() {
                Some(parent) => {
                    if parent.name.is_none() {
                        parent.name = group.name.clone();
                    }
                    parent.actions.extend(group.actions);
                }
                None => self.push_undo_group12(group),
            }
        }
    }

    /// Names the innermost open group, or the most
    /// recent undo group when none is open.
    pub fn set_action_name12(&mut self, name: &str) {
        if let Some(group) = self.open_groups.last_mut() {
            group.name = Some(name.to_string());
        } else if let Some(group) = self.undo_stack.last_mut() {
            group.name = Some(name.to_string());
        }
    }

    pub fn undo12(&mut self) -> Option<UndoReport12> {
        self.close_event_group12();
        let group = self.undo_stack.pop()?;
        let applied = group.actions.len();
        for action in group.actions.iter().rev() {
            Self::apply12(&mut self.store, &action.target, &action.before);
        }
        let name = group.name.clone();
        self.redo_stack.push(group);
        Some(UndoReport12 {
            group_name: name,
            actions_applied: applied,
        })
    }

    pub fn redo12(&mut self) -> Option<UndoReport12> {
        let group = self.redo_stack.pop()?;
        let applied = group.actions.len();
        for action in group.actions.iter() {
            Self::apply12(&mut self.store, &action.target, &action.after);
        }
        let name = group.name.clone();
        self.push_undo_group12(group);
        Some(UndoReport12 {
            group_name: name,
            actions_applied: applied,
        })
    }
}

// ---------------------------------------------------------------------
// Fetched properties
// ---------------------------------------------------------------------

/// A row of attribute values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row12 {
    pub id: u64,
    pub attrs: HashMap<String, String>,
}

impl Row12 {
    pub fn new12(id: u64, attrs: &[(&str, &str)]) -> Self {
        Row12 {
            id,
            attrs: attrs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }
    }

    pub fn attr12(&self, name: &str) -> Option<&str> {
        self.attrs.get(name).map(|s| s.as_str())
    }
}

/// A fetched property: rows of `entity` whose
/// `join_attr` equals the source row's
/// `source_attr` (the `$FETCH_SOURCE` binding),
/// optionally filtered, sorted, and limited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedProperty12 {
    pub name: String,
    pub entity: String,
    pub join_attr: String,
    pub source_attr: String,
    /// Extra equality filter: attribute, value.
    pub filter: Option<(String, String)>,
    pub sort_attr: Option<String>,
    pub limit: Option<usize>,
}

/// The outcome of one derivation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Derivation12 {
    pub row_ids: Vec<u64>,
    /// Why the derivation is empty, when it is a
    /// binding problem rather than a true empty
    /// result.
    pub issue: Option<String>,
    /// Rows examined: the index path examines
    /// only matches.
    pub examined: usize,
}

impl FetchedProperty12 {
    fn matches12(&self, source: &Row12, row: &Row12) -> bool {
        let Some(want) = source.attr12(&self.source_attr) else {
            return false;
        };
        if row.attr12(&self.join_attr) != Some(want) {
            return false;
        }
        match &self.filter {
            Some((attr, value)) => row.attr12(attr) == Some(value.as_str()),
            None => true,
        }
    }

    fn finish12(&self, mut matched: Vec<&Row12>, examined: usize) -> Derivation12 {
        if let Some(sort_attr) = &self.sort_attr {
            matched.sort_by(|a, b| {
                a.attr12(sort_attr)
                    .unwrap_or("")
                    .cmp(b.attr12(sort_attr).unwrap_or(""))
                    .then(a.id.cmp(&b.id))
            });
        } else {
            matched.sort_by_key(|r| r.id);
        }
        if let Some(limit) = self.limit {
            matched.truncate(limit);
        }
        Derivation12 {
            row_ids: matched.iter().map(|r| r.id).collect(),
            issue: None,
            examined,
        }
    }

    /// Derives by scanning every row.
    pub fn derive_scan12(&self, source: &Row12, rows: &[Row12]) -> Derivation12 {
        if source.attr12(&self.source_attr).is_none() {
            return Derivation12 {
                row_ids: Vec::new(),
                issue: Some(format!(
                    "source row {} lacks attribute {}",
                    source.id, self.source_attr
                )),
                examined: 0,
            };
        }
        let matched: Vec<&Row12> = rows.iter().filter(|r| self.matches12(source, r)).collect();
        self.finish12(matched, rows.len())
    }

    /// Derives through a hash index on the join
    /// attribute; examines only candidate rows.
    pub fn derive_indexed12(&self, source: &Row12, rows: &[Row12]) -> Derivation12 {
        let Some(want) = source.attr12(&self.source_attr) else {
            return Derivation12 {
                row_ids: Vec::new(),
                issue: Some(format!(
                    "source row {} lacks attribute {}",
                    source.id, self.source_attr
                )),
                examined: 0,
            };
        };
        let mut index: HashMap<&str, Vec<&Row12>> = HashMap::new();
        for row in rows {
            if let Some(key) = row.attr12(&self.join_attr) {
                index.entry(key).or_default().push(row);
            }
        }
        let candidates = index.get(want).cloned().unwrap_or_default();
        let examined = candidates.len();
        let matched: Vec<&Row12> = candidates
            .into_iter()
            .filter(|r| self.matches12(source, r))
            .collect();
        self.finish12(matched, examined)
    }
}

/// The change between two derivations of the
/// same property.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DerivationDiff12 {
    pub added: Vec<u64>,
    pub removed: Vec<u64>,
}

pub fn diff_derivation12(before: &[u64], after: &[u64]) -> DerivationDiff12 {
    DerivationDiff12 {
        added: after.iter().filter(|id| !before.contains(id)).copied().collect(),
        removed: before.iter().filter(|id| !after.contains(id)).copied().collect(),
    }
}

// ---------------------------------------------------------------------
// Store version hashes
// ---------------------------------------------------------------------

/// One attribute in a model entity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttrDesc12 {
    pub name: String,
    pub kind: String,
    pub optional: bool,
    pub has_default: bool,
}

/// One relationship in a model entity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelDesc12 {
    pub name: String,
    pub destination: String,
    pub to_many: bool,
}

/// One entity in a managed object model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityDesc12 {
    pub name: String,
    pub parent: Option<String>,
    pub attrs: Vec<AttrDesc12>,
    pub rels: Vec<RelDesc12>,
}

fn mix12(state: u64, text: &str) -> u64 {
    // FNV-1a over the bytes, seeded by the
    // running state.
    let mut hash = state;
    for byte in text.bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash
}

/// The version hash of one entity: name, sorted
/// attributes and relationships, and the parent
/// chain folded in. Attribute declaration order
/// does not change the hash.
pub fn entity_hash12(entity: &EntityDesc12, model: &[EntityDesc12]) -> u64 {
    let mut hash = mix12(0xcbf2_9ce4_8422_2325, &entity.name);
    if let Some(parent_name) = &entity.parent {
        hash = mix12(hash, "parent:");
        hash = mix12(hash, parent_name);
        if let Some(parent) = model.iter().find(|e| &e.name == parent_name) {
            let parent_hash = entity_hash12(parent, model);
            hash = mix12(hash, &parent_hash.to_string());
        }
    }
    let mut attrs: Vec<&AttrDesc12> = entity.attrs.iter().collect();
    attrs.sort_by(|a, b| a.name.cmp(&b.name));
    for attr in attrs {
        hash = mix12(hash, &format!("attr:{}:{}:{}", attr.name, attr.kind, attr.optional));
    }
    let mut rels: Vec<&RelDesc12> = entity.rels.iter().collect();
    rels.sort_by(|a, b| a.name.cmp(&b.name));
    for rel in rels {
        hash = mix12(
            hash,
            &format!("rel:{}:{}:{}", rel.name, rel.destination, rel.to_many),
        );
    }
    hash
}

/// Version hashes for every entity in a model.
pub fn model_hashes12(model: &[EntityDesc12]) -> HashMap<String, u64> {
    model
        .iter()
        .map(|e| (e.name.clone(), entity_hash12(e, model)))
        .collect()
}

/// Whether a store opens under a model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Compatibility12 {
    Compatible,
    /// Hashes differ but every change is one a
    /// lightweight migration can infer.
    LightweightMigration { changes: Vec<String> },
    /// Changes a lightweight migration cannot
    /// infer; the store will not open without a
    /// mapping model.
    Incompatible { reasons: Vec<String> },
}

/// Checks store metadata hashes (and the model
/// they came from) against the current model.
/// Lightweight-inferable changes: entities and
/// attributes added (optional or defaulted) or
/// removed, relationships added or removed.
/// Incompatible: attribute type changes, required
/// attributes added without a default,
/// relationship cardinality changes, and a
/// parent change.
pub fn check_compatibility12(
    store_model: &[EntityDesc12],
    current_model: &[EntityDesc12],
) -> Compatibility12 {
    let store_hashes = model_hashes12(store_model);
    let current_hashes = model_hashes12(current_model);
    if store_hashes == current_hashes {
        return Compatibility12::Compatible;
    }
    let mut changes = Vec::new();
    let mut reasons = Vec::new();
    for entity in current_model {
        match store_model.iter().find(|e| e.name == entity.name) {
            None => changes.push(format!("entity {} added", entity.name)),
            Some(old) => {
                if old.parent != entity.parent {
                    reasons.push(format!("entity {} changed parent", entity.name));
                }
                for attr in &entity.attrs {
                    match old.attrs.iter().find(|a| a.name == attr.name) {
                        None => {
                            if attr.optional || attr.has_default {
                                changes.push(format!(
                                    "attribute {}.{} added",
                                    entity.name, attr.name
                                ));
                            } else {
                                reasons.push(format!(
                                    "required attribute {}.{} added without a default",
                                    entity.name, attr.name
                                ));
                            }
                        }
                        Some(old_attr) => {
                            if old_attr.kind != attr.kind {
                                reasons.push(format!(
                                    "attribute {}.{} changed type {} to {}",
                                    entity.name, attr.name, old_attr.kind, attr.kind
                                ));
                            } else if old_attr.optional && !attr.optional && !attr.has_default {
                                reasons.push(format!(
                                    "attribute {}.{} became required without a default",
                                    entity.name, attr.name
                                ));
                            }
                        }
                    }
                }
                for old_attr in &old.attrs {
                    if !entity.attrs.iter().any(|a| a.name == old_attr.name) {
                        changes.push(format!(
                            "attribute {}.{} removed",
                            entity.name, old_attr.name
                        ));
                    }
                }
                for rel in &entity.rels {
                    match old.rels.iter().find(|r| r.name == rel.name) {
                        None => changes.push(format!(
                            "relationship {}.{} added",
                            entity.name, rel.name
                        )),
                        Some(old_rel) => {
                            if old_rel.to_many != rel.to_many
                                || old_rel.destination != rel.destination
                            {
                                reasons.push(format!(
                                    "relationship {}.{} changed cardinality or destination",
                                    entity.name, rel.name
                                ));
                            }
                        }
                    }
                }
            }
        }
    }
    for old in store_model {
        if !current_model.iter().any(|e| e.name == old.name) {
            changes.push(format!("entity {} removed", old.name));
        }
    }
    if reasons.is_empty() {
        Compatibility12::LightweightMigration { changes }
    } else {
        Compatibility12::Incompatible { reasons }
    }
}

// ---------------------------------------------------------------------
// Predicate subqueries
// ---------------------------------------------------------------------

/// A scalar value in a predicate or row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value12 {
    Text(String),
    Int(i64),
    Bool(bool),
}

/// A row with scalar attributes and to-many
/// collections of nested rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectRow12 {
    pub id: u64,
    pub attrs: HashMap<String, Value12>,
    pub collections: HashMap<String, Vec<ObjectRow12>>,
}

impl ObjectRow12 {
    pub fn new12(id: u64, attrs: &[(&str, Value12)]) -> Self {
        ObjectRow12 {
            id,
            attrs: attrs
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect(),
            collections: HashMap::new(),
        }
    }

    pub fn with_collection12(mut self, name: &str, rows: Vec<ObjectRow12>) -> Self {
        self.collections.insert(name.to_string(), rows);
        self
    }
}

/// Comparison operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmp12 {
    Eq,
    NotEq,
    Less,
    LessEq,
    Greater,
    GreaterEq,
}

impl Cmp12 {
    fn apply12(&self, ordering: std::cmp::Ordering) -> bool {
        use std::cmp::Ordering::*;
        match self {
            Cmp12::Eq => ordering == Equal,
            Cmp12::NotEq => ordering != Equal,
            Cmp12::Less => ordering == Less,
            Cmp12::LessEq => ordering != Greater,
            Cmp12::Greater => ordering == Greater,
            Cmp12::GreaterEq => ordering != Less,
        }
    }
}

/// Quantifiers over a to-many collection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quantifier12 {
    Any,
    All,
    None,
}

/// A predicate over rows. `VarAttr` reads
/// `$var.attr` for a subquery-bound variable;
/// `Attr` reads the current row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pred12 {
    Compare {
        attr: String,
        op: Cmp12,
        value: Value12,
    },
    VarCompare {
        var: String,
        attr: String,
        op: Cmp12,
        value: Value12,
    },
    /// `$var.attr <op> outer.attr` — the subquery
    /// element compared against the outer row.
    VarVsOuter {
        var: String,
        var_attr: String,
        op: Cmp12,
        outer_attr: String,
    },
    And(Vec<Pred12>),
    Or(Vec<Pred12>),
    Not(Box<Pred12>),
    Quantified {
        collection: String,
        quantifier: Quantifier12,
        inner: Box<Pred12>,
    },
    /// SUBQUERY(collection, $var, inner).@count
    /// <op> count.
    SubqueryCount {
        collection: String,
        var: String,
        inner: Box<Pred12>,
        op: Cmp12,
        count: i64,
    },
}

/// The result of evaluating a predicate: the
/// boolean, plus a count of comparisons that hit
/// missing attributes or type mismatches (which
/// read as false).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EvalOutcome12 {
    pub matched: bool,
    pub issues: usize,
}

fn compare_values12(left: &Value12, op: Cmp12, right: &Value12) -> Option<bool> {
    let ordering = match (left, right) {
        (Value12::Int(a), Value12::Int(b)) => a.cmp(b),
        (Value12::Text(a), Value12::Text(b)) => a.cmp(b),
        (Value12::Bool(a), Value12::Bool(b)) => a.cmp(b),
        _ => return None,
    };
    Some(op.apply12(ordering))
}

fn eval_inner12(
    pred: &Pred12,
    row: &ObjectRow12,
    outer: &ObjectRow12,
    vars: &HashMap<String, &ObjectRow12>,
    issues: &mut usize,
) -> bool {
    match pred {
        Pred12::Compare { attr, op, value } => match row.attrs.get(attr) {
            Some(actual) => match compare_values12(actual, *op, value) {
                Some(result) => result,
                None => {
                    *issues += 1;
                    false
                }
            },
            None => {
                *issues += 1;
                false
            }
        },
        Pred12::VarCompare {
            var,
            attr,
            op,
            value,
        } => match vars.get(var).and_then(|bound| bound.attrs.get(attr)) {
            Some(actual) => match compare_values12(actual, *op, value) {
                Some(result) => result,
                None => {
                    *issues += 1;
                    false
                }
            },
            None => {
                *issues += 1;
                false
            }
        },
        Pred12::VarVsOuter {
            var,
            var_attr,
            op,
            outer_attr,
        } => {
            let left = vars.get(var).and_then(|bound| bound.attrs.get(var_attr));
            let right = outer.attrs.get(outer_attr);
            match (left, right) {
                (Some(l), Some(r)) => match compare_values12(l, *op, r) {
                    Some(result) => result,
                    None => {
                        *issues += 1;
                        false
                    }
                },
                _ => {
                    *issues += 1;
                    false
                }
            }
        }
        Pred12::And(parts) => parts.iter().all(|p| eval_inner12(p, row, outer, vars, issues)),
        Pred12::Or(parts) => parts.iter().any(|p| eval_inner12(p, row, outer, vars, issues)),
        Pred12::Not(inner) => !eval_inner12(inner, row, outer, vars, issues),
        Pred12::Quantified {
            collection,
            quantifier,
            inner,
        } => {
            let empty: &[ObjectRow12] = &[];
            let elements = row
                .collections
                .get(collection)
                .map(|c| c.as_slice())
                .unwrap_or(empty);
            match quantifier {
                Quantifier12::Any => elements
                    .iter()
                    .any(|el| eval_inner12(inner, el, row, vars, issues)),
                // ALL and NONE hold vacuously over an
                // empty collection.
                Quantifier12::All => elements
                    .iter()
                    .all(|el| eval_inner12(inner, el, row, vars, issues)),
                Quantifier12::None => !elements
                    .iter()
                    .any(|el| eval_inner12(inner, el, row, vars, issues)),
            }
        }
        Pred12::SubqueryCount {
            collection,
            var,
            inner,
            op,
            count,
        } => {
            let empty: &[ObjectRow12] = &[];
            let elements = row
                .collections
                .get(collection)
                .map(|c| c.as_slice())
                .unwrap_or(empty);
            let mut matched = 0i64;
            for element in elements {
                let mut scoped = vars.clone();
                scoped.insert(var.clone(), element);
                if eval_inner12(inner, element, row, &scoped, issues) {
                    matched += 1;
                }
            }
            op.apply12(matched.cmp(count))
        }
    }
}

/// Evaluates a predicate against a row.
pub fn eval_pred12(pred: &Pred12, row: &ObjectRow12) -> EvalOutcome12 {
    let mut issues = 0usize;
    let matched = eval_inner12(pred, row, row, &HashMap::new(), &mut issues);
    EvalOutcome12 { matched, issues }
}

#[cfg(test)]
mod tests {
    use super::*;

    // -- Undo groups --

    #[test]
    fn undo_redo_single_actions() {
        let mut undo = UndoGroups12::new12(0);
        undo.set_groups_by_event12(false);
        undo.perform12("name", Some("a".to_string()));
        undo.perform12("name", Some("b".to_string()));
        assert_eq!(undo.get12("name"), Some("b"));
        undo.undo12().unwrap();
        assert_eq!(undo.get12("name"), Some("a"));
        undo.undo12().unwrap();
        assert_eq!(undo.get12("name"), None);
        assert!(!undo.can_undo12());
        undo.redo12().unwrap();
        assert_eq!(undo.get12("name"), Some("a"));
        // A new action clears redo.
        undo.perform12("name", Some("c".to_string()));
        assert!(!undo.can_redo12());
    }

    #[test]
    fn group_undoes_atomically_in_reverse() {
        let mut undo = UndoGroups12::new12(0);
        undo.begin_group12();
        undo.perform12("x", Some("1".to_string()));
        undo.perform12("x", Some("2".to_string()));
        undo.perform12("y", Some("9".to_string()));
        undo.set_action_name12("Edit");
        undo.end_group12();
        assert_eq!(undo.undo_depth12(), 1);
        let report = undo.undo12().unwrap();
        assert_eq!(report.actions_applied, 3);
        assert_eq!(report.group_name.as_deref(), Some("Edit"));
        assert_eq!(undo.get12("x"), None);
        assert_eq!(undo.get12("y"), None);
        undo.redo12().unwrap();
        assert_eq!(undo.get12("x"), Some("2"));
        assert_eq!(undo.get12("y"), Some("9"));
    }

    #[test]
    fn nested_groups_fold() {
        let mut undo = UndoGroups12::new12(0);
        undo.begin_group12();
        undo.perform12("a", Some("1".to_string()));
        undo.begin_group12();
        undo.perform12("b", Some("2".to_string()));
        undo.end_group12();
        undo.perform12("c", Some("3".to_string()));
        undo.end_group12();
        assert_eq!(undo.undo_depth12(), 1);
        undo.undo12().unwrap();
        assert_eq!(undo.get12("a"), None);
        assert_eq!(undo.get12("b"), None);
        assert_eq!(undo.get12("c"), None);
    }

    #[test]
    fn groups_by_event_closes_on_tick() {
        let mut undo = UndoGroups12::new12(0);
        undo.perform12("a", Some("1".to_string()));
        undo.perform12("b", Some("2".to_string()));
        undo.event_tick12();
        undo.perform12("c", Some("3".to_string()));
        undo.event_tick12();
        assert_eq!(undo.undo_depth12(), 2);
        undo.undo12().unwrap();
        assert_eq!(undo.get12("c"), None);
        assert_eq!(undo.get12("a"), Some("1"));
        undo.undo12().unwrap();
        assert_eq!(undo.get12("a"), None);
        assert_eq!(undo.get12("b"), None);
    }

    #[test]
    fn levels_cap_trims_oldest() {
        let mut undo = UndoGroups12::new12(2);
        undo.set_groups_by_event12(false);
        undo.perform12("a", Some("1".to_string()));
        undo.perform12("b", Some("2".to_string()));
        undo.perform12("c", Some("3".to_string()));
        assert_eq!(undo.undo_depth12(), 2);
        undo.undo12().unwrap();
        undo.undo12().unwrap();
        // The oldest group was trimmed; a stays.
        assert!(!undo.can_undo12());
        assert_eq!(undo.get12("a"), Some("1"));
    }

    #[test]
    fn no_change_perform_registers_nothing() {
        let mut undo = UndoGroups12::new12(0);
        undo.set_groups_by_event12(false);
        undo.perform12("a", Some("1".to_string()));
        undo.perform12("a", Some("1".to_string()));
        assert_eq!(undo.undo_depth12(), 1);
        assert!(undo.undo12().is_some());
        assert!(undo.undo12().is_none());
    }

    // -- Fetched properties --

    fn employees12() -> Vec<Row12> {
        vec![
            Row12::new12(1, &[("dept", "eng"), ("name", "amy"), ("active", "yes")]),
            Row12::new12(2, &[("dept", "eng"), ("name", "bo"), ("active", "no")]),
            Row12::new12(3, &[("dept", "ops"), ("name", "cy"), ("active", "yes")]),
            Row12::new12(4, &[("dept", "eng"), ("name", "di"), ("active", "yes")]),
        ]
    }

    fn dept_property12() -> FetchedProperty12 {
        FetchedProperty12 {
            name: "members".to_string(),
            entity: "Employee".to_string(),
            join_attr: "dept".to_string(),
            source_attr: "code".to_string(),
            filter: Some(("active".to_string(), "yes".to_string())),
            sort_attr: Some("name".to_string()),
            limit: None,
        }
    }

    #[test]
    fn derivation_binds_fetch_source() {
        let dept = Row12::new12(100, &[("code", "eng")]);
        let result = dept_property12().derive_scan12(&dept, &employees12());
        assert_eq!(result.row_ids, vec![1, 4]); // bo filtered out, sorted by name
        assert_eq!(result.examined, 4);
        assert!(result.issue.is_none());
    }

    #[test]
    fn indexed_derivation_matches_scan() {
        let dept = Row12::new12(100, &[("code", "eng")]);
        let rows = employees12();
        let scan = dept_property12().derive_scan12(&dept, &rows);
        let indexed = dept_property12().derive_indexed12(&dept, &rows);
        assert_eq!(scan.row_ids, indexed.row_ids);
        assert_eq!(indexed.examined, 3); // only eng rows examined
    }

    #[test]
    fn derivation_limit_and_missing_binding() {
        let mut property = dept_property12();
        property.limit = Some(1);
        let dept = Row12::new12(100, &[("code", "eng")]);
        assert_eq!(property.derive_scan12(&dept, &employees12()).row_ids, vec![1]);
        let no_code = Row12::new12(101, &[("name", "x")]);
        let result = property.derive_scan12(&no_code, &employees12());
        assert!(result.row_ids.is_empty());
        assert!(result.issue.is_some());
    }

    #[test]
    fn derivation_diff_reports_changes() {
        let diff = diff_derivation12(&[1, 4], &[1, 5]);
        assert_eq!(diff.added, vec![5]);
        assert_eq!(diff.removed, vec![4]);
    }

    // -- Store hashes --

    fn attr12(name: &str, kind: &str, optional: bool, default: bool) -> AttrDesc12 {
        AttrDesc12 {
            name: name.to_string(),
            kind: kind.to_string(),
            optional,
            has_default: default,
        }
    }

    fn person_model12() -> Vec<EntityDesc12> {
        vec![EntityDesc12 {
            name: "Person".to_string(),
            parent: None,
            attrs: vec![attr12("name", "string", false, false), attr12("age", "int", true, false)],
            rels: vec![RelDesc12 {
                name: "pets".to_string(),
                destination: "Pet".to_string(),
                to_many: true,
            }],
        }]
    }

    #[test]
    fn identical_models_compatible() {
        assert_eq!(
            check_compatibility12(&person_model12(), &person_model12()),
            Compatibility12::Compatible
        );
    }

    #[test]
    fn hash_ignores_declaration_order() {
        let mut reordered = person_model12();
        reordered[0].attrs.reverse();
        assert_eq!(
            entity_hash12(&person_model12()[0], &person_model12()),
            entity_hash12(&reordered[0], &reordered)
        );
    }

    #[test]
    fn optional_attribute_addition_is_lightweight() {
        let mut current = person_model12();
        current[0].attrs.push(attr12("email", "string", true, false));
        match check_compatibility12(&person_model12(), &current) {
            Compatibility12::LightweightMigration { changes } => {
                assert!(changes.iter().any(|c| c.contains("email")));
            }
            other => panic!("expected lightweight, got {other:?}"),
        }
    }

    #[test]
    fn type_change_is_incompatible() {
        let mut current = person_model12();
        current[0].attrs[1].kind = "double".to_string();
        match check_compatibility12(&person_model12(), &current) {
            Compatibility12::Incompatible { reasons } => {
                assert!(reasons.iter().any(|r| r.contains("changed type")));
            }
            other => panic!("expected incompatible, got {other:?}"),
        }
    }

    #[test]
    fn required_without_default_is_incompatible() {
        let mut current = person_model12();
        current[0].attrs.push(attr12("ssn", "string", false, false));
        assert!(matches!(
            check_compatibility12(&person_model12(), &current),
            Compatibility12::Incompatible { .. }
        ));
        current[0].attrs[2].has_default = true;
        assert!(matches!(
            check_compatibility12(&person_model12(), &current),
            Compatibility12::LightweightMigration { .. }
        ));
    }

    #[test]
    fn parent_change_changes_child_hash() {
        let base = EntityDesc12 {
            name: "Base".to_string(),
            parent: None,
            attrs: vec![attr12("id", "int", false, false)],
            rels: vec![],
        };
        let child = EntityDesc12 {
            name: "Child".to_string(),
            parent: Some("Base".to_string()),
            attrs: vec![],
            rels: vec![],
        };
        let model_a = vec![base.clone(), child.clone()];
        let mut base_b = base;
        base_b.attrs.push(attr12("created", "date", true, false));
        let model_b = vec![base_b, child];
        assert_ne!(
            entity_hash12(&model_a[1], &model_a),
            entity_hash12(&model_b[1], &model_b)
        );
    }

    // -- Subqueries --

    fn order_row12() -> ObjectRow12 {
        let item = |id: u64, price: i64, qty: i64| {
            ObjectRow12::new12(
                id,
                &[("price", Value12::Int(price)), ("qty", Value12::Int(qty))],
            )
        };
        ObjectRow12::new12(1, &[("budget", Value12::Int(100)), ("name", Value12::Text("o1".into()))])
            .with_collection12("items", vec![item(11, 30, 2), item(12, 80, 1), item(13, 10, 5)])
    }

    fn price_over12(limit: i64) -> Pred12 {
        Pred12::Compare {
            attr: "price".to_string(),
            op: Cmp12::Greater,
            value: Value12::Int(limit),
        }
    }

    #[test]
    fn quantifiers_any_all_none() {
        let row = order_row12();
        let any = Pred12::Quantified {
            collection: "items".to_string(),
            quantifier: Quantifier12::Any,
            inner: Box::new(price_over12(50)),
        };
        assert!(eval_pred12(&any, &row).matched);
        let all = Pred12::Quantified {
            collection: "items".to_string(),
            quantifier: Quantifier12::All,
            inner: Box::new(price_over12(5)),
        };
        assert!(eval_pred12(&all, &row).matched);
        let none = Pred12::Quantified {
            collection: "items".to_string(),
            quantifier: Quantifier12::None,
            inner: Box::new(price_over12(500)),
        };
        assert!(eval_pred12(&none, &row).matched);
    }

    #[test]
    fn quantifiers_over_empty_collection() {
        let row = ObjectRow12::new12(2, &[]).with_collection12("items", vec![]);
        for (quantifier, expected) in [
            (Quantifier12::Any, false),
            (Quantifier12::All, true),
            (Quantifier12::None, true),
        ] {
            let pred = Pred12::Quantified {
                collection: "items".to_string(),
                quantifier,
                inner: Box::new(price_over12(0)),
            };
            assert_eq!(eval_pred12(&pred, &row).matched, expected);
        }
    }

    #[test]
    fn subquery_count_comparison() {
        let row = order_row12();
        let pred = Pred12::SubqueryCount {
            collection: "items".to_string(),
            var: "x".to_string(),
            inner: Box::new(Pred12::VarCompare {
                var: "x".to_string(),
                attr: "qty".to_string(),
                op: Cmp12::GreaterEq,
                value: Value12::Int(2),
            }),
            op: Cmp12::Eq,
            count: 2,
        };
        assert!(eval_pred12(&pred, &row).matched);
    }

    #[test]
    fn subquery_var_vs_outer() {
        let row = order_row12();
        // Items priced under the order budget: all
        // three (30, 80, 10 < 100) -> count 3.
        let pred = Pred12::SubqueryCount {
            collection: "items".to_string(),
            var: "x".to_string(),
            inner: Box::new(Pred12::VarVsOuter {
                var: "x".to_string(),
                var_attr: "price".to_string(),
                op: Cmp12::Less,
                outer_attr: "budget".to_string(),
            }),
            op: Cmp12::Eq,
            count: 3,
        };
        assert!(eval_pred12(&pred, &row).matched);
    }

    #[test]
    fn nested_subquery_shadowing() {
        // Outer subquery binds $x to items; the
        // inner subquery rebinds $x to tags. The
        // outer $x must still resolve after the
        // inner one runs.
        let tag = |id: u64, weight: i64| {
            ObjectRow12::new12(id, &[("weight", Value12::Int(weight))])
        };
        let item = ObjectRow12::new12(11, &[("price", Value12::Int(10))])
            .with_collection12("tags", vec![tag(21, 1), tag(22, 9)]);
        let row = ObjectRow12::new12(1, &[]).with_collection12("items", vec![item]);
        let inner = Pred12::And(vec![
            Pred12::SubqueryCount {
                collection: "tags".to_string(),
                var: "x".to_string(),
                inner: Box::new(Pred12::VarCompare {
                    var: "x".to_string(),
                    attr: "weight".to_string(),
                    op: Cmp12::Greater,
                    value: Value12::Int(5),
                }),
                op: Cmp12::Eq,
                count: 1,
            },
            // After the inner subquery, $x is the
            // item again: price 10 < 50 holds.
            Pred12::VarCompare {
                var: "x".to_string(),
                attr: "price".to_string(),
                op: Cmp12::Less,
                value: Value12::Int(50),
            },
        ]);
        let pred = Pred12::SubqueryCount {
            collection: "items".to_string(),
            var: "x".to_string(),
            inner: Box::new(inner),
            op: Cmp12::Eq,
            count: 1,
        };
        let outcome = eval_pred12(&pred, &row);
        assert!(outcome.matched);
        assert_eq!(outcome.issues, 0);
    }

    #[test]
    fn missing_attribute_counts_as_issue() {
        let row = order_row12();
        let pred = Pred12::Compare {
            attr: "nope".to_string(),
            op: Cmp12::Eq,
            value: Value12::Int(1),
        };
        let outcome = eval_pred12(&pred, &row);
        assert!(!outcome.matched);
        assert_eq!(outcome.issues, 1);
        // Type mismatch is also an issue, not a
        // panic.
        let pred = Pred12::Compare {
            attr: "budget".to_string(),
            op: Cmp12::Eq,
            value: Value12::Text("100".into()),
        };
        let outcome = eval_pred12(&pred, &row);
        assert!(!outcome.matched);
        assert_eq!(outcome.issues, 1);
    }
}
