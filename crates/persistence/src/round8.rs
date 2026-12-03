//! Persistence round 8 (Milestone 92): optimistic locking
//! over a versioned store, and derived attributes computed
//! over relationships. Round 5 merged three ways after the
//! fact; this round prevents lost updates up front: a
//! checkout carries the store version it read, and a commit
//! whose version no longer matches resolves per property
//! under a conflict policy instead of silently overwriting.
//! Round 4 derived attributes read only the object's own
//! values; this round's derived engine aggregates over
//! relationships (`books.count`, `sum(books.pages)`),
//! validates the rule graph (unknown references, cycles),
//! and recomputes only the objects a change can reach:
//! the changed object plus one hop through relationships
//! in either direction, with a last-known link snapshot so
//! deletions still find the parents they used to feed.

use std::collections::{HashMap, HashSet};

use crate::{
    AttributeType, ManagedObject, ManagedObjectContext, ManagedObjectModel, PersistenceError,
    Value,
};

// ---------------------------------------------------------------------
// Optimistic locking store
// ---------------------------------------------------------------------

/// One stored object with its optimistic-locking version.
/// Versions start at 1 and bump on every commit that
/// changes something.
struct StoredObject8 {
    object: ManagedObject,
    version: u64,
}

/// A versioned object store seeded from a context.
/// Commits go through checkouts: read an object with
/// `checkout8`, then `commit8` changes against the
/// version read. Direct mutations (`insert8`, `update8`,
/// `link8`) exist for seeding and test setup; each bumps
/// the touched object's version. Derived-attribute
/// writes bypass versioning and bump a separate derived
/// revision counter instead.
pub struct OptimisticStore8 {
    model: ManagedObjectModel,
    objects: HashMap<(String, u64), StoredObject8>,
    next_id: u64,
    derived_revision: u64,
}

/// A snapshot of one object at the version it was read.
/// Committing against it detects every store change made
/// since the checkout, per property.
#[derive(Debug, Clone)]
pub struct Checkout8 {
    pub entity: String,
    pub id: u64,
    pub version: u64,
    pub snapshot: ManagedObject,
}

impl Checkout8 {
    pub fn object8(&self) -> &ManagedObject {
        &self.snapshot
    }
}

/// Proposed changes for one commit: attribute values to
/// set, and relationship links to set. An empty
/// `References` link clears a to-many relationship;
/// attribute removal is not expressible (values are
/// set-only, like context `update`).
#[derive(Debug, Clone, Default)]
pub struct Changes8 {
    pub values: HashMap<String, Value>,
    pub links: HashMap<String, Value>,
}

impl Changes8 {
    pub fn new8() -> Self {
        Self::default()
    }

    pub fn with_value8(mut self, attribute: &str, value: Value) -> Self {
        self.values.insert(attribute.to_string(), value);
        self
    }

    pub fn with_link8(mut self, relationship: &str, value: Value) -> Self {
        self.links.insert(relationship.to_string(), value);
        self
    }
}

/// How a commit resolves a version mismatch. A property
/// conflicts when the store changed it since the
/// checkout's base snapshot and the proposed value
/// differs from the store's current value; a proposed
/// value equal to the store's never conflicts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictPolicy8 {
    /// Reject the whole commit on any version mismatch,
    /// even one with no property conflicts. The caller is
    /// expected to check out again and retry.
    Abort,
    /// Discard the proposed changes; the store stands.
    StoreWins,
    /// Apply every proposed change over the store.
    ClientWins,
    /// Apply proposed properties that do not conflict;
    /// conflicting properties keep the store's values.
    MergeNonConflicting,
}

/// One property both sides changed differently. Links
/// compare as values (`Reference` / `References`); a
/// cleared link reads as `None`.
#[derive(Debug, Clone, PartialEq)]
pub struct PropertyConflict8 {
    pub property: String,
    pub base: Option<Value>,
    pub store: Option<Value>,
    pub proposed: Option<Value>,
}

/// The outcome of a commit. `applied` is true when at
/// least one property actually changed in the store;
/// the version bumps only then. `new_version` is the
/// object's version after the commit, or `None` when
/// the commit was rejected (`Abort` / `StoreWins` on a
/// version mismatch). Validation failures are errors,
/// not reports.
#[derive(Debug, Clone, PartialEq)]
pub struct CommitReport8 {
    pub applied: bool,
    pub new_version: Option<u64>,
    pub applied_properties: Vec<String>,
    pub conflicts: Vec<PropertyConflict8>,
}

/// The outcome of a version-checked delete.
/// `store_version` is the object's current version when
/// the delete was refused, `None` once it is gone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteReport8 {
    pub deleted: bool,
    pub store_version: Option<u64>,
}

/// One proposed property, normalized for comparison:
/// links with no targets normalize to `None`.
struct Proposed8 {
    property: String,
    is_link: bool,
    value: Option<Value>,
}

fn normalize_link8(value: &Value) -> Option<Value> {
    match value {
        Value::References(ids) if ids.is_empty() => None,
        other => Some(other.clone()),
    }
}

fn link_ids_of8(value: Option<&Value>) -> Vec<u64> {
    match value {
        Some(Value::Reference(id)) => vec![*id],
        Some(Value::References(ids)) => ids.clone(),
        _ => Vec::new(),
    }
}

fn prop_value8(object: &ManagedObject, property: &str, is_link: bool) -> Option<Value> {
    if is_link {
        object.links.get(property).and_then(normalize_link8)
    } else {
        object.values.get(property).cloned()
    }
}

impl OptimisticStore8 {
    /// Seed a store from a context: every object is
    /// cloned in at version 1.
    pub fn from_context8(context: &ManagedObjectContext) -> Self {
        let mut objects = HashMap::new();
        let mut next_id = 1u64;
        for object in context.all_objects() {
            next_id = next_id.max(object.id + 1);
            objects.insert(
                (object.entity.clone(), object.id),
                StoredObject8 {
                    object: object.clone(),
                    version: 1,
                },
            );
        }
        Self {
            model: context.model().clone(),
            objects,
            next_id,
            derived_revision: 0,
        }
    }

    /// An empty store over a model.
    pub fn new8(model: ManagedObjectModel) -> Self {
        Self {
            model,
            objects: HashMap::new(),
            next_id: 1,
            derived_revision: 0,
        }
    }

    pub fn model8(&self) -> &ManagedObjectModel {
        &self.model
    }

    pub fn version8(&self, entity: &str, id: u64) -> Option<u64> {
        self.objects
            .get(&(entity.to_string(), id))
            .map(|stored| stored.version)
    }

    pub fn object8(&self, entity: &str, id: u64) -> Option<&ManagedObject> {
        self.objects
            .get(&(entity.to_string(), id))
            .map(|stored| &stored.object)
    }

    /// Every object of an entity, in id order.
    pub fn objects8(&self, entity: &str) -> Vec<&ManagedObject> {
        let mut out: Vec<&ManagedObject> = self
            .objects
            .values()
            .filter(|stored| stored.object.entity == entity)
            .map(|stored| &stored.object)
            .collect();
        out.sort_by_key(|object| object.id);
        out
    }

    /// How many derived-attribute writes have landed.
    /// Derived writes never bump optimistic versions.
    pub fn derived_revision8(&self) -> u64 {
        self.derived_revision
    }

    fn entity8(&self, entity: &str) -> Result<crate::Entity, PersistenceError> {
        self.model
            .entity(entity)
            .cloned()
            .ok_or_else(|| PersistenceError::UnknownEntity(entity.to_string()))
    }

    fn validate_values8(
        &self,
        entity: &crate::Entity,
        values: &HashMap<String, Value>,
        require_all: bool,
    ) -> Result<(), PersistenceError> {
        for (name, value) in values {
            let attribute = entity.attribute(name).ok_or_else(|| {
                PersistenceError::UnknownAttribute {
                    entity: entity.name.clone(),
                    attribute: name.clone(),
                }
            })?;
            if !value.matches_type(attribute.ty) {
                return Err(PersistenceError::TypeMismatch {
                    attribute: name.clone(),
                    expected: attribute.ty.name().to_string(),
                });
            }
        }
        if require_all {
            for attribute in &entity.attributes {
                if !attribute.optional && !values.contains_key(&attribute.name) {
                    return Err(PersistenceError::MissingRequired {
                        attribute: attribute.name.clone(),
                    });
                }
            }
        }
        Ok(())
    }

    fn validate_link8(
        &self,
        entity: &crate::Entity,
        relationship: &str,
        target: &Value,
    ) -> Result<crate::Relationship, PersistenceError> {
        let rel = entity.relationship(relationship).cloned().ok_or_else(|| {
            PersistenceError::UnknownAttribute {
                entity: entity.name.clone(),
                attribute: relationship.to_string(),
            }
        })?;
        match (target, rel.to_many) {
            (Value::Reference(_), false) | (Value::References(_), true) => {}
            _ => {
                return Err(PersistenceError::TypeMismatch {
                    attribute: relationship.to_string(),
                    expected: if rel.to_many {
                        "to-many reference".to_string()
                    } else {
                        "to-one reference".to_string()
                    },
                })
            }
        }
        for target_id in link_ids_of8(Some(target)) {
            if !self
                .objects
                .contains_key(&(rel.target_entity.clone(), target_id))
            {
                return Err(PersistenceError::NotFound(format!(
                    "{}#{target_id}",
                    rel.target_entity
                )));
            }
        }
        Ok(rel)
    }

    /// Insert an object directly (seeding / setup),
    /// validated like context `insert`. Starts at
    /// version 1.
    pub fn insert8(
        &mut self,
        entity: &str,
        values: HashMap<String, Value>,
    ) -> Result<u64, PersistenceError> {
        let model_entity = self.entity8(entity)?;
        self.validate_values8(&model_entity, &values, true)?;
        let id = self.next_id;
        self.next_id += 1;
        self.objects.insert(
            (entity.to_string(), id),
            StoredObject8 {
                object: ManagedObject {
                    id,
                    entity: entity.to_string(),
                    values,
                    links: HashMap::new(),
                },
                version: 1,
            },
        );
        Ok(id)
    }

    /// Update attribute values directly, bumping the
    /// object's version. Returns the new version.
    pub fn update8(
        &mut self,
        entity: &str,
        id: u64,
        values: HashMap<String, Value>,
    ) -> Result<u64, PersistenceError> {
        let model_entity = self.entity8(entity)?;
        self.validate_values8(&model_entity, &values, false)?;
        let stored = self
            .objects
            .get_mut(&(entity.to_string(), id))
            .ok_or_else(|| PersistenceError::NotFound(format!("{entity}#{id}")))?;
        stored.object.values.extend(values);
        stored.version += 1;
        Ok(stored.version)
    }

