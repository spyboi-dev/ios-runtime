//! CoreData, Keychain, and NSFileManager.
//!
//! CoreData here is an in-memory store validated against an
//! `NSManagedObjectModel`: entities and attribute types are checked
//! on insert, fetch filters by attribute equality. Two backends
//! persist it: `save`/`load` write a plist file, and
//! `save_sqlite`/`load_sqlite` write a real SQLite database
//! (rusqlite, bundled SQLite). The Keychain is file-backed under a
//! root directory, one file per item, keyed by service and account.
//! Values are encrypted at rest with AES-256-GCM; the key is
//! derived with PBKDF2-HMAC-SHA256 from a caller-supplied device
//! secret and a per-keychain salt stored in the root directory.
//! The salt is public by design; the secret is never written to
//! disk by this crate. `FileManager` is a typed wrapper over
//! `std::fs`.

pub mod cloudkit;
pub mod cloudkit_container;
pub mod coordinator;
pub mod descriptions;
pub mod object_id;
pub mod round2;
pub mod round3;
pub mod round4;
pub mod round5;
pub mod round6;
pub mod round7;
pub mod round8;
pub mod round9;
pub mod round10;
pub mod round11;
pub mod round12;
pub mod round13;
pub mod round14;
pub mod round15;
pub mod round16;

pub use cloudkit_container::{CloudKitEvent, NSPersistentCloudKitContainer};
pub use descriptions::{NSAttributeDescription, NSEntityDescription, NSRelationshipDescription};
pub use object_id::NSManagedObjectID;

use app_environment::plist::{parse_plist, write_plist, PlistValue};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use ring::pbkdf2;
use ring::rand::{SecureRandom, SystemRandom};
use std::collections::HashMap;
use std::fmt;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PersistenceError {
    UnknownEntity(String),
    UnknownAttribute { entity: String, attribute: String },
    TypeMismatch { attribute: String, expected: String },
    MissingRequired { attribute: String },
    NotFound(String),
    InvalidDelete(String),
    DuplicateItem(String),
    Io(String),
    CorruptStore(String),
    Crypto(String),
    /// A private-queue context was used outside `perform` /
    /// `perform_and_wait`.
    ConcurrencyViolation(String),
    /// A model description fails validation: a duplicate
    /// attribute, a missing inverse, or a bad bound.
    InvalidModel(String),
}

impl fmt::Display for PersistenceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownEntity(e) => write!(f, "unknown entity: {e}"),
            Self::UnknownAttribute { entity, attribute } => {
                write!(f, "entity {entity} has no attribute {attribute}")
            }
            Self::TypeMismatch { attribute, expected } => {
                write!(f, "attribute {attribute} expects {expected}")
            }
            Self::MissingRequired { attribute } => {
                write!(f, "required attribute {attribute} is missing")
            }
            Self::NotFound(i) => write!(f, "item not found: {i}"),
            Self::InvalidDelete(m) => write!(f, "cannot delete: {m}"),
            Self::DuplicateItem(i) => write!(f, "item already exists: {i}"),
            Self::Io(m) => write!(f, "I/O error: {m}"),
            Self::CorruptStore(m) => write!(f, "corrupt store: {m}"),
            Self::Crypto(m) => write!(f, "crypto error: {m}"),
            Self::ConcurrencyViolation(m) => write!(f, "concurrency violation: {m}"),
            Self::InvalidModel(m) => write!(f, "invalid model: {m}"),
        }
    }
}

impl std::error::Error for PersistenceError {}

fn io_err(e: std::io::Error) -> PersistenceError {
    PersistenceError::Io(e.to_string())
}

// ---------------------------------------------------------------- CoreData

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttributeType {
    String,
    Integer,
    Double,
    Bool,
    Date,
}

impl AttributeType {
    fn name(&self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Integer => "integer",
            Self::Double => "double",
            Self::Bool => "bool",
            Self::Date => "date",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Attribute {
    pub name: String,
    pub ty: AttributeType,
    pub optional: bool,
}

/// What happens to objects that point at a deleted object,
/// through the relationship that points at it. `Nullify` clears
/// the link, `Cascade` deletes the pointing object too, `Deny`
/// refuses the delete, `NoAction` leaves the link dangling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteRule {
    Nullify,
    Cascade,
    Deny,
    NoAction,
}

/// A CoreData relationship between entities. `to_many` selects
/// a to-many link (`Value::References`) over a to-one link
/// (`Value::Reference`); `inverse` names the relationship on the
/// target entity that points back, if any.
#[derive(Debug, Clone)]
pub struct Relationship {
    pub name: String,
    pub target_entity: String,
    pub to_many: bool,
    pub inverse: Option<String>,
    pub delete_rule: DeleteRule,
}

#[derive(Debug, Clone)]
pub struct Entity {
    pub name: String,
    pub attributes: Vec<Attribute>,
    pub relationships: Vec<Relationship>,
}

impl Entity {
    pub fn attribute(&self, name: &str) -> Option<&Attribute> {
        self.attributes.iter().find(|a| a.name == name)
    }

    pub fn relationship(&self, name: &str) -> Option<&Relationship> {
        self.relationships.iter().find(|r| r.name == name)
    }
}

#[derive(Debug, Clone)]
pub struct ManagedObjectModel {
    pub entities: Vec<Entity>,
}

impl ManagedObjectModel {
    pub fn entity(&self, name: &str) -> Option<&Entity> {
        self.entities.iter().find(|e| e.name == name)
    }

    /// The description of one entity, or `None` when the model
    /// has no such entity.
    pub fn entity_description(&self, name: &str) -> Option<NSEntityDescription> {
        self.entity(name).map(NSEntityDescription::from_entity)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    String(String),
    Integer(i64),
    Double(f64),
    Bool(bool),
    /// Seconds since 1970.
    Date(f64),
    /// A to-one relationship: the target object's id.
    Reference(u64),
    /// A to-many relationship: the target objects' ids.
    References(Vec<u64>),
}

impl Value {
    fn matches_type(&self, ty: AttributeType) -> bool {
        matches!(
            (self, ty),
            (Self::String(_), AttributeType::String)
                | (Self::Integer(_), AttributeType::Integer)
                | (Self::Double(_), AttributeType::Double)
                | (Self::Bool(_), AttributeType::Bool)
                | (Self::Date(_), AttributeType::Date)
        )
    }
}

#[derive(Debug, Clone)]
pub struct ManagedObject {
    pub id: u64,
    pub entity: String,
    pub values: HashMap<String, Value>,
    /// Relationship links, keyed by relationship name. A to-one
    /// link is `Value::Reference`, a to-many link is
    /// `Value::References`.
    pub links: HashMap<String, Value>,
}

impl ManagedObject {
    pub fn get(&self, attribute: &str) -> Option<&Value> {
        self.values.get(attribute)
    }

    pub fn link(&self, relationship: &str) -> Option<&Value> {
        self.links.get(relationship)
    }
}

/// A fetch predicate: comparisons over one attribute, combined
/// with AND / OR / NOT. `Contains` is a substring match on a
/// string attribute. A predicate on a missing attribute is false.
#[derive(Debug, Clone)]
pub enum Predicate {
    Eq(String, Value),
    Ne(String, Value),
    Gt(String, Value),
    Lt(String, Value),
    Ge(String, Value),
    Le(String, Value),
    Contains(String, String),
    And(Vec<Predicate>),
    Or(Vec<Predicate>),
    Not(Box<Predicate>),
}

fn numeric(value: &Value) -> Option<f64> {
    match value {
        Value::Integer(i) => Some(*i as f64),
        Value::Double(d) => Some(*d),
        Value::Date(t) => Some(*t),
        _ => None,
    }
}

impl Predicate {
    pub fn matches(&self, obj: &ManagedObject) -> bool {
        match self {
            Self::Eq(attr, value) => obj.values.get(attr) == Some(value),
            Self::Ne(attr, value) => match obj.values.get(attr) {
                Some(v) => v != value,
                None => false,
            },
            Self::Gt(attr, value) => match (obj.values.get(attr), numeric(value)) {
                (Some(v), Some(n)) => numeric(v).map_or(false, |x| x > n),
                _ => false,
            },
            Self::Lt(attr, value) => match (obj.values.get(attr), numeric(value)) {
                (Some(v), Some(n)) => numeric(v).map_or(false, |x| x < n),
                _ => false,
            },
            Self::Ge(attr, value) => match (obj.values.get(attr), numeric(value)) {
                (Some(v), Some(n)) => numeric(v).map_or(false, |x| x >= n),
                _ => false,
            },
            Self::Le(attr, value) => match (obj.values.get(attr), numeric(value)) {
                (Some(v), Some(n)) => numeric(v).map_or(false, |x| x <= n),
                _ => false,
            },
            Self::Contains(attr, needle) => match obj.values.get(attr) {
                Some(Value::String(s)) => s.contains(needle.as_str()),
                _ => false,
            },
            Self::And(parts) => parts.iter().all(|p| p.matches(obj)),
            Self::Or(parts) => parts.iter().any(|p| p.matches(obj)),
            Self::Not(inner) => !inner.matches(obj),
        }
    }
}

/// Fetch filter: `predicate` is an attribute-equals-value
/// filter kept from the first version; `filter` is a full
/// `Predicate` applied in addition. Both must match.
#[derive(Debug, Clone)]
pub struct FetchRequest {
    pub entity: String,
    pub predicate: Option<(String, Value)>,
    pub filter: Option<Predicate>,
    pub limit: Option<usize>,
}

/// Which queue a context belongs to. A main-queue context runs
/// on the calling thread, so direct access is fine. A
/// private-queue context may only be touched inside `perform` /
/// `perform_and_wait`; anything else is a typed
/// `ConcurrencyViolation`. The runtime runs no threads of its
/// own, so `perform` runs the block immediately: the queue type
/// is the contract, not a scheduler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextConcurrencyType {
    MainQueue,
    PrivateQueue,
}

pub struct ManagedObjectContext {
    model: ManagedObjectModel,
    objects: HashMap<String, Vec<ManagedObject>>,
    next_id: u64,
    concurrency_type: ContextConcurrencyType,
    performing: bool,
    /// Store name used in object ID URIs. Defaults to "main";
    /// a CloudKit container sets it to the container name.
    store_name: String,
    /// Object identity by (entity, row id). Insert registers a
    /// temporary id; loading registers a permanent one.
    object_ids: HashMap<(String, u64), NSManagedObjectID>,
    next_temp: u64,
}

impl ManagedObjectContext {
    /// The model this context validates against.
    pub fn model(&self) -> &ManagedObjectModel {
        &self.model
    }

    pub fn new(model: ManagedObjectModel) -> Self {
        Self {
            model,
            objects: HashMap::new(),
            next_id: 1,
            concurrency_type: ContextConcurrencyType::MainQueue,
            performing: false,
            store_name: "main".to_string(),
            object_ids: HashMap::new(),
            next_temp: 1,
        }
    }

    /// The store name object ID URIs carry.
    pub fn store_name(&self) -> &str {
        &self.store_name
    }

    /// Name the store. Existing ids keep the old store name;
    /// only ids made after this call use the new one.
    pub fn set_store_name(&mut self, name: &str) {
        self.store_name = name.to_string();
    }

