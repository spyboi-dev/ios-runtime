//! NSPersistentStoreCoordinator, NSPersistentStore,
//! NSMigrationManager, NSMappingModel and
//! NSEntityMigrationPolicy.
//!
//! The stores here are mocks: an in-memory store holding the
//! objects for one model, addressed by a URL string. A real
//! store would be a SQLite file on disk; the coordinator's job
//! is the same either way, it owns the model and the list of
//! stores and answers fetches across them. Migration moves
//! objects from a source model to a destination model following
//! a mapping model, one entity migration policy per entity.
//! Nothing here touches a real CoreData file.

use crate::{
    AttributeType, ManagedObject, ManagedObjectModel, PersistenceError, Value,
};
use std::collections::HashMap;

/// The kind of persistent store. Only `InMemory` holds data in
/// this crate; the other two record what the store would be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreType {
    SQLite,
    Binary,
    InMemory,
}

/// One persistent store: a URL, a type, the model it was opened
/// with, and the objects it holds.
#[derive(Debug, Clone)]
pub struct NSPersistentStore {
    url: String,
    store_type: StoreType,
    model: ManagedObjectModel,
    objects: HashMap<String, Vec<ManagedObject>>,
    next_id: u64,
}

impl NSPersistentStore {
    pub fn new(url: &str, store_type: StoreType, model: ManagedObjectModel) -> Self {
        Self {
            url: url.to_string(),
            store_type,
            model,
            objects: HashMap::new(),
            next_id: 1,
        }
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn store_type(&self) -> StoreType {
        self.store_type
    }

    pub fn model(&self) -> &ManagedObjectModel {
        &self.model
    }

    /// The number of objects held, across all entities.
    pub fn object_count(&self) -> usize {
        self.objects.values().map(|v| v.len()).sum()
    }

    /// Insert an object, validating it against the store's
    /// model. Returns the new object's id.
    pub fn insert(
        &mut self,
        entity: &str,
        values: HashMap<String, Value>,
    ) -> Result<u64, PersistenceError> {
        let id = self.next_id;
        self.next_id += 1;
        let obj = ManagedObject {
            id,
            entity: entity.to_string(),
            values,
            links: HashMap::new(),
        };
        validate_object(&self.model, &obj)?;
        self.objects.entry(entity.to_string()).or_default().push(obj);
        Ok(id)
    }

    /// All objects of one entity, in insertion order.
    pub fn fetch(&self, entity: &str) -> Result<&[ManagedObject], PersistenceError> {
        if self.model.entity(entity).is_none() {
            return Err(PersistenceError::UnknownEntity(entity.to_string()));
        }
        Ok(self
            .objects
            .get(entity)
            .map(|v| v.as_slice())
            .unwrap_or(&[]))
    }

    /// All objects the store holds, grouped by entity.
    pub fn fetch_all(&self) -> &HashMap<String, Vec<ManagedObject>> {
        &self.objects
    }

    /// Remove one object by id. Returns whether anything was
    /// removed.
    pub fn remove(&mut self, entity: &str, id: u64) -> bool {
        if let Some(list) = self.objects.get_mut(entity) {
            let before = list.len();
            list.retain(|o| o.id != id);
            return list.len() < before;
        }
        false
    }
}

/// Check an object against a model: the entity must exist, every
/// attribute must be declared, every value must match its type,
/// and every required attribute must be present.
pub fn validate_object(
    model: &ManagedObjectModel,
    obj: &ManagedObject,
) -> Result<(), PersistenceError> {
    let entity = model
        .entity(&obj.entity)
        .ok_or_else(|| PersistenceError::UnknownEntity(obj.entity.clone()))?;
    for (name, value) in &obj.values {
        let attr = entity.attribute(name).ok_or_else(|| {
            PersistenceError::UnknownAttribute {
                entity: obj.entity.clone(),
                attribute: name.clone(),
            }
        })?;
        if !value_matches_type(value, attr.ty) {
            return Err(PersistenceError::TypeMismatch {
                attribute: name.clone(),
                expected: attr.ty.name().to_string(),
            });
        }
    }
    for attr in &entity.attributes {
        if !attr.optional && !obj.values.contains_key(&attr.name) {
            return Err(PersistenceError::MissingRequired {
                attribute: attr.name.clone(),
            });
        }
    }
    Ok(())
}

fn value_matches_type(value: &Value, ty: AttributeType) -> bool {
    matches!(
        (value, ty),
        (Value::String(_), AttributeType::String)
            | (Value::Integer(_), AttributeType::Integer)
            | (Value::Double(_), AttributeType::Double)
            | (Value::Bool(_), AttributeType::Bool)
            | (Value::Date(_), AttributeType::Date)
    )
}

/// Owns a model and a list of stores, and answers fetches
/// across them. Stores are consulted in the order they were
/// added.
pub struct NSPersistentStoreCoordinator {
    model: ManagedObjectModel,
    stores: Vec<NSPersistentStore>,
    save_count: u32,
}

impl NSPersistentStoreCoordinator {
    pub fn new(model: ManagedObjectModel) -> Self {
        Self {
            model,
            stores: Vec::new(),
            save_count: 0,
        }
    }

