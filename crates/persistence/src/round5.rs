//! Persistence round 5 (Milestone 80): CoreData batch
//! faulting with fault windows over real object rows,
//! per-property three-way merge (base, store, context)
//! under the five NSMergePolicy resolutions, a context
//! undo manager applying inverse changes to the real
//! `ManagedObjectContext`, and lightweight migration
//! inference with execution over stored rows. Round 3
//! merged two ways and faulted single objects; round 4
//! diffed fetched results and pruned history. This
//! round is the conflict and lifecycle layer.

use std::collections::HashMap;

use crate::{
    AttributeType, ManagedObject, ManagedObjectContext, ManagedObjectModel, PersistenceError,
    Value,
};

// ---------------------------------------------------------------------
// Batch faulting
// ---------------------------------------------------------------------

/// A faulting store over one entity's rows. Objects
/// start as faults; firing one materializes a window
/// of `batch_size` neighbors around it in row order,
/// the way a fetch with `fetchBatchSize` faults in
/// batches. `refresh` turns an object back into a
/// fault. Relationship values materialize only when
/// the relationship itself is faulted.
pub struct FaultWindow5 {
    rows: Vec<ManagedObject>,
    materialized: Vec<bool>,
    batch_size: usize,
    faults_fired: u64,
    objects_materialized: u64,
}

impl FaultWindow5 {
    pub fn new(rows: Vec<ManagedObject>, batch_size: usize) -> Self {
        let materialized = vec![false; rows.len()];
        Self {
            rows,
            materialized,
            batch_size: batch_size.max(1),
            faults_fired: 0,
            objects_materialized: 0,
        }
    }

    fn index_of(&self, id: u64) -> Option<usize> {
        self.rows.iter().position(|r| r.id == id)
    }

    pub fn is_fault(&self, id: u64) -> bool {
        self.index_of(id)
            .map(|i| !self.materialized[i])
            .unwrap_or(false)
    }

    pub fn faults_fired(&self) -> u64 {
        self.faults_fired
    }

    pub fn objects_materialized(&self) -> u64 {
        self.objects_materialized
    }

    pub fn materialized_count(&self) -> usize {
        self.materialized.iter().filter(|m| **m).count()
    }

    /// Fire the fault for `id`: materialize it and the
    /// window of neighbors around it. The window is
    /// centered on the faulted object where the row
    /// range allows, and slides at the edges so it
    /// always covers `batch_size` rows when that many
    /// exist. Returns how many objects this fault
    /// newly materialized; firing an already
    /// materialized object materializes nothing and
    /// does not count as a fault.
    pub fn fire(&mut self, id: u64) -> Result<usize, PersistenceError> {
        let index = self
            .index_of(id)
            .ok_or_else(|| PersistenceError::NotFound(format!("fault #{id}")))?;
        if self.materialized[index] {
            return Ok(0);
        }
        self.faults_fired += 1;
        let below = (self.batch_size - 1) / 2;
        let mut start = index.saturating_sub(below);
        let end = (start + self.batch_size).min(self.rows.len());
        start = end.saturating_sub(self.batch_size);
        let mut newly = 0;
        for slot in &mut self.materialized[start..end] {
            if !*slot {
                *slot = true;
                newly += 1;
            }
        }
        self.objects_materialized += newly as u64;
        Ok(newly)
    }

    /// The object's values, firing its fault first.
    pub fn values(&mut self, id: u64) -> Result<&HashMap<String, Value>, PersistenceError> {
        self.fire(id)?;
        let index = self.index_of(id).expect("fired above");
        Ok(&self.rows[index].values)
    }

    /// Turn an object back into a fault
    /// (`refreshObject:mergeChanges:NO`). Returns true
    /// when the object was materialized.
    pub fn refresh(&mut self, id: u64) -> bool {
        match self.index_of(id) {
            Some(i) if self.materialized[i] => {
                self.materialized[i] = false;
                true
            }
            _ => false,
        }
    }

    /// The ids a relationship links to, materializing
    /// the source object but not the targets: targets
    /// stay faults until touched, which is the point of
    /// relationship faulting.
    pub fn relationship_ids(
        &mut self,
        id: u64,
        relationship: &str,
    ) -> Result<Vec<u64>, PersistenceError> {
        self.fire(id)?;
        let index = self.index_of(id).expect("fired above");
        match self.rows[index].links.get(relationship) {
            Some(Value::Reference(target)) => Ok(vec![*target]),
            Some(Value::References(targets)) => Ok(targets.clone()),
            _ => Ok(Vec::new()),
        }
    }
}

// ---------------------------------------------------------------------
// Three-way merge
// ---------------------------------------------------------------------

/// The five `NSMergePolicy` resolutions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergePolicy5 {
    /// Report conflicts; the merge does not complete.
    Error,
    /// The store's value wins every conflict.
    StoreTrump,
    /// The context's value wins every conflict.
    ContextTrump,
    /// The context overwrites the store wholesale,
    /// including properties it did not change.
    Overwrite,
    /// The store rolls the context back wholesale.
    Rollback,
}