    /// The object id for a row, if one was registered.
    pub fn object_id(&self, entity: &str, row_id: u64) -> Option<&NSManagedObjectID> {
        self.object_ids.get(&(entity.to_string(), row_id))
    }

    /// The object an id names, if it exists in this context. A
    /// temporary id only matches the row it was registered for.
    pub fn object_with_id(&self, id: &NSManagedObjectID) -> Option<&ManagedObject> {
        let row_id = if id.temporary {
            self.object_ids
                .iter()
                .find(|(_, oid)| *oid == id)
                .map(|((_, row), _)| *row)?
        } else {
            id.id
        };
        self.objects
            .get(&id.entity)
            .and_then(|v| v.iter().find(|o| o.id == row_id))
    }

    /// Swap every temporary id for a permanent one backed by the
    /// store, and return the ids that changed. Ids already
    /// permanent are left alone and not returned.
    pub fn obtain_permanent_ids(
        &mut self,
    ) -> Result<Vec<NSManagedObjectID>, PersistenceError> {
        self.check_queue("obtain permanent ids")?;
        let store_name = self.store_name.clone();
        let mut changed = Vec::new();
        for ((entity, row_id), oid) in self.object_ids.iter_mut() {
            if oid.temporary {
                *oid = NSManagedObjectID::permanent(&store_name, entity, *row_id);
                changed.push(oid.clone());
            }
        }
        Ok(changed)
    }

    /// Every object in the context, across entities.
    pub fn all_objects(&self) -> Vec<&ManagedObject> {
        self.objects.values().flatten().collect()
    }

    fn register_permanent(&mut self, entity: &str, row_id: u64) {
        self.object_ids.insert(
            (entity.to_string(), row_id),
            NSManagedObjectID::permanent(&self.store_name, entity, row_id),
        );
    }

    fn register_all_permanent(&mut self) {
        let rows: Vec<(String, u64)> = self
            .objects
            .iter()
            .flat_map(|(entity, objs)| {
                objs.iter().map(move |o| (entity.clone(), o.id))
            })
            .collect();
        for (entity, row_id) in rows {
            self.register_permanent(&entity, row_id);
        }
    }

    /// A private-queue context: every read and write must go
    /// through `perform` / `perform_and_wait`.
    pub fn new_private(model: ManagedObjectModel) -> Self {
        Self {
            concurrency_type: ContextConcurrencyType::PrivateQueue,
            ..Self::new(model)
        }
    }

    pub fn concurrency_type(&self) -> ContextConcurrencyType {
        self.concurrency_type
    }

    fn check_queue(&self, operation: &'static str) -> Result<(), PersistenceError> {
        if self.concurrency_type == ContextConcurrencyType::PrivateQueue && !self.performing {
            return Err(PersistenceError::ConcurrencyViolation(format!(
                "{operation} on a private-queue context outside perform"
            )));
        }
        Ok(())
    }

    /// Run a block on the context's queue. Runs immediately: the
    /// runtime owns no threads, so there is nothing to schedule
    /// onto. Returns nothing, like the async `perform`.
    pub fn perform(&mut self, block: impl FnOnce(&mut Self)) {
        self.performing = true;
        block(self);
        self.performing = false;
    }

    /// Run a block on the context's queue and return its value,
    /// like `performAndWait`.
    pub fn perform_and_wait<T>(&mut self, block: impl FnOnce(&mut Self) -> T) -> T {
        self.performing = true;
        let out = block(self);
        self.performing = false;
        out
    }

    pub fn insert(
        &mut self,
        entity: &str,
        values: HashMap<String, Value>,
    ) -> Result<u64, PersistenceError> {
        self.check_queue("insert")?;
        let model_entity = self
            .model
            .entity(entity)
            .ok_or_else(|| PersistenceError::UnknownEntity(entity.to_string()))?
            .clone();
        for (name, value) in &values {
            let attr = model_entity.attribute(name).ok_or_else(|| {
                PersistenceError::UnknownAttribute {
                    entity: entity.to_string(),
                    attribute: name.to_string(),
                }
            })?;
            if !value.matches_type(attr.ty) {
                return Err(PersistenceError::TypeMismatch {
                    attribute: name.clone(),
                    expected: attr.ty.name().to_string(),
                });
            }
        }
        for attr in &model_entity.attributes {
            if !attr.optional && !values.contains_key(&attr.name) {
                return Err(PersistenceError::MissingRequired {
                    attribute: attr.name.clone(),
                });
            }
        }
        let id = self.next_id;
        self.next_id += 1;
        let temp = self.next_temp;
        self.next_temp += 1;
        self.object_ids.insert(
            (entity.to_string(), id),
            NSManagedObjectID::temporary(&self.store_name.clone(), entity, temp),
        );
        self.objects.entry(entity.to_string()).or_default().push(
            ManagedObject {
                id,
                entity: entity.to_string(),
                values,
                links: HashMap::new(),
            },
        );
        Ok(id)
    }