    pub fn model(&self) -> &ManagedObjectModel {
        &self.model
    }

    /// Add a store. Two stores may not share a URL.
    pub fn add_store(&mut self, store: NSPersistentStore) -> Result<(), PersistenceError> {
        if self.stores.iter().any(|s| s.url() == store.url()) {
            return Err(PersistenceError::DuplicateItem(store.url().to_string()));
        }
        self.stores.push(store);
        Ok(())
    }

    pub fn store_count(&self) -> usize {
        self.stores.len()
    }

    pub fn store_urls(&self) -> Vec<String> {
        self.stores.iter().map(|s| s.url().to_string()).collect()
    }

    pub fn persistent_stores(&self) -> &[NSPersistentStore] {
        &self.stores
    }

    /// Insert into the store at `url`.
    pub fn insert(
        &mut self,
        store_url: &str,
        entity: &str,
        values: HashMap<String, Value>,
    ) -> Result<u64, PersistenceError> {
        let store = self
            .stores
            .iter_mut()
            .find(|s| s.url() == store_url)
            .ok_or_else(|| PersistenceError::NotFound(store_url.to_string()))?;
        store.insert(entity, values)
    }

    /// All objects of one entity, across every store, in store
    /// order.
    pub fn fetch(&self, entity: &str) -> Result<Vec<ManagedObject>, PersistenceError> {
        if self.model.entity(entity).is_none() {
            return Err(PersistenceError::UnknownEntity(entity.to_string()));
        }
        let mut out = Vec::new();
        for store in &self.stores {
            out.extend(store.fetch(entity)?.iter().cloned());
        }
        Ok(out)
    }

    /// Persist every store. The mock has nothing to flush, so
    /// this just records that a save happened.
    pub fn save(&mut self) -> Result<(), PersistenceError> {
        self.save_count += 1;
        Ok(())
    }

    pub fn save_count(&self) -> u32 {
        self.save_count
    }
}

/// How one source attribute becomes one destination attribute.
#[derive(Debug, Clone)]
pub enum ValueExpression {
    /// Copy the source value unchanged.
    Rename,
    /// Use this value when the source attribute is absent.
    Default(Value),
    /// Integer to string, or string to integer (parsed, error
    /// when it does not parse).
    ToString,
    ToInteger,
    /// Always this value, ignoring the source.
    Constant(Value),
}

/// One attribute mapping inside an entity mapping.
#[derive(Debug, Clone)]
pub struct AttributeMapping {
    pub source: String,
    pub destination: String,
    pub expression: ValueExpression,
}

/// How one source entity becomes one destination entity.
#[derive(Debug, Clone)]
pub struct NSEntityMapping {
    pub source_entity: String,
    pub destination_entity: String,
    pub attribute_mappings: Vec<AttributeMapping>,
    /// Relationship renames, as (source name, destination
    /// name). Unlisted relationships are dropped.
    pub relationship_mappings: Vec<(String, String)>,
}

/// The full set of entity mappings for one migration.
#[derive(Debug, Clone, Default)]
pub struct NSMappingModel {
    pub entity_mappings: Vec<NSEntityMapping>,
}

impl NSMappingModel {
    pub fn new(entity_mappings: Vec<NSEntityMapping>) -> Self {
        Self { entity_mappings }
    }