    /// Set a relationship link directly, maintaining the
    /// inverse on targets, and bump the source object's
    /// version. Targets whose inverse link changes do
    /// not bump: their inverse side is bookkeeping, the
    /// same way context `link` treats it. Returns the
    /// source's new version.
    pub fn link8(
        &mut self,
        entity: &str,
        id: u64,
        relationship: &str,
        target: Value,
    ) -> Result<u64, PersistenceError> {
        let model_entity = self.entity8(entity)?;
        self.validate_link8(&model_entity, relationship, &target)?;
        if !self.objects.contains_key(&(entity.to_string(), id)) {
            return Err(PersistenceError::NotFound(format!("{entity}#{id}")));
        }
        self.apply_link8(entity, id, relationship, normalize_link8(&target));
        let stored = self
            .objects
            .get_mut(&(entity.to_string(), id))
            .expect("checked above");
        stored.version += 1;
        Ok(stored.version)
    }

    /// Write a link and maintain its inverse: targets
    /// that lost this source drop the inverse reference,
    /// targets that gained it record it.
    fn apply_link8(
        &mut self,
        entity: &str,
        id: u64,
        relationship: &str,
        proposed: Option<Value>,
    ) {
        let Some(rel) = self
            .model
            .entity(entity)
            .and_then(|e| e.relationship(relationship))
            .cloned()
        else {
            return;
        };
        let old_ids = self
            .objects
            .get(&(entity.to_string(), id))
            .map(|stored| link_ids_of8(stored.object.links.get(relationship)))
            .unwrap_or_default();
        let new_ids = link_ids_of8(proposed.as_ref());
        if let Some(stored) = self.objects.get_mut(&(entity.to_string(), id)) {
            match &proposed {
                Some(value) => {
                    stored
                        .object
                        .links
                        .insert(relationship.to_string(), value.clone());
                }
                None => {
                    stored.object.links.remove(relationship);
                }
            }
        }
        let Some(inverse) = rel.inverse.clone() else {
            return;
        };
        let inverse_to_many = self
            .model
            .entity(&rel.target_entity)
            .and_then(|e| e.relationship(&inverse))
            .map(|r| r.to_many)
            .unwrap_or(false);
        for target_id in old_ids.iter().filter(|t| !new_ids.contains(t)) {
            if let Some(target) = self
                .objects
                .get_mut(&(rel.target_entity.clone(), *target_id))
            {
                if inverse_to_many {
                    if let Some(Value::References(ids)) = target.object.links.get_mut(&inverse)
                    {
                        ids.retain(|x| *x != id);
                        if ids.is_empty() {
                            target.object.links.remove(&inverse);
                        }
                    }
                } else if target.object.links.get(&inverse) == Some(&Value::Reference(id)) {
                    target.object.links.remove(&inverse);
                }
            }
        }
        for target_id in new_ids.iter().filter(|t| !old_ids.contains(t)) {
            if let Some(target) = self
                .objects
                .get_mut(&(rel.target_entity.clone(), *target_id))
            {
                if inverse_to_many {
                    let entry = target
                        .object
                        .links
                        .entry(inverse.clone())
                        .or_insert_with(|| Value::References(Vec::new()));
                    if let Value::References(ids) = entry {
                        if !ids.contains(&id) {
                            ids.push(id);
                        }
                    }
                } else {
                    target
                        .object
                        .links
                        .insert(inverse.clone(), Value::Reference(id));
                }
            }
        }
    }

    /// Read an object with its current version.
    pub fn checkout8(&self, entity: &str, id: u64) -> Result<Checkout8, PersistenceError> {
        self.entity8(entity)?;
        let stored = self
            .objects
            .get(&(entity.to_string(), id))
            .ok_or_else(|| PersistenceError::NotFound(format!("{entity}#{id}")))?;
        Ok(Checkout8 {
            entity: entity.to_string(),
            id,
            version: stored.version,
            snapshot: stored.object.clone(),
        })
    }

    fn proposed8(&self, checkout: &Checkout8, changes: &Changes8) -> Vec<Proposed8> {
        let mut proposed: Vec<Proposed8> = Vec::new();
        for (name, value) in &changes.values {
            proposed.push(Proposed8 {
                property: name.clone(),
                is_link: false,
                value: Some(value.clone()),
            });
        }
        for (name, value) in &changes.links {
            proposed.push(Proposed8 {
                property: name.clone(),
                is_link: true,
                value: normalize_link8(value),
            });
        }
        let _ = checkout;
        proposed.sort_by(|a, b| a.property.cmp(&b.property));
        proposed
    }

    /// Commit proposed changes against a checkout.
    /// Validation (entity, attributes, types, link
    /// shapes and targets) runs first and errors like
    /// context `update` / `link`. When the store version
    /// still matches the checkout, everything applies.
    /// On a mismatch the policy decides; conflicts are
    /// computed per property against the checkout's base
    /// snapshot either way and reported. The version
    /// bumps only when a property actually changes.
    pub fn commit8(
        &mut self,
        checkout: &Checkout8,
        changes: Changes8,
        policy: ConflictPolicy8,
    ) -> Result<CommitReport8, PersistenceError> {
        let model_entity = self.entity8(&checkout.entity)?;
        self.validate_values8(&model_entity, &changes.values, false)?;
        for (relationship, target) in &changes.links {
            self.validate_link8(&model_entity, relationship, target)?;
        }
        let (store_object, store_version) = {
            let stored = self
                .objects
                .get(&(checkout.entity.clone(), checkout.id))
                .ok_or_else(|| {
                    PersistenceError::NotFound(format!("{}#{}", checkout.entity, checkout.id))
                })?;
            (stored.object.clone(), stored.version)
        };
        let proposed = self.proposed8(checkout, &changes);
        let mut conflicts: Vec<PropertyConflict8> = Vec::new();
        let mut conflicted: HashSet<String> = HashSet::new();
        for prop in &proposed {
            let base = prop_value8(&checkout.snapshot, &prop.property, prop.is_link);
            let store = prop_value8(&store_object, &prop.property, prop.is_link);
            if store != base && prop.value != store {
                conflicted.insert(prop.property.clone());
                conflicts.push(PropertyConflict8 {
                    property: prop.property.clone(),
                    base,
                    store,
                    proposed: prop.value.clone(),
                });
            }
        }
        let version_match = store_version == checkout.version;
        if !version_match
            && matches!(policy, ConflictPolicy8::Abort | ConflictPolicy8::StoreWins)
        {
            return Ok(CommitReport8 {
                applied: false,
                new_version: None,
                applied_properties: Vec::new(),
                conflicts,
            });
        }
        let to_apply: Vec<&Proposed8> = proposed
            .iter()
            .filter(|prop| {
                !(policy == ConflictPolicy8::MergeNonConflicting
                    && !version_match
                    && conflicted.contains(&prop.property))
            })
            .collect();
        let mut applied_properties: Vec<String> = Vec::new();
        for prop in to_apply {
            let before = self
                .objects
                .get(&(checkout.entity.clone(), checkout.id))
                .and_then(|stored| prop_value8(&stored.object, &prop.property, prop.is_link));
            if before == prop.value {
                continue;
            }
            if prop.is_link {
                self.apply_link8(
                    &checkout.entity,
                    checkout.id,
                    &prop.property,
                    prop.value.clone(),
                );
            } else if let Some(value) = &prop.value {
                if let Some(stored) = self
                    .objects
                    .get_mut(&(checkout.entity.clone(), checkout.id))
                {
                    stored
                        .object
                        .values
                        .insert(prop.property.clone(), value.clone());
                }
            }
            applied_properties.push(prop.property.clone());
        }
        applied_properties.sort();
        let new_version = if applied_properties.is_empty() {
            store_version
        } else {
            let stored = self
                .objects
                .get_mut(&(checkout.entity.clone(), checkout.id))
                .expect("object checked above");
            stored.version += 1;
            stored.version
        };
        Ok(CommitReport8 {
            applied: !applied_properties.is_empty(),
            new_version: Some(new_version),
            applied_properties,
            conflicts,
        })
    }

    /// Delete an object under a version check. On a
    /// version mismatch only `ClientWins` deletes;
    /// `Abort`, `StoreWins`, and `MergeNonConflicting`
    /// (a delete has no non-conflicting part) keep the
    /// object and report its current version. Links in
    /// surviving objects that pointed at the deleted
    /// object are cleaned up without bumping their
    /// versions.
    pub fn delete8(
        &mut self,
        entity: &str,
        id: u64,
        expected_version: u64,
        policy: ConflictPolicy8,
    ) -> Result<DeleteReport8, PersistenceError> {
        self.entity8(entity)?;
        let current = self
            .version8(entity, id)
            .ok_or_else(|| PersistenceError::NotFound(format!("{entity}#{id}")))?;
        if current != expected_version && policy != ConflictPolicy8::ClientWins {
            return Ok(DeleteReport8 {
                deleted: false,
                store_version: Some(current),
            });
        }
        self.objects.remove(&(entity.to_string(), id));
        for stored in self.objects.values_mut() {
            let mut emptied: Vec<String> = Vec::new();
            for (relationship, value) in stored.object.links.iter_mut() {
                match value {
                    Value::Reference(target) if *target == id => {
                        emptied.push(relationship.clone());
                    }
                    Value::References(ids) => {
                        ids.retain(|x| *x != id);
                        if ids.is_empty() {
                            emptied.push(relationship.clone());
                        }
                    }
                    _ => {}
                }
            }
            for relationship in emptied {
                stored.object.links.remove(&relationship);
            }
        }
        Ok(DeleteReport8 {
            deleted: true,
            store_version: None,
        })
    }

    /// Write one derived value without touching the
    /// optimistic version. Returns true when the stored
    /// value changed; each change bumps the derived
    /// revision. An `Integer` result for a `Double`
    /// attribute widens.
    fn write_derived8(
        &mut self,
        entity: &str,
        id: u64,
        name: &str,
        result: Option<Value>,
    ) -> bool {
        let declared = self
            .model
            .entity(entity)
            .and_then(|e| e.attribute(name))
            .map(|a| a.ty);
        let result = match (result, declared) {
            (Some(Value::Integer(n)), Some(AttributeType::Double)) => {
                Some(Value::Double(n as f64))
            }
            (result, _) => result,
        };
        let Some(stored) = self.objects.get_mut(&(entity.to_string(), id)) else {
            return false;
        };
        let changed = match &result {
            Some(value) => stored.object.values.get(name) != Some(value),
            None => stored.object.values.contains_key(name),
        };
        if !changed {
            return false;
        }
        match result {
            Some(value) => {
                stored.object.values.insert(name.to_string(), value);
            }
            None => {
                stored.object.values.remove(name);
            }
        }
        self.derived_revision += 1;
        true
    }
}