    /// Set a relationship link on an object. Validates the
    /// relationship, the target type, and that every target
    /// object exists; a to-one link takes `Value::Reference`, a
    /// to-many link `Value::References`. When the relationship
    /// has an inverse, the inverse link is maintained on the
    /// target object as well.
    pub fn link(
        &mut self,
        entity: &str,
        id: u64,
        relationship: &str,
        target: Value,
    ) -> Result<(), PersistenceError> {
        self.check_queue("link")?;
        let rel = self
            .model
            .entity(entity)
            .ok_or_else(|| PersistenceError::UnknownEntity(entity.to_string()))?
            .relationship(relationship)
            .ok_or_else(|| PersistenceError::UnknownAttribute {
                entity: entity.to_string(),
                attribute: relationship.to_string(),
            })?
            .clone();
        match (&target, rel.to_many) {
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
        let target_ids: Vec<u64> = match &target {
            Value::Reference(t) => vec![*t],
            Value::References(ts) => ts.clone(),
            _ => unreachable!(),
        };
        for t in &target_ids {
            if !self
                .objects
                .get(&rel.target_entity)
                .map(|v| v.iter().any(|o| o.id == *t))
                .unwrap_or(false)
            {
                return Err(PersistenceError::NotFound(format!(
                    "{}#{t}",
                    rel.target_entity
                )));
            }
        }
        let obj = self
            .objects
            .get_mut(entity)
            .and_then(|v| v.iter_mut().find(|o| o.id == id))
            .ok_or_else(|| PersistenceError::NotFound(format!("{entity}#{id}")))?;
        obj.links.insert(relationship.to_string(), target.clone());
        // Maintain the inverse link on each target object.
        if let Some(inverse) = &rel.inverse {
            let inverse_name = inverse.clone();
            let inverse_to_many = self
                .model
                .entity(&rel.target_entity)
                .and_then(|e| e.relationship(&inverse_name))
                .map(|r| r.to_many)
                .unwrap_or(false);
            for t in &target_ids {
                if let Some(target_obj) = self
                    .objects
                    .get_mut(&rel.target_entity)
                    .and_then(|v| v.iter_mut().find(|o| o.id == *t))
                {
                    if inverse_to_many {
                        let entry = target_obj
                            .links
                            .entry(inverse_name.clone())
                            .or_insert_with(|| Value::References(Vec::new()));
                        if let Value::References(ids) = entry {
                            if !ids.contains(&id) {
                                ids.push(id);
                            }
                        }
                    } else {
                        target_obj
                            .links
                            .insert(inverse_name.clone(), Value::Reference(id));
                    }
                }
            }
        }
        Ok(())
    }

    /// Update attribute values on an object, merged over the
    /// existing values and validated like `insert`.
    pub fn update(
        &mut self,
        entity: &str,
        id: u64,
        values: HashMap<String, Value>,
    ) -> Result<(), PersistenceError> {
        self.check_queue("update")?;
        let model_entity = self
            .model
            .entity(entity)
            .ok_or_else(|| PersistenceError::UnknownEntity(entity.to_string()))?
            .clone();
        for (name, value) in &values {
            let attr = model_entity.attribute(name).ok_or_else(|| {
                PersistenceError::UnknownAttribute {
                    entity: entity.to_string(),
                    attribute: name.to_string(),
                }
            })?;
            if !value.matches_type(attr.ty) {
                return Err(PersistenceError::TypeMismatch {
                    attribute: name.clone(),
                    expected: attr.ty.name().to_string(),
                });
            }
        }
        let obj = self
            .objects
            .get_mut(entity)
            .and_then(|v| v.iter_mut().find(|o| o.id == id))
            .ok_or_else(|| PersistenceError::NotFound(format!("{entity}#{id}")))?;
        obj.values.extend(values);
        Ok(())
    }

    pub fn fetch(&self, request: &FetchRequest) -> Result<Vec<&ManagedObject>, PersistenceError> {
        self.check_queue("fetch")?;
        if self.model.entity(&request.entity).is_none() {
            return Err(PersistenceError::UnknownEntity(request.entity.clone()));
        }
        let mut out: Vec<&ManagedObject> = self
            .objects
            .get(&request.entity)
            .map(|v| v.iter().collect())
            .unwrap_or_default();
        if let Some((attr, value)) = &request.predicate {
            out.retain(|o| o.values.get(attr) == Some(value));
        }
        if let Some(filter) = &request.filter {
            out.retain(|o| filter.matches(o));
        }
        if let Some(limit) = request.limit {
            out.truncate(limit);
        }
        Ok(out)
    }

    /// Import a record from outside the context, e.g. a CloudKit
    /// pull: update the object with `row_id` when it exists, else
    /// insert it with that row id. Unknown attributes are dropped;
    /// a wrong-typed value or a missing required attribute is an
    /// error. The imported object gets a permanent id.
    pub fn import_record(
        &mut self,
        entity: &str,
        row_id: u64,
        values: HashMap<String, Value>,
    ) -> Result<(), PersistenceError> {
        self.check_queue("import record")?;
        let model_entity = self
            .model
            .entity(entity)
            .ok_or_else(|| PersistenceError::UnknownEntity(entity.to_string()))?
            .clone();
        let mut kept = HashMap::new();
        for (name, value) in values {
            let Some(attr) = model_entity.attribute(&name) else {
                continue;
            };
            if !value.matches_type(attr.ty) {
                return Err(PersistenceError::TypeMismatch {
                    attribute: name.clone(),
                    expected: attr.ty.name().to_string(),
                });
            }
            kept.insert(name, value);
        }
        for attr in &model_entity.attributes {
            if !attr.optional && !kept.contains_key(&attr.name) {
                return Err(PersistenceError::MissingRequired {
                    attribute: attr.name.clone(),
                });
            }
        }
        if let Some(obj) = self
            .objects
            .get_mut(entity)
            .and_then(|v| v.iter_mut().find(|o| o.id == row_id))
        {
            obj.values.extend(kept);
            return Ok(());
        }
        self.next_id = self.next_id.max(row_id + 1);
        self.objects.entry(entity.to_string()).or_default().push(
            ManagedObject {
                id: row_id,
                entity: entity.to_string(),
                values: kept,
                links: HashMap::new(),
            },
        );
        self.register_permanent(entity, row_id);
        Ok(())
    }

    /// Delete an object, applying the delete rules of its own
    /// relationships to their targets: `Cascade` deletes the
    /// targets, `Nullify` removes this object from each target's
    /// inverse link, `Deny` refuses the delete while any link
    /// exists, `NoAction` leaves the targets alone.
    pub fn delete(&mut self, entity: &str, id: u64) -> Result<(), PersistenceError> {
        self.check_queue("delete")?;
        let model_entity = self
            .model
            .entity(entity)
            .ok_or_else(|| PersistenceError::UnknownEntity(entity.to_string()))?
            .clone();
        let obj = self
            .objects
            .get(entity)
            .and_then(|v| v.iter().find(|o| o.id == id))
            .ok_or_else(|| PersistenceError::NotFound(format!("{entity}#{id}")))?
            .clone();
        // Deny refuses the delete before anything is mutated.
        for rel in &model_entity.relationships {
            if rel.delete_rule == DeleteRule::Deny && obj.links.contains_key(&rel.name) {
                return Err(PersistenceError::InvalidDelete(format!(
                    "{entity}#{id} still has a {} link",
                    rel.name
                )));
            }
        }
        // Cascade deletes the targets first.
        let mut cascades: Vec<(String, u64)> = Vec::new();
        for rel in &model_entity.relationships {
            if rel.delete_rule != DeleteRule::Cascade {
                continue;
            }
            match obj.links.get(&rel.name) {
                Some(Value::Reference(t)) => {
                    cascades.push((rel.target_entity.clone(), *t));
                }
                Some(Value::References(ts)) => {
                    for t in ts {
                        cascades.push((rel.target_entity.clone(), *t));
                    }
                }
                _ => {}
            }
        }
        for (target_entity, target_id) in cascades {
            // A cascade target may already be gone through
            // another path; that is not an error.
            if self
                .objects
                .get(&target_entity)
                .map(|v| v.iter().any(|o| o.id == target_id))
                .unwrap_or(false)
            {
                self.delete(&target_entity, target_id)?;
            }
        }
        // Nullify removes this object from each target's inverse
        // link. The target's inverse relationship names the link
        // back to this object.
        for rel in &model_entity.relationships {
            if rel.delete_rule != DeleteRule::Nullify {
                continue;
            }
            let Some(inverse) = &rel.inverse else {
                continue;
            };
            let targets: Vec<u64> = match obj.links.get(&rel.name) {
                Some(Value::Reference(t)) => vec![*t],
                Some(Value::References(ts)) => ts.clone(),
                _ => Vec::new(),
            };
            for t in targets {
                if let Some(target_obj) = self
                    .objects
                    .get_mut(&rel.target_entity)
                    .and_then(|v| v.iter_mut().find(|o| o.id == t))
                {
                    match target_obj.links.get_mut(inverse) {
                        Some(Value::Reference(_)) => {
                            target_obj.links.remove(inverse);
                        }
                        Some(Value::References(ts)) => {
                            ts.retain(|x| *x != id);
                        }
                        _ => {}
                    }
                }
            }
        }
        let list = self.objects.get_mut(entity).unwrap();
        let pos = list.iter().position(|o| o.id == id).unwrap();
        list.remove(pos);
        self.object_ids.remove(&(entity.to_string(), id));
        Ok(())
    }

    /// Delete every object of `entity` matching `predicate`
    /// (`None` deletes all of them) and return how many went.
    /// Like `NSBatchDeleteRequest`, this works directly on the
    /// store: it does not run delete rules, validation, or
    /// relationship maintenance.
    pub fn batch_delete(
        &mut self,
        entity: &str,
        predicate: Option<&Predicate>,
    ) -> Result<usize, PersistenceError> {
        if self.model.entity(entity).is_none() {
            return Err(PersistenceError::UnknownEntity(entity.to_string()));
        }
        self.check_queue("batch delete")?;
        let list = self.objects.entry(entity.to_string()).or_default();
        let before = list.len();
        let removed: Vec<u64> = list
            .iter()
            .filter(|o| predicate.map_or(true, |p| p.matches(o)))
            .map(|o| o.id)
            .collect();
        match predicate {
            Some(p) => list.retain(|o| !p.matches(o)),
            None => list.clear(),
        }
        for row_id in removed {
            self.object_ids.remove(&(entity.to_string(), row_id));
        }
        Ok(before - list.len())
    }

    /// Set `values` on every object of `entity` matching
    /// `predicate` (`None` updates all of them) and return how
    /// many changed. The values are validated once, like
    /// `update`, before anything is written.
    pub fn batch_update(
        &mut self,
        entity: &str,
        predicate: Option<&Predicate>,
        values: HashMap<String, Value>,
    ) -> Result<usize, PersistenceError> {
        let model_entity = self
            .model
            .entity(entity)
            .ok_or_else(|| PersistenceError::UnknownEntity(entity.to_string()))?
            .clone();
        for (name, value) in &values {
            let attr = model_entity.attribute(name).ok_or_else(|| {
                PersistenceError::UnknownAttribute {
                    entity: entity.to_string(),
                    attribute: name.to_string(),
                }
            })?;
            if !value.matches_type(attr.ty) {
                return Err(PersistenceError::TypeMismatch {
                    attribute: name.clone(),
                    expected: attr.ty.name().to_string(),
                });
            }
        }
        self.check_queue("batch update")?;
        let mut changed = 0;
        if let Some(list) = self.objects.get_mut(entity) {
            for obj in list.iter_mut() {
                if predicate.map_or(true, |p| p.matches(obj)) {
                    obj.values.extend(values.clone());
                    changed += 1;
                }
            }
        }
        Ok(changed)
    }

    pub fn count(&self, entity: &str) -> usize {
        self.objects.get(entity).map(|v| v.len()).unwrap_or(0)
    }

    /// Write the store to a plist file. Format: a dict keyed by
    /// entity name, each value an array of dicts with `id`, one
    /// key per attribute, and a `relationships` dict holding
    /// target ids (an integer for to-one, an array for to-many).
    pub fn save(&self, path: &Path) -> Result<(), PersistenceError> {
        let mut root: Vec<(String, PlistValue)> = Vec::new();
        for (entity, objects) in &self.objects {
            let mut arr = Vec::new();
            for obj in objects {
                let mut dict: Vec<(String, PlistValue)> = vec![(
                    "id".to_string(),
                    PlistValue::Integer(obj.id as i64),
                )];
                for (name, value) in &obj.values {
                    dict.push((name.clone(), plist_value(value)));
                }
                if !obj.links.is_empty() {
                    let mut rels = Vec::new();
                    for (name, value) in &obj.links {
                        rels.push((
                            name.clone(),
                            match value {
                                Value::Reference(t) => {
                                    PlistValue::Integer(*t as i64)
                                }
                                Value::References(ts) => PlistValue::Array(
                                    ts.iter()
                                        .map(|t| PlistValue::Integer(*t as i64))
                                        .collect(),
                                ),
                                _ => continue,
                            },
                        ));
                    }
                    dict.push(("relationships".to_string(), PlistValue::Dict(rels)));
                }
                arr.push(PlistValue::Dict(dict));
            }
            root.push((entity.clone(), PlistValue::Array(arr)));
        }
        let text = write_plist(&PlistValue::Dict(root));
        std::fs::write(path, text).map_err(io_err)
    }

    /// Load a store file written by `save`. Objects whose entity
    /// is not in the model are rejected, never silently dropped.
    pub fn load(&mut self, path: &Path) -> Result<(), PersistenceError> {
        let text = std::fs::read_to_string(path).map_err(io_err)?;
        let value = parse_plist(&text)
            .map_err(|e| PersistenceError::CorruptStore(e.to_string()))?;
        let root = match value {
            PlistValue::Dict(d) => d,
            _ => {
                return Err(PersistenceError::CorruptStore(
                    "store root is not a dict".to_string(),
                ))
            }
        };
        self.objects.clear();
        self.next_id = 1;
        let mut pending_links: HashMap<(String, u64), HashMap<String, Value>> = HashMap::new();
        for (entity, items) in root {
            let model_entity = self
                .model
                .entity(&entity)
                .ok_or_else(|| PersistenceError::UnknownEntity(entity.clone()))?
                .clone();
            let items = match items {
                PlistValue::Array(a) => a,
                _ => {
                    return Err(PersistenceError::CorruptStore(format!(
                        "entity {entity} is not an array"
                    )))
                }
            };
            for item in items {
                let dict = match item {
                    PlistValue::Dict(d) => d,
                    _ => {
                        return Err(PersistenceError::CorruptStore(
                            "object is not a dict".to_string(),
                        ))
                    }
                };
                let mut id: Option<u64> = None;
                let mut values = HashMap::new();
                let mut links = HashMap::new();
                for (key, val) in dict {
                    if key == "id" {
                        id = val.as_int().map(|i| i as u64);
                        continue;
                    }
                    if key == "relationships" {
                        let rels = match val {
                            PlistValue::Dict(d) => d,
                            _ => {
                                return Err(PersistenceError::CorruptStore(
                                    "relationships is not a dict".to_string(),
                                ))
                            }
                        };
                        for (rel_name, rel_val) in rels {
                            let rel =
                                model_entity.relationship(&rel_name).ok_or_else(|| {
                                    PersistenceError::UnknownAttribute {
                                        entity: entity.clone(),
                                        attribute: rel_name.clone(),
                                    }
                                })?;
                            let value = match (rel.to_many, rel_val) {
                                (false, PlistValue::Integer(t)) => {
                                    Value::Reference(t as u64)
                                }
                                (true, PlistValue::Array(ts)) => {
                                    let mut ids = Vec::new();
                                    for t in ts {
                                        match t {
                                            PlistValue::Integer(i) => {
                                                ids.push(i as u64);
                                            }
                                            _ => {
                                                return Err(
                                                    PersistenceError::CorruptStore(
                                                        "relationship target is not an integer"
                                                            .to_string(),
                                                    ),
                                                );
                                            }
                                        }
                                    }
                                    Value::References(ids)
                                }
                                _ => {
                                    return Err(PersistenceError::TypeMismatch {
                                        attribute: rel_name,
                                        expected: if rel.to_many {
                                            "to-many reference".to_string()
                                        } else {
                                            "to-one reference".to_string()
                                        },
                                    });
                                }
                            };
                            links.insert(rel_name, value);
                        }
                        continue;
                    }
                    let attr = model_entity.attribute(&key).ok_or_else(|| {
                        PersistenceError::UnknownAttribute {
                            entity: entity.clone(),
                            attribute: key.clone(),
                        }
                    })?;
                    let value = match (attr.ty, val) {
                        (AttributeType::String, PlistValue::String(s)) => Value::String(s),
                        (AttributeType::Integer, PlistValue::Integer(i)) => Value::Integer(i),
                        (AttributeType::Double, PlistValue::Real(d)) => Value::Double(d),
                        (AttributeType::Bool, PlistValue::Bool(b)) => Value::Bool(b),
                        (AttributeType::Date, PlistValue::Real(t)) => Value::Date(t),
                        (ty, _) => {
                            return Err(PersistenceError::TypeMismatch {
                                attribute: key,
                                expected: ty.name().to_string(),
                            })
                        }
                    };
                    values.insert(key, value);
                }
                let id = id.ok_or_else(|| {
                    PersistenceError::CorruptStore("object has no id".to_string())
                })?;
                self.next_id = self.next_id.max(id + 1);
                if !links.is_empty() {
                    pending_links.insert((entity.clone(), id), links);
                }
                self.objects.entry(entity.clone()).or_default().push(
                    ManagedObject {
                        id,
                        entity: entity.clone(),
                        values,
                        links: HashMap::new(),
                    },
                );
            }
        }
        // Validate link targets now that every object is loaded.
        for ((entity, id), links) in pending_links {
            for (rel_name, value) in links {
                self.link(&entity, id, &rel_name, value)?;
            }
        }
        self.register_all_permanent();
        Ok(())
    }

    // ---------------------------------------------------------------- SQLite

    /// Write the store to a SQLite database: one table per entity,
    /// one row per object, `id` as the primary key. Missing optional
    /// attributes are NULL. A table for an entity not in the model
    /// is left alone; `load_sqlite` only reads model entities.
    pub fn save_sqlite(&self, path: &Path) -> Result<(), PersistenceError> {
        let mut conn =
            rusqlite::Connection::open(path).map_err(|e| PersistenceError::Io(e.to_string()))?;
        let tx = conn
            .transaction()
            .map_err(|e| PersistenceError::Io(e.to_string()))?;
        for entity in &self.model.entities {
            let table = quote_ident(&entity.name)?;
            let mut cols = "id INTEGER PRIMARY KEY".to_string();
            for attr in &entity.attributes {
                cols.push_str(&format!(
                    ", {} {}",
                    quote_ident(&attr.name)?,
                    sqlite_type(attr.ty)
                ));
            }
            // Relationships persist as columns too: a to-one link
            // is an INTEGER target id, a to-many link is a TEXT
            // comma-separated list of target ids.
            for rel in &entity.relationships {
                cols.push_str(&format!(
                    ", {} {}",
                    quote_ident(&rel.name)?,
                    if rel.to_many { "TEXT" } else { "INTEGER" }
                ));
            }
            tx.execute_batch(&format!("CREATE TABLE IF NOT EXISTS {table} ({cols})"))
                .map_err(|e| PersistenceError::Io(e.to_string()))?;
            tx.execute(&format!("DELETE FROM {table}"), [])
                .map_err(|e| PersistenceError::Io(e.to_string()))?;
            if let Some(objects) = self.objects.get(&entity.name) {
                for obj in objects {
                    let mut names = vec!["id".to_string()];
                    let mut placeholders = vec!["?1".to_string()];
                    let mut params: Vec<rusqlite::types::Value> =
                        vec![rusqlite::types::Value::Integer(obj.id as i64)];
                    let mut next_param = 2;
                    for attr in &entity.attributes {
                        if let Some(v) = obj.values.get(&attr.name) {
                            names.push(quote_ident(&attr.name)?);
                            placeholders.push(format!("?{next_param}"));
                            next_param += 1;
                            params.push(sqlite_value(v));
                        }
                    }
                    for rel in &entity.relationships {
                        if let Some(v) = obj.links.get(&rel.name) {
                            names.push(quote_ident(&rel.name)?);
                            placeholders.push(format!("?{next_param}"));
                            next_param += 1;
                            params.push(match v {
                                Value::Reference(t) => {
                                    rusqlite::types::Value::Integer(*t as i64)
                                }
                                Value::References(ts) => {
                                    rusqlite::types::Value::Text(
                                        ts.iter()
                                            .map(|t| t.to_string())
                                            .collect::<Vec<_>>()
                                            .join(","),
                                    )
                                }
                                _ => rusqlite::types::Value::Null,
                            });
                        }
                    }
                    let sql = format!(
                        "INSERT INTO {table} ({}) VALUES ({})",
                        names.join(", "),
                        placeholders.join(", ")
                    );
                    tx.execute(&sql, rusqlite::params_from_iter(params))
                        .map_err(|e| PersistenceError::Io(e.to_string()))?;
                }
            }
        }
        tx.commit().map_err(|e| PersistenceError::Io(e.to_string()))?;
        Ok(())
    }

    /// Load a store file written by `save_sqlite`. A missing table
    /// for a model entity means no objects for it. A file that is
    /// not a database fails with `Io`.
    pub fn load_sqlite(&mut self, path: &Path) -> Result<(), PersistenceError> {
        let conn =
            rusqlite::Connection::open(path).map_err(|e| PersistenceError::Io(e.to_string()))?;
        self.objects.clear();
        self.next_id = 1;
        for entity in self.model.entities.clone() {
            let table = quote_ident(&entity.name)?;
            let exists: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    [&entity.name],
                    |row| row.get(0),
                )
                .map_err(|e| PersistenceError::Io(e.to_string()))?;
            if exists == 0 {
                continue;
            }
            let mut cols = vec!["id".to_string()];
            for attr in &entity.attributes {
                cols.push(quote_ident(&attr.name)?);
            }
            for rel in &entity.relationships {
                cols.push(quote_ident(&rel.name)?);
            }
            let sql = format!("SELECT {} FROM {table}", cols.join(", "));
            let mut stmt = conn
                .prepare(&sql)
                .map_err(|e| PersistenceError::Io(e.to_string()))?;
            let rows = stmt
                .query_map([], |row| {
                    let id: i64 = row.get(0)?;
                    let mut values = HashMap::new();
                    for (i, attr) in entity.attributes.iter().enumerate() {
                        let col = i + 1;
                        let value = match attr.ty {
                            AttributeType::String => row
                                .get::<_, Option<String>>(col)?
                                .map(Value::String),
                            AttributeType::Integer => row
                                .get::<_, Option<i64>>(col)?
                                .map(Value::Integer),
                            AttributeType::Double => row
                                .get::<_, Option<f64>>(col)?
                                .map(Value::Double),
                            AttributeType::Bool => row
                                .get::<_, Option<i64>>(col)?
                                .map(|b| Value::Bool(b != 0)),
                            AttributeType::Date => row
                                .get::<_, Option<f64>>(col)?
                                .map(Value::Date),
                        };
                        match (value, attr.optional) {
                            (Some(v), _) => {
                                values.insert(attr.name.clone(), v);
                            }
                            (None, true) => {}
                            (None, false) => {
                                return Err(rusqlite::Error::InvalidColumnName(format!(
                                    "required attribute {} is NULL",
                                    attr.name
                                )))
                            }
                        }
                    }
                    let mut links = HashMap::new();
                    for (i, rel) in entity.relationships.iter().enumerate() {
                        let col = 1 + entity.attributes.len() + i;
                        if rel.to_many {
                            if let Some(text) = row.get::<_, Option<String>>(col)? {
                                let ids: Vec<u64> = text
                                    .split(',')
                                    .filter(|s| !s.is_empty())
                                    .map(|s| s.parse::<u64>())
                                    .collect::<Result<_, _>>()
                                    .map_err(|_| {
                                        rusqlite::Error::InvalidColumnName(format!(
                                            "bad to-many link in {}",
                                            rel.name
                                        ))
                                    })?;
                                links.insert(rel.name.clone(), Value::References(ids));
                            }
                        } else if let Some(t) = row.get::<_, Option<i64>>(col)? {
                            links.insert(rel.name.clone(), Value::Reference(t as u64));
                        }
                    }
                    Ok((id as u64, values, links))
                })
                .map_err(|e| PersistenceError::Io(e.to_string()))?;
            for row in rows {
                let (id, values, links) =
                    row.map_err(|e| PersistenceError::Io(e.to_string()))?;
                self.next_id = self.next_id.max(id + 1);
                self.objects.entry(entity.name.clone()).or_default().push(
                    ManagedObject {
                        id,
                        entity: entity.name.clone(),
                        values,
                        links,
                    },
                );
            }
        }
        self.register_all_permanent();
        Ok(())
    }

