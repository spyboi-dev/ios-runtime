//! Persistence round 6 (Milestone 84): mapping-model
//! validation and whole-store migration over the
//! round 5 lightweight mapping (every new-model
//! attribute covered, renames and widenings checked
//! against both models, defaults type-checked, then
//! objects copied with relationship links remapped
//! through the old-to-new id map), and fetched-results
//! diff application: applying a round 4 diff to the
//! old sections reproduces the new sections, with
//! every stated position validated. Round 4 computed
//! move-aware diffs and round 5 inferred mappings and
//! migrated rows; this round validates the mapping
//! before any row moves and proves the diff by
//! applying it.

use std::collections::{HashMap, HashSet};

use crate::round4::{diff_fetched4, FetchedDiff4, ObjectChange4, SectionChange4};
use crate::round5::{AttributeMapping5, MappingModel5};
use crate::{
    AttributeType, FetchRequest, FetchedResultsSection, ManagedObjectContext,
    ManagedObjectModel, PersistenceError, Value,
};

// ---------------------------------------------------------------------
// Mapping-model validation
// ---------------------------------------------------------------------

/// One problem with a mapping model, named precisely
/// enough to fix it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MigrationIssue6 {
    /// An old entity has no mapping and is not listed
    /// as dropped.
    MissingEntityMapping(String),
    /// A mapping names an entity one of the models
    /// does not have.
    UnknownEntityMapping(String),
    /// An entity is both mapped and listed dropped, or
    /// both mapped and listed added.
    ConflictingEntityMapping(String),
    /// A new entity has no mapping and is not listed
    /// as added.
    MissingAddedEntity(String),
    /// A new-model attribute no mapping covers.
    MissingAttribute { entity: String, attribute: String },
    /// Two mappings cover the same new attribute.
    DuplicateAttributeMapping { entity: String, attribute: String },
    /// A mapping names an attribute the old model does
    /// not have.
    UnknownOldAttribute { entity: String, attribute: String },
    /// A mapping names an attribute the new model does
    /// not have.
    UnknownNewAttribute { entity: String, attribute: String },
    /// Carry or rename across different types, or a
    /// widening that is not Integer to Double.
    TypeMismatch {
        entity: String,
        attribute: String,
        detail: String,
    },
    /// An added required attribute with no default.
    AddWithoutDefault { entity: String, attribute: String },
    /// An added attribute whose default has the wrong
    /// type.
    AddDefaultTypeMismatch { entity: String, attribute: String },
    /// An old attribute neither mapped nor listed as
    /// dropped, or a dropped entry that is also mapped.
    DroppedAttributeMismatch { entity: String, attribute: String },
}

fn value_matches_type6(value: &Value, ty: AttributeType) -> bool {
    matches!(
        (value, ty),
        (Value::String(_), AttributeType::String)
            | (Value::Integer(_), AttributeType::Integer)
            | (Value::Double(_), AttributeType::Double)
            | (Value::Bool(_), AttributeType::Bool)
            | (Value::Date(_), AttributeType::Date)
    )
}

