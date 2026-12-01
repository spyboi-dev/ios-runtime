//! SwiftData: a model container with @Model-style entities.
//!
//! Real SwiftData persists @Model classes to a store and fetches
//! them with predicates. This keeps the same shape in memory: a
//! container holds schemas (entity name to field names) and the
//! entities inserted under them, and `fetch` filters with a
//! predicate tree. Nothing is persisted to disk: `save` records
//! that the in-memory state was saved and returns how many
//! entities it holds. Unknown entities and fields are typed
//! errors, never silent no-ops.

use crate::SwiftError;
use std::collections::HashMap;

/// One field value in a model entity.
#[derive(Debug, Clone, PartialEq)]
pub enum SwiftDataValue {
    Int(i64),
    Double(f64),
    Text(String),
    Bool(bool),
}

impl SwiftDataValue {
    pub fn as_int(&self) -> Option<i64> {
        match self {
            Self::Int(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(s) => Some(s),
            _ => None,
        }
    }
}

/// A fetch predicate, evaluated against one entity.
#[derive(Debug, Clone)]
pub enum FetchPredicate {
    FieldEquals(String, SwiftDataValue),
    FieldGreaterThan(String, i64),
    FieldLessThan(String, i64),
    And(Box<FetchPredicate>, Box<FetchPredicate>),
    Or(Box<FetchPredicate>, Box<FetchPredicate>),
    Not(Box<FetchPredicate>),
    All,
}

impl FetchPredicate {
    /// True when the entity matches. A missing field never
    /// matches, instead of erroring on every fetch.
    pub fn matches(&self, entity: &ModelEntity) -> bool {
        match self {
            Self::All => true,
            Self::FieldEquals(field, value) => entity
                .fields
                .get(field)
                .map(|v| v == value)
                .unwrap_or(false),
            Self::FieldGreaterThan(field, n) => entity
                .fields
                .get(field)
                .and_then(|v| v.as_int())
                .map(|v| v > *n)
                .unwrap_or(false),
            Self::FieldLessThan(field, n) => entity
                .fields
                .get(field)
                .and_then(|v| v.as_int())
                .map(|v| v < *n)
                .unwrap_or(false),
            Self::And(a, b) => a.matches(entity) && b.matches(entity),
            Self::Or(a, b) => a.matches(entity) || b.matches(entity),
            Self::Not(p) => !p.matches(entity),
        }
    }
}

/// One stored model entity.
#[derive(Debug, Clone)]
pub struct ModelEntity {
    pub id: u64,
    pub entity: String,
    pub fields: HashMap<String, SwiftDataValue>,
}

/// A SwiftData model container: schemas plus entities.
#[derive(Debug, Default)]
pub struct ModelContainer {
    schemas: HashMap<String, Vec<String>>,
    entities: Vec<ModelEntity>,
    next_id: u64,
    saves: u64,
}

impl ModelContainer {
    pub fn new() -> Self {
        Self {
            schemas: HashMap::new(),
            entities: Vec::new(),
            next_id: 1,
            saves: 0,
        }
    }

    /// Register an entity schema. Returns false when the entity
    /// already has a schema.
    pub fn register_schema(&mut self, entity: &str, fields: &[&str]) -> bool {
        if self.schemas.contains_key(entity) {
            return false;
        }
        self.schemas.insert(
            entity.to_string(),
            fields.iter().map(|f| f.to_string()).collect(),
        );
        true
    }

    /// Insert an entity. Every field must be in the schema; the
    /// caller may omit fields.
    pub fn insert(
        &mut self,
        entity: &str,
        fields: HashMap<String, SwiftDataValue>,
    ) -> Result<u64, SwiftError> {
        let Some(schema) = self.schemas.get(entity) else {
            return Err(SwiftError::UnknownEntity(entity.to_string()));
        };
        for field in fields.keys() {
            if !schema.iter().any(|f| f == field) {
                return Err(SwiftError::UnknownField {
                    entity: entity.to_string(),
                    field: field.clone(),
                });
            }
        }
        let id = self.next_id;
        self.next_id += 1;
        self.entities.push(ModelEntity {
            id,
            entity: entity.to_string(),
            fields,
        });
        Ok(id)
    }

    /// Fetch entities matching the predicate, in insert order.
    /// `None` fetches every entity of that type.
    pub fn fetch(
        &self,
        entity: &str,
        predicate: Option<&FetchPredicate>,
    ) -> Result<Vec<ModelEntity>, SwiftError> {
        if !self.schemas.contains_key(entity) {
            return Err(SwiftError::UnknownEntity(entity.to_string()));
        }
        Ok(self
            .entities
            .iter()
            .filter(|e| e.entity == entity)
            .filter(|e| predicate.map(|p| p.matches(e)).unwrap_or(true))
            .cloned()
            .collect())
    }