/// One property both sides changed differently.
#[derive(Debug, Clone, PartialEq)]
pub struct PropertyConflict5 {
    pub property: String,
    pub base: Option<Value>,
    pub store: Option<Value>,
    pub context: Option<Value>,
}

/// The result of merging one object three ways.
#[derive(Debug, Clone, PartialEq)]
pub struct MergeOutcome5 {
    pub merged: HashMap<String, Value>,
    pub conflicts: Vec<PropertyConflict5>,
    /// Properties taken from the context without a
    /// conflict (only the context changed them).
    pub context_wins: Vec<String>,
    /// Properties taken from the store without a
    /// conflict (only the store changed them).
    pub store_wins: Vec<String>,
}

fn sorted_keys(maps: &[&HashMap<String, Value>]) -> Vec<String> {
    let mut keys: Vec<String> = maps.iter().flat_map(|m| m.keys().cloned()).collect();
    keys.sort();
    keys.dedup();
    keys
}

/// Merge one object's property values three ways.
/// A property changed on one side only takes that
/// side's value; changed on both sides to the same
/// value takes it; changed on both sides differently
/// (including deleted on one side and modified on the
/// other) is a conflict, resolved by the policy.
/// Under `Error` the merged values carry the store's
/// side for conflicted properties and the conflicts
/// are reported for the caller to resolve. `Overwrite`
/// and `Rollback` skip per-property merging entirely.
pub fn merge_object5(
    base: &HashMap<String, Value>,
    store: &HashMap<String, Value>,
    context: &HashMap<String, Value>,
    policy: MergePolicy5,
) -> MergeOutcome5 {
    match policy {
        MergePolicy5::Overwrite => {
            return MergeOutcome5 {
                merged: context.clone(),
                conflicts: Vec::new(),
                context_wins: sorted_keys(&[context]),
                store_wins: Vec::new(),
            };
        }
        MergePolicy5::Rollback => {
            return MergeOutcome5 {
                merged: store.clone(),
                conflicts: Vec::new(),
                context_wins: Vec::new(),
                store_wins: sorted_keys(&[store]),
            };
        }
        _ => {}
    }
    let mut merged = HashMap::new();
    let mut conflicts = Vec::new();
    let mut context_wins = Vec::new();
    let mut store_wins = Vec::new();
    for key in sorted_keys(&[base, store, context]) {
        let b = base.get(&key);
        let s = store.get(&key);
        let c = context.get(&key);
        let store_changed = s != b;
        let context_changed = c != b;
        match (store_changed, context_changed) {
            (false, false) => {
                if let Some(v) = b {
                    merged.insert(key, v.clone());
                }
            }
            (true, false) => {
                if let Some(v) = s {
                    merged.insert(key.clone(), v.clone());
                }
                store_wins.push(key);
            }
            (false, true) => {
                if let Some(v) = c {
                    merged.insert(key.clone(), v.clone());
                }
                context_wins.push(key);
            }
            (true, true) => {
                if s == c {
                    if let Some(v) = s {
                        merged.insert(key, v.clone());
                    }
                } else {
                    conflicts.push(PropertyConflict5 {
                        property: key.clone(),
                        base: b.cloned(),
                        store: s.cloned(),
                        context: c.cloned(),
                    });
                    let winner = match policy {
                        MergePolicy5::ContextTrump => c,
                        _ => s,
                    };
                    if let Some(v) = winner {
                        merged.insert(key, v.clone());
                    }
                }
            }
        }
    }
    MergeOutcome5 {
        merged,
        conflicts,
        context_wins,
        store_wins,
    }
}

/// One object-level conflict in a graph merge: the
/// context deleted an object the store modified, or
/// the store deleted an object the context modified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GraphConflict5 {
    DeletedInContextModifiedInStore { entity: String, id: u64 },
    DeletedInStoreModifiedInContext { entity: String, id: u64 },
}

/// The result of merging object sets three ways.
#[derive(Debug, Clone)]
pub struct GraphMerge5 {
    pub objects: Vec<ManagedObject>,
    pub property_conflicts: Vec<(String, u64, PropertyConflict5)>,
    pub graph_conflicts: Vec<GraphConflict5>,
    pub inserted: usize,
    pub deleted: usize,
    pub updated: usize,
}

fn object_key(obj: &ManagedObject) -> (String, u64) {
    (obj.entity.clone(), obj.id)
}

fn values_differ(a: &ManagedObject, b: &ManagedObject) -> bool {
    a.values != b.values || a.links != b.links
}