// ---------------------------------------------------------------------
// Derived attributes over relationships
// ---------------------------------------------------------------------

/// A derived-attribute expression. `Attribute` reads one
/// of the object's own attributes (a derived attribute's
/// name reads its current computed value and creates a
/// dependency). The relationship forms aggregate over the
/// objects a relationship currently reaches. `DerivedRef`
/// reads another derived attribute on the same entity.
/// Aggregates skip targets whose attribute is missing or
/// non-numeric; `RelationshipAvg` of no values is `None`,
/// as is `RelationshipSum` of no values (the round 4
/// convention), while `RelationshipCount` of no targets
/// is 0. `RelationshipMin` / `Max` preserve `Integer`
/// when every input is an integer, and `Date` when every
/// input is a date.
#[derive(Debug, Clone, PartialEq)]
pub enum DerivedExpr8 {
    Attribute(String),
    RelationshipCount(String),
    RelationshipSum { relationship: String, attribute: String },
    RelationshipAvg { relationship: String, attribute: String },
    RelationshipMin { relationship: String, attribute: String },
    RelationshipMax { relationship: String, attribute: String },
    ConcatAttrs { keys: Vec<String>, separator: String },
    Coalesce(Vec<DerivedExpr8>),
    Add(Vec<DerivedExpr8>),
    Multiply(Vec<DerivedExpr8>),
    Upper(Box<DerivedExpr8>),
    Length(Box<DerivedExpr8>),
    DerivedRef(String),
}

/// One derived attribute: the entity it lives on, the
/// declared attribute it computes, and how.
#[derive(Debug, Clone, PartialEq)]
pub struct DerivedRule8 {
    pub entity: String,
    pub name: String,
    pub expr: DerivedExpr8,
}

impl DerivedRule8 {
    pub fn new8(entity: &str, name: &str, expr: DerivedExpr8) -> Self {
        Self {
            entity: entity.to_string(),
            name: name.to_string(),
            expr,
        }
    }
}

/// A store change the derived engine should react to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change8 {
    AttributeChanged { entity: String, id: u64, attribute: String },
    RelationshipChanged { entity: String, id: u64, relationship: String },
    ObjectInserted { entity: String, id: u64 },
    ObjectDeleted { entity: String, id: u64 },
}

impl Change8 {
    fn object8(&self) -> (String, u64) {
        match self {
            Change8::AttributeChanged { entity, id, .. }
            | Change8::RelationshipChanged { entity, id, .. }
            | Change8::ObjectInserted { entity, id }
            | Change8::ObjectDeleted { entity, id } => (entity.clone(), *id),
        }
    }
}

/// What one recompute pass did: every (entity, id,
/// derived name) evaluated, how many stored values
/// actually changed (insertions and removals count), and
/// how many objects were evaluated.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RecomputeReport8 {
    pub recomputed: Vec<(String, u64, String)>,
    pub changed_values: usize,
    pub affected_objects: usize,
}

fn stringify8(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Integer(i) => i.to_string(),
        Value::Double(d) => d.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Date(d) => d.to_string(),
        Value::Reference(id) => id.to_string(),
        Value::References(ids) => ids.len().to_string(),
    }
}

fn numeric8(value: &Value) -> Option<f64> {
    match value {
        Value::Integer(i) => Some(*i as f64),
        Value::Double(d) => Some(*d),
        Value::Date(d) => Some(*d),
        _ => None,
    }
}

fn is_numeric_type8(ty: AttributeType) -> bool {
    matches!(
        ty,
        AttributeType::Integer | AttributeType::Double | AttributeType::Date
    )
}

/// Combine numeric inputs for sum / add / product /
/// min / max, preserving `Integer` when every input is
/// an integer (and `Date` for min / max over dates).
fn combine_numeric8(values: &[Value], mode: &str) -> Option<Value> {
    let numerics: Vec<&Value> = values.iter().filter(|v| numeric8(v).is_some()).collect();
    if numerics.is_empty() {
        return None;
    }
    let all_integer = numerics.iter().all(|v| matches!(v, Value::Integer(_)));
    let all_date = numerics.iter().all(|v| matches!(v, Value::Date(_)));
    match mode {
        "sum" | "add" => {
            if all_integer {
                let total = numerics.iter().fold(0i64, |acc, v| match v {
                    Value::Integer(i) => acc.saturating_add(*i),
                    _ => acc,
                });
                Some(Value::Integer(total))
            } else {
                Some(Value::Double(
                    numerics.iter().filter_map(|v| numeric8(v)).sum(),
                ))
            }
        }
        "avg" => {
            let total: f64 = numerics.iter().filter_map(|v| numeric8(v)).sum();
            Some(Value::Double(total / numerics.len() as f64))
        }
        "multiply" => {
            if all_integer {
                let total = numerics.iter().fold(1i64, |acc, v| match v {
                    Value::Integer(i) => acc.saturating_mul(*i),
                    _ => acc,
                });
                Some(Value::Integer(total))
            } else {
                Some(Value::Double(
                    numerics.iter().filter_map(|v| numeric8(v)).product(),
                ))
            }
        }
        "min" | "max" => {
            if all_integer {
                let ints: Vec<i64> = numerics
                    .iter()
                    .filter_map(|v| match v {
                        Value::Integer(i) => Some(*i),
                        _ => None,
                    })
                    .collect();
                let picked = if mode == "min" {
                    ints.iter().min()
                } else {
                    ints.iter().max()
                };
                picked.map(|n| Value::Integer(*n))
            } else if all_date {
                let dates: Vec<f64> = numerics.iter().filter_map(|v| numeric8(v)).collect();
                let picked = dates.iter().fold(None::<f64>, |acc, d| {
                    Some(match acc {
                        None => *d,
                        Some(current) => {
                            if mode == "min" {
                                current.min(*d)
                            } else {
                                current.max(*d)
                            }
                        }
                    })
                });
                picked.map(Value::Date)
            } else {
                let floats: Vec<f64> = numerics.iter().filter_map(|v| numeric8(v)).collect();
                let picked = floats.iter().fold(None::<f64>, |acc, d| {
                    Some(match acc {
                        None => *d,
                        Some(current) => {
                            if mode == "min" {
                                current.min(*d)
                            } else {
                                current.max(*d)
                            }
                        }
                    })
                });
                picked.map(Value::Double)
            }
        }
        _ => None,
    }
}

/// The derived-attribute engine: a validated rule graph
/// plus the link snapshot deletion propagation needs.
/// Build with `new8`, seed with `recompute_all8`, then
/// feed store changes to `recompute_changed8`.
pub struct DerivedEngine8 {
    model: ManagedObjectModel,
    rules: HashMap<(String, String), DerivedRule8>,
    /// Rules in dependency order: a rule appears after
    /// every same-entity derived attribute it reads.
    topo: Vec<(String, String)>,
    /// Links as of the last recompute, per object:
    /// relationship -> target ids.
    last_links: HashMap<(String, u64), HashMap<String, Vec<u64>>>,
}

impl DerivedEngine8 {
    /// Validate and build the engine. Every rule's entity
    /// must exist and its name must be a declared
    /// attribute; referenced attributes and relationships
    /// must exist, aggregates need numeric target
    /// attributes, `DerivedRef` targets must have rules
    /// on the same entity, and the dependency graph must
    /// be acyclic (the error names the cycle path). A
    /// statically known result type that cannot land in
    /// the declared attribute is rejected; an `Integer`
    /// result may widen into a `Double` attribute.
    pub fn new8(
        model: ManagedObjectModel,
        rules: Vec<DerivedRule8>,
    ) -> Result<Self, PersistenceError> {
        let mut by_key: HashMap<(String, String), DerivedRule8> = HashMap::new();
        let mut derived_names: HashMap<String, HashSet<String>> = HashMap::new();
        for rule in &rules {
            let entity = model
                .entity(&rule.entity)
                .ok_or_else(|| PersistenceError::UnknownEntity(rule.entity.clone()))?;
            if entity.attribute(&rule.name).is_none() {
                return Err(PersistenceError::UnknownAttribute {
                    entity: rule.entity.clone(),
                    attribute: rule.name.clone(),
                });
            }
            if by_key
                .insert((rule.entity.clone(), rule.name.clone()), rule.clone())
                .is_some()
            {
                return Err(PersistenceError::InvalidModel(format!(
                    "duplicate derived rule {}.{}",
                    rule.entity, rule.name
                )));
            }
            derived_names
                .entry(rule.entity.clone())
                .or_default()
                .insert(rule.name.clone());
        }
        for rule in &rules {
            Self::validate_expr8(&model, &rule.entity, &rule.expr, &derived_names)?;
            let declared = model
                .entity(&rule.entity)
                .and_then(|e| e.attribute(&rule.name))
                .map(|a| a.ty)
                .expect("checked above");
            if let Some(inferred) = Self::infer_type8(&model, &rule.entity, &rule.expr) {
                let compatible = inferred == declared
                    || (inferred == AttributeType::Integer
                        && declared == AttributeType::Double);
                if !compatible {
                    return Err(PersistenceError::InvalidModel(format!(
                        "derived attribute {}.{} produces {} but is declared {}",
                        rule.entity,
                        rule.name,
                        inferred.name(),
                        declared.name()
                    )));
                }
            }
        }
        // Dependency graph and cycle check.
        let mut deps: HashMap<(String, String), Vec<String>> = HashMap::new();
        for rule in &rules {
            let mut found: Vec<String> = Vec::new();
            Self::collect_deps8(
                &rule.expr,
                derived_names.get(&rule.entity).unwrap_or(&HashSet::new()),
                &mut found,
            );
            found.sort();
            found.dedup();
            deps.insert((rule.entity.clone(), rule.name.clone()), found);
        }
        let topo = Self::compute_topo8(&deps)?;
        Ok(Self {
            model,
            rules: by_key,
            topo,
            last_links: HashMap::new(),
        })
    }