    /// Lightweight migration to a new model version. Attributes
    /// are carried over by name; `renames` maps (entity,
    /// old name, new name) for renamed attributes. New optional
    /// attributes start absent; a new required attribute with no
    /// source is an error. Relationships survive when the new
    /// model has the same relationship pointing at the same
    /// entity. Objects of entities dropped from the new model
    /// are dropped.
    pub fn migrate_to(
        &mut self,
        new_model: ManagedObjectModel,
        renames: &[(String, String, String)],
    ) -> Result<(), PersistenceError> {
        let mut new_objects: HashMap<String, Vec<ManagedObject>> = HashMap::new();
        for (entity_name, objects) in &self.objects {
            let Some(new_entity) = new_model.entity(entity_name) else {
                continue;
            };
            let old_entity = self.model.entity(entity_name).unwrap().clone();
            for obj in objects {
                let mut values = HashMap::new();
                for attr in &new_entity.attributes {
                    let source = renames
                        .iter()
                        .find(|(e, _, new)| e == entity_name && new == &attr.name)
                        .map(|(_, old, _)| old.clone())
                        .unwrap_or_else(|| attr.name.clone());
                    if let Some(v) = obj.values.get(&source) {
                        if !v.matches_type(attr.ty) {
                            return Err(PersistenceError::TypeMismatch {
                                attribute: attr.name.clone(),
                                expected: attr.ty.name().to_string(),
                            });
                        }
                        values.insert(attr.name.clone(), v.clone());
                    } else if !attr.optional {
                        return Err(PersistenceError::MissingRequired {
                            attribute: attr.name.clone(),
                        });
                    }
                }
                let mut links = HashMap::new();
                for rel in &new_entity.relationships {
                    if let Some(old_rel) = old_entity.relationship(&rel.name) {
                        if old_rel.target_entity == rel.target_entity
                            && old_rel.to_many == rel.to_many
                        {
                            if let Some(v) = obj.links.get(&rel.name) {
                                links.insert(rel.name.clone(), v.clone());
                            }
                        }
                    }
                }
                new_objects.entry(entity_name.clone()).or_default().push(
                    ManagedObject {
                        id: obj.id,
                        entity: entity_name.clone(),
                        values,
                        links,
                    },
                );
            }
        }
        self.objects = new_objects;
        self.model = new_model;
        self.register_all_permanent();
        Ok(())
    }
}

/// One section of an `NSFetchedResultsController`: objects
/// grouped by the value of the section key attribute.
#[derive(Debug, Clone)]
pub struct FetchedResultsSection {
    pub name: String,
    pub object_ids: Vec<u64>,
}

/// A change between two fetches: an object appeared, vanished,
/// or changed value, or a whole section appeared or vanished.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchedResultsChange {
    Insert(u64),
    Delete(u64),
    Update(u64),
    InsertSection(String),
    DeleteSection(String),
}

/// `NSFetchedResultsController`: fetches with a request, groups
/// the results into sections by one attribute, and reports what
/// changed since the last fetch. The caller drives it: call
/// `perform_fetch` once, then `refresh` after mutating the
/// context; `refresh` returns the changes and notifies
/// listeners.
pub struct FetchedResultsController {
    request: FetchRequest,
    section_key: Option<String>,
    snapshot: Vec<(u64, HashMap<String, Value>, HashMap<String, Value>)>,
    sections: Vec<FetchedResultsSection>,
    listeners: Vec<Box<dyn Fn(&[FetchedResultsChange])>>,
}

impl FetchedResultsController {
    pub fn new(request: FetchRequest, section_key: Option<String>) -> Self {
        Self {
            request,
            section_key,
            snapshot: Vec::new(),
            sections: Vec::new(),
            listeners: Vec::new(),
        }
    }