/// Validate a mapping model against both models.
/// Returns every issue found; an empty vec means the
/// mapping is safe to migrate with.
pub fn validate_mapping6(
    old: &ManagedObjectModel,
    new: &ManagedObjectModel,
    mapping: &MappingModel5,
) -> Vec<MigrationIssue6> {
    let mut issues = Vec::new();
    let mapped: HashSet<&str> = mapping.entities.iter().map(|e| e.entity.as_str()).collect();
    let dropped: HashSet<&str> = mapping.dropped_entities.iter().map(|s| s.as_str()).collect();
    let added: HashSet<&str> = mapping.added_entities.iter().map(|s| s.as_str()).collect();

    for entity in &old.entities {
        let is_mapped = mapped.contains(entity.name.as_str());
        let is_dropped = dropped.contains(entity.name.as_str());
        if is_mapped && is_dropped {
            issues.push(MigrationIssue6::ConflictingEntityMapping(entity.name.clone()));
        } else if !is_mapped && !is_dropped {
            issues.push(MigrationIssue6::MissingEntityMapping(entity.name.clone()));
        }
    }
    for entity in &new.entities {
        let is_mapped = mapped.contains(entity.name.as_str());
        let is_added = added.contains(entity.name.as_str());
        if is_mapped && is_added {
            issues.push(MigrationIssue6::ConflictingEntityMapping(entity.name.clone()));
        } else if !is_mapped && !is_added {
            issues.push(MigrationIssue6::MissingAddedEntity(entity.name.clone()));
        }
    }

    for entity_mapping in &mapping.entities {
        let name = &entity_mapping.entity;
        let (Some(old_entity), Some(new_entity)) = (old.entity(name), new.entity(name)) else {
            issues.push(MigrationIssue6::UnknownEntityMapping(name.clone()));
            continue;
        };
        let mut covered_new: HashMap<String, usize> = HashMap::new();
        let mut covered_old: HashSet<String> = HashSet::new();
        for attr_mapping in &entity_mapping.attributes {
            match attr_mapping {
                AttributeMapping5::Carry { name: attr } => {
                    *covered_new.entry(attr.clone()).or_insert(0) += 1;
                    covered_old.insert(attr.clone());
                    match (old_entity.attribute(attr), new_entity.attribute(attr)) {
                        (None, _) => issues.push(MigrationIssue6::UnknownOldAttribute {
                            entity: name.clone(),
                            attribute: attr.clone(),
                        }),
                        (_, None) => issues.push(MigrationIssue6::UnknownNewAttribute {
                            entity: name.clone(),
                            attribute: attr.clone(),
                        }),
                        (Some(o), Some(n)) if o.ty != n.ty => {
                            issues.push(MigrationIssue6::TypeMismatch {
                                entity: name.clone(),
                                attribute: attr.clone(),
                                detail: "carry across different types".to_string(),
                            })
                        }
                        _ => {}
                    }
                }
                AttributeMapping5::Rename { from, to } => {
                    *covered_new.entry(to.clone()).or_insert(0) += 1;
                    covered_old.insert(from.clone());
                    match (old_entity.attribute(from), new_entity.attribute(to)) {
                        (None, _) => issues.push(MigrationIssue6::UnknownOldAttribute {
                            entity: name.clone(),
                            attribute: from.clone(),
                        }),
                        (_, None) => issues.push(MigrationIssue6::UnknownNewAttribute {
                            entity: name.clone(),
                            attribute: to.clone(),
                        }),
                        (Some(o), Some(n)) if o.ty != n.ty => {
                            issues.push(MigrationIssue6::TypeMismatch {
                                entity: name.clone(),
                                attribute: to.clone(),
                                detail: "rename across different types".to_string(),
                            })
                        }
                        _ => {}
                    }
                }
                AttributeMapping5::Add {
                    name: attr,
                    default,
                } => {
                    *covered_new.entry(attr.clone()).or_insert(0) += 1;
                    match new_entity.attribute(attr) {
                        None => issues.push(MigrationIssue6::UnknownNewAttribute {
                            entity: name.clone(),
                            attribute: attr.clone(),
                        }),
                        Some(new_attr) => {
                            if old_entity.attribute(attr).is_some() {
                                issues.push(MigrationIssue6::TypeMismatch {
                                    entity: name.clone(),
                                    attribute: attr.clone(),
                                    detail: "add mapping for an existing attribute".to_string(),
                                });
                            }
                            match default {
                                None if !new_attr.optional => {
                                    issues.push(MigrationIssue6::AddWithoutDefault {
                                        entity: name.clone(),
                                        attribute: attr.clone(),
                                    })
                                }
                                Some(value) if !value_matches_type6(value, new_attr.ty) => {
                                    issues.push(MigrationIssue6::AddDefaultTypeMismatch {
                                        entity: name.clone(),
                                        attribute: attr.clone(),
                                    })
                                }
                                _ => {}
                            }
                        }
                    }
                }
                AttributeMapping5::WidenToDouble { name: attr } => {
                    *covered_new.entry(attr.clone()).or_insert(0) += 1;
                    covered_old.insert(attr.clone());
                    match (old_entity.attribute(attr), new_entity.attribute(attr)) {
                        (None, _) => issues.push(MigrationIssue6::UnknownOldAttribute {
                            entity: name.clone(),
                            attribute: attr.clone(),
                        }),
                        (_, None) => issues.push(MigrationIssue6::UnknownNewAttribute {
                            entity: name.clone(),
                            attribute: attr.clone(),
                        }),
                        (Some(o), Some(n))
                            if o.ty != AttributeType::Integer
                                || n.ty != AttributeType::Double =>
                        {
                            issues.push(MigrationIssue6::TypeMismatch {
                                entity: name.clone(),
                                attribute: attr.clone(),
                                detail: "widening is not Integer to Double".to_string(),
                            })
                        }
                        _ => {}
                    }
                }
            }
        }
        for (attr, count) in &covered_new {
            if *count > 1 {
                issues.push(MigrationIssue6::DuplicateAttributeMapping {
                    entity: name.clone(),
                    attribute: attr.clone(),
                });
            }
        }
        for attr in &new_entity.attributes {
            if !covered_new.contains_key(&attr.name) {
                issues.push(MigrationIssue6::MissingAttribute {
                    entity: name.clone(),
                    attribute: attr.name.clone(),
                });
            }
        }
        let dropped_attrs: HashSet<&str> =
            entity_mapping.dropped.iter().map(|s| s.as_str()).collect();
        for attr in &old_entity.attributes {
            let is_covered = covered_old.contains(&attr.name);
            let is_dropped = dropped_attrs.contains(attr.name.as_str());
            if is_covered == is_dropped {
                issues.push(MigrationIssue6::DroppedAttributeMismatch {
                    entity: name.clone(),
                    attribute: attr.name.clone(),
                });
            }
        }
        for attr in &entity_mapping.dropped {
            if old_entity.attribute(attr).is_none() {
                issues.push(MigrationIssue6::UnknownOldAttribute {
                    entity: name.clone(),
                    attribute: attr.clone(),
                });
            }
        }
    }
    issues
}