    pub fn mapping_for(&self, source_entity: &str) -> Option<&NSEntityMapping> {
        self.entity_mappings
            .iter()
            .find(|m| m.source_entity == source_entity)
    }
}

/// One entity's migration behaviour. The default policy copies
/// attributes per the mapping and renames relationships; a
/// custom policy can transform values on the way.
pub trait NSEntityMigrationPolicy {
    fn migrate_object(
        &self,
        source: &ManagedObject,
        mapping: &NSEntityMapping,
    ) -> Result<ManagedObject, PersistenceError>;
}

/// The default policy: attributes per the mapping, relationships
/// renamed per the mapping, ids kept.
pub struct DefaultEntityMigrationPolicy;

impl NSEntityMigrationPolicy for DefaultEntityMigrationPolicy {
    fn migrate_object(
        &self,
        source: &ManagedObject,
        mapping: &NSEntityMapping,
    ) -> Result<ManagedObject, PersistenceError> {
        let mut values = HashMap::new();
        for attr in &mapping.attribute_mappings {
            let value = match &attr.expression {
                ValueExpression::Rename => source.values.get(&attr.source).cloned(),
                ValueExpression::Default(default) => source
                    .values
                    .get(&attr.source)
                    .cloned()
                    .or_else(|| Some(default.clone())),
                ValueExpression::ToString => {
                    source.values.get(&attr.source).map(|v| match v {
                        Value::Integer(i) => Value::String(i.to_string()),
                        Value::Double(d) => Value::String(d.to_string()),
                        Value::Bool(b) => Value::String(b.to_string()),
                        other => other.clone(),
                    })
                }
                ValueExpression::ToInteger => match source.values.get(&attr.source) {
                    Some(Value::String(s)) => Some(Value::Integer(s.parse().map_err(
                        |_| PersistenceError::TypeMismatch {
                            attribute: attr.source.clone(),
                            expected: "integer".to_string(),
                        },
                    )?)),
                    other => other.cloned(),
                },
                ValueExpression::Constant(value) => Some(value.clone()),
            };
            if let Some(value) = value {
                values.insert(attr.destination.clone(), value);
            }
        }
        let mut links = HashMap::new();
        for (source_name, dest_name) in &mapping.relationship_mappings {
            if let Some(link) = source.links.get(source_name) {
                links.insert(dest_name.clone(), link.clone());
            }
        }
        Ok(ManagedObject {
            id: source.id,
            entity: mapping.destination_entity.clone(),
            values,
            links,
        })
    }
}

/// Moves objects from a source model to a destination model
/// following a mapping model, one policy per entity.
pub struct NSMigrationManager {
    source_model: ManagedObjectModel,
    destination_model: ManagedObjectModel,
    mapping: NSMappingModel,
    policies: HashMap<String, Box<dyn NSEntityMigrationPolicy>>,
    migration_log: Vec<String>,
}

impl NSMigrationManager {
    pub fn new(
        source_model: ManagedObjectModel,
        destination_model: ManagedObjectModel,
        mapping: NSMappingModel,
    ) -> Self {
        Self {
            source_model,
            destination_model,
            mapping,
            policies: HashMap::new(),
            migration_log: Vec::new(),
        }
    }

    /// Set a custom policy for one source entity. Without one,
    /// the default policy runs.
    pub fn set_policy(
        &mut self,
        source_entity: &str,
        policy: Box<dyn NSEntityMigrationPolicy>,
    ) {
        self.policies.insert(source_entity.to_string(), policy);
    }