    pub fn on_change<F: Fn(&[FetchedResultsChange]) + 'static>(&mut self, f: F) {
        self.listeners.push(Box::new(f));
    }

    pub fn objects(&self) -> Vec<u64> {
        self.snapshot.iter().map(|(id, _, _)| *id).collect()
    }

    pub fn sections(&self) -> &[FetchedResultsSection] {
        &self.sections
    }

    pub fn object_at(&self, section: usize, row: usize) -> Option<u64> {
        self.sections
            .get(section)
            .and_then(|s| s.object_ids.get(row))
            .copied()
    }

    /// Section names in order, the way
    /// `sectionIndexTitles` reports them.
    pub fn section_index_titles(&self) -> Vec<String> {
        self.sections.iter().map(|s| s.name.clone()).collect()
    }

    pub fn number_of_sections(&self) -> usize {
        self.sections.len()
    }

    pub fn number_of_objects(&self, section: usize) -> usize {
        self.sections
            .get(section)
            .map(|s| s.object_ids.len())
            .unwrap_or(0)
    }

    /// Run the fetch and record the snapshot and sections.
    pub fn perform_fetch(
        &mut self,
        ctx: &ManagedObjectContext,
    ) -> Result<(), PersistenceError> {
        let found = ctx.fetch(&self.request)?;
        self.snapshot = found
            .iter()
            .map(|o| (o.id, o.values.clone(), o.links.clone()))
            .collect();
        self.rebuild_sections();
        Ok(())
    }

    /// Re-run the fetch and diff against the snapshot. Returns
    /// the changes and notifies listeners; an empty vec means
    /// nothing changed.
    pub fn refresh(
        &mut self,
        ctx: &ManagedObjectContext,
    ) -> Result<Vec<FetchedResultsChange>, PersistenceError> {
        let old_names = self.section_index_titles();
        let found = ctx.fetch(&self.request)?;
        let new_snapshot: Vec<(u64, HashMap<String, Value>, HashMap<String, Value>)> = found
            .iter()
            .map(|o| (o.id, o.values.clone(), o.links.clone()))
            .collect();
        let mut changes = Vec::new();
        for (id, values, links) in &new_snapshot {
            match self
                .snapshot
                .iter()
                .find(|(old_id, _, _)| old_id == id)
            {
                None => changes.push(FetchedResultsChange::Insert(*id)),
                Some((_, old_values, old_links)) => {
                    if old_values != values || old_links != links {
                        changes.push(FetchedResultsChange::Update(*id));
                    }
                }
            }
        }
        for (id, _, _) in &self.snapshot {
            if !new_snapshot.iter().any(|(new_id, _, _)| new_id == id) {
                changes.push(FetchedResultsChange::Delete(*id));
            }
        }
        self.snapshot = new_snapshot;
        self.rebuild_sections();
        let new_names = self.section_index_titles();
        for name in &new_names {
            if !old_names.contains(name) {
                changes.push(FetchedResultsChange::InsertSection(name.clone()));
            }
        }
        for name in &old_names {
            if !new_names.contains(name) {
                changes.push(FetchedResultsChange::DeleteSection(name.clone()));
            }
        }
        if !changes.is_empty() {
            for listener in &self.listeners {
                listener(&changes);
            }
        }
        Ok(changes)
    }

    fn rebuild_sections(&mut self) {
        let mut sections: Vec<FetchedResultsSection> = Vec::new();
        for (id, values, _) in &self.snapshot {
            let name = match &self.section_key {
                Some(key) => match values.get(key) {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Integer(i)) => i.to_string(),
                    Some(Value::Bool(b)) => b.to_string(),
                    Some(Value::Double(d)) => d.to_string(),
                    Some(Value::Date(t)) => t.to_string(),
                    Some(Value::Reference(t)) => t.to_string(),
                    Some(Value::References(_)) => "many".to_string(),
                    None => String::new(),
                },
                None => String::new(),
            };
            match sections.iter_mut().find(|s| s.name == name) {
                Some(section) => section.object_ids.push(*id),
                None => sections.push(FetchedResultsSection {
                    name,
                    object_ids: vec![*id],
                }),
            }
        }
        self.sections = sections;
    }
}

fn sqlite_type(ty: AttributeType) -> &'static str {
    match ty {
        AttributeType::String => "TEXT",
        AttributeType::Integer | AttributeType::Bool => "INTEGER",
        AttributeType::Double | AttributeType::Date => "REAL",
    }
}

fn plist_value(value: &Value) -> PlistValue {
    match value {
        Value::String(s) => PlistValue::String(s.clone()),
        Value::Integer(i) => PlistValue::Integer(*i),
        Value::Double(d) => PlistValue::Real(*d),
        Value::Bool(b) => PlistValue::Bool(*b),
        Value::Date(t) => PlistValue::Real(*t),
        Value::Reference(t) => PlistValue::Integer(*t as i64),
        Value::References(ts) => PlistValue::Array(
            ts.iter()
                .map(|t| PlistValue::Integer(*t as i64))
                .collect(),
        ),
    }
}

fn sqlite_value(value: &Value) -> rusqlite::types::Value {
    match value {
        Value::String(s) => rusqlite::types::Value::Text(s.clone()),
        Value::Integer(i) => rusqlite::types::Value::Integer(*i),
        Value::Double(d) => rusqlite::types::Value::Real(*d),
        Value::Bool(b) => rusqlite::types::Value::Integer(i64::from(*b)),
        Value::Date(t) => rusqlite::types::Value::Real(*t),
        Value::Reference(t) => rusqlite::types::Value::Integer(*t as i64),
        Value::References(ts) => rusqlite::types::Value::Text(
            ts.iter()
                .map(|t| t.to_string())
                .collect::<Vec<_>>()
                .join(","),
        ),
    }
}

fn quote_ident(name: &str) -> Result<String, PersistenceError> {
    if name.contains('"') {
        return Err(PersistenceError::CorruptStore(format!(
            "bad identifier: {name}"
        )));
    }
    Ok(format!("\"{name}\""))
}

// ---------------------------------------------------------------- Keychain

fn fnv_hex(input: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in input.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x1000_0000_01b3);
    }
    format!("{hash:016x}")
}

const KEYCHAIN_SALT_LEN: usize = 16;
const KEYCHAIN_NONCE_LEN: usize = 12;
const KEYCHAIN_ITERATIONS: u32 = 100_000;

/// File-backed Keychain. One file per item under `root`, named by
/// a hash of `service:account`. Each file holds a random 12-byte
/// nonce followed by the AES-256-GCM ciphertext. The key comes from
/// PBKDF2-HMAC-SHA256 over the caller-supplied device secret and a
/// 16-byte salt kept in a `salt` file under the root; the salt is
/// public by design and the secret is never stored. Two keychains
/// opened on the same root with the same secret read each other's
/// items; a different secret cannot decrypt them.
pub struct Keychain {
    root: PathBuf,
    key: LessSafeKey,
}

impl Keychain {
    pub fn new(root: PathBuf, device_secret: &[u8]) -> Result<Keychain, PersistenceError> {
        std::fs::create_dir_all(&root).map_err(io_err)?;
        let salt_path = root.join("salt");
        let salt = if salt_path.exists() {
            let bytes = std::fs::read(&salt_path).map_err(io_err)?;
            if bytes.len() != KEYCHAIN_SALT_LEN {
                return Err(PersistenceError::CorruptStore(
                    "keychain salt has the wrong length".to_string(),
                ));
            }
            bytes
        } else {
            let mut bytes = [0u8; KEYCHAIN_SALT_LEN];
            SystemRandom::new()
                .fill(&mut bytes)
                .map_err(|_| PersistenceError::Crypto("random salt failed".to_string()))?;
            std::fs::write(&salt_path, bytes).map_err(io_err)?;
            bytes.to_vec()
        };
        let mut key_bytes = [0u8; 32];
        pbkdf2::derive(
            pbkdf2::PBKDF2_HMAC_SHA256,
            NonZeroU32::new(KEYCHAIN_ITERATIONS).unwrap(),
            &salt,
            device_secret,
            &mut key_bytes,
        );
        let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &key_bytes).map_err(|_| {
            PersistenceError::Crypto("key setup failed".to_string())
        })?);
        Ok(Keychain { root, key })
    }

    fn item_path(&self, service: &str, account: &str) -> PathBuf {
        self.root.join(fnv_hex(&format!("{service}:{account}")))
    }

    fn encrypt(&self, data: &[u8]) -> Result<Vec<u8>, PersistenceError> {
        let mut nonce_bytes = [0u8; KEYCHAIN_NONCE_LEN];
        SystemRandom::new()
            .fill(&mut nonce_bytes)
            .map_err(|_| PersistenceError::Crypto("random nonce failed".to_string()))?;
        let nonce = Nonce::assume_unique_for_key(nonce_bytes);
        let mut sealed = data.to_vec();
        self.key
            .seal_in_place_append_tag(nonce, Aad::empty(), &mut sealed)
            .map_err(|_| PersistenceError::Crypto("encryption failed".to_string()))?;
        let mut out = nonce_bytes.to_vec();
        out.extend_from_slice(&sealed);
        Ok(out)
    }

    fn decrypt(&self, stored: &[u8]) -> Result<Vec<u8>, PersistenceError> {
        if stored.len() < KEYCHAIN_NONCE_LEN {
            return Err(PersistenceError::CorruptStore(
                "keychain item is too short".to_string(),
            ));
        }
        let (nonce_bytes, ciphertext) = stored.split_at(KEYCHAIN_NONCE_LEN);
        let nonce = Nonce::assume_unique_for_key(nonce_bytes.try_into().unwrap());
        let mut plain = ciphertext.to_vec();
        let decrypted = self
            .key
            .open_in_place(nonce, Aad::empty(), &mut plain)
            .map_err(|_| {
                PersistenceError::Crypto("decryption failed: wrong secret or tampered item".to_string())
            })?;
        Ok(decrypted.to_vec())
    }

    /// SecItemAdd. An existing item is a duplicate, matching the
    /// Keychain API; use `update` to replace it.
    pub fn add(
        &self,
        service: &str,
        account: &str,
        data: &[u8],
    ) -> Result<(), PersistenceError> {
        let path = self.item_path(service, account);
        if path.exists() {
            return Err(PersistenceError::DuplicateItem(format!(
                "{service}:{account}"
            )));
        }
        let sealed = self.encrypt(data)?;
        std::fs::write(&path, sealed).map_err(io_err)
    }

    /// SecItemCopyMatching. Returns `None` when the item is absent.
    pub fn get(&self, service: &str, account: &str) -> Result<Option<Vec<u8>>, PersistenceError> {
        let path = self.item_path(service, account);
        if !path.exists() {
            return Ok(None);
        }
        let stored = std::fs::read(&path).map_err(io_err)?;
        Ok(Some(self.decrypt(&stored)?))
    }

    pub fn update(
        &self,
        service: &str,
        account: &str,
        data: &[u8],
    ) -> Result<(), PersistenceError> {
        let path = self.item_path(service, account);
        if !path.exists() {
            return Err(PersistenceError::NotFound(format!(
                "{service}:{account}"
            )));
        }
        let sealed = self.encrypt(data)?;
        std::fs::write(&path, sealed).map_err(io_err)
    }

    /// SecItemDelete.
    pub fn delete(&self, service: &str, account: &str) -> Result<(), PersistenceError> {
        let path = self.item_path(service, account);
        if !path.exists() {
            return Err(PersistenceError::NotFound(format!(
                "{service}:{account}"
            )));
        }
        std::fs::remove_file(&path).map_err(io_err)
    }
}