/// Merge object sets three ways, keyed by (entity,
/// id). Objects inserted on one side pass through;
/// objects deleted on one side and untouched on the
/// other are deleted; deleted on one side and modified
/// on the other is a graph conflict, resolved by the
/// policy (StoreTrump and Rollback keep the store's
/// side, ContextTrump and Overwrite keep the
/// context's, Error keeps the store's and reports).
/// Objects present everywhere merge per property.
pub fn merge_graph5(
    base: &[ManagedObject],
    store: &[ManagedObject],
    context: &[ManagedObject],
    policy: MergePolicy5,
) -> GraphMerge5 {
    let base_map: HashMap<(String, u64), &ManagedObject> =
        base.iter().map(|o| (object_key(o), o)).collect();
    let store_map: HashMap<(String, u64), &ManagedObject> =
        store.iter().map(|o| (object_key(o), o)).collect();
    let context_map: HashMap<(String, u64), &ManagedObject> =
        context.iter().map(|o| (object_key(o), o)).collect();
    let mut keys: Vec<(String, u64)> = base_map
        .keys()
        .chain(store_map.keys())
        .chain(context_map.keys())
        .cloned()
        .collect();
    keys.sort();
    keys.dedup();

    let context_side_wins = matches!(policy, MergePolicy5::ContextTrump | MergePolicy5::Overwrite);
    let mut out = GraphMerge5 {
        objects: Vec::new(),
        property_conflicts: Vec::new(),
        graph_conflicts: Vec::new(),
        inserted: 0,
        deleted: 0,
        updated: 0,
    };
    for key in keys {
        let b = base_map.get(&key).copied();
        let s = store_map.get(&key).copied();
        let c = context_map.get(&key).copied();
        match (b, s, c) {
            (None, Some(obj), None) | (None, None, Some(obj)) => {
                out.objects.push(obj.clone());
                out.inserted += 1;
            }
            (None, Some(_), Some(obj)) => {
                // Inserted on both sides under one id:
                // merge against an empty base.
                let empty = HashMap::new();
                let outcome = merge_object5(&empty, &s.expect("matched").values, &obj.values, policy);
                for conflict in outcome.conflicts {
                    out.property_conflicts
                        .push((key.0.clone(), key.1, conflict));
                }
                let mut merged = obj.clone();
                merged.values = outcome.merged;
                out.objects.push(merged);
                out.inserted += 1;
            }
            (Some(_), None, None) => {
                out.deleted += 1;
            }
            (Some(base_obj), Some(store_obj), None) => {
                if values_differ(base_obj, store_obj) {
                    out.graph_conflicts
                        .push(GraphConflict5::DeletedInContextModifiedInStore {
                            entity: key.0.clone(),
                            id: key.1,
                        });
                    if !context_side_wins {
                        out.objects.push(store_obj.clone());
                    } else {
                        out.deleted += 1;
                    }
                } else {
                    out.deleted += 1;
                }
            }
            (Some(base_obj), None, Some(context_obj)) => {
                if values_differ(base_obj, context_obj) {
                    out.graph_conflicts
                        .push(GraphConflict5::DeletedInStoreModifiedInContext {
                            entity: key.0.clone(),
                            id: key.1,
                        });
                    if context_side_wins {
                        out.objects.push(context_obj.clone());
                    } else {
                        out.deleted += 1;
                    }
                } else {
                    out.deleted += 1;
                }
            }
            (Some(base_obj), Some(store_obj), Some(context_obj)) => {
                let outcome =
                    merge_object5(&base_obj.values, &store_obj.values, &context_obj.values, policy);
                for conflict in outcome.conflicts {
                    out.property_conflicts
                        .push((key.0.clone(), key.1, conflict));
                }
                let mut merged = context_obj.clone();
                merged.values = outcome.merged;
                if values_differ(base_obj, &merged) {
                    out.updated += 1;
                }
                out.objects.push(merged);
            }
            (None, None, None) => unreachable!("key came from one of the maps"),
        }
    }
    out.objects.sort_by(|a, b| object_key(a).cmp(&object_key(b)));
    out
}

// ---------------------------------------------------------------------
// Context undo manager
// ---------------------------------------------------------------------

/// One recorded context change, with everything its
/// inverse needs.
#[derive(Debug, Clone, PartialEq)]
pub enum Change5 {
    Insert {
        entity: String,
        id: u64,
        values: HashMap<String, Value>,
    },
    Update {
        entity: String,
        id: u64,
        before: HashMap<String, Value>,
        after: HashMap<String, Value>,
    },
    Delete {
        entity: String,
        id: u64,
        values: HashMap<String, Value>,
    },
}

/// An undo manager over a real `ManagedObjectContext`.
/// Changes are recorded as they are applied through
/// the manager; undo applies the inverses in reverse
/// order, redo reapplies the changes. Undoing a delete
/// reinserts the object under a fresh id, and the
/// manager remaps later references to the new id.
/// Grouping collapses several changes into one undo
/// step; nested groups flatten into the outermost.
pub struct ContextUndo5 {
    undo_stack: Vec<Vec<Change5>>,
    redo_stack: Vec<Vec<Change5>>,
    open_group: Option<Vec<Change5>>,
    group_depth: usize,
    id_remap: HashMap<(String, u64), u64>,
}