    /// Migrate objects. Every object needs a mapping for its
    /// entity, and every migrated object must validate against
    /// the destination model.
    pub fn migrate(
        &mut self,
        source_objects: &[ManagedObject],
    ) -> Result<Vec<ManagedObject>, PersistenceError> {
        let mut out = Vec::new();
        for source in source_objects {
            let mapping = self
                .mapping
                .mapping_for(&source.entity)
                .ok_or_else(|| PersistenceError::UnknownEntity(source.entity.clone()))?;
            let default = DefaultEntityMigrationPolicy;
            let policy: &dyn NSEntityMigrationPolicy = self
                .policies
                .get(&source.entity)
                .map(|p| p.as_ref())
                .unwrap_or(&default);
            let migrated = policy.migrate_object(source, mapping)?;
            validate_object(&self.destination_model, &migrated)?;
            self.migration_log.push(format!(
                "migrated {} {} -> {}",
                source.entity, source.id, migrated.entity
            ));
            out.push(migrated);
        }
        Ok(out)
    }

    /// Migrate a whole store into a new store at `dest_url`.
    pub fn migrate_store(
        &mut self,
        source: &NSPersistentStore,
        dest_url: &str,
        store_type: StoreType,
    ) -> Result<NSPersistentStore, PersistenceError> {
        let mut dest = NSPersistentStore::new(
            dest_url,
            store_type,
            self.destination_model.clone(),
        );
        let mut all = Vec::new();
        for list in source.fetch_all().values() {
            all.extend(list.iter().cloned());
        }
        all.sort_by_key(|o| o.id);
        let migrated = self.migrate(&all)?;
        for obj in migrated {
            let entity = obj.entity.clone();
            dest.objects.entry(entity).or_default().push(obj);
        }
        dest.next_id = source
            .fetch_all()
            .values()
            .flatten()
            .map(|o| o.id)
            .max()
            .map_or(1, |m| m + 1);
        Ok(dest)
    }

    pub fn source_model(&self) -> &ManagedObjectModel {
        &self.source_model
    }

    pub fn destination_model(&self) -> &ManagedObjectModel {
        &self.destination_model
    }

    pub fn migration_log(&self) -> &[String] {
        &self.migration_log
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Attribute, AttributeType, Entity, Relationship, DeleteRule};

    fn v1_model() -> ManagedObjectModel {
        ManagedObjectModel {
            entities: vec![Entity {
                name: "Person".to_string(),
                attributes: vec![
                    Attribute {
                        name: "name".to_string(),
                        ty: AttributeType::String,
                        optional: false,
                    },
                    Attribute {
                        name: "age".to_string(),
                        ty: AttributeType::Integer,
                        optional: false,
                    },
                ],
                relationships: vec![Relationship {
                    name: "friends".to_string(),
                    target_entity: "Person".to_string(),
                    to_many: true,
                    inverse: Some("friends".to_string()),
                    delete_rule: DeleteRule::Nullify,
                }],
            }],
        }
    }

    fn v2_model() -> ManagedObjectModel {
        ManagedObjectModel {
            entities: vec![Entity {
                name: "Contact".to_string(),
                attributes: vec![
                    Attribute {
                        name: "fullName".to_string(),
                        ty: AttributeType::String,
                        optional: false,
                    },
                    Attribute {
                        name: "ageText".to_string(),
                        ty: AttributeType::String,
                        optional: false,
                    },
                    Attribute {
                        name: "nickname".to_string(),
                        ty: AttributeType::String,
                        optional: true,
                    },
                ],
                relationships: vec![Relationship {
                    name: "contacts".to_string(),
                    target_entity: "Contact".to_string(),
                    to_many: true,
                    inverse: Some("contacts".to_string()),
                    delete_rule: DeleteRule::Nullify,
                }],
            }],
        }
    }