// ---------------------------------------------------------------- FileManager

/// Typed wrapper over `std::fs`, matching the NSFileManager calls
/// guest code makes most often.
pub struct FileManager;

impl FileManager {
    pub fn file_exists(path: &Path) -> bool {
        path.exists()
    }

    pub fn create_directory(path: &Path) -> Result<(), PersistenceError> {
        std::fs::create_dir_all(path).map_err(io_err)
    }

    pub fn contents_of_directory(path: &Path) -> Result<Vec<String>, PersistenceError> {
        let entries = std::fs::read_dir(path).map_err(io_err)?;
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry.map_err(io_err)?;
            names.push(entry.file_name().to_string_lossy().to_string());
        }
        names.sort();
        Ok(names)
    }

    pub fn remove_item(path: &Path) -> Result<(), PersistenceError> {
        if path.is_dir() {
            std::fs::remove_dir_all(path).map_err(io_err)
        } else {
            std::fs::remove_file(path).map_err(io_err)
        }
    }

    pub fn copy_item(from: &Path, to: &Path) -> Result<(), PersistenceError> {
        std::fs::copy(from, to).map_err(io_err)?;
        Ok(())
    }

    pub fn write_file(path: &Path, data: &[u8]) -> Result<(), PersistenceError> {
        std::fs::write(path, data).map_err(io_err)
    }

    pub fn read_file(path: &Path) -> Result<Vec<u8>, PersistenceError> {
        std::fs::read(path).map_err(io_err)
    }
}

/// Milestone 8 integration proof. AArch64 only. A guest program
/// fetches a value over the mock session, stores it in CoreData,
/// reads it back, runs a guest code fragment through the trampoline
/// that returns the same value, and the two halves add to 42.
#[cfg(all(test, target_arch = "aarch64"))]
mod integration {
    use super::*;
    use guest_memory::RealMapping;
    use native_executor::{enter_guest, GuestState};
    use networking::{HttpMethod, MockTransport, UrlRequest, UrlResponse, UrlSession};
    use std::sync::Arc;