impl Default for ContextUndo5 {
    fn default() -> Self {
        Self::new()
    }
}

impl ContextUndo5 {
    pub fn new() -> Self {
        Self {
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            open_group: None,
            group_depth: 0,
            id_remap: HashMap::new(),
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn undo_depth(&self) -> usize {
        self.undo_stack.len()
    }

    pub fn begin_group(&mut self) {
        self.group_depth += 1;
        if self.open_group.is_none() {
            self.open_group = Some(Vec::new());
        }
    }

    pub fn end_group(&mut self) {
        self.group_depth = self.group_depth.saturating_sub(1);
        if self.group_depth == 0 {
            if let Some(group) = self.open_group.take() {
                if !group.is_empty() {
                    self.undo_stack.push(group);
                }
            }
        }
    }

    fn record(&mut self, change: Change5) {
        self.redo_stack.clear();
        match &mut self.open_group {
            Some(group) => group.push(change),
            None => self.undo_stack.push(vec![change]),
        }
    }

    fn resolve(&self, entity: &str, id: u64) -> u64 {
        self.id_remap
            .get(&(entity.to_string(), id))
            .copied()
            .unwrap_or(id)
    }

    /// Insert through the context and record the change.
    pub fn insert(
        &mut self,
        context: &mut ManagedObjectContext,
        entity: &str,
        values: HashMap<String, Value>,
    ) -> Result<u64, PersistenceError> {
        let id = context.insert(entity, values.clone())?;
        self.record(Change5::Insert {
            entity: entity.to_string(),
            id,
            values,
        });
        Ok(id)
    }

    /// Update through the context, recording the prior
    /// values of the touched keys for the inverse.
    pub fn update(
        &mut self,
        context: &mut ManagedObjectContext,
        entity: &str,
        id: u64,
        values: HashMap<String, Value>,
    ) -> Result<(), PersistenceError> {
        let id = self.resolve(entity, id);
        let before: HashMap<String, Value> = context
            .all_objects()
            .into_iter()
            .find(|o| o.entity == entity && o.id == id)
            .map(|o| {
                values
                    .keys()
                    .filter_map(|k| o.values.get(k).map(|v| (k.clone(), v.clone())))
                    .collect()
            })
            .unwrap_or_default();
        context.update(entity, id, values.clone())?;
        self.record(Change5::Update {
            entity: entity.to_string(),
            id,
            before,
            after: values,
        });
        Ok(())
    }

    /// Delete through the context, recording the
    /// object's values for the inverse.
    pub fn delete(
        &mut self,
        context: &mut ManagedObjectContext,
        entity: &str,
        id: u64,
    ) -> Result<(), PersistenceError> {
        let id = self.resolve(entity, id);
        let values: HashMap<String, Value> = context
            .all_objects()
            .into_iter()
            .find(|o| o.entity == entity && o.id == id)
            .map(|o| o.values.clone())
            .unwrap_or_default();
        context.delete(entity, id)?;
        self.record(Change5::Delete {
            entity: entity.to_string(),
            id,
            values,
        });
        Ok(())
    }

    fn apply_inverse(
        &mut self,
        context: &mut ManagedObjectContext,
        change: &Change5,
    ) -> Result<(), PersistenceError> {
        match change {
            Change5::Insert { entity, id, .. } => {
                let id = self.resolve(entity, *id);
                context.delete(entity, id)
            }
            Change5::Update {
                entity,
                id,
                before,
                ..
            } => {
                let id = self.resolve(entity, *id);
                context.update(entity, id, before.clone())
            }
            Change5::Delete {
                entity,
                id,
                values,
            } => {
                let new_id = context.insert(entity, values.clone())?;
                if new_id != *id {
                    self.id_remap.insert((entity.clone(), *id), new_id);
                }
                Ok(())
            }
        }
    }

    fn apply_forward(
        &mut self,
        context: &mut ManagedObjectContext,
        change: &Change5,
    ) -> Result<(), PersistenceError> {
        match change {
            Change5::Insert {
                entity,
                id,
                values,
            } => {
                let new_id = context.insert(entity, values.clone())?;
                if new_id != *id {
                    self.id_remap.insert((entity.clone(), *id), new_id);
                }
                Ok(())
            }
            Change5::Update {
                entity,
                id,
                after,
                ..
            } => {
                let id = self.resolve(entity, *id);
                context.update(entity, id, after.clone())
            }
            Change5::Delete { entity, id, .. } => {
                let id = self.resolve(entity, *id);
                context.delete(entity, id)
            }
        }
    }

    /// Undo the most recent step (one change or one
    /// group). Returns the number of changes undone.
    pub fn undo(
        &mut self,
        context: &mut ManagedObjectContext,
    ) -> Result<usize, PersistenceError> {
        let Some(group) = self.undo_stack.pop() else {
            return Ok(0);
        };
        for change in group.iter().rev() {
            self.apply_inverse(context, change)?;
        }
        let count = group.len();
        self.redo_stack.push(group);
        Ok(count)
    }

    /// Redo the most recently undone step.
    pub fn redo(
        &mut self,
        context: &mut ManagedObjectContext,
    ) -> Result<usize, PersistenceError> {
        let Some(group) = self.redo_stack.pop() else {
            return Ok(0);
        };
        for change in &group {
            self.apply_forward(context, change)?;
        }
        let count = group.len();
        self.undo_stack.push(group);
        Ok(count)
    }
}

// ---------------------------------------------------------------------
// Lightweight migration
// ---------------------------------------------------------------------

/// One attribute mapping inside an entity mapping.
#[derive(Debug, Clone, PartialEq)]
pub enum AttributeMapping5 {
    /// Same name, same type: the value carries over.
    Carry { name: String },
    /// Renamed through the renaming identifier.
    Rename { from: String, to: String },
    /// Added in the new model; rows get the default
    /// (None only when the attribute is optional).
    Add {
        name: String,
        default: Option<Value>,
    },
    /// Integer widened to Double.
    WidenToDouble { name: String },
}

/// The inferred mapping for one entity.
#[derive(Debug, Clone, PartialEq)]
pub struct EntityMapping5 {
    pub entity: String,
    pub attributes: Vec<AttributeMapping5>,
    /// Attributes present in the old model and absent
    /// from the new one; their values are dropped.
    pub dropped: Vec<String>,
}

/// An inferred lightweight mapping model.
#[derive(Debug, Clone, PartialEq)]
pub struct MappingModel5 {
    pub entities: Vec<EntityMapping5>,
    /// Entities in the old model with no counterpart;
    /// their rows are dropped.
    pub dropped_entities: Vec<String>,
    /// Entities new in the new model; they start empty.
    pub added_entities: Vec<String>,
}

/// Infer a lightweight mapping between two models.
/// Added attributes need a default unless optional;
/// renames come from the explicit renaming list
/// (entity, old name, new name); Integer to Double
/// widens; any other type change is not lightweight
/// and fails with `InvalidModel`.
pub fn infer_mapping5(
    old: &ManagedObjectModel,
    new: &ManagedObjectModel,
    renames: &[(&str, &str, &str)],
    defaults: &HashMap<(String, String), Value>,
) -> Result<MappingModel5, PersistenceError> {
    let mut entities = Vec::new();
    let mut dropped_entities = Vec::new();
    for old_entity in &old.entities {
        let Some(new_entity) = new.entity(&old_entity.name) else {
            dropped_entities.push(old_entity.name.clone());
            continue;
        };
        let rename_for = |old_name: &str| -> Option<String> {
            renames
                .iter()
                .find(|(e, from, _)| *e == old_entity.name && *from == old_name)
                .map(|(_, _, to)| to.to_string())
        };
        let mut attributes = Vec::new();
        let mut dropped = Vec::new();
        let mut covered_new: Vec<String> = Vec::new();
        for old_attr in &old_entity.attributes {
            let target_name = rename_for(&old_attr.name).unwrap_or_else(|| old_attr.name.clone());
            match new_entity.attribute(&target_name) {
                Some(new_attr) => {
                    covered_new.push(target_name.clone());
                    if new_attr.ty == old_attr.ty {
                        if target_name == old_attr.name {
                            attributes.push(AttributeMapping5::Carry {
                                name: target_name,
                            });
                        } else {
                            attributes.push(AttributeMapping5::Rename {
                                from: old_attr.name.clone(),
                                to: target_name,
                            });
                        }
                    } else if old_attr.ty == AttributeType::Integer
                        && new_attr.ty == AttributeType::Double
                    {
                        attributes.push(AttributeMapping5::WidenToDouble {
                            name: target_name,
                        });
                    } else {
                        return Err(PersistenceError::InvalidModel(format!(
                            "attribute {}.{} changes type from {} to {}; not a lightweight migration",
                            old_entity.name,
                            old_attr.name,
                            old_attr.ty.name(),
                            new_attr.ty.name()
                        )));
                    }
                }
                None => dropped.push(old_attr.name.clone()),
            }
        }
        for new_attr in &new_entity.attributes {
            if covered_new.iter().any(|n| n == &new_attr.name) {
                continue;
            }
            let default = defaults
                .get(&(new_entity.name.clone(), new_attr.name.clone()))
                .cloned();
            if default.is_none() && !new_attr.optional {
                return Err(PersistenceError::InvalidModel(format!(
                    "added attribute {}.{} is required and has no default; not a lightweight migration",
                    new_entity.name, new_attr.name
                )));
            }
            if let Some(value) = &default {
                if !value.matches_type(new_attr.ty) {
                    return Err(PersistenceError::TypeMismatch {
                        attribute: new_attr.name.clone(),
                        expected: new_attr.ty.name().to_string(),
                    });
                }
            }
            attributes.push(AttributeMapping5::Add {
                name: new_attr.name.clone(),
                default,
            });
        }
        entities.push(EntityMapping5 {
            entity: old_entity.name.clone(),
            attributes,
            dropped,
        });
    }
    let added_entities: Vec<String> = new
        .entities
        .iter()
        .filter(|e| old.entity(&e.name).is_none())
        .map(|e| e.name.clone())
        .collect();
    Ok(MappingModel5 {
        entities,
        dropped_entities,
        added_entities,
    })
}

/// What one migration run did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MigrationReport5 {
    pub migrated: usize,
    pub dropped_rows: usize,
    pub converted_values: usize,
    pub defaulted_values: usize,
    pub renamed_values: usize,
}

/// Run a mapping over stored rows: dropped entities'
/// rows go, renames move values, widenings convert,
/// added attributes take their defaults.
pub fn migrate_rows5(
    rows: &[ManagedObject],
    mapping: &MappingModel5,
) -> (Vec<ManagedObject>, MigrationReport5) {
    let mut report = MigrationReport5::default();
    let mut out = Vec::new();
    for row in rows {
        let Some(entity_mapping) = mapping.entities.iter().find(|e| e.entity == row.entity)
        else {
            report.dropped_rows += 1;
            continue;
        };
        let mut values: HashMap<String, Value> = HashMap::new();
        for attr in &entity_mapping.attributes {
            match attr {
                AttributeMapping5::Carry { name } => {
                    if let Some(v) = row.values.get(name) {
                        values.insert(name.clone(), v.clone());
                    }
                }
                AttributeMapping5::Rename { from, to } => {
                    if let Some(v) = row.values.get(from) {
                        values.insert(to.clone(), v.clone());
                        report.renamed_values += 1;
                    }
                }
                AttributeMapping5::Add { name, default } => {
                    if let Some(v) = default {
                        values.insert(name.clone(), v.clone());
                        report.defaulted_values += 1;
                    }
                }
                AttributeMapping5::WidenToDouble { name } => {
                    if let Some(Value::Integer(n)) = row.values.get(name) {
                        values.insert(name.clone(), Value::Double(*n as f64));
                        report.converted_values += 1;
                    } else if let Some(v) = row.values.get(name) {
                        values.insert(name.clone(), v.clone());
                    }
                }
            }
        }
        out.push(ManagedObject {
            id: row.id,
            entity: row.entity.clone(),
            values,
            links: row.links.clone(),
        });
        report.migrated += 1;
    }
    (out, report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Attribute, Entity};

    fn obj(id: u64, values: &[(&str, Value)]) -> ManagedObject {
        ManagedObject {
            id,
            entity: "Item".into(),
            values: values
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect(),
            links: HashMap::new(),
        }
    }

    fn vals(pairs: &[(&str, Value)]) -> HashMap<String, Value> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect()
    }