    fn person_mapping() -> NSMappingModel {
        NSMappingModel::new(vec![NSEntityMapping {
            source_entity: "Person".to_string(),
            destination_entity: "Contact".to_string(),
            attribute_mappings: vec![
                AttributeMapping {
                    source: "name".to_string(),
                    destination: "fullName".to_string(),
                    expression: ValueExpression::Rename,
                },
                AttributeMapping {
                    source: "age".to_string(),
                    destination: "ageText".to_string(),
                    expression: ValueExpression::ToString,
                },
                AttributeMapping {
                    source: "nickname".to_string(),
                    destination: "nickname".to_string(),
                    expression: ValueExpression::Default(Value::String("none".to_string())),
                },
            ],
            relationship_mappings: vec![(
                "friends".to_string(),
                "contacts".to_string(),
            )],
        }])
    }

    fn person_values(name: &str, age: i64) -> HashMap<String, Value> {
        let mut values = HashMap::new();
        values.insert("name".to_string(), Value::String(name.to_string()));
        values.insert("age".to_string(), Value::Integer(age));
        values
    }

    #[test]
    fn coordinator_loads_stores_and_fetches_across_them() {
        let model = v1_model();
        let mut coordinator = NSPersistentStoreCoordinator::new(model.clone());
        for i in 0..21 {
            let mut store = NSPersistentStore::new(
                &format!("memory://store{i}"),
                StoreType::InMemory,
                model.clone(),
            );
            store
                .insert("Person", person_values(&format!("Person {i}"), i))
                .unwrap();
            coordinator.add_store(store).unwrap();
        }
        assert_eq!(coordinator.store_count(), 21);
        assert_eq!(coordinator.store_urls().len(), 21);
        let all = coordinator.fetch("Person").unwrap();
        assert_eq!(all.len(), 21);
        assert_eq!(
            all[0].get("name"),
            Some(&Value::String("Person 0".to_string()))
        );
        coordinator.save().unwrap();
        assert_eq!(coordinator.save_count(), 1);
    }

    #[test]
    fn duplicate_store_url_is_rejected() {
        let model = v1_model();
        let mut coordinator = NSPersistentStoreCoordinator::new(model.clone());
        coordinator
            .add_store(NSPersistentStore::new(
                "memory://same",
                StoreType::InMemory,
                model.clone(),
            ))
            .unwrap();
        let err = coordinator
            .add_store(NSPersistentStore::new(
                "memory://same",
                StoreType::InMemory,
                model,
            ))
            .unwrap_err();
        assert_eq!(
            err,
            PersistenceError::DuplicateItem("memory://same".to_string())
        );
    }

    #[test]
    fn store_insert_validates_against_the_model() {
        let mut store = NSPersistentStore::new(
            "memory://one",
            StoreType::InMemory,
            v1_model(),
        );
        assert!(matches!(
            store.insert("Nope", HashMap::new()),
            Err(PersistenceError::UnknownEntity(_))
        ));
        let mut bad_type = HashMap::new();
        bad_type.insert("name".to_string(), Value::Integer(1));
        bad_type.insert("age".to_string(), Value::Integer(21));
        assert!(matches!(
            store.insert("Person", bad_type),
            Err(PersistenceError::TypeMismatch { .. })
        ));
        let mut missing = HashMap::new();
        missing.insert("name".to_string(), Value::String("Al".to_string()));
        assert!(matches!(
            store.insert("Person", missing),
            Err(PersistenceError::MissingRequired { .. })
        ));
        let id = store.insert("Person", person_values("Al", 21)).unwrap();
        assert_eq!(store.object_count(), 1);
        assert!(store.remove("Person", id));
        assert_eq!(store.object_count(), 0);
    }