    /// How many entities of a type match the predicate.
    pub fn fetch_count(
        &self,
        entity: &str,
        predicate: Option<&FetchPredicate>,
    ) -> Result<usize, SwiftError> {
        Ok(self.fetch(entity, predicate)?.len())
    }

    /// Delete one entity by id. Returns false when unknown.
    pub fn delete(&mut self, id: u64) -> bool {
        let before = self.entities.len();
        self.entities.retain(|e| e.id != id);
        self.entities.len() != before
    }

    /// Record a save of the in-memory state. Returns how many
    /// entities the container holds.
    pub fn save(&mut self) -> usize {
        self.saves += 1;
        self.entities.len()
    }

    pub fn save_count(&self) -> u64 {
        self.saves
    }

    pub fn entity_count(&self) -> usize {
        self.entities.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn container() -> ModelContainer {
        let mut c = ModelContainer::new();
        assert!(c.register_schema("Item", &["name", "price", "in_stock"]));
        assert!(!c.register_schema("Item", &["name"]));
        c
    }

    fn item(name: &str, price: i64, in_stock: bool) -> HashMap<String, SwiftDataValue> {
        let mut fields = HashMap::new();
        fields.insert("name".to_string(), SwiftDataValue::Text(name.to_string()));
        fields.insert("price".to_string(), SwiftDataValue::Int(price));
        fields.insert("in_stock".to_string(), SwiftDataValue::Bool(in_stock));
        fields
    }

    #[test]
    fn insert_fetch_predicate_delete() {
        let mut c = container();
        let id1 = c.insert("Item", item("a", 10, true)).unwrap();
        let id2 = c.insert("Item", item("b", 42, false)).unwrap();
        let _ = c.insert("Item", item("c", 30, true)).unwrap();
        assert_eq!(c.entity_count(), 3);
        assert_eq!(c.save(), 3);
        assert_eq!(c.save_count(), 1);
        let cheap = c
            .fetch(
                "Item",
                Some(&FetchPredicate::FieldLessThan("price".to_string(), 21)),
            )
            .unwrap();
        assert_eq!(cheap.len(), 1);
        assert_eq!(cheap[0].id, id1);
        let pricey_or_named = c
            .fetch(
                "Item",
                Some(&FetchPredicate::Or(
                    Box::new(FetchPredicate::FieldGreaterThan("price".to_string(), 40)),
                    Box::new(FetchPredicate::FieldEquals(
                        "name".to_string(),
                        SwiftDataValue::Text("a".to_string()),
                    )),
                )),
            )
            .unwrap();
        assert_eq!(pricey_or_named.len(), 2);
        let not_in_stock = c
            .fetch(
                "Item",
                Some(&FetchPredicate::Not(Box::new(FetchPredicate::FieldEquals(
                    "in_stock".to_string(),
                    SwiftDataValue::Bool(true),
                )))),
            )
            .unwrap();
        assert_eq!(not_in_stock.len(), 1);
        assert_eq!(not_in_stock[0].id, id2);
        assert!(c.delete(id1));
        assert!(!c.delete(id1));
        assert_eq!(c.entity_count(), 2);
    }

    #[test]
    fn unknown_entity_and_field_are_errors() {
        let mut c = container();
        assert!(matches!(
            c.insert("Nope", HashMap::new()).unwrap_err(),
            SwiftError::UnknownEntity(_)
        ));
        assert!(matches!(
            c.fetch("Nope", None).unwrap_err(),
            SwiftError::UnknownEntity(_)
        ));
        let mut fields = HashMap::new();
        fields.insert("bogus".to_string(), SwiftDataValue::Int(1));
        assert!(matches!(
            c.insert("Item", fields).unwrap_err(),
            SwiftError::UnknownField { entity, field }
                if entity == "Item" && field == "bogus"
        ));
    }

    #[test]
    fn fetch_twenty_one_items() {
        let mut c = container();
        for i in 0..21 {
            c.insert("Item", item(&format!("item-{i}"), i, true))
                .unwrap();
        }
        assert_eq!(c.fetch("Item", None).unwrap().len(), 21);
        assert_eq!(
            c.fetch_count(
                "Item",
                Some(&FetchPredicate::FieldGreaterThan("price".to_string(), 10))
            )
            .unwrap(),
            10
        );
    }
}