    #[test]
    fn fault_window_materializes_batches_and_refreshes() {
        let rows: Vec<ManagedObject> = (1..=10).map(|id| obj(id, &[])).collect();
        let mut store = FaultWindow5::new(rows, 4);
        assert!(store.is_fault(5));
        // Firing 5 materializes the window 4..=7
        // (centered, batch of 4).
        assert_eq!(store.fire(5).unwrap(), 4);
        assert_eq!(store.faults_fired(), 1);
        assert!(!store.is_fault(4));
        assert!(!store.is_fault(7));
        assert!(store.is_fault(8));
        // Firing a materialized object is not a fault.
        assert_eq!(store.fire(5).unwrap(), 0);
        assert_eq!(store.faults_fired(), 1);
        // The window slides at the edge: firing 10
        // covers 7..=10, newly materializing 8, 9, 10.
        assert_eq!(store.fire(10).unwrap(), 3);
        assert_eq!(store.materialized_count(), 7);
        // Refresh returns an object to fault state.
        assert!(store.refresh(5));
        assert!(store.is_fault(5));
        assert!(!store.refresh(5));
        assert!(store.fire(99).is_err());
    }

    #[test]
    fn fault_window_relationship_targets_stay_faults() {
        let mut parent = obj(1, &[]);
        parent.links.insert(
            "children".into(),
            Value::References(vec![2, 3]),
        );
        let rows = vec![parent, obj(2, &[]), obj(3, &[])];
        let mut store = FaultWindow5::new(rows, 1);
        let ids = store.relationship_ids(1, "children").unwrap();
        assert_eq!(ids, vec![2, 3]);
        assert!(!store.is_fault(1));
        assert!(store.is_fault(2));
        assert!(store.is_fault(3));
    }