    #[test]
    fn migration_renames_entity_attributes_and_relationships() {
        let mut source = NSPersistentStore::new(
            "memory://v1",
            StoreType::InMemory,
            v1_model(),
        );
        let id = source.insert("Person", person_values("Al", 21)).unwrap();
        let mut objects = source.fetch("Person").unwrap().to_vec();
        objects[0]
            .links
            .insert("friends".to_string(), Value::References(vec![id]));
        let mut manager =
            NSMigrationManager::new(v1_model(), v2_model(), person_mapping());
        let migrated = manager.migrate(&objects).unwrap();
        assert_eq!(migrated.len(), 1);
        assert_eq!(migrated[0].entity, "Contact");
        assert_eq!(
            migrated[0].get("fullName"),
            Some(&Value::String("Al".to_string()))
        );
        assert_eq!(
            migrated[0].get("ageText"),
            Some(&Value::String("21".to_string()))
        );
        assert_eq!(
            migrated[0].get("nickname"),
            Some(&Value::String("none".to_string()))
        );
        assert_eq!(
            migrated[0].link("contacts"),
            Some(&Value::References(vec![id]))
        );
        assert_eq!(manager.migration_log().len(), 1);
    }

    #[test]
    fn migration_without_a_mapping_fails() {
        let mut manager =
            NSMigrationManager::new(v1_model(), v2_model(), NSMappingModel::default());
        let obj = ManagedObject {
            id: 1,
            entity: "Person".to_string(),
            values: person_values("Al", 21),
            links: HashMap::new(),
        };
        assert!(matches!(
            manager.migrate(&[obj]),
            Err(PersistenceError::UnknownEntity(_))
        ));
    }

    #[test]
    fn migration_validates_the_destination() {
        // A mapping that drops the required fullName must fail
        // validation against the destination model.
        let mapping = NSMappingModel::new(vec![NSEntityMapping {
            source_entity: "Person".to_string(),
            destination_entity: "Contact".to_string(),
            attribute_mappings: vec![AttributeMapping {
                source: "age".to_string(),
                destination: "ageText".to_string(),
                expression: ValueExpression::ToString,
            }],
            relationship_mappings: vec![],
        }]);
        let mut manager = NSMigrationManager::new(v1_model(), v2_model(), mapping);
        let obj = ManagedObject {
            id: 1,
            entity: "Person".to_string(),
            values: person_values("Al", 21),
            links: HashMap::new(),
        };
        assert!(matches!(
            manager.migrate(&[obj]),
            Err(PersistenceError::MissingRequired { .. })
        ));
    }

    struct UppercasePolicy;

    impl NSEntityMigrationPolicy for UppercasePolicy {
        fn migrate_object(
            &self,
            source: &ManagedObject,
            mapping: &NSEntityMapping,
        ) -> Result<ManagedObject, PersistenceError> {
            let mut migrated = DefaultEntityMigrationPolicy.migrate_object(source, mapping)?;
            if let Some(Value::String(name)) = migrated.values.get("fullName").cloned() {
                migrated
                    .values
                    .insert("fullName".to_string(), Value::String(name.to_uppercase()));
            }
            Ok(migrated)
        }
    }

    #[test]
    fn custom_policy_transforms_values() {
        let mut manager =
            NSMigrationManager::new(v1_model(), v2_model(), person_mapping());
        manager.set_policy("Person", Box::new(UppercasePolicy));
        let obj = ManagedObject {
            id: 1,
            entity: "Person".to_string(),
            values: person_values("al", 21),
            links: HashMap::new(),
        };
        let migrated = manager.migrate(&[obj]).unwrap();
        assert_eq!(
            migrated[0].get("fullName"),
            Some(&Value::String("AL".to_string()))
        );
    }

    #[test]
    fn migrate_store_produces_a_destination_store() {
        let mut source = NSPersistentStore::new(
            "memory://v1",
            StoreType::InMemory,
            v1_model(),
        );
        for i in 0..21 {
            source
                .insert("Person", person_values(&format!("Person {i}"), i))
                .unwrap();
        }
        let mut manager =
            NSMigrationManager::new(v1_model(), v2_model(), person_mapping());
        let dest = manager
            .migrate_store(&source, "memory://v2", StoreType::InMemory)
            .unwrap();
        assert_eq!(dest.url(), "memory://v2");
        assert_eq!(dest.object_count(), 21);
        assert_eq!(dest.fetch("Contact").unwrap().len(), 21);
        assert_eq!(manager.migration_log().len(), 21);
    }
}