// ---------------------------------------------------------------------
// Whole-store migration
// ---------------------------------------------------------------------

/// What a store migration did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MigrationReport6 {
    pub objects_migrated: u64,
    pub objects_dropped: u64,
    pub links_remapped: u64,
    pub links_dropped: u64,
}

/// Migrate every object in `old` into a new context
/// under `new_model`, following `mapping`. The mapping
/// is validated first; any issue refuses the migration
/// before a row moves. Objects copy in two passes:
/// values first (carry, rename, widen, add defaults),
/// then relationship links remapped through the
/// old-to-new id map. Links to dropped entities or
/// missing objects are dropped and counted.
pub fn migrate_store6(
    old: &ManagedObjectContext,
    new_model: ManagedObjectModel,
    mapping: &MappingModel5,
) -> Result<(ManagedObjectContext, MigrationReport6), PersistenceError> {
    let issues = validate_mapping6(old.model(), &new_model, mapping);
    if let Some(first) = issues.first() {
        return Err(PersistenceError::InvalidModel(format!(
            "mapping model has {} issue(s); first: {first:?}",
            issues.len()
        )));
    }
    let mut report = MigrationReport6::default();
    let mut new_ctx = ManagedObjectContext::new(new_model.clone());
    let mut id_map: HashMap<(String, u64), u64> = HashMap::new();

    // Pass 1: values.
    for entity_mapping in &mapping.entities {
        let request = FetchRequest {
            entity: entity_mapping.entity.clone(),
            predicate: None,
            filter: None,
            limit: None,
        };
        let objects = old.fetch(&request)?;
        for object in objects {
            let mut values: HashMap<String, Value> = HashMap::new();
            for attr_mapping in &entity_mapping.attributes {
                match attr_mapping {
                    AttributeMapping5::Carry { name } => {
                        if let Some(value) = object.get(name) {
                            values.insert(name.clone(), value.clone());
                        }
                    }
                    AttributeMapping5::Rename { from, to } => {
                        if let Some(value) = object.get(from) {
                            values.insert(to.clone(), value.clone());
                        }
                    }
                    AttributeMapping5::Add { name, default } => {
                        if let Some(value) = default {
                            values.insert(name.clone(), value.clone());
                        }
                    }
                    AttributeMapping5::WidenToDouble { name } => {
                        if let Some(Value::Integer(i)) = object.get(name) {
                            values.insert(name.clone(), Value::Double(*i as f64));
                        }
                    }
                }
            }
            let new_id = new_ctx.insert(&entity_mapping.entity, values)?;
            id_map.insert((entity_mapping.entity.clone(), object.id), new_id);
            report.objects_migrated += 1;
        }
    }
    for dropped_entity in &mapping.dropped_entities {
        let request = FetchRequest {
            entity: dropped_entity.clone(),
            predicate: None,
            filter: None,
            limit: None,
        };
        report.objects_dropped += old.fetch(&request)?.len() as u64;
    }

    // Pass 2: links, remapped through the id map.
    for entity_mapping in &mapping.entities {
        let Some(new_entity) = new_model.entity(&entity_mapping.entity) else {
            continue;
        };
        let request = FetchRequest {
            entity: entity_mapping.entity.clone(),
            predicate: None,
            filter: None,
            limit: None,
        };
        let objects = old.fetch(&request)?;
        for object in objects {
            let Some(&new_id) = id_map.get(&(entity_mapping.entity.clone(), object.id)) else {
                continue;
            };
            for relationship in &new_entity.relationships {
                let Some(link) = object.link(&relationship.name) else {
                    continue;
                };
                let target_entity = &relationship.target_entity;
                match link {
                    Value::Reference(target) => {
                        match id_map.get(&(target_entity.clone(), *target)) {
                            Some(&mapped) => {
                                new_ctx.link(
                                    &entity_mapping.entity,
                                    new_id,
                                    &relationship.name,
                                    Value::Reference(mapped),
                                )?;
                                report.links_remapped += 1;
                            }
                            None => report.links_dropped += 1,
                        }
                    }
                    Value::References(targets) => {
                        let mut mapped = Vec::new();
                        for target in targets {
                            match id_map.get(&(target_entity.clone(), *target)) {
                                Some(&m) => mapped.push(m),
                                None => report.links_dropped += 1,
                            }
                        }
                        if !mapped.is_empty() {
                            report.links_remapped += mapped.len() as u64;
                            new_ctx.link(
                                &entity_mapping.entity,
                                new_id,
                                &relationship.name,
                                Value::References(mapped),
                            )?;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    Ok((new_ctx, report))
}

// ---------------------------------------------------------------------
// Fetched-results diff application
// ---------------------------------------------------------------------

fn diff_err(message: impl Into<String>) -> PersistenceError {
    PersistenceError::InvalidModel(format!("fetched diff: {}", message.into()))
}

/// Apply a round 4 fetched-results diff to the old
/// sections, producing the new sections. Every stated
/// position is validated against the old layout:
/// deletes and move sources must sit where the diff
/// says, section operations must name the sections
/// they touch, and inserts must land in range. A diff
/// that does not describe the old sections is refused
/// rather than half-applied.
pub fn apply_diff6(
    old_sections: &[FetchedResultsSection],
    diff: &FetchedDiff4,
) -> Result<Vec<FetchedResultsSection>, PersistenceError> {
    // Validate object deletes and move sources against
    // the old layout, and collect the ids they remove.
    let mut removed: HashSet<u64> = HashSet::new();
    let mut moves: Vec<(u64, usize, usize)> = Vec::new();
    let position_of = |id: u64| -> Option<(usize, usize)> {
        for (section, s) in old_sections.iter().enumerate() {
            if let Some(row) = s.object_ids.iter().position(|o| *o == id) {
                return Some((section, row));
            }
        }
        None
    };
    for change in &diff.objects {
        match change {
            ObjectChange4::Delete { id, section, row } => {
                if position_of(*id) != Some((*section, *row)) {
                    return Err(diff_err(format!(
                        "delete of {id} states ({section},{row}) but it sits elsewhere"
                    )));
                }
                removed.insert(*id);
            }
            ObjectChange4::Move {
                id,
                from_section,
                from_row,
                to_section,
                to_row,
                ..
            } => {
                if position_of(*id) != Some((*from_section, *from_row)) {
                    return Err(diff_err(format!(
                        "move of {id} states ({from_section},{from_row}) but it sits elsewhere"
                    )));
                }
                removed.insert(*id);
                moves.push((*id, *to_section, *to_row));
            }
            _ => {}
        }
    }

    // Section structure. Move and insert indices in a
    // round 4 diff are absolute positions in the old
    // and new snapshots, so the new section order is
    // rebuilt declaratively: inserts and moved sections
    // take their stated final indices, unmoved
    // survivors fill the remaining slots in old order.
    // Survivors travel with their section by name.
    let survivors: Vec<FetchedResultsSection> = old_sections
        .iter()
        .map(|s| FetchedResultsSection {
            name: s.name.clone(),
            object_ids: s
                .object_ids
                .iter()
                .copied()
                .filter(|id| !removed.contains(id))
                .collect(),
        })
        .collect();
    let old_index_of = |name: &str| old_sections.iter().position(|s| s.name == name);
    let mut deleted_names: HashSet<String> = HashSet::new();
    for change in &diff.sections {
        if let SectionChange4::Delete { name, index } = change {
            let section = old_sections
                .get(*index)
                .ok_or_else(|| diff_err(format!("section delete index {index} out of range")))?;
            if section.name != *name {
                return Err(diff_err(format!(
                    "section delete names {name} at {index} but {} sits there",
                    section.name
                )));
            }
            let surviving = survivors
                .iter()
                .find(|s| s.name == *name)
                .map_or(0, |s| s.object_ids.len());
            if surviving > 0 {
                return Err(diff_err(format!(
                    "section {name} deleted with surviving objects"
                )));
            }
            deleted_names.insert(name.clone());
        }
    }
    let surviving_sections: Vec<FetchedResultsSection> = survivors
        .into_iter()
        .filter(|s| !deleted_names.contains(&s.name))
        .collect();
    let insert_count = diff
        .sections
        .iter()
        .filter(|c| matches!(c, SectionChange4::Insert { .. }))
        .count();
    let total = surviving_sections.len() + insert_count;
    let mut slots: Vec<Option<FetchedResultsSection>> = (0..total).map(|_| None).collect();
    let mut moved_names: HashSet<String> = HashSet::new();
    for change in &diff.sections {
        match change {
            SectionChange4::Insert { name, index } => {
                if old_index_of(name).is_some() && !deleted_names.contains(name) {
                    return Err(diff_err(format!("section insert of surviving {name}")));
                }
                let slot = slots
                    .get_mut(*index)
                    .ok_or_else(|| diff_err(format!("section insert index {index} out of range")))?;
                if slot.is_some() {
                    return Err(diff_err(format!("section index {index} claimed twice")));
                }
                *slot = Some(FetchedResultsSection {
                    name: name.clone(),
                    object_ids: Vec::new(),
                });
            }
            SectionChange4::Move { name, from, to } => {
                if old_index_of(name) != Some(*from) {
                    return Err(diff_err(format!(
                        "section move names {name} from {from} but it sits elsewhere"
                    )));
                }
                let section = surviving_sections
                    .iter()
                    .find(|s| s.name == *name)
                    .ok_or_else(|| diff_err(format!("section move of deleted {name}")))?
                    .clone();
                let slot = slots
                    .get_mut(*to)
                    .ok_or_else(|| diff_err(format!("section move to {to} out of range")))?;
                if slot.is_some() {
                    return Err(diff_err(format!("section index {to} claimed twice")));
                }
                *slot = Some(section);
                moved_names.insert(name.clone());
            }
            SectionChange4::Delete { .. } => {}
        }
    }
    let mut unmoved = surviving_sections
        .into_iter()
        .filter(|s| !moved_names.contains(&s.name));
    let mut sections: Vec<FetchedResultsSection> = Vec::with_capacity(total);
    for slot in slots {
        match slot {
            Some(section) => sections.push(section),
            None => sections.push(
                unmoved
                    .next()
                    .ok_or_else(|| diff_err("section slots outnumber survivors"))?,
            ),
        }
    }
    if unmoved.next().is_some() {
        return Err(diff_err("survivors outnumber section slots"));
    }

    // Place moved and inserted objects together in
    // ascending (section, row) order: their rows are
    // absolute in the new layout, and survivors keep
    // their relative order, so each placement lands
    // exactly where the new layout puts it.
    let mut placements: Vec<(u64, usize, usize, bool)> =
        moves.into_iter().map(|(id, s, r)| (id, s, r, true)).collect();
    for change in &diff.objects {
        if let ObjectChange4::Insert { id, section, row } = change {
            if position_of(*id).is_some() && !removed.contains(id) {
                return Err(diff_err(format!("insert of {id} which already exists")));
            }
            placements.push((*id, *section, *row, false));
        }
    }
    placements.sort_by_key(|(_, section, row, _)| (*section, *row));
    for (id, section, row, _is_move) in placements {
        let target = sections
            .get_mut(section)
            .ok_or_else(|| diff_err(format!("placement section {section} out of range")))?;
        if row > target.object_ids.len() {
            return Err(diff_err(format!(
                "placement row {row} out of range in section {section}"
            )));
        }
        target.object_ids.insert(row, id);
    }

    // Updates must name surviving objects.
    for change in &diff.objects {
        if let ObjectChange4::Update { id, section, row } = change {
            let found = sections
                .get(*section)
                .and_then(|s| s.object_ids.get(*row))
                .copied();
            if found != Some(*id) {
                return Err(diff_err(format!(
                    "update of {id} states ({section},{row}) but it sits elsewhere"
                )));
            }
        }
    }
    Ok(sections)
}

/// The round-trip proof as a function: the diff
/// between two snapshots, applied to the old snapshot,
/// reproduces the new one. Returns the diff on
/// success.
pub fn diff_round_trip6(
    old_sections: &[FetchedResultsSection],
    new_sections: &[FetchedResultsSection],
    old_values: &HashMap<u64, HashMap<String, Value>>,
    new_values: &HashMap<u64, HashMap<String, Value>>,
) -> Result<FetchedDiff4, PersistenceError> {
    let diff = diff_fetched4(old_sections, new_sections, old_values, new_values);
    let applied = apply_diff6(old_sections, &diff)?;
    let same = applied.len() == new_sections.len()
        && applied
            .iter()
            .zip(new_sections.iter())
            .all(|(a, b)| a.name == b.name && a.object_ids == b.object_ids);
    if !same {
        return Err(diff_err("applied diff does not reproduce the new sections"));
    }
    Ok(diff)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::round5::{infer_mapping5, EntityMapping5};
    use crate::{Attribute, DeleteRule, Entity, Relationship};

    fn attr(name: &str, ty: AttributeType, optional: bool) -> Attribute {
        Attribute {
            name: name.to_string(),
            ty,
            optional,
        }
    }

    fn old_model() -> ManagedObjectModel {
        ManagedObjectModel {
            entities: vec![
                Entity {
                    name: "Author".to_string(),
                    attributes: vec![attr("name", AttributeType::String, false)],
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
                        attr("title", AttributeType::String, false),
                        attr("pages", AttributeType::Integer, false),
                        attr("isbn", AttributeType::String, true),
                    ],
                    relationships: vec![Relationship {
                        name: "author".to_string(),
                        target_entity: "Author".to_string(),
                        to_many: false,
                        inverse: Some("books".to_string()),
                        delete_rule: DeleteRule::Nullify,
                    }],
                },
                Entity {
                    name: "Legacy".to_string(),
                    attributes: vec![attr("blob", AttributeType::String, true)],
                    relationships: vec![],
                },
            ],
        }
    }

    fn new_model() -> ManagedObjectModel {
        ManagedObjectModel {
            entities: vec![
                Entity {
                    name: "Author".to_string(),
                    attributes: vec![
                        attr("name", AttributeType::String, false),
                        attr("bio", AttributeType::String, true),
                    ],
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
                        attr("headline", AttributeType::String, false),
                        attr("pages", AttributeType::Double, false),
                        attr("rating", AttributeType::Integer, false),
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

    fn inferred_mapping() -> MappingModel5 {
        let defaults: HashMap<(String, String), Value> = HashMap::from([(
            ("Book".to_string(), "rating".to_string()),
            Value::Integer(0),
        )]);
        infer_mapping5(
            &old_model(),
            &new_model(),
            &[("Book", "title", "headline")],
            &defaults,
        )
        .unwrap()
    }

    #[test]
    fn inferred_mapping_validates_clean() {
        let mapping = inferred_mapping();
        assert_eq!(mapping.dropped_entities, vec!["Legacy".to_string()]);
        let issues = validate_mapping6(&old_model(), &new_model(), &mapping);
        assert!(issues.is_empty(), "{issues:?}");
    }

    #[test]
    fn validation_names_every_issue() {
        let mut mapping = inferred_mapping();
        // Break it several ways at once.
        mapping.dropped_entities.clear();
        let book = mapping
            .entities
            .iter_mut()
            .find(|e| e.entity == "Book")
            .unwrap();
        book.attributes.retain(|a| !matches!(a, AttributeMapping5::Add { .. }));
        book.attributes.push(AttributeMapping5::Carry {
            name: "headline".to_string(),
        });
        let issues = validate_mapping6(&old_model(), &new_model(), &mapping);
        assert!(issues.contains(&MigrationIssue6::MissingEntityMapping(
            "Legacy".to_string()
        )));
        assert!(issues.contains(&MigrationIssue6::MissingAttribute {
            entity: "Book".to_string(),
            attribute: "rating".to_string(),
        }));
        assert!(issues.contains(&MigrationIssue6::DuplicateAttributeMapping {
            entity: "Book".to_string(),
            attribute: "headline".to_string(),
        }));
        assert!(issues.contains(&MigrationIssue6::UnknownOldAttribute {
            entity: "Book".to_string(),
            attribute: "headline".to_string(),
        }));

        // A required add without a default, and a bad
        // widening, are named too.
        let bad = MappingModel5 {
            entities: vec![EntityMapping5 {
                entity: "Book".to_string(),
                attributes: vec![
                    AttributeMapping5::Rename {
                        from: "title".to_string(),
                        to: "headline".to_string(),
                    },
                    AttributeMapping5::Carry {
                        name: "pages".to_string(),
                    },
                    AttributeMapping5::Add {
                        name: "rating".to_string(),
                        default: None,
                    },
                ],
                dropped: vec!["isbn".to_string()],
            }],
            dropped_entities: vec!["Author".to_string(), "Legacy".to_string()],
            added_entities: vec!["Author".to_string()],
        };
        let issues = validate_mapping6(&old_model(), &new_model(), &bad);
        assert!(issues.contains(&MigrationIssue6::AddWithoutDefault {
            entity: "Book".to_string(),
            attribute: "rating".to_string(),
        }));
        assert!(issues.iter().any(|i| matches!(
            i,
            MigrationIssue6::TypeMismatch { attribute, .. } if attribute == "pages"
        )));
    }

    #[test]
    fn store_migration_moves_objects_and_links() {
        let mut old = ManagedObjectContext::new(old_model());
        let author = old
            .insert(
                "Author",
                HashMap::from([("name".to_string(), Value::String("Ada".to_string()))]),
            )
            .unwrap();
        let book1 = old
            .insert(
                "Book",
                HashMap::from([
                    ("title".to_string(), Value::String("Notes".to_string())),
                    ("pages".to_string(), Value::Integer(120)),
                ]),
            )
            .unwrap();
        let book2 = old
            .insert(
                "Book",
                HashMap::from([
                    ("title".to_string(), Value::String("Sketches".to_string())),
                    ("pages".to_string(), Value::Integer(40)),
                    ("isbn".to_string(), Value::String("978".to_string())),
                ]),
            )
            .unwrap();
        old.link("Author", author, "books", Value::References(vec![book1, book2]))
            .unwrap();
        old.insert(
            "Legacy",
            HashMap::from([("blob".to_string(), Value::String("old".to_string()))]),
        )
        .unwrap();

        let (new_ctx, report) = migrate_store6(&old, new_model(), &inferred_mapping()).unwrap();
        assert_eq!(report.objects_migrated, 3);
        assert_eq!(report.objects_dropped, 1);
        assert_eq!(
            report.links_remapped, 4,
            "the books link (2 targets) and each book's author link"
        );
        let books = new_ctx
            .fetch(&FetchRequest {
                entity: "Book".to_string(),
                predicate: None,
                filter: None,
                limit: None,
            })
            .unwrap();
        assert_eq!(books.len(), 2);
        let notes = books
            .iter()
            .find(|b| b.get("headline") == Some(&Value::String("Notes".to_string())))
            .unwrap();
        assert_eq!(notes.get("pages"), Some(&Value::Double(120.0)), "widened");
        assert_eq!(notes.get("rating"), Some(&Value::Integer(0)), "default applied");
        assert!(notes.get("isbn").is_none(), "dropped attribute gone");
        let authors = new_ctx
            .fetch(&FetchRequest {
                entity: "Author".to_string(),
                predicate: None,
                filter: None,
                limit: None,
            })
            .unwrap();
        assert_eq!(authors.len(), 1);
        match authors[0].link("books") {
            Some(Value::References(ids)) => assert_eq!(ids.len(), 2),
            other => panic!("expected remapped books link, got {other:?}"),
        }
        // The inverse link was maintained by link().
        match notes.link("author") {
            Some(Value::Reference(id)) => assert_eq!(*id, authors[0].id),
            other => panic!("expected inverse author link, got {other:?}"),
        }
    }

    #[test]
    fn migration_refuses_an_invalid_mapping() {
        let old = ManagedObjectContext::new(old_model());
        let mut mapping = inferred_mapping();
        mapping.dropped_entities.clear();
        let err = match migrate_store6(&old, new_model(), &mapping) {
            Ok(_) => panic!("invalid mapping migrated"),
            Err(e) => e,
        };
        assert!(matches!(err, PersistenceError::InvalidModel(_)));
    }

    fn section(name: &str, ids: &[u64]) -> FetchedResultsSection {
        FetchedResultsSection {
            name: name.to_string(),
            object_ids: ids.to_vec(),
        }
    }

    fn values(pairs: &[(u64, &str)]) -> HashMap<u64, HashMap<String, Value>> {
        pairs
            .iter()
            .map(|(id, v)| {
                (
                    *id,
                    HashMap::from([("v".to_string(), Value::String(v.to_string()))]),
                )
            })
            .collect()
    }

    #[test]
    fn diff_application_round_trips() {
        let old_sections = vec![section("A", &[1, 2, 3]), section("B", &[4, 5])];
        let new_sections = vec![
            section("B", &[5, 4, 6]),
            section("A", &[2, 7]),
            section("C", &[8]),
        ];
        let old_values = values(&[(1, "a"), (2, "b"), (3, "c"), (4, "d"), (5, "e")]);
        let new_values = values(&[(2, "b2"), (4, "d"), (5, "e"), (6, "f"), (7, "g"), (8, "h")]);
        let diff = diff_round_trip6(&old_sections, &new_sections, &old_values, &new_values)
            .unwrap();
        assert!(diff.inserts() >= 3);
        assert!(diff.deletes() >= 2);
        assert!(diff.updates() >= 1);

        // Identity diff is empty and applies cleanly.
        let same = diff_round_trip6(&old_sections, &old_sections, &old_values, &old_values)
            .unwrap();
        assert!(same.is_empty());

        // A generated sweep: move one object across
        // sections and delete another, for every pair.
        let base = vec![section("A", &[1, 2, 3]), section("B", &[4, 5, 6])];
        let base_values = values(&[(1, "a"), (2, "b"), (3, "c"), (4, "d"), (5, "e"), (6, "f")]);
        for moved in 1..=6u64 {
            for deleted in 1..=6u64 {
                if moved == deleted {
                    continue;
                }
                let mut next = base.clone();
                for s in &mut next {
                    s.object_ids.retain(|id| *id != moved && *id != deleted);
                }
                next[1].object_ids.insert(0, moved);
                diff_round_trip6(&base, &next, &base_values, &base_values).unwrap();
            }
        }
    }

    #[test]
    fn diff_application_refuses_wrong_positions() {
        let old_sections = vec![section("A", &[1, 2]), section("B", &[3])];
        let bad = FetchedDiff4 {
            objects: vec![ObjectChange4::Delete {
                id: 2,
                section: 0,
                row: 0,
            }],
            sections: vec![],
        };
        assert!(apply_diff6(&old_sections, &bad).is_err());
        let bad_section = FetchedDiff4 {
            objects: vec![],
            sections: vec![SectionChange4::Delete {
                name: "B".to_string(),
                index: 0,
            }],
        };
        assert!(apply_diff6(&old_sections, &bad_section).is_err());
        let good = FetchedDiff4 {
            objects: vec![ObjectChange4::Delete {
                id: 3,
                section: 1,
                row: 0,
            }],
            sections: vec![SectionChange4::Delete {
                name: "B".to_string(),
                index: 1,
            }],
        };
        let applied = apply_diff6(&old_sections, &good).unwrap();
        assert_eq!(applied.len(), 1);
        assert_eq!(applied[0].name, "A");
        assert_eq!(applied[0].object_ids, vec![1, 2]);
    }
}