    #[test]
    fn three_way_merge_per_property() {
        let base = vals(&[
            ("a", Value::Integer(1)),
            ("b", Value::Integer(2)),
            ("c", Value::Integer(3)),
            ("d", Value::Integer(4)),
        ]);
        let store = vals(&[
            ("a", Value::Integer(1)),
            ("b", Value::Integer(20)),
            ("c", Value::Integer(30)),
            ("d", Value::Integer(4)),
        ]);
        let context = vals(&[
            ("a", Value::Integer(10)),
            ("b", Value::Integer(2)),
            ("c", Value::Integer(33)),
        ]);
        let outcome = merge_object5(&base, &store, &context, MergePolicy5::ContextTrump);
        assert_eq!(outcome.merged.get("a"), Some(&Value::Integer(10)));
        assert_eq!(outcome.merged.get("b"), Some(&Value::Integer(20)));
        assert_eq!(outcome.merged.get("c"), Some(&Value::Integer(33)));
        // d: deleted in context, unchanged in store.
        assert!(!outcome.merged.contains_key("d"));
        assert_eq!(outcome.context_wins, vec!["a".to_string(), "d".to_string()]);
        assert_eq!(outcome.store_wins, vec!["b".to_string()]);
        assert_eq!(outcome.conflicts.len(), 1);
        assert_eq!(outcome.conflicts[0].property, "c");
        // StoreTrump resolves the same conflict the
        // other way.
        let outcome = merge_object5(&base, &store, &context, MergePolicy5::StoreTrump);
        assert_eq!(outcome.merged.get("c"), Some(&Value::Integer(30)));
        // Overwrite takes the context wholesale.
        let outcome = merge_object5(&base, &store, &context, MergePolicy5::Overwrite);
        assert_eq!(outcome.merged, context);
        assert!(outcome.conflicts.is_empty());
    }