    fn validate_expr8(
        model: &ManagedObjectModel,
        entity_name: &str,
        expr: &DerivedExpr8,
        derived_names: &HashMap<String, HashSet<String>>,
    ) -> Result<(), PersistenceError> {
        let entity = model
            .entity(entity_name)
            .ok_or_else(|| PersistenceError::UnknownEntity(entity_name.to_string()))?;
        let attribute_of = |name: &str| -> Result<AttributeType, PersistenceError> {
            entity
                .attribute(name)
                .map(|a| a.ty)
                .ok_or_else(|| PersistenceError::UnknownAttribute {
                    entity: entity_name.to_string(),
                    attribute: name.to_string(),
                })
        };
        let relationship_of = |name: &str| -> Result<crate::Relationship, PersistenceError> {
            entity.relationship(name).cloned().ok_or_else(|| {
                PersistenceError::UnknownAttribute {
                    entity: entity_name.to_string(),
                    attribute: name.to_string(),
                }
            })
        };
        match expr {
            DerivedExpr8::Attribute(name) => {
                attribute_of(name)?;
            }
            DerivedExpr8::RelationshipCount(relationship) => {
                relationship_of(relationship)?;
            }
            DerivedExpr8::RelationshipSum { relationship, attribute }
            | DerivedExpr8::RelationshipAvg { relationship, attribute }
            | DerivedExpr8::RelationshipMin { relationship, attribute }
            | DerivedExpr8::RelationshipMax { relationship, attribute } => {
                let rel = relationship_of(relationship)?;
                let target = model.entity(&rel.target_entity).ok_or_else(|| {
                    PersistenceError::UnknownEntity(rel.target_entity.clone())
                })?;
                let target_attr = target.attribute(attribute).ok_or_else(|| {
                    PersistenceError::UnknownAttribute {
                        entity: rel.target_entity.clone(),
                        attribute: attribute.clone(),
                    }
                })?;
                if !is_numeric_type8(target_attr.ty) {
                    return Err(PersistenceError::InvalidModel(format!(
                        "aggregate over non-numeric attribute {}.{}",
                        rel.target_entity, attribute
                    )));
                }
            }
            DerivedExpr8::ConcatAttrs { keys, .. } => {
                if keys.is_empty() {
                    return Err(PersistenceError::InvalidModel(
                        "ConcatAttrs needs at least one key".to_string(),
                    ));
                }
                for key in keys {
                    attribute_of(key)?;
                }
            }
            DerivedExpr8::Coalesce(parts) => {
                if parts.is_empty() {
                    return Err(PersistenceError::InvalidModel(
                        "Coalesce needs at least one part".to_string(),
                    ));
                }
                for part in parts {
                    Self::validate_expr8(model, entity_name, part, derived_names)?;
                }
            }
            DerivedExpr8::Add(parts) | DerivedExpr8::Multiply(parts) => {
                if parts.is_empty() {
                    return Err(PersistenceError::InvalidModel(
                        "Add/Multiply need at least one part".to_string(),
                    ));
                }
                for part in parts {
                    Self::validate_expr8(model, entity_name, part, derived_names)?;
                    if let Some(ty) = Self::infer_type8(model, entity_name, part) {
                        if !is_numeric_type8(ty) {
                            return Err(PersistenceError::InvalidModel(format!(
                                "arithmetic over non-numeric {} expression on {entity_name}",
                                ty.name()
                            )));
                        }
                    }
                }
            }
            DerivedExpr8::Upper(inner) | DerivedExpr8::Length(inner) => {
                Self::validate_expr8(model, entity_name, inner, derived_names)?;
                if let Some(ty) = Self::infer_type8(model, entity_name, inner) {
                    if ty != AttributeType::String {
                        return Err(PersistenceError::InvalidModel(format!(
                            "Upper/Length over non-string {} expression on {entity_name}",
                            ty.name()
                        )));
                    }
                }
            }
            DerivedExpr8::DerivedRef(name) => {
                let known = derived_names
                    .get(entity_name)
                    .map(|names| names.contains(name))
                    .unwrap_or(false);
                if !known {
                    return Err(PersistenceError::InvalidModel(format!(
                        "derived reference {name} has no rule on {entity_name}"
                    )));
                }
            }
        }
        Ok(())
    }

    /// The statically known result type of an expression,
    /// when it can be determined.
    fn infer_type8(
        model: &ManagedObjectModel,
        entity_name: &str,
        expr: &DerivedExpr8,
    ) -> Option<AttributeType> {
        let entity = model.entity(entity_name)?;
        match expr {
            DerivedExpr8::Attribute(name) | DerivedExpr8::DerivedRef(name) => {
                entity.attribute(name).map(|a| a.ty)
            }
            DerivedExpr8::RelationshipCount(_) => Some(AttributeType::Integer),
            DerivedExpr8::RelationshipSum { relationship, attribute } => {
                let rel = entity.relationship(relationship)?;
                let target = model.entity(&rel.target_entity)?;
                match target.attribute(attribute).map(|a| a.ty) {
                    Some(AttributeType::Integer) => Some(AttributeType::Integer),
                    Some(_) => Some(AttributeType::Double),
                    None => None,
                }
            }
            DerivedExpr8::RelationshipAvg { .. } => Some(AttributeType::Double),
            DerivedExpr8::RelationshipMin { relationship, attribute }
            | DerivedExpr8::RelationshipMax { relationship, attribute } => {
                let rel = entity.relationship(relationship)?;
                let target = model.entity(&rel.target_entity)?;
                target.attribute(attribute).map(|a| a.ty)
            }
            DerivedExpr8::ConcatAttrs { .. } | DerivedExpr8::Upper(_) => {
                Some(AttributeType::String)
            }
            DerivedExpr8::Length(_) => Some(AttributeType::Integer),
            DerivedExpr8::Coalesce(parts) => {
                let mut inferred: Option<AttributeType> = None;
                for part in parts {
                    match Self::infer_type8(model, entity_name, part) {
                        Some(ty) => match inferred {
                            None => inferred = Some(ty),
                            Some(current) if current == ty => {}
                            Some(_) => return None,
                        },
                        None => return None,
                    }
                }
                inferred
            }
            DerivedExpr8::Add(parts) | DerivedExpr8::Multiply(parts) => {
                let mut all_integer = true;
                for part in parts {
                    match Self::infer_type8(model, entity_name, part) {
                        Some(AttributeType::Integer) => {}
                        Some(ty) if is_numeric_type8(ty) => all_integer = false,
                        _ => return None,
                    }
                }
                Some(if all_integer {
                    AttributeType::Integer
                } else {
                    AttributeType::Double
                })
            }
        }
    }

    fn collect_deps8(expr: &DerivedExpr8, derived_names: &HashSet<String>, out: &mut Vec<String>) {
        match expr {
            DerivedExpr8::Attribute(name) | DerivedExpr8::DerivedRef(name) => {
                if derived_names.contains(name) {
                    out.push(name.clone());
                }
            }
            DerivedExpr8::ConcatAttrs { keys, .. } => {
                for key in keys {
                    if derived_names.contains(key) {
                        out.push(key.clone());
                    }
                }
            }
            DerivedExpr8::Coalesce(parts)
            | DerivedExpr8::Add(parts)
            | DerivedExpr8::Multiply(parts) => {
                for part in parts {
                    Self::collect_deps8(part, derived_names, out);
                }
            }
            DerivedExpr8::Upper(inner) | DerivedExpr8::Length(inner) => {
                Self::collect_deps8(inner, derived_names, out);
            }
            _ => {}
        }
    }

    fn collect_relationships8(expr: &DerivedExpr8, out: &mut Vec<String>) {
        match expr {
            DerivedExpr8::RelationshipCount(relationship)
            | DerivedExpr8::RelationshipSum { relationship, .. }
            | DerivedExpr8::RelationshipAvg { relationship, .. }
            | DerivedExpr8::RelationshipMin { relationship, .. }
            | DerivedExpr8::RelationshipMax { relationship, .. } => {
                out.push(relationship.clone());
            }
            DerivedExpr8::Coalesce(parts)
            | DerivedExpr8::Add(parts)
            | DerivedExpr8::Multiply(parts) => {
                for part in parts {
                    Self::collect_relationships8(part, out);
                }
            }
            DerivedExpr8::Upper(inner) | DerivedExpr8::Length(inner) => {
                Self::collect_relationships8(inner, out);
            }
            _ => {}
        }
    }

    /// Depth-first topological order (dependencies first).
    /// A cycle errors with its path, e.g.
    /// `Author.a -> Author.b -> Author.a`.
    fn compute_topo8(
        deps: &HashMap<(String, String), Vec<String>>,
    ) -> Result<Vec<(String, String)>, PersistenceError> {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Mark {
            Visiting,
            Done,
        }
        fn visit(
            key: &(String, String),
            deps: &HashMap<(String, String), Vec<String>>,
            marks: &mut HashMap<(String, String), Mark>,
            stack: &mut Vec<(String, String)>,
            order: &mut Vec<(String, String)>,
        ) -> Result<(), PersistenceError> {
            match marks.get(key) {
                Some(Mark::Done) => return Ok(()),
                Some(Mark::Visiting) => {
                    let start = stack.iter().position(|k| k == key).unwrap_or(0);
                    let mut path: Vec<String> = stack[start..]
                        .iter()
                        .map(|(entity, name)| format!("{entity}.{name}"))
                        .collect();
                    path.push(format!("{}.{}", key.0, key.1));
                    return Err(PersistenceError::InvalidModel(format!(
                        "derived attribute cycle: {}",
                        path.join(" -> ")
                    )));
                }
                None => {}
            }
            marks.insert(key.clone(), Mark::Visiting);
            stack.push(key.clone());
            if let Some(dependencies) = deps.get(key) {
                for dependency in dependencies.clone() {
                    visit(
                        &(key.0.clone(), dependency),
                        deps,
                        marks,
                        stack,
                        order,
                    )?;
                }
            }
            stack.pop();
            marks.insert(key.clone(), Mark::Done);
            order.push(key.clone());
            Ok(())
        }
        let mut marks: HashMap<(String, String), Mark> = HashMap::new();
        let mut order: Vec<(String, String)> = Vec::new();
        let mut keys: Vec<(String, String)> = deps.keys().cloned().collect();
        keys.sort();
        for key in &keys {
            let mut stack = Vec::new();
            visit(key, deps, &mut marks, &mut stack, &mut order)?;
        }
        Ok(order)
    }

    /// Rules in evaluation order (dependencies first).
    pub fn topo_order8(&self) -> Vec<(String, String)> {
        self.topo.clone()
    }

    fn has_rules8(&self, entity: &str) -> bool {
        self.rules.keys().any(|(e, _)| e == entity)
    }

