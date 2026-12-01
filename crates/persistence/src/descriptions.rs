//! CoreData model descriptions: `NSEntityDescription`,
//! `NSAttributeDescription`, `NSRelationshipDescription`.
//!
//! Milestone 45. These describe the model a
//! `ManagedObjectModel` holds: an entity description is built
//! from an `Entity` and names its attributes and relationships
//! with their types, optionality, and delete rules.
//! `NSEntityDescription::validate_in` checks the description
//! against the model: attribute names must be unique,
//! relationship destinations must be entities in the model, and
//! a named inverse must exist on the destination entity.

use crate::{
    Attribute, AttributeType, DeleteRule, Entity, ManagedObjectModel, PersistenceError, Relationship,
    Value,
};
use std::collections::HashSet;

/// One attribute on an entity, with its type, optionality, an
/// optional default, and whether it is indexed.
#[derive(Debug, Clone, PartialEq)]
pub struct NSAttributeDescription {
    pub name: String,
    pub attribute_type: AttributeType,
    pub optional: bool,
    pub default_value: Option<Value>,
    pub indexed: bool,
}

impl NSAttributeDescription {
    pub fn from_attribute(attribute: &Attribute) -> Self {
        Self {
            name: attribute.name.clone(),
            attribute_type: attribute.ty,
            optional: attribute.optional,
            default_value: None,
            indexed: false,
        }
    }

    pub fn with_default(mut self, value: Value) -> Self {
        self.default_value = Some(value);
        self
    }

    pub fn indexed(mut self) -> Self {
        self.indexed = true;
        self
    }
}

/// One relationship on an entity: its destination, cardinality,
/// inverse, delete rule, and count bounds. `max_count` of `None`
/// means unbounded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NSRelationshipDescription {
    pub name: String,
    pub destination_entity: String,
    pub to_many: bool,
    pub inverse: Option<String>,
    pub delete_rule: DeleteRule,
    pub min_count: usize,
    pub max_count: Option<usize>,
}

impl NSRelationshipDescription {
    pub fn from_relationship(relationship: &Relationship) -> Self {
        Self {
            name: relationship.name.clone(),
            destination_entity: relationship.target_entity.clone(),
            to_many: relationship.to_many,
            inverse: relationship.inverse.clone(),
            delete_rule: relationship.delete_rule,
            min_count: 0,
            max_count: None,
        }
    }

    /// Whether the relationship allows more than one target.
    pub fn is_to_many(&self) -> bool {
        self.to_many
    }
}

/// The description of one entity in the model.
#[derive(Debug, Clone)]
pub struct NSEntityDescription {
    pub name: String,
    pub managed_object_class_name: String,
    pub attributes: Vec<NSAttributeDescription>,
    pub relationships: Vec<NSRelationshipDescription>,
    pub is_abstract: bool,
    pub superentity: Option<String>,
}

impl NSEntityDescription {
    pub fn from_entity(entity: &Entity) -> Self {
        Self {
            name: entity.name.clone(),
            managed_object_class_name: entity.name.clone(),
            attributes: entity
                .attributes
                .iter()
                .map(NSAttributeDescription::from_attribute)
                .collect(),
            relationships: entity
                .relationships
                .iter()
                .map(NSRelationshipDescription::from_relationship)
                .collect(),
            is_abstract: false,
            superentity: None,
        }
    }

    pub fn attribute(&self, name: &str) -> Option<&NSAttributeDescription> {
        self.attributes.iter().find(|a| a.name == name)
    }

    pub fn relationship(&self, name: &str) -> Option<&NSRelationshipDescription> {
        self.relationships.iter().find(|r| r.name == name)
    }

    /// Validate this description against the model. Attribute
    /// names must be unique, every relationship destination must
    /// be an entity in the model, and a named inverse must be a
    /// relationship on the destination entity.
    pub fn validate_in(&self, model: &ManagedObjectModel) -> Result<(), PersistenceError> {
        let mut names = HashSet::new();
        for attribute in &self.attributes {
            if !names.insert(&attribute.name) {
                return Err(PersistenceError::InvalidModel(format!(
                    "entity {} has two attributes named {}",
                    self.name, attribute.name
                )));
            }
        }
        for relationship in &self.relationships {
            let destination = model.entity(&relationship.destination_entity).ok_or_else(|| {
                PersistenceError::UnknownEntity(relationship.destination_entity.clone())
            })?;
            if let Some(inverse) = &relationship.inverse {
                if destination.relationship(inverse).is_none() {
                    return Err(PersistenceError::InvalidModel(format!(
                        "entity {} has no relationship {inverse} to invert {}",
                        destination.name, relationship.name
                    )));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn author_book_model() -> ManagedObjectModel {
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
                            optional: true,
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

    #[test]
    fn descriptions_come_from_entities() {
        let model = author_book_model();
        let author = model.entity_description("Author").unwrap();
        assert_eq!(author.managed_object_class_name, "Author");
        assert_eq!(author.attribute("name").unwrap().attribute_type, AttributeType::String);
        assert!(!author.attribute("name").unwrap().optional);
        let books = author.relationship("books").unwrap();
        assert!(books.is_to_many());
        assert_eq!(books.destination_entity, "Book");
        assert_eq!(books.inverse.as_deref(), Some("author"));
        assert_eq!(books.delete_rule, DeleteRule::Cascade);
        author.validate_in(&model).unwrap();
        assert!(model.entity_description("Missing").is_none());
    }

    #[test]
    fn default_and_indexed_flags() {
        let attribute = NSAttributeDescription::from_attribute(&Attribute {
            name: "pages".to_string(),
            ty: AttributeType::Integer,
            optional: true,
        })
        .with_default(Value::Integer(0))
        .indexed();
        assert_eq!(attribute.default_value, Some(Value::Integer(0)));
        assert!(attribute.indexed);
    }

    #[test]
    fn validate_rejects_bad_destination_and_inverse() {
        let model = author_book_model();
        let mut bad_destination = NSEntityDescription::from_entity(
            model.entity("Author").unwrap(),
        );
        bad_destination.relationships[0].destination_entity = "Magazine".to_string();
        assert!(matches!(
            bad_destination.validate_in(&model),
            Err(PersistenceError::UnknownEntity(_))
        ));

        let mut bad_inverse =
            NSEntityDescription::from_entity(model.entity("Author").unwrap());
        bad_inverse.relationships[0].inverse = Some("editor".to_string());
        assert!(matches!(
            bad_inverse.validate_in(&model),
            Err(PersistenceError::InvalidModel(_))
        ));

        let mut duplicate = NSEntityDescription::from_entity(model.entity("Book").unwrap());
        duplicate.attributes.push(NSAttributeDescription::from_attribute(
            &Attribute {
                name: "title".to_string(),
                ty: AttributeType::String,
                optional: false,
            },
        ));
        assert!(matches!(
            duplicate.validate_in(&model),
            Err(PersistenceError::InvalidModel(_))
        ));
    }
}