    #[test]
    fn graph_merge_delete_modify_conflicts() {
        let base = vec![
            obj(1, &[("v", Value::Integer(1))]),
            obj(2, &[("v", Value::Integer(2))]),
            obj(3, &[("v", Value::Integer(3))]),
        ];
        // Store modifies 1 and 2, keeps 3.
        let store = vec![
            obj(1, &[("v", Value::Integer(10))]),
            obj(2, &[("v", Value::Integer(20))]),
            obj(3, &[("v", Value::Integer(3))]),
        ];
        // Context deletes 1, modifies 2 differently,
        // deletes 3, inserts 4.
        let context = vec![
            obj(2, &[("v", Value::Integer(22))]),
            obj(4, &[("v", Value::Integer(4))]),
        ];
        let merged = merge_graph5(&base, &store, &context, MergePolicy5::StoreTrump);
        assert_eq!(merged.inserted, 1);
        assert_eq!(merged.deleted, 1); // object 3
        assert_eq!(merged.graph_conflicts.len(), 1);
        assert_eq!(
            merged.graph_conflicts[0],
            GraphConflict5::DeletedInContextModifiedInStore {
                entity: "Item".into(),
                id: 1
            }
        );
        // StoreTrump keeps object 1 with the store value.
        let ids: Vec<u64> = merged.objects.iter().map(|o| o.id).collect();
        assert_eq!(ids, vec![1, 2, 4]);
        let two = merged.objects.iter().find(|o| o.id == 2).unwrap();
        assert_eq!(two.values.get("v"), Some(&Value::Integer(20)));
        assert_eq!(merged.property_conflicts.len(), 1);
        // ContextTrump honors the deletion of 1.
        let merged = merge_graph5(&base, &store, &context, MergePolicy5::ContextTrump);
        let ids: Vec<u64> = merged.objects.iter().map(|o| o.id).collect();
        assert_eq!(ids, vec![2, 4]);
        let two = merged.objects.iter().find(|o| o.id == 2).unwrap();
        assert_eq!(two.values.get("v"), Some(&Value::Integer(22)));
    }

    fn item_model() -> ManagedObjectModel {
        ManagedObjectModel {
            entities: vec![Entity {
                name: "Item".into(),
                attributes: vec![
                    Attribute {
                        name: "name".into(),
                        ty: AttributeType::String,
                        optional: false,
                    },
                    Attribute {
                        name: "count".into(),
                        ty: AttributeType::Integer,
                        optional: false,
                    },
                ],
                relationships: Vec::new(),
            }],
        }
    }