    fn snapshot_links8(
        store: &OptimisticStore8,
    ) -> HashMap<(String, u64), HashMap<String, Vec<u64>>> {
        let mut snapshot = HashMap::new();
        for ((entity, id), stored) in &store.objects {
            let mut links = HashMap::new();
            for (relationship, value) in &stored.object.links {
                links.insert(relationship.clone(), link_ids_of8(Some(value)));
            }
            snapshot.insert((entity.clone(), *id), links);
        }
        snapshot
    }

    fn targets8(
        &self,
        store: &OptimisticStore8,
        object: &ManagedObject,
        relationship: &str,
    ) -> Vec<ManagedObject> {
        let Some(rel) = self
            .model
            .entity(&object.entity)
            .and_then(|e| e.relationship(relationship))
        else {
            return Vec::new();
        };
        link_ids_of8(object.links.get(relationship))
            .iter()
            .filter_map(|id| store.object8(&rel.target_entity, *id).cloned())
            .collect()
    }

    fn eval8(
        &self,
        store: &OptimisticStore8,
        object: &ManagedObject,
        expr: &DerivedExpr8,
    ) -> Option<Value> {
        match expr {
            DerivedExpr8::Attribute(name) | DerivedExpr8::DerivedRef(name) => {
                object.values.get(name).cloned()
            }
            DerivedExpr8::RelationshipCount(relationship) => {
                Some(Value::Integer(self.targets8(store, object, relationship).len() as i64))
            }
            DerivedExpr8::RelationshipSum { relationship, attribute } => {
                let values: Vec<Value> = self
                    .targets8(store, object, relationship)
                    .iter()
                    .filter_map(|target| target.values.get(attribute).cloned())
                    .collect();
                combine_numeric8(&values, "sum")
            }
            DerivedExpr8::RelationshipAvg { relationship, attribute } => {
                let values: Vec<Value> = self
                    .targets8(store, object, relationship)
                    .iter()
                    .filter_map(|target| target.values.get(attribute).cloned())
                    .collect();
                combine_numeric8(&values, "avg")
            }
            DerivedExpr8::RelationshipMin { relationship, attribute } => {
                let values: Vec<Value> = self
                    .targets8(store, object, relationship)
                    .iter()
                    .filter_map(|target| target.values.get(attribute).cloned())
                    .collect();
                combine_numeric8(&values, "min")
            }
            DerivedExpr8::RelationshipMax { relationship, attribute } => {
                let values: Vec<Value> = self
                    .targets8(store, object, relationship)
                    .iter()
                    .filter_map(|target| target.values.get(attribute).cloned())
                    .collect();
                combine_numeric8(&values, "max")
            }
            DerivedExpr8::ConcatAttrs { keys, separator } => {
                let parts: Vec<String> = keys
                    .iter()
                    .filter_map(|key| object.values.get(key))
                    .map(stringify8)
                    .collect();
                if parts.is_empty() {
                    None
                } else {
                    Some(Value::String(parts.join(separator)))
                }
            }
            DerivedExpr8::Coalesce(parts) => parts
                .iter()
                .find_map(|part| self.eval8(store, object, part)),
            DerivedExpr8::Add(parts) => {
                let values: Vec<Value> = parts
                    .iter()
                    .filter_map(|part| self.eval8(store, object, part))
                    .collect();
                combine_numeric8(&values, "add")
            }
            DerivedExpr8::Multiply(parts) => {
                let values: Vec<Value> = parts
                    .iter()
                    .filter_map(|part| self.eval8(store, object, part))
                    .collect();
                combine_numeric8(&values, "multiply")
            }
            DerivedExpr8::Upper(inner) => match self.eval8(store, object, inner) {
                Some(Value::String(s)) => Some(Value::String(s.to_uppercase())),
                _ => None,
            },
            DerivedExpr8::Length(inner) => match self.eval8(store, object, inner) {
                Some(Value::String(s)) => Some(Value::Integer(s.chars().count() as i64)),
                _ => None,
            },
        }
    }

    /// Order affected objects so an object evaluates
    /// after the affected targets its relationship rules
    /// read (a parent's aggregate over a child's derived
    /// attribute sees the child's fresh value). Object
    /// graph cycles break in sorted order; rule-level
    /// cycles cannot exist (rejected at build).
    fn order_objects8(
        &self,
        store: &OptimisticStore8,
        affected: &HashSet<(String, u64)>,
    ) -> Vec<(String, u64)> {
        let mut relationships_by_entity: HashMap<String, Vec<String>> = HashMap::new();
        for (entity, name) in &self.topo {
            if let Some(rule) = self.rules.get(&(entity.clone(), name.clone())) {
                let mut found = Vec::new();
                Self::collect_relationships8(&rule.expr, &mut found);
                relationships_by_entity
                    .entry(entity.clone())
                    .or_default()
                    .extend(found);
            }
        }
        let mut remaining: Vec<(String, u64)> = affected.iter().cloned().collect();
        remaining.sort();
        let mut emitted: HashSet<(String, u64)> = HashSet::new();
        let mut order: Vec<(String, u64)> = Vec::new();
        while !remaining.is_empty() {
            let mut progressed = false;
            let mut index = 0;
            while index < remaining.len() {
                let key = remaining[index].clone();
                let blocked = store.object8(&key.0, key.1).map_or(false, |object| {
                    relationships_by_entity
                        .get(&key.0)
                        .map_or(false, |relationships| {
                            relationships.iter().any(|relationship| {
                                let target_entity = self
                                    .model
                                    .entity(&key.0)
                                    .and_then(|e| e.relationship(relationship))
                                    .map(|r| r.target_entity.clone());
                                match target_entity {
                                    Some(target_entity) => {
                                        link_ids_of8(object.links.get(relationship))
                                            .iter()
                                            .any(|target_id| {
                                                let target_key =
                                                    (target_entity.clone(), *target_id);
                                                target_key != key
                                                    && affected.contains(&target_key)
                                                    && !emitted.contains(&target_key)
                                            })
                                    }
                                    None => false,
                                }
                            })
                        })
                });
                if blocked {
                    index += 1;
                } else {
                    emitted.insert(key.clone());
                    order.push(key);
                    remaining.remove(index);
                    progressed = true;
                }
            }
            if !progressed {
                // Object-graph cycle: emit the smallest
                // remaining key and continue.
                let key = remaining.remove(0);
                emitted.insert(key.clone());
                order.push(key);
            }
        }
        order
    }

    fn evaluate_objects8(
        &mut self,
        store: &mut OptimisticStore8,
        affected: HashSet<(String, u64)>,
    ) -> RecomputeReport8 {
        let order = self.order_objects8(store, &affected);
        let mut report = RecomputeReport8::default();
        for (entity, id) in &order {
            if store.object8(entity, *id).is_none() {
                continue;
            }
            report.affected_objects += 1;
            for (rule_entity, rule_name) in self.topo.clone() {
                if &rule_entity != entity {
                    continue;
                }
                let rule = self
                    .rules
                    .get(&(rule_entity.clone(), rule_name.clone()))
                    .expect("topo built from rules")
                    .clone();
                let object = store
                    .object8(entity, *id)
                    .expect("object checked above")
                    .clone();
                let result = self.eval8(store, &object, &rule.expr);
                report
                    .recomputed
                    .push((entity.clone(), *id, rule_name.clone()));
                if store.write_derived8(entity, *id, &rule_name, result) {
                    report.changed_values += 1;
                }
            }
        }
        self.last_links = Self::snapshot_links8(store);
        report
    }

    /// Recompute every derived attribute on every object
    /// that has rules. Also seeds the link snapshot that
    /// deletion propagation relies on.
    pub fn recompute_all8(&mut self, store: &mut OptimisticStore8) -> RecomputeReport8 {
        let affected: HashSet<(String, u64)> = store
            .objects
            .keys()
            .filter(|(entity, _)| self.has_rules8(entity))
            .cloned()
            .collect();
        self.evaluate_objects8(store, affected)
    }