    #[test]
    fn fetch_store_guest_returns_42() {
        // 1. Fetch "21" over the mock session.
        let transport = MockTransport::new().with_response(
            HttpMethod::Get,
            "http://example.com/answer",
            UrlResponse {
                status: 200,
                headers: Vec::new(),
                body: b"21".to_vec(),
            },
        );
        let session = UrlSession::new(Arc::new(transport));
        let response = session
            .data_task(&UrlRequest::get("http://example.com/answer").unwrap())
            .unwrap();
        assert_eq!(response.status, 200);
        let fetched: i64 = response.body_string().unwrap().parse().unwrap();
        assert_eq!(fetched, 21);

        // 2. Store it in CoreData and read it back.
        let model = ManagedObjectModel {
            entities: vec![Entity {
                name: "Answer".to_string(),
                attributes: vec![Attribute {
                    name: "value".to_string(),
                    ty: AttributeType::Integer,
                    optional: false,
                }],
            relationships: vec![],
            }],
        };
        let mut ctx = ManagedObjectContext::new(model);
        let mut values = HashMap::new();
        values.insert("value".to_string(), Value::Integer(fetched));
        ctx.insert("Answer", values).unwrap();
        let found = ctx
            .fetch(&FetchRequest {
                entity: "Answer".to_string(),
                predicate: Some(("value".to_string(), Value::Integer(21))),
                filter: None,
                limit: None,
            })
            .unwrap();
        assert_eq!(found.len(), 1);
        let stored = match found[0].get("value") {
            Some(Value::Integer(v)) => *v,
            _ => panic!("stored value is not an integer"),
        };
        assert_eq!(stored, 21);

        // 3. Guest code returns 21 through the trampoline:
        // `mov x0, #21; ret`.
        let code: [u8; 8] = [0xa0, 0x02, 0x80, 0xd2, 0xc0, 0x03, 0x5f, 0xd6];
        let exec = RealMapping::new_exec(&code).unwrap();
        let stack = RealMapping::new_stack(64 * 1024).unwrap();
        let top = stack.as_ptr() as u64 + stack.len() as u64;
        let mut state = GuestState {
            regs: [0; 31],
            sp: top,
            pc: exec.as_ptr() as u64,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        let guest_ret = enter_guest(&mut state).expect("guest code runs");
        assert_eq!(guest_ret, 21);

        assert_eq!(stored + guest_ret as i64, 42);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_model() -> ManagedObjectModel {
        ManagedObjectModel {
            entities: vec![Entity {
                name: "Note".to_string(),
                attributes: vec![
                    Attribute {
                        name: "title".to_string(),
                        ty: AttributeType::String,
                        optional: false,
                    },
                    Attribute {
                        name: "answer".to_string(),
                        ty: AttributeType::Integer,
                        optional: false,
                    },
                    Attribute {
                        name: "pinned".to_string(),
                        ty: AttributeType::Bool,
                        optional: true,
                    },
                ],
            relationships: vec![],
            }],
        }
    }

    fn note_values(title: &str, answer: i64) -> HashMap<String, Value> {
        let mut v = HashMap::new();
        v.insert("title".to_string(), Value::String(title.to_string()));
        v.insert("answer".to_string(), Value::Integer(answer));
        v
    }

    #[test]
    fn insert_fetch_delete_round_trip() {
        let mut ctx = ManagedObjectContext::new(test_model());
        let id1 = ctx.insert("Note", note_values("first", 42)).unwrap();
        let id2 = ctx.insert("Note", note_values("second", 7)).unwrap();
        assert_eq!(ctx.count("Note"), 2);
        let all = ctx
            .fetch(&FetchRequest {
                entity: "Note".to_string(),
                predicate: None,
                filter: None,
                limit: None,
            })
            .unwrap();
        assert_eq!(all.len(), 2);
        let filtered = ctx
            .fetch(&FetchRequest {
                entity: "Note".to_string(),
                predicate: Some(("answer".to_string(), Value::Integer(42))),
                filter: None,
                limit: None,
            })
            .unwrap();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, id1);
        assert_eq!(
            filtered[0].get("title"),
            Some(&Value::String("first".to_string()))
        );
        ctx.delete("Note", id2).unwrap();
        assert_eq!(ctx.count("Note"), 1);
        assert!(ctx.delete("Note", id2).is_err());
    }

    #[test]
    fn insert_validates_entity_attribute_type_and_required() {
        let mut ctx = ManagedObjectContext::new(test_model());
        assert!(matches!(
            ctx.insert("Missing", note_values("x", 1)),
            Err(PersistenceError::UnknownEntity(_))
        ));
        let mut bad = note_values("x", 1);
        bad.insert("answer".to_string(), Value::String("no".to_string()));
        assert!(matches!(
            ctx.insert("Note", bad),
            Err(PersistenceError::TypeMismatch { .. })
        ));
        let mut missing = HashMap::new();
        missing.insert("title".to_string(), Value::String("x".to_string()));
        assert!(matches!(
            ctx.insert("Note", missing),
            Err(PersistenceError::MissingRequired { .. })
        ));
        let mut unknown = note_values("x", 1);
        unknown.insert("nope".to_string(), Value::Integer(1));
        assert!(matches!(
            ctx.insert("Note", unknown),
            Err(PersistenceError::UnknownAttribute { .. })
        ));
    }

    #[test]
    fn save_and_load_round_trip() {
        let dir = std::env::temp_dir().join("ios-runtime-persistence-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("store.plist");
        let mut ctx = ManagedObjectContext::new(test_model());
        ctx.insert("Note", note_values("saved", 42)).unwrap();
        ctx.save(&path).unwrap();
        let mut ctx2 = ManagedObjectContext::new(test_model());
        ctx2.load(&path).unwrap();
        assert_eq!(ctx2.count("Note"), 1);
        let found = ctx2
            .fetch(&FetchRequest {
                entity: "Note".to_string(),
                predicate: Some(("answer".to_string(), Value::Integer(42))),
                filter: None,
                limit: None,
            })
            .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[0].get("title"),
            Some(&Value::String("saved".to_string()))
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sqlite_save_and_load_round_trip() {
        let dir = std::env::temp_dir().join("ios-runtime-sqlite-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("store.sqlite");
        let mut ctx = ManagedObjectContext::new(test_model());
        ctx.insert("Note", note_values("saved", 42)).unwrap();
        let mut pinned = note_values("pinned", 7);
        pinned.insert("pinned".to_string(), Value::Bool(true));
        ctx.insert("Note", pinned).unwrap();
        ctx.save_sqlite(&path).unwrap();
        // The file is a real SQLite database, not a plist.
        let magic = FileManager::read_file(&path).unwrap();
        assert_eq!(&magic[..16], b"SQLite format 3\0");
        let mut ctx2 = ManagedObjectContext::new(test_model());
        ctx2.load_sqlite(&path).unwrap();
        assert_eq!(ctx2.count("Note"), 2);
        let found = ctx2
            .fetch(&FetchRequest {
                entity: "Note".to_string(),
                predicate: Some(("answer".to_string(), Value::Integer(42))),
                filter: None,
                limit: None,
            })
            .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[0].get("title"),
            Some(&Value::String("saved".to_string()))
        );
        // The optional bool survives the round-trip.
        let pinned_found = ctx2
            .fetch(&FetchRequest {
                entity: "Note".to_string(),
                predicate: Some(("pinned".to_string(), Value::Bool(true))),
                filter: None,
                limit: None,
            })
            .unwrap();
        assert_eq!(pinned_found.len(), 1);
        assert_eq!(
            pinned_found[0].get("title"),
            Some(&Value::String("pinned".to_string()))
        );
        // Saving again overwrites, it does not duplicate rows.
        ctx2.save_sqlite(&path).unwrap();
        let mut ctx3 = ManagedObjectContext::new(test_model());
        ctx3.load_sqlite(&path).unwrap();
        assert_eq!(ctx3.count("Note"), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sqlite_missing_table_is_empty_and_corrupt_file_fails() {
        let dir = std::env::temp_dir().join("ios-runtime-sqlite-missing");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("fresh.sqlite");
        let mut ctx = ManagedObjectContext::new(test_model());
        // Opening a fresh path creates an empty database: no
        // tables, no objects, no error.
        ctx.load_sqlite(&path).unwrap();
        assert_eq!(ctx.count("Note"), 0);
        let bad = dir.join("bad.sqlite");
        FileManager::write_file(&bad, b"this is not a database").unwrap();
        let mut ctx2 = ManagedObjectContext::new(test_model());
        assert!(ctx2.load_sqlite(&bad).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn keychain_add_read_update_delete() {
        let dir = std::env::temp_dir().join("ios-runtime-keychain-test");
        let kc = Keychain::new(dir.clone(), b"device-secret").unwrap();
        assert_eq!(kc.get("svc", "acct").unwrap(), None);
        kc.add("svc", "acct", b"secret").unwrap();
        assert_eq!(kc.get("svc", "acct").unwrap(), Some(b"secret".to_vec()));
        assert!(matches!(
            kc.add("svc", "acct", b"again"),
            Err(PersistenceError::DuplicateItem(_))
        ));
        kc.update("svc", "acct", b"new-secret").unwrap();
        assert_eq!(
            kc.get("svc", "acct").unwrap(),
            Some(b"new-secret".to_vec())
        );
        kc.delete("svc", "acct").unwrap();
        assert_eq!(kc.get("svc", "acct").unwrap(), None);
        assert!(matches!(
            kc.delete("svc", "acct"),
            Err(PersistenceError::NotFound(_))
        ));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn keychain_values_are_encrypted_at_rest() {
        let dir = std::env::temp_dir().join("ios-runtime-keychain-encrypted");
        let kc = Keychain::new(dir.clone(), b"device-secret").unwrap();
        kc.add("svc", "acct", b"top-secret-value").unwrap();
        // The on-disk file must not contain the plaintext.
        let entries = FileManager::contents_of_directory(&dir).unwrap();
        let item_files: Vec<&String> = entries.iter().filter(|n| *n != "salt").collect();
        assert_eq!(item_files.len(), 1);
        let stored = FileManager::read_file(&dir.join(item_files[0])).unwrap();
        assert!(!stored.windows(b"top-secret-value".len()).any(|w| w == b"top-secret-value"));
        assert!(stored.len() > b"top-secret-value".len());
        // Round-trip still works, and a second Keychain on the same
        // root with the same secret reads the item back.
        assert_eq!(
            kc.get("svc", "acct").unwrap(),
            Some(b"top-secret-value".to_vec())
        );
        let kc2 = Keychain::new(dir.clone(), b"device-secret").unwrap();
        assert_eq!(
            kc2.get("svc", "acct").unwrap(),
            Some(b"top-secret-value".to_vec())
        );
        // A different secret cannot decrypt it.
        let kc3 = Keychain::new(dir.clone(), b"wrong-secret").unwrap();
        assert!(matches!(
            kc3.get("svc", "acct"),
            Err(PersistenceError::Crypto(_))
        ));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn library_model() -> ManagedObjectModel {
        ManagedObjectModel {
            entities: vec![
                Entity {
                    name: "Author".to_string(),
                    attributes: vec![Attribute {
                        name: "name".to_string(),
                        ty: AttributeType::String,
                        optional: false,
                    }],
                    relationships: vec![Relationship {
                        name: "books".to_string(),
                        target_entity: "Book".to_string(),
                        to_many: true,
                        inverse: Some("author".to_string()),
                        delete_rule: DeleteRule::Cascade,
                    }],
                },
                Entity {
                    name: "Book".to_string(),
                    attributes: vec![
                        Attribute {
                            name: "title".to_string(),
                            ty: AttributeType::String,
                            optional: false,
                        },
                        Attribute {
                            name: "pages".to_string(),
                            ty: AttributeType::Integer,
                            optional: false,
                        },
                    ],
                    relationships: vec![Relationship {
                        name: "author".to_string(),
                        target_entity: "Author".to_string(),
                        to_many: false,
                        inverse: Some("books".to_string()),
                        delete_rule: DeleteRule::Nullify,
                    }],
                },
            ],
        }
    }

    fn author_values(name: &str) -> HashMap<String, Value> {
        let mut v = HashMap::new();
        v.insert("name".to_string(), Value::String(name.to_string()));
        v
    }

    fn book_values(title: &str, pages: i64) -> HashMap<String, Value> {
        let mut v = HashMap::new();
        v.insert("title".to_string(), Value::String(title.to_string()));
        v.insert("pages".to_string(), Value::Integer(pages));
        v
    }

    #[test]
    fn relationships_maintain_inverse_links() {
        let mut ctx = ManagedObjectContext::new(library_model());
        let author = ctx.insert("Author", author_values("Ada")).unwrap();
        let book = ctx.insert("Book", book_values("Notes", 100)).unwrap();
        ctx.link("Book", book, "author", Value::Reference(author))
            .unwrap();
        // The inverse link on the author was filled in.
        let authors = ctx
            .fetch(&FetchRequest {
                entity: "Author".to_string(),
                predicate: None,
                filter: None,
                limit: None,
            })
            .unwrap();
        assert_eq!(
            authors[0].link("books"),
            Some(&Value::References(vec![book]))
        );
        // A link to a missing object is rejected, and a to-many
        // value on a to-one relationship is a type error.
        assert!(matches!(
            ctx.link("Book", book, "author", Value::Reference(9999)),
            Err(PersistenceError::NotFound(_))
        ));
        assert!(matches!(
            ctx.link(
                "Book",
                book,
                "author",
                Value::References(vec![author])
            ),
            Err(PersistenceError::TypeMismatch { .. })
        ));
    }

    #[test]
    fn delete_rules_cascade_and_nullify() {
        let mut ctx = ManagedObjectContext::new(library_model());
        let author = ctx.insert("Author", author_values("Ada")).unwrap();
        let book1 = ctx.insert("Book", book_values("Notes", 100)).unwrap();
        let book2 = ctx.insert("Book", book_values("More", 50)).unwrap();
        ctx.link(
            "Author",
            author,
            "books",
            Value::References(vec![book1, book2]),
        )
        .unwrap();
        // Deleting a book nullifies the author's link to it.
        ctx.delete("Book", book1).unwrap();
        let authors = ctx
            .fetch(&FetchRequest {
                entity: "Author".to_string(),
                predicate: None,
                filter: None,
                limit: None,
            })
            .unwrap();
        assert_eq!(
            authors[0].link("books"),
            Some(&Value::References(vec![book2]))
        );
        // Deleting the author cascades to its remaining book.
        ctx.delete("Author", author).unwrap();
        assert_eq!(ctx.count("Author"), 0);
        assert_eq!(ctx.count("Book"), 0);
    }

    #[test]
    fn delete_rule_deny_refuses() {
        let mut model = library_model();
        // The author's books link denies the author's delete
        // while it still points at books.
        model.entities[0].relationships[0].delete_rule = DeleteRule::Deny;
        let mut ctx = ManagedObjectContext::new(model);
        let author = ctx.insert("Author", author_values("Ada")).unwrap();
        let book = ctx.insert("Book", book_values("Notes", 100)).unwrap();
        ctx.link("Book", book, "author", Value::Reference(author))
            .unwrap();
        assert!(matches!(
            ctx.delete("Author", author),
            Err(PersistenceError::InvalidDelete(_))
        ));
        assert_eq!(ctx.count("Author"), 1);
        assert_eq!(ctx.count("Book"), 1);
    }

    #[test]
    fn predicates_filter_fetches() {
        let mut ctx = ManagedObjectContext::new(test_model());
        ctx.insert("Note", note_values("hello world", 10)).unwrap();
        ctx.insert("Note", note_values("hello there", 42)).unwrap();
        ctx.insert("Note", note_values("goodbye", 7)).unwrap();
        let req = |filter: Predicate| FetchRequest {
            entity: "Note".to_string(),
            predicate: None,
            filter: Some(filter),
            limit: None,
        };
        let found = ctx
            .fetch(&req(Predicate::Gt(
                "answer".to_string(),
                Value::Integer(10),
            )))
            .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[0].get("title"),
            Some(&Value::String("hello there".to_string()))
        );
        let found = ctx
            .fetch(&req(Predicate::And(vec![
                Predicate::Contains("title".to_string(), "hello".to_string()),
                Predicate::Ne("answer".to_string(), Value::Integer(10)),
            ])))
            .unwrap();
        assert_eq!(found.len(), 1);
        let found = ctx
            .fetch(&req(Predicate::Or(vec![
                Predicate::Lt("answer".to_string(), Value::Integer(8)),
                Predicate::Eq("answer".to_string(), Value::Integer(42)),
            ])))
            .unwrap();
        assert_eq!(found.len(), 2);
        let found = ctx
            .fetch(&req(Predicate::Not(Box::new(Predicate::Contains(
                "title".to_string(),
                "hello".to_string(),
            )))))
            .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[0].get("title"),
            Some(&Value::String("goodbye".to_string()))
        );
        // A predicate on a missing attribute matches nothing.
        let found = ctx
            .fetch(&req(Predicate::Eq(
                "nope".to_string(),
                Value::Integer(1),
            )))
            .unwrap();
        assert_eq!(found.len(), 0);
    }

    #[test]
    fn fetched_results_controller_reports_changes_and_sections() {
        let mut ctx = ManagedObjectContext::new(test_model());
        let id1 = ctx.insert("Note", note_values("a", 1)).unwrap();
        let id2 = ctx.insert("Note", note_values("b", 2)).unwrap();
        let mut frc = FetchedResultsController::new(
            FetchRequest {
                entity: "Note".to_string(),
                predicate: None,
                filter: None,
                limit: None,
            },
            Some("pinned".to_string()),
        );
        let notified = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let notified2 = notified.clone();
        frc.on_change(move |changes| {
            notified2.lock().unwrap().extend_from_slice(changes);
        });
        frc.perform_fetch(&ctx).unwrap();
        assert_eq!(frc.objects(), vec![id1, id2]);
        // No section key value set: both objects sit in the empty
        // section.
        assert_eq!(frc.sections().len(), 1);
        assert_eq!(frc.object_at(0, 1), Some(id2));
        // Insert, update, delete, then refresh once.
        let id3 = ctx.insert("Note", note_values("c", 3)).unwrap();
        let mut upd = HashMap::new();
        upd.insert("answer".to_string(), Value::Integer(20));
        ctx.update("Note", id1, upd).unwrap();
        ctx.delete("Note", id2).unwrap();
        let changes = frc.refresh(&ctx).unwrap();
        assert!(changes.contains(&FetchedResultsChange::Insert(id3)));
        assert!(changes.contains(&FetchedResultsChange::Update(id1)));
        assert!(changes.contains(&FetchedResultsChange::Delete(id2)));
        assert_eq!(frc.objects(), vec![id1, id3]);
        assert_eq!(*notified.lock().unwrap(), changes);
        // A refresh with no changes reports none.
        assert!(frc.refresh(&ctx).unwrap().is_empty());
    }

    #[test]
    fn lightweight_migration_renames_and_adds_attributes() {
        let mut ctx = ManagedObjectContext::new(test_model());
        ctx.insert("Note", note_values("first", 42)).unwrap();
        let v2 = ManagedObjectModel {
            entities: vec![Entity {
                name: "Note".to_string(),
                attributes: vec![
                    Attribute {
                        name: "title".to_string(),
                        ty: AttributeType::String,
                        optional: false,
                    },
                    Attribute {
                        name: "score".to_string(),
                        ty: AttributeType::Integer,
                        optional: false,
                    },
                    Attribute {
                        name: "pinned".to_string(),
                        ty: AttributeType::Bool,
                        optional: true,
                    },
                ],
                relationships: vec![],
            }],
        };
        ctx.migrate_to(
            v2,
            &[(
                "Note".to_string(),
                "answer".to_string(),
                "score".to_string(),
            )],
        )
        .unwrap();
        let found = ctx
            .fetch(&FetchRequest {
                entity: "Note".to_string(),
                predicate: Some(("score".to_string(), Value::Integer(42))),
                filter: None,
                limit: None,
            })
            .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[0].get("title"),
            Some(&Value::String("first".to_string()))
        );
        assert_eq!(found[0].get("answer"), None);
        // A new required attribute with no source is an error.
        let mut ctx2 = ManagedObjectContext::new(test_model());
        ctx2.insert("Note", note_values("x", 1)).unwrap();
        let v3 = ManagedObjectModel {
            entities: vec![Entity {
                name: "Note".to_string(),
                attributes: vec![
                    Attribute {
                        name: "title".to_string(),
                        ty: AttributeType::String,
                        optional: false,
                    },
                    Attribute {
                        name: "answer".to_string(),
                        ty: AttributeType::Integer,
                        optional: false,
                    },
                    Attribute {
                        name: "required_new".to_string(),
                        ty: AttributeType::String,
                        optional: false,
                    },
                ],
                relationships: vec![],
            }],
        };
        assert!(matches!(
            ctx2.migrate_to(v3, &[]),
            Err(PersistenceError::MissingRequired { .. })
        ));
    }

    #[test]
    fn relationships_survive_plist_and_sqlite_round_trips() {
        let mut ctx = ManagedObjectContext::new(library_model());
        let author = ctx.insert("Author", author_values("Ada")).unwrap();
        let book = ctx.insert("Book", book_values("Notes", 100)).unwrap();
        ctx.link("Book", book, "author", Value::Reference(author))
            .unwrap();
        let dir = std::env::temp_dir().join("ios-runtime-links-test");
        std::fs::create_dir_all(&dir).unwrap();
        let plist = dir.join("store.plist");
        ctx.save(&plist).unwrap();
        let mut ctx2 = ManagedObjectContext::new(library_model());
        ctx2.load(&plist).unwrap();
        let books = ctx2
            .fetch(&FetchRequest {
                entity: "Book".to_string(),
                predicate: None,
                filter: None,
                limit: None,
            })
            .unwrap();
        assert_eq!(
            books[0].link("author"),
            Some(&Value::Reference(author))
        );
        let authors = ctx2
            .fetch(&FetchRequest {
                entity: "Author".to_string(),
                predicate: None,
                filter: None,
                limit: None,
            })
            .unwrap();
        assert_eq!(
            authors[0].link("books"),
            Some(&Value::References(vec![book]))
        );
        let sqlite = dir.join("store.sqlite");
        ctx.save_sqlite(&sqlite).unwrap();
        let mut ctx3 = ManagedObjectContext::new(library_model());
        ctx3.load_sqlite(&sqlite).unwrap();
        let books = ctx3
            .fetch(&FetchRequest {
                entity: "Book".to_string(),
                predicate: None,
                filter: None,
                limit: None,
            })
            .unwrap();
        assert_eq!(
            books[0].link("author"),
            Some(&Value::Reference(author))
        );
        let authors = ctx3
            .fetch(&FetchRequest {
                entity: "Author".to_string(),
                predicate: None,
                filter: None,
                limit: None,
            })
            .unwrap();
        assert_eq!(
            authors[0].link("books"),
            Some(&Value::References(vec![book]))
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn file_manager_helpers() {
        let dir = std::env::temp_dir().join("ios-runtime-filemanager-test");
        FileManager::create_directory(&dir.join("sub")).unwrap();
        assert!(FileManager::file_exists(&dir.join("sub")));
        FileManager::write_file(&dir.join("a.txt"), b"42").unwrap();
        FileManager::write_file(&dir.join("b.txt"), b"7").unwrap();
        assert_eq!(
            FileManager::contents_of_directory(&dir).unwrap(),
            vec!["a.txt".to_string(), "b.txt".to_string(), "sub".to_string()]
        );
        FileManager::copy_item(&dir.join("a.txt"), &dir.join("a-copy.txt")).unwrap();
        assert_eq!(
            FileManager::read_file(&dir.join("a-copy.txt")).unwrap(),
            b"42"
        );
        FileManager::remove_item(&dir.join("a-copy.txt")).unwrap();
        assert!(!FileManager::file_exists(&dir.join("a-copy.txt")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // ------------------------------------------------- Milestone 31

    #[test]
    fn private_queue_context_refuses_direct_access() {
        let mut ctx = ManagedObjectContext::new_private(test_model());
        assert_eq!(
            ctx.concurrency_type(),
            ContextConcurrencyType::PrivateQueue
        );
        assert!(matches!(
            ctx.insert("Note", note_values("x", 1)),
            Err(PersistenceError::ConcurrencyViolation(_))
        ));
        assert!(matches!(
            ctx.fetch(&FetchRequest {
                entity: "Note".to_string(),
                predicate: None,
                filter: None,
                limit: None,
            }),
            Err(PersistenceError::ConcurrencyViolation(_))
        ));
        // Inside perform the same calls work.
        ctx.perform(|c| {
            c.insert("Note", note_values("inside", 21)).unwrap();
        });
        let count = ctx.perform_and_wait(|c| {
            c.fetch(&FetchRequest {
                entity: "Note".to_string(),
                predicate: None,
                filter: None,
                limit: None,
            })
            .unwrap()
            .len()
        });
        assert_eq!(count, 1);
        // The flag is cleared again after perform returns.
        assert!(matches!(
            ctx.insert("Note", note_values("x", 1)),
            Err(PersistenceError::ConcurrencyViolation(_))
        ));
    }

    #[test]
    fn main_queue_context_allows_direct_access() {
        let mut ctx = ManagedObjectContext::new(test_model());
        assert_eq!(ctx.concurrency_type(), ContextConcurrencyType::MainQueue);
        ctx.insert("Note", note_values("direct", 42)).unwrap();
        assert_eq!(ctx.count("Note"), 1);
    }

    #[test]
    fn batch_delete_removes_matching_objects_and_counts_them() {
        let mut ctx = ManagedObjectContext::new(test_model());
        for i in 0..6 {
            let mut values = note_values(&format!("n{i}"), i);
            values.insert("pinned".to_string(), Value::Bool(i % 2 == 0));
            ctx.insert("Note", values).unwrap();
        }
        assert_eq!(ctx.count("Note"), 6);
        let deleted = ctx
            .batch_delete(
                "Note",
                Some(&Predicate::Eq("pinned".to_string(), Value::Bool(true))),
            )
            .unwrap();
        assert_eq!(deleted, 3);
        assert_eq!(ctx.count("Note"), 3);
        let rest = ctx
            .batch_delete("Note", None)
            .unwrap();
        assert_eq!(rest, 3);
        assert_eq!(ctx.count("Note"), 0);
        assert!(matches!(
            ctx.batch_delete("Missing", None),
            Err(PersistenceError::UnknownEntity(_))
        ));
    }

    #[test]
    fn batch_update_sets_matching_objects_and_counts_them() {
        let mut ctx = ManagedObjectContext::new(test_model());
        for i in 0..4 {
            ctx.insert("Note", note_values(&format!("n{i}"), i)).unwrap();
        }
        let mut values = HashMap::new();
        values.insert("answer".to_string(), Value::Integer(42));
        let changed = ctx
            .batch_update(
                "Note",
                Some(&Predicate::Gt("answer".to_string(), Value::Integer(1))),
                values,
            )
            .unwrap();
        assert_eq!(changed, 2);
        let all = ctx
            .fetch(&FetchRequest {
                entity: "Note".to_string(),
                predicate: None,
                filter: None,
                limit: None,
            })
            .unwrap();
        assert_eq!(
            all.iter()
                .filter(|o| o.get("answer") == Some(&Value::Integer(42)))
                .count(),
            2
        );
        // A bad value fails before anything is written.
        let mut bad = HashMap::new();
        bad.insert("answer".to_string(), Value::String("no".to_string()));
        assert!(matches!(
            ctx.batch_update("Note", None, bad),
            Err(PersistenceError::TypeMismatch { .. })
        ));
    }

    #[test]
    fn fetched_results_sections_report_insert_and_delete() {
        let mut ctx = ManagedObjectContext::new(test_model());
        let mut a = note_values("a", 1);
        a.insert("pinned".to_string(), Value::Bool(true));
        let mut b = note_values("b", 2);
        b.insert("pinned".to_string(), Value::Bool(false));
        ctx.insert("Note", a).unwrap();
        ctx.insert("Note", b).unwrap();
        let mut frc = FetchedResultsController::new(
            FetchRequest {
                entity: "Note".to_string(),
                predicate: None,
                filter: None,
                limit: None,
            },
            Some("pinned".to_string()),
        );
        frc.perform_fetch(&ctx).unwrap();
        assert_eq!(frc.number_of_sections(), 2);
        assert_eq!(frc.section_index_titles(), vec!["true".to_string(), "false".to_string()]);
        assert_eq!(frc.number_of_objects(0), 1);
        assert_eq!(frc.number_of_objects(1), 1);
        // Deleting the only object in the "false" section removes
        // that section on refresh.
        let false_id = frc.object_at(1, 0).unwrap();
        ctx.delete("Note", false_id).unwrap();
        let changes = frc.refresh(&ctx).unwrap();
        assert!(changes.contains(&FetchedResultsChange::Delete(false_id)));
        assert!(changes.contains(&FetchedResultsChange::DeleteSection("false".to_string())));
        assert_eq!(frc.number_of_sections(), 1);
        // Adding an object with a new section value adds one.
        let mut c = note_values("c", 3);
        c.insert("pinned".to_string(), Value::Bool(false));
        ctx.insert("Note", c).unwrap();
        let changes = frc.refresh(&ctx).unwrap();
        assert!(changes.contains(&FetchedResultsChange::InsertSection("false".to_string())));
        assert_eq!(frc.number_of_sections(), 2);
    }

    #[test]
    fn object_ids_are_temporary_until_obtained_permanent() {
        let mut ctx = ManagedObjectContext::new(test_model());
        let id = ctx.insert("Note", note_values("a", 1)).unwrap();
        let temp = ctx.object_id("Note", id).expect("insert registers an id");
        assert!(temp.is_temporary());
        assert_eq!(temp.uri_representation(), "x-coredata://main/Note/t1");
        let found = ctx
            .object_with_id(&temp.clone())
            .expect("temporary id resolves");
        assert_eq!(found.id, id);
        let changed = ctx.obtain_permanent_ids().unwrap();
        assert_eq!(changed.len(), 1);
        assert!(!changed[0].is_temporary());
        assert_eq!(
            changed[0].uri_representation(),
            "x-coredata://main/Note/p1"
        );
        // A second call changes nothing.
        assert!(ctx.obtain_permanent_ids().unwrap().is_empty());
        // Deleting removes the id mapping.
        ctx.delete("Note", id).unwrap();
        assert!(ctx.object_id("Note", id).is_none());
        assert!(ctx.object_with_id(&changed[0]).is_none());
    }

    #[test]
    fn loaded_objects_carry_permanent_ids() {
        let dir = std::env::temp_dir().join("ios-runtime-m39-object-id");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("store.plist");
        let mut ctx = ManagedObjectContext::new(test_model());
        let id = ctx.insert("Note", note_values("a", 1)).unwrap();
        ctx.save(&path).unwrap();
        let mut loaded = ManagedObjectContext::new(test_model());
        loaded.load(&path).unwrap();
        let oid = loaded.object_id("Note", id).expect("load registers an id");
        assert!(!oid.is_temporary());
        assert_eq!(oid.uri_representation(), "x-coredata://main/Note/p1");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