    #[test]
    fn undo_manager_applies_inverses_and_groups() {
        let mut context = ManagedObjectContext::new(item_model());
        let mut undo = ContextUndo5::new();
        let id = undo
            .insert(
                &mut context,
                "Item",
                vals(&[
                    ("name", Value::String("a".into())),
                    ("count", Value::Integer(1)),
                ]),
            )
            .unwrap();
        undo.begin_group();
        undo.update(
            &mut context,
            "Item",
            id,
            vals(&[("count", Value::Integer(2))]),
        )
        .unwrap();
        undo.update(
            &mut context,
            "Item",
            id,
            vals(&[("name", Value::String("b".into()))]),
        )
        .unwrap();
        undo.end_group();
        assert_eq!(undo.undo_depth(), 2);
        // One undo reverts the whole group.
        assert_eq!(undo.undo(&mut context).unwrap(), 2);
        let obj = &context.all_objects()[0];
        assert_eq!(obj.values.get("count"), Some(&Value::Integer(1)));
        assert_eq!(
            obj.values.get("name"),
            Some(&Value::String("a".into()))
        );
        // Redo reapplies it.
        assert_eq!(undo.redo(&mut context).unwrap(), 2);
        let obj = &context.all_objects()[0];
        assert_eq!(obj.values.get("count"), Some(&Value::Integer(2)));
        // Delete, undo (reinsert under a fresh id), then
        // update through the old id via the remap.
        undo.delete(&mut context, "Item", id).unwrap();
        assert!(context.all_objects().is_empty());
        undo.undo(&mut context).unwrap();
        assert_eq!(context.all_objects().len(), 1);
        undo.update(
            &mut context,
            "Item",
            id,
            vals(&[("count", Value::Integer(9))]),
        )
        .unwrap();
        assert_eq!(
            context.all_objects()[0].values.get("count"),
            Some(&Value::Integer(9))
        );
        // A new change clears the redo stack.
        assert!(!undo.can_redo());
    }

    #[test]
    fn lightweight_migration_inference_and_run() {
        let old = ManagedObjectModel {
            entities: vec![
                Entity {
                    name: "Item".into(),
                    attributes: vec![
                        Attribute {
                            name: "title".into(),
                            ty: AttributeType::String,
                            optional: false,
                        },
                        Attribute {
                            name: "count".into(),
                            ty: AttributeType::Integer,
                            optional: false,
                        },
                        Attribute {
                            name: "legacy".into(),
                            ty: AttributeType::String,
                            optional: true,
                        },
                    ],
                    relationships: Vec::new(),
                },
                Entity {
                    name: "Old".into(),
                    attributes: Vec::new(),
                    relationships: Vec::new(),
                },
            ],
        };
        let new = ManagedObjectModel {
            entities: vec![
                Entity {
                    name: "Item".into(),
                    attributes: vec![
                        Attribute {
                            name: "name".into(),
                            ty: AttributeType::String,
                            optional: false,
                        },
                        Attribute {
                            name: "count".into(),
                            ty: AttributeType::Double,
                            optional: false,
                        },
                        Attribute {
                            name: "tag".into(),
                            ty: AttributeType::String,
                            optional: false,
                        },
                        Attribute {
                            name: "note".into(),
                            ty: AttributeType::String,
                            optional: true,
                        },
                    ],
                    relationships: Vec::new(),
                },
                Entity {
                    name: "Fresh".into(),
                    attributes: Vec::new(),
                    relationships: Vec::new(),
                },
            ],
        };
        let mut defaults = HashMap::new();
        defaults.insert(
            ("Item".to_string(), "tag".to_string()),
            Value::String("untagged".into()),
        );
        let mapping = infer_mapping5(
            &old,
            &new,
            &[("Item", "title", "name")],
            &defaults,
        )
        .unwrap();
        assert_eq!(mapping.dropped_entities, vec!["Old".to_string()]);
        assert_eq!(mapping.added_entities, vec!["Fresh".to_string()]);
        assert_eq!(mapping.entities[0].dropped, vec!["legacy".to_string()]);
        let rows = vec![
            ManagedObject {
                id: 1,
                entity: "Item".into(),
                values: vals(&[
                    ("title", Value::String("hello".into())),
                    ("count", Value::Integer(3)),
                    ("legacy", Value::String("x".into())),
                ]),
                links: HashMap::new(),
            },
            ManagedObject {
                id: 2,
                entity: "Old".into(),
                values: HashMap::new(),
                links: HashMap::new(),
            },
        ];
        let (migrated, report) = migrate_rows5(&rows, &mapping);
        assert_eq!(report.migrated, 1);
        assert_eq!(report.dropped_rows, 1);
        assert_eq!(report.converted_values, 1);
        assert_eq!(report.defaulted_values, 1);
        assert_eq!(report.renamed_values, 1);
        let row = &migrated[0];
        assert_eq!(row.values.get("name"), Some(&Value::String("hello".into())));
        assert_eq!(row.values.get("count"), Some(&Value::Double(3.0)));
        assert_eq!(
            row.values.get("tag"),
            Some(&Value::String("untagged".into()))
        );
        assert!(!row.values.contains_key("legacy"));
        assert!(!row.values.contains_key("note"));
        // A required added attribute without a default
        // is not lightweight.
        let no_defaults = HashMap::new();
        assert!(infer_mapping5(&old, &new, &[("Item", "title", "name")], &no_defaults).is_err());
    }
}