    /// Recompute only what `changes` can reach: each
    /// changed object, plus every object one hop away
    /// through a relationship in either direction (an
    /// object whose relationship reaches the changed
    /// object, or one the changed object reaches through
    /// a relationship with an inverse back). Reachability
    /// is read from current links unioned with the
    /// last-known snapshot, so a deleted object still
    /// finds the parents it used to feed and a removed
    /// link still finds its old target. Objects whose
    /// entity has no rules are not evaluated.
    pub fn recompute_changed8(
        &mut self,
        store: &mut OptimisticStore8,
        changes: &[Change8],
    ) -> RecomputeReport8 {
        let mut affected: HashSet<(String, u64)> = HashSet::new();
        for change in changes {
            let (entity, id) = change.object8();
            if store.objects.contains_key(&(entity.clone(), id)) {
                affected.insert((entity.clone(), id));
            }
            // Parents: objects whose relationship reaches
            // the changed object, now or at last recompute.
            for ((other_entity, other_id), stored) in &store.objects {
                let Some(other_model) = self.model.entity(other_entity) else {
                    continue;
                };
                for rel in &other_model.relationships {
                    if rel.target_entity != entity {
                        continue;
                    }
                    let current = link_ids_of8(stored.object.links.get(&rel.name));
                    let snapshot = self
                        .last_links
                        .get(&(other_entity.clone(), *other_id))
                        .and_then(|links| links.get(&rel.name));
                    if current.contains(&id)
                        || snapshot.map_or(false, |ids| ids.contains(&id))
                    {
                        affected.insert((other_entity.clone(), *other_id));
                    }
                }
            }
            // Inverse reach: objects the changed object
            // links to through a relationship whose inverse
            // points back. Outgoing links come from the
            // store when the object survives, else from
            // the snapshot.
            let mut outgoing: HashMap<String, Vec<u64>> = HashMap::new();
            if let Some(snapshot) = self.last_links.get(&(entity.clone(), id)) {
                for (relationship, ids) in snapshot {
                    outgoing
                        .entry(relationship.clone())
                        .or_default()
                        .extend(ids.iter().copied());
                }
            }
            if let Some(object) = store.object8(&entity, id) {
                for (relationship, value) in &object.links {
                    outgoing
                        .entry(relationship.clone())
                        .or_default()
                        .extend(link_ids_of8(Some(value)));
                }
            }
            if let Some(changed_model) = self.model.entity(&entity) {
                for (relationship, target_ids) in &outgoing {
                    let Some(rel) = changed_model.relationship(relationship) else {
                        continue;
                    };
                    let Some(inverse) = &rel.inverse else {
                        continue;
                    };
                    let inverse_exists = self
                        .model
                        .entity(&rel.target_entity)
                        .and_then(|e| e.relationship(inverse))
                        .is_some();
                    if !inverse_exists {
                        continue;
                    }
                    for target_id in target_ids {
                        let key = (rel.target_entity.clone(), *target_id);
                        if store.objects.contains_key(&key) {
                            affected.insert(key);
                        }
                    }
                }
            }
        }
        let affected: HashSet<(String, u64)> = affected
            .into_iter()
            .filter(|(entity, _)| self.has_rules8(entity))
            .collect();
        self.evaluate_objects8(store, affected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Attribute, DeleteRule, Entity, Relationship};

    fn model8() -> ManagedObjectModel {
        let attr = |name: &str, ty: AttributeType, optional: bool| Attribute {
            name: name.to_string(),
            ty,
            optional,
        };
        let rel = |name: &str, target: &str, to_many: bool, inverse: &str| Relationship {
            name: name.to_string(),
            target_entity: target.to_string(),
            to_many,
            inverse: Some(inverse.to_string()),
            delete_rule: DeleteRule::Nullify,
        };
        ManagedObjectModel {
            entities: vec![
                Entity {
                    name: "Author".to_string(),
                    attributes: vec![
                        attr("name", AttributeType::String, false),
                        attr("born", AttributeType::Integer, true),
                        attr("book_count", AttributeType::Integer, true),
                        attr("total_pages", AttributeType::Integer, true),
                        attr("avg_pages", AttributeType::Double, true),
                        attr("max_pages", AttributeType::Integer, true),
                        attr("shout", AttributeType::String, true),
                        attr("double_total", AttributeType::Integer, true),
                        attr("quad_total", AttributeType::Integer, true),
                    ],
                    relationships: vec![rel("books", "Book", true, "author")],
                },
                Entity {
                    name: "Book".to_string(),
                    attributes: vec![
                        attr("title", AttributeType::String, false),
                        attr("pages", AttributeType::Integer, false),
                        attr("title_upper", AttributeType::String, true),
                    ],
                    relationships: vec![rel("author", "Author", false, "books")],
                },
            ],
        }
    }

    fn author_values8(name: &str, born: i64) -> HashMap<String, Value> {
        HashMap::from([
            ("name".to_string(), Value::String(name.to_string())),
            ("born".to_string(), Value::Integer(born)),
        ])
    }

    fn book_values8(title: &str, pages: i64) -> HashMap<String, Value> {
        HashMap::from([
            ("title".to_string(), Value::String(title.to_string())),
            ("pages".to_string(), Value::Integer(pages)),
        ])
    }

    struct Seed8 {
        store: OptimisticStore8,
        ada: u64,
        alan: u64,
        notes: u64,
        engine: u64,
        machines: u64,
    }

    fn seed8() -> Seed8 {
        let mut ctx = ManagedObjectContext::new(model8());
        let ada = ctx.insert("Author", author_values8("Ada", 1815)).unwrap();
        let alan = ctx.insert("Author", author_values8("Alan", 1912)).unwrap();
        let notes = ctx.insert("Book", book_values8("Notes", 120)).unwrap();
        let engine = ctx.insert("Book", book_values8("Engine", 450)).unwrap();
        let machines = ctx.insert("Book", book_values8("Machines", 80)).unwrap();
        ctx.link("Book", notes, "author", Value::Reference(ada)).unwrap();
        ctx.link("Book", engine, "author", Value::Reference(ada)).unwrap();
        ctx.link("Book", machines, "author", Value::Reference(alan)).unwrap();
        Seed8 {
            store: OptimisticStore8::from_context8(&ctx),
            ada,
            alan,
            notes,
            engine,
            machines,
        }
    }

    fn rules8() -> Vec<DerivedRule8> {
        vec![
            DerivedRule8::new8(
                "Author",
                "book_count",
                DerivedExpr8::RelationshipCount("books".to_string()),
            ),
            DerivedRule8::new8(
                "Author",
                "total_pages",
                DerivedExpr8::RelationshipSum {
                    relationship: "books".to_string(),
                    attribute: "pages".to_string(),
                },
            ),
            DerivedRule8::new8(
                "Author",
                "avg_pages",
                DerivedExpr8::RelationshipAvg {
                    relationship: "books".to_string(),
                    attribute: "pages".to_string(),
                },
            ),
            DerivedRule8::new8(
                "Author",
                "max_pages",
                DerivedExpr8::RelationshipMax {
                    relationship: "books".to_string(),
                    attribute: "pages".to_string(),
                },
            ),
            DerivedRule8::new8(
                "Author",
                "shout",
                DerivedExpr8::Upper(Box::new(DerivedExpr8::Attribute("name".to_string()))),
            ),
            DerivedRule8::new8(
                "Author",
                "double_total",
                DerivedExpr8::Add(vec![
                    DerivedExpr8::DerivedRef("total_pages".to_string()),
                    DerivedExpr8::DerivedRef("total_pages".to_string()),
                ]),
            ),
            DerivedRule8::new8(
                "Author",
                "quad_total",
                DerivedExpr8::Add(vec![
                    DerivedExpr8::DerivedRef("double_total".to_string()),
                    DerivedExpr8::DerivedRef("double_total".to_string()),
                ]),
            ),
            DerivedRule8::new8(
                "Book",
                "title_upper",
                DerivedExpr8::Upper(Box::new(DerivedExpr8::Attribute("title".to_string()))),
            ),
        ]
    }

    fn engine8() -> DerivedEngine8 {
        DerivedEngine8::new8(model8(), rules8()).unwrap()
    }

    fn value8(store: &OptimisticStore8, entity: &str, id: u64, attribute: &str) -> Option<Value> {
        store
            .object8(entity, id)
            .and_then(|object| object.values.get(attribute).cloned())
    }

    // -- optimistic locking ------------------------------------------

    #[test]
    fn optimistic_happy_path_bumps_version() {
        let mut seed = seed8();
        assert_eq!(seed.store.version8("Author", seed.ada), Some(1));
        let checkout = seed.store.checkout8("Author", seed.ada).unwrap();
        assert_eq!(checkout.version, 1);
        assert_eq!(
            checkout.object8().values.get("name"),
            Some(&Value::String("Ada".to_string()))
        );
        let report = seed
            .store
            .commit8(
                &checkout,
                Changes8::new8().with_value8("name", Value::String("Ada Lovelace".to_string())),
                ConflictPolicy8::Abort,
            )
            .unwrap();
        assert!(report.applied);
        assert_eq!(report.new_version, Some(2));
        assert_eq!(report.applied_properties, vec!["name".to_string()]);
        assert!(report.conflicts.is_empty());
        assert_eq!(seed.store.version8("Author", seed.ada), Some(2));
        assert_eq!(
            value8(&seed.store, "Author", seed.ada, "name"),
            Some(Value::String("Ada Lovelace".to_string()))
        );
        // A no-op commit applies nothing and does not bump.
        let checkout = seed.store.checkout8("Author", seed.ada).unwrap();
        let report = seed
            .store
            .commit8(
                &checkout,
                Changes8::new8()
                    .with_value8("name", Value::String("Ada Lovelace".to_string())),
                ConflictPolicy8::ClientWins,
            )
            .unwrap();
        assert!(!report.applied);
        assert_eq!(report.new_version, Some(2));
        assert_eq!(seed.store.version8("Author", seed.ada), Some(2));
    }

    #[test]
    fn stale_checkout_abort_reports_exact_conflicts() {
        let mut seed = seed8();
        let stale = seed.store.checkout8("Author", seed.ada).unwrap();
        let fresh = seed.store.checkout8("Author", seed.ada).unwrap();
        seed.store
            .commit8(
                &fresh,
                Changes8::new8().with_value8("name", Value::String("Augusta".to_string())),
                ConflictPolicy8::Abort,
            )
            .unwrap();
        let report = seed
            .store
            .commit8(
                &stale,
                Changes8::new8().with_value8("name", Value::String("Countess".to_string())),
                ConflictPolicy8::Abort,
            )
            .unwrap();
        assert!(!report.applied);
        assert_eq!(report.new_version, None);
        assert!(report.applied_properties.is_empty());
        assert_eq!(
            report.conflicts,
            vec![PropertyConflict8 {
                property: "name".to_string(),
                base: Some(Value::String("Ada".to_string())),
                store: Some(Value::String("Augusta".to_string())),
                proposed: Some(Value::String("Countess".to_string())),
            }]
        );
        assert_eq!(
            value8(&seed.store, "Author", seed.ada, "name"),
            Some(Value::String("Augusta".to_string()))
        );
        assert_eq!(seed.store.version8("Author", seed.ada), Some(2));
    }

    #[test]
    fn stale_checkout_store_wins_and_client_wins() {
        let mut seed = seed8();
        let stale = seed.store.checkout8("Author", seed.ada).unwrap();
        seed.store
            .update8(
                "Author",
                seed.ada,
                HashMap::from([("name".to_string(), Value::String("Augusta".to_string()))]),
            )
            .unwrap();
        // StoreWins discards the stale change.
        let report = seed
            .store
            .commit8(
                &stale,
                Changes8::new8().with_value8("name", Value::String("Countess".to_string())),
                ConflictPolicy8::StoreWins,
            )
            .unwrap();
        assert!(!report.applied);
        assert_eq!(report.new_version, None);
        assert_eq!(report.conflicts.len(), 1);
        assert_eq!(
            value8(&seed.store, "Author", seed.ada, "name"),
            Some(Value::String("Augusta".to_string()))
        );
        // ClientWins overwrites, still reporting the conflict.
        let report = seed
            .store
            .commit8(
                &stale,
                Changes8::new8().with_value8("name", Value::String("Countess".to_string())),
                ConflictPolicy8::ClientWins,
            )
            .unwrap();
        assert!(report.applied);
        assert_eq!(report.new_version, Some(3));
        assert_eq!(report.applied_properties, vec!["name".to_string()]);
        assert_eq!(report.conflicts.len(), 1);
        assert_eq!(
            value8(&seed.store, "Author", seed.ada, "name"),
            Some(Value::String("Countess".to_string()))
        );
    }

    #[test]
    fn merge_nonconflicting_applies_only_clean_properties() {
        let mut seed = seed8();
        let stale = seed.store.checkout8("Author", seed.ada).unwrap();
        // The store moves `name`; the stale checkout moves
        // `name` (conflict) and `born` (clean).
        seed.store
            .update8(
                "Author",
                seed.ada,
                HashMap::from([("name".to_string(), Value::String("Augusta".to_string()))]),
            )
            .unwrap();
        let report = seed
            .store
            .commit8(
                &stale,
                Changes8::new8()
                    .with_value8("name", Value::String("Countess".to_string()))
                    .with_value8("born", Value::Integer(1816)),
                ConflictPolicy8::MergeNonConflicting,
            )
            .unwrap();
        assert!(report.applied);
        assert_eq!(report.new_version, Some(3));
        assert_eq!(report.applied_properties, vec!["born".to_string()]);
        assert_eq!(
            report.conflicts,
            vec![PropertyConflict8 {
                property: "name".to_string(),
                base: Some(Value::String("Ada".to_string())),
                store: Some(Value::String("Augusta".to_string())),
                proposed: Some(Value::String("Countess".to_string())),
            }]
        );
        assert_eq!(
            value8(&seed.store, "Author", seed.ada, "name"),
            Some(Value::String("Augusta".to_string()))
        );
        assert_eq!(
            value8(&seed.store, "Author", seed.ada, "born"),
            Some(Value::Integer(1816))
        );
        // All-conflicting merge: nothing applies, no bump.
        let stale = seed.store.checkout8("Author", seed.ada).unwrap();
        seed.store
            .update8(
                "Author",
                seed.ada,
                HashMap::from([("born".to_string(), Value::Integer(1800))]),
            )
            .unwrap();
        let report = seed
            .store
            .commit8(
                &stale,
                Changes8::new8().with_value8("born", Value::Integer(1900)),
                ConflictPolicy8::MergeNonConflicting,
            )
            .unwrap();
        assert!(!report.applied);
        assert_eq!(report.new_version, Some(4));
        assert_eq!(report.conflicts.len(), 1);
        assert_eq!(seed.store.version8("Author", seed.ada), Some(4));
        // A convergent change (same value both sides) is
        // not a conflict and changes nothing.
        let stale = seed.store.checkout8("Author", seed.ada).unwrap();
        seed.store
            .update8(
                "Author",
                seed.ada,
                HashMap::from([("born".to_string(), Value::Integer(1815))]),
            )
            .unwrap();
        let report = seed
            .store
            .commit8(
                &stale,
                Changes8::new8().with_value8("born", Value::Integer(1815)),
                ConflictPolicy8::MergeNonConflicting,
            )
            .unwrap();
        assert!(!report.applied);
        assert!(report.conflicts.is_empty());
        assert_eq!(seed.store.version8("Author", seed.ada), Some(5));
    }

    #[test]
    fn commit_links_maintains_inverse_and_conflicts_as_values() {
        let mut seed = seed8();
        // Move Machines from Alan to Ada through a commit.
        let checkout = seed.store.checkout8("Author", seed.ada).unwrap();
        let report = seed
            .store
            .commit8(
                &checkout,
                Changes8::new8().with_link8(
                    "books",
                    Value::References(vec![seed.notes, seed.engine, seed.machines]),
                ),
                ConflictPolicy8::Abort,
            )
            .unwrap();
        assert!(report.applied);
        assert_eq!(report.applied_properties, vec!["books".to_string()]);
        let machines = seed.store.object8("Book", seed.machines).unwrap();
        assert_eq!(
            machines.links.get("author"),
            Some(&Value::Reference(seed.ada))
        );
        // A stale link change conflicts as a value.
        let stale = seed.store.checkout8("Author", seed.ada).unwrap();
        seed.store
            .link8(
                "Author",
                seed.ada,
                "books",
                Value::References(vec![seed.notes]),
            )
            .unwrap();
        let report = seed
            .store
            .commit8(
                &stale,
                Changes8::new8().with_link8(
                    "books",
                    Value::References(vec![seed.engine]),
                ),
                ConflictPolicy8::MergeNonConflicting,
            )
            .unwrap();
        assert!(!report.applied);
        assert_eq!(
            report.conflicts,
            vec![PropertyConflict8 {
                property: "books".to_string(),
                base: Some(Value::References(vec![
                    seed.notes,
                    seed.engine,
                    seed.machines
                ])),
                store: Some(Value::References(vec![seed.notes])),
                proposed: Some(Value::References(vec![seed.engine])),
            }]
        );
    }

    #[test]
    fn delete_version_conflict_and_client_wins() {
        let mut seed = seed8();
        seed.store
            .update8(
                "Book",
                seed.notes,
                HashMap::from([("pages".to_string(), Value::Integer(121))]),
            )
            .unwrap();
        // Stale expected version: Abort keeps the object.
        let report = seed
            .store
            .delete8("Book", seed.notes, 1, ConflictPolicy8::Abort)
            .unwrap();
        assert!(!report.deleted);
        assert_eq!(report.store_version, Some(2));
        assert!(seed.store.object8("Book", seed.notes).is_some());
        // Matching version deletes.
        let report = seed
            .store
            .delete8("Book", seed.notes, 2, ConflictPolicy8::Abort)
            .unwrap();
        assert!(report.deleted);
        assert_eq!(report.store_version, None);
        assert!(seed.store.object8("Book", seed.notes).is_none());
        // The deleted id is cleaned out of Ada's links.
        let ada = seed.store.object8("Author", seed.ada).unwrap();
        assert_eq!(
            ada.links.get("books"),
            Some(&Value::References(vec![seed.engine]))
        );
        // ClientWins deletes through a mismatch.
        seed.store
            .update8(
                "Book",
                seed.engine,
                HashMap::from([("pages".to_string(), Value::Integer(451))]),
            )
            .unwrap();
        let report = seed
            .store
            .delete8("Book", seed.engine, 1, ConflictPolicy8::ClientWins)
            .unwrap();
        assert!(report.deleted);
        assert!(seed.store.object8("Book", seed.engine).is_none());
        // Deleting a missing object errors.
        assert!(matches!(
            seed.store.delete8("Book", 999, 1, ConflictPolicy8::Abort),
            Err(PersistenceError::NotFound(_))
        ));
    }

    #[test]
    fn commit_validation_errors() {
        let mut seed = seed8();
        let checkout = seed.store.checkout8("Author", seed.ada).unwrap();
        assert!(matches!(
            seed.store.commit8(
                &checkout,
                Changes8::new8().with_value8("nope", Value::Integer(1)),
                ConflictPolicy8::Abort,
            ),
            Err(PersistenceError::UnknownAttribute { .. })
        ));
        assert!(matches!(
            seed.store.commit8(
                &checkout,
                Changes8::new8().with_value8("born", Value::String("x".to_string())),
                ConflictPolicy8::Abort,
            ),
            Err(PersistenceError::TypeMismatch { .. })
        ));
        assert!(matches!(
            seed.store.commit8(
                &checkout,
                Changes8::new8().with_link8("books", Value::Reference(seed.notes)),
                ConflictPolicy8::Abort,
            ),
            Err(PersistenceError::TypeMismatch { .. })
        ));
        assert!(matches!(
            seed.store.commit8(
                &checkout,
                Changes8::new8().with_link8("books", Value::References(vec![999])),
                ConflictPolicy8::Abort,
            ),
            Err(PersistenceError::NotFound(_))
        ));
        assert!(matches!(
            seed.store.checkout8("Author", 999),
            Err(PersistenceError::NotFound(_))
        ));
        assert!(matches!(
            seed.store.checkout8("Nope", 1),
            Err(PersistenceError::UnknownEntity(_))
        ));
        // Failed commits changed nothing.
        assert_eq!(seed.store.version8("Author", seed.ada), Some(1));
    }

    // -- derived attributes ------------------------------------------

    #[test]
    fn derived_validation_rejects_bad_rules() {
        // Unknown attribute reference.
        let bad = DerivedEngine8::new8(
            model8(),
            vec![DerivedRule8::new8(
                "Author",
                "shout",
                DerivedExpr8::Upper(Box::new(DerivedExpr8::Attribute("nope".to_string()))),
            )],
        );
        assert!(matches!(
            bad,
            Err(PersistenceError::UnknownAttribute { .. })
        ));
        // Derived name that is not a declared attribute.
        let bad = DerivedEngine8::new8(
            model8(),
            vec![DerivedRule8::new8(
                "Author",
                "nope",
                DerivedExpr8::RelationshipCount("books".to_string()),
            )],
        );
        assert!(matches!(
            bad,
            Err(PersistenceError::UnknownAttribute { .. })
        ));
        // Aggregate over a non-numeric attribute.
        let bad = DerivedEngine8::new8(
            model8(),
            vec![DerivedRule8::new8(
                "Author",
                "total_pages",
                DerivedExpr8::RelationshipSum {
                    relationship: "books".to_string(),
                    attribute: "title".to_string(),
                },
            )],
        );
        assert!(matches!(bad, Err(PersistenceError::InvalidModel(_))));
        // DerivedRef with no rule behind it.
        let bad = DerivedEngine8::new8(
            model8(),
            vec![DerivedRule8::new8(
                "Author",
                "double_total",
                DerivedExpr8::DerivedRef("total_pages".to_string()),
            )],
        );
        assert!(matches!(bad, Err(PersistenceError::InvalidModel(_))));
        // Result type that cannot land in the attribute.
        let bad = DerivedEngine8::new8(
            model8(),
            vec![DerivedRule8::new8(
                "Author",
                "book_count",
                DerivedExpr8::Upper(Box::new(DerivedExpr8::Attribute("name".to_string()))),
            )],
        );
        assert!(matches!(bad, Err(PersistenceError::InvalidModel(_))));
    }

    #[test]
    fn derived_cycle_names_the_path() {
        let cyclic = DerivedEngine8::new8(
            model8(),
            vec![
                DerivedRule8::new8(
                    "Author",
                    "double_total",
                    DerivedExpr8::DerivedRef("quad_total".to_string()),
                ),
                DerivedRule8::new8(
                    "Author",
                    "quad_total",
                    DerivedExpr8::DerivedRef("double_total".to_string()),
                ),
            ],
        );
        match cyclic {
            Err(PersistenceError::InvalidModel(message)) => {
                assert!(message.contains("cycle"), "message: {message}");
                assert!(message.contains("Author.double_total"), "message: {message}");
                assert!(message.contains("Author.quad_total"), "message: {message}");
            }
            _ => panic!("expected cycle error"),
        }
        // A self-reference is a cycle too.
        let selfish = DerivedEngine8::new8(
            model8(),
            vec![DerivedRule8::new8(
                "Author",
                "double_total",
                DerivedExpr8::Add(vec![DerivedExpr8::Attribute("double_total".to_string())]),
            )],
        );
        assert!(matches!(selfish, Err(PersistenceError::InvalidModel(_))));
    }

    #[test]
    fn derived_recompute_all_aggregates_over_relationships() {
        let mut seed = seed8();
        let mut engine = engine8();
        let report = engine.recompute_all8(&mut seed.store);
        assert_eq!(report.affected_objects, 5);
        assert!(report.changed_values > 0);
        assert_eq!(
            value8(&seed.store, "Author", seed.ada, "book_count"),
            Some(Value::Integer(2))
        );
        assert_eq!(
            value8(&seed.store, "Author", seed.ada, "total_pages"),
            Some(Value::Integer(570))
        );
        assert_eq!(
            value8(&seed.store, "Author", seed.ada, "avg_pages"),
            Some(Value::Double(285.0))
        );
        assert_eq!(
            value8(&seed.store, "Author", seed.ada, "max_pages"),
            Some(Value::Integer(450))
        );
        assert_eq!(
            value8(&seed.store, "Author", seed.ada, "shout"),
            Some(Value::String("ADA".to_string()))
        );
        assert_eq!(
            value8(&seed.store, "Author", seed.alan, "total_pages"),
            Some(Value::Integer(80))
        );
        assert_eq!(
            value8(&seed.store, "Book", seed.notes, "title_upper"),
            Some(Value::String("NOTES".to_string()))
        );
        // Derived writes do not bump optimistic versions,
        // but the derived revision moved.
        assert_eq!(seed.store.version8("Author", seed.ada), Some(1));
        assert!(seed.store.derived_revision8() > 0);
        // A no-op recompute evaluates but changes nothing.
        let report = engine.recompute_all8(&mut seed.store);
        assert_eq!(report.changed_values, 0);
        assert!(!report.recomputed.is_empty());
    }

    #[test]
    fn derived_chained_refs_evaluate_in_order() {
        let mut seed = seed8();
        let mut engine = engine8();
        engine.recompute_all8(&mut seed.store);
        assert_eq!(
            value8(&seed.store, "Author", seed.ada, "double_total"),
            Some(Value::Integer(1140))
        );
        assert_eq!(
            value8(&seed.store, "Author", seed.ada, "quad_total"),
            Some(Value::Integer(2280))
        );
        // The topo order puts dependencies first.
        let order = engine.topo_order8();
        let position = |name: &str| {
            order
                .iter()
                .position(|(entity, n)| entity == "Author" && n == name)
                .unwrap()
        };
        assert!(position("total_pages") < position("double_total"));
        assert!(position("double_total") < position("quad_total"));
    }

    #[test]
    fn derived_link_change_recomputes_parent() {
        let mut seed = seed8();
        let mut engine = engine8();
        engine.recompute_all8(&mut seed.store);
        let extra = seed
            .store
            .insert8("Book", book_values8("Sketches", 200))
            .unwrap();
        seed.store
            .link8(
                "Author",
                seed.ada,
                "books",
                Value::References(vec![seed.notes, seed.engine, extra]),
            )
            .unwrap();
        let report = engine.recompute_changed8(
            &mut seed.store,
            &[Change8::RelationshipChanged {
                entity: "Author".to_string(),
                id: seed.ada,
                relationship: "books".to_string(),
            }],
        );
        assert!(report
            .recomputed
            .contains(&("Author".to_string(), seed.ada, "total_pages".to_string())));
        assert_eq!(
            value8(&seed.store, "Author", seed.ada, "book_count"),
            Some(Value::Integer(3))
        );
        assert_eq!(
            value8(&seed.store, "Author", seed.ada, "total_pages"),
            Some(Value::Integer(770))
        );
        assert_eq!(
            value8(&seed.store, "Author", seed.ada, "quad_total"),
            Some(Value::Integer(3080))
        );
        // Alan was not affected.
        assert!(!report
            .recomputed
            .iter()
            .any(|(entity, id, _)| entity == "Author" && *id == seed.alan));
    }

    #[test]
    fn derived_target_attribute_change_propagates_to_parent() {
        let mut seed = seed8();
        let mut engine = engine8();
        engine.recompute_all8(&mut seed.store);
        let checkout = seed.store.checkout8("Book", seed.notes).unwrap();
        seed.store
            .commit8(
                &checkout,
                Changes8::new8().with_value8("pages", Value::Integer(150)),
                ConflictPolicy8::Abort,
            )
            .unwrap();
        let report = engine.recompute_changed8(
            &mut seed.store,
            &[Change8::AttributeChanged {
                entity: "Book".to_string(),
                id: seed.notes,
                attribute: "pages".to_string(),
            }],
        );
        // The book and its author both recompute.
        assert_eq!(report.affected_objects, 2);
        assert_eq!(
            value8(&seed.store, "Author", seed.ada, "total_pages"),
            Some(Value::Integer(600))
        );
        assert_eq!(
            value8(&seed.store, "Author", seed.ada, "avg_pages"),
            Some(Value::Double(300.0))
        );
        assert_eq!(
            value8(&seed.store, "Author", seed.ada, "double_total"),
            Some(Value::Integer(1200))
        );
    }

    #[test]
    fn derived_delete_propagates_via_snapshot() {
        let mut seed = seed8();
        let mut engine = engine8();
        engine.recompute_all8(&mut seed.store);
        assert_eq!(
            value8(&seed.store, "Author", seed.ada, "book_count"),
            Some(Value::Integer(2))
        );
        let version = seed.store.version8("Book", seed.engine).unwrap();
        seed.store
            .delete8("Book", seed.engine, version, ConflictPolicy8::Abort)
            .unwrap();
        // The book is gone and its id was cleaned from
        // Ada's links; the snapshot still finds Ada.
        let report = engine.recompute_changed8(
            &mut seed.store,
            &[Change8::ObjectDeleted {
                entity: "Book".to_string(),
                id: seed.engine,
            }],
        );
        assert_eq!(report.affected_objects, 1);
        assert_eq!(
            value8(&seed.store, "Author", seed.ada, "book_count"),
            Some(Value::Integer(1))
        );
        assert_eq!(
            value8(&seed.store, "Author", seed.ada, "total_pages"),
            Some(Value::Integer(120))
        );
        assert_eq!(
            value8(&seed.store, "Author", seed.ada, "max_pages"),
            Some(Value::Integer(120))
        );
    }

    #[test]
    fn derived_none_removes_value_and_insert_propagates() {
        let mut seed = seed8();
        let mut engine = engine8();
        engine.recompute_all8(&mut seed.store);
        // A new author with no books: count is 0, the
        // aggregates are absent.
        let grace = seed
            .store
            .insert8("Author", author_values8("Grace", 1906))
            .unwrap();
        let report = engine.recompute_changed8(
            &mut seed.store,
            &[Change8::ObjectInserted {
                entity: "Author".to_string(),
                id: grace,
            }],
        );
        assert_eq!(report.affected_objects, 1);
        assert_eq!(
            value8(&seed.store, "Author", grace, "book_count"),
            Some(Value::Integer(0))
        );
        assert_eq!(value8(&seed.store, "Author", grace, "total_pages"), None);
        assert_eq!(value8(&seed.store, "Author", grace, "avg_pages"), None);
        // Insert a book and link it: the insert change
        // reaches Grace through her current links.
        let compiler = seed
            .store
            .insert8("Book", book_values8("Compiler", 300))
            .unwrap();
        seed.store
            .link8("Book", compiler, "author", Value::Reference(grace))
            .unwrap();
        engine.recompute_changed8(
            &mut seed.store,
            &[Change8::ObjectInserted {
                entity: "Book".to_string(),
                id: compiler,
            }],
        );
        assert_eq!(
            value8(&seed.store, "Author", grace, "book_count"),
            Some(Value::Integer(1))
        );
        assert_eq!(
            value8(&seed.store, "Author", grace, "avg_pages"),
            Some(Value::Double(300.0))
        );
        // Delete the only book: avg and sum disappear.
        let version = seed.store.version8("Book", compiler).unwrap();
        seed.store
            .delete8("Book", compiler, version, ConflictPolicy8::Abort)
            .unwrap();
        let report = engine.recompute_changed8(
            &mut seed.store,
            &[Change8::ObjectDeleted {
                entity: "Book".to_string(),
                id: compiler,
            }],
        );
        assert!(report.changed_values > 0);
        assert_eq!(
            value8(&seed.store, "Author", grace, "book_count"),
            Some(Value::Integer(0))
        );
        assert_eq!(value8(&seed.store, "Author", grace, "avg_pages"), None);
        assert_eq!(value8(&seed.store, "Author", grace, "total_pages"), None);
    }

    #[test]
    fn derived_concat_coalesce_and_length_evaluate() {
        let mut model = model8();
        model.entities[0].attributes.push(Attribute {
            name: "label".to_string(),
            ty: AttributeType::String,
            optional: true,
        });
        model.entities[0].attributes.push(Attribute {
            name: "name_len".to_string(),
            ty: AttributeType::Integer,
            optional: true,
        });
        let mut engine = DerivedEngine8::new8(
            model.clone(),
            vec![
                DerivedRule8::new8(
                    "Author",
                    "label",
                    DerivedExpr8::ConcatAttrs {
                        keys: vec!["name".to_string(), "born".to_string()],
                        separator: " (".to_string(),
                    },
                ),
                DerivedRule8::new8(
                    "Author",
                    "name_len",
                    DerivedExpr8::Length(Box::new(DerivedExpr8::Attribute(
                        "name".to_string(),
                    ))),
                ),
                DerivedRule8::new8(
                    "Author",
                    "shout",
                    DerivedExpr8::Coalesce(vec![
                        DerivedExpr8::Upper(Box::new(DerivedExpr8::Attribute(
                            "name".to_string(),
                        ))),
                        DerivedExpr8::Attribute("name".to_string()),
                    ]),
                ),
            ],
        )
        .unwrap();
        let mut store = OptimisticStore8::new8(model);
        let ada = store.insert8("Author", author_values8("Ada", 1815)).unwrap();
        engine.recompute_all8(&mut store);
        assert_eq!(
            value8(&store, "Author", ada, "label"),
            Some(Value::String("Ada (1815".to_string()))
        );
        assert_eq!(
            value8(&store, "Author", ada, "name_len"),
            Some(Value::Integer(3))
        );
        assert_eq!(
            value8(&store, "Author", ada, "shout"),
            Some(Value::String("ADA".to_string()))
        );
    }
}
