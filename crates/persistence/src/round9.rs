//! Persistence round 9 (Milestone 96): batch delete
//! and batch update (NSBatchDeleteRequest and
//! NSBatchUpdateRequest: predicate-selected bulk
//! mutation at the store level, with delete-rule
//! enforcement across the whole batch and atomic
//! refusal when a Deny relationship blocks), and
//! fetched-results diffing (NSFetchedResultsController:
//! sectioned snapshots diffed into section inserts
//! and deletes plus object inserts, deletes, updates,
//! and moves with index paths). Round 8 resolved
//! conflicts one object at a time; this round mutates
//! sets at once and proves the set stays consistent.
//! Moves are detected with a longest-increasing-
//! subsequence pass over the common objects, so
//! shifts caused by inserts and deletes do not read
//! as moves.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::{DeleteRule, ManagedObject, ManagedObjectModel, PersistenceError, Value};

// ---------------------------------------------------------------------
// Batch store operations
// ---------------------------------------------------------------------

/// A predicate over stored objects: entity plus
/// attribute comparisons, all of which must hold.
#[derive(Debug, Clone, PartialEq)]
pub enum Predicate9 {
    Entity(String),
    Eq(String, Value),
    Gt(String, f64),
    Lt(String, f64),
    And(Vec<Predicate9>),
    Or(Vec<Predicate9>),
    Not(Box<Predicate9>),
}

fn value_as_f64(value: &Value) -> Option<f64> {
    match value {
        Value::Integer(i) => Some(*i as f64),
        Value::Double(d) => Some(*d),
        Value::Date(d) => Some(*d),
        _ => None,
    }
}

/// Whether an object matches a predicate. Comparisons
/// against a missing attribute never match (except
/// under `Not`).
pub fn matches9(predicate: &Predicate9, object: &ManagedObject) -> bool {
    match predicate {
        Predicate9::Entity(name) => object.entity == *name,
        Predicate9::Eq(attribute, value) => object.values.get(attribute) == Some(value),
        Predicate9::Gt(attribute, bound) => object
            .values
            .get(attribute)
            .and_then(value_as_f64)
            .is_some_and(|v| v > *bound),
        Predicate9::Lt(attribute, bound) => object
            .values
            .get(attribute)
            .and_then(value_as_f64)
            .is_some_and(|v| v < *bound),
        Predicate9::And(parts) => parts.iter().all(|p| matches9(p, object)),
        Predicate9::Or(parts) => parts.iter().any(|p| matches9(p, object)),
        Predicate9::Not(inner) => !matches9(inner, object),
    }
}

/// What a batch delete returns, mirroring
/// NSBatchDeleteResultType.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchResultType9 {
    CountOnly,
    ObjectIds,
    DeletedObjects,
}

/// The outcome of a batch delete.
#[derive(Debug, Clone)]
pub struct BatchDeleteReport9 {
    /// Objects the predicate selected.
    pub matched: usize,
    /// Objects deleted, including cascade expansions.
    pub deleted: usize,
    /// Deleted ids (empty under CountOnly).
    pub deleted_ids: Vec<u64>,
    /// The deleted objects (only under DeletedObjects).
    pub deleted_objects: Vec<ManagedObject>,
    /// Links nullified on surviving objects.
    pub nullified: usize,
    /// Links left dangling by NoAction rules.
    pub dangling: usize,
}

/// A Deny relationship that blocks a batch delete:
/// `object` points at a deletion candidate through
/// `relationship`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteBlocker9 {
    pub object: u64,
    pub relationship: String,
    pub target: u64,
}

fn linked_ids(value: &Value) -> Vec<u64> {
    match value {
        Value::Reference(id) => vec![*id],
        Value::References(ids) => ids.clone(),
        _ => Vec::new(),
    }
}

/// Batch-delete every object matching `predicate`
/// from `store`. The deletion set expands through
/// Cascade relationships (objects pointing at a
/// candidate through a Cascade relationship join the
/// set, transitively). A Deny relationship from a
/// surviving object into the set refuses the whole
/// batch atomically: nothing deletes and every
/// blocker is named. Nullify clears links from
/// survivors into the set; NoAction leaves them and
/// counts them dangling.
pub fn batch_delete9(
    model: &ManagedObjectModel,
    store: &mut BTreeMap<u64, ManagedObject>,
    predicate: &Predicate9,
    result_type: BatchResultType9,
) -> Result<BatchDeleteReport9, Vec<DeleteBlocker9>> {
    let matched: Vec<u64> = store
        .values()
        .filter(|o| matches9(predicate, o))
        .map(|o| o.id)
        .collect();
    let mut deletion: HashSet<u64> = matched.iter().copied().collect();
    // Cascade expansion to a fixed point.
    loop {
        let mut grew = false;
        for object in store.values() {
            if deletion.contains(&object.id) {
                continue;
            }
            let Some(entity) = model.entity(&object.entity) else {
                continue;
            };
            for relationship in &entity.relationships {
                if relationship.delete_rule != DeleteRule::Cascade {
                    continue;
                }
                if let Some(link) = object.links.get(&relationship.name) {
                    if linked_ids(link).iter().any(|id| deletion.contains(id)) {
                        deletion.insert(object.id);
                        grew = true;
                        break;
                    }
                }
            }
        }
        if !grew {
            break;
        }
    }
    // Deny check over survivors.
    let mut blockers = Vec::new();
    for object in store.values() {
        if deletion.contains(&object.id) {
            continue;
        }
        let Some(entity) = model.entity(&object.entity) else {
            continue;
        };
        for relationship in &entity.relationships {
            if relationship.delete_rule != DeleteRule::Deny {
                continue;
            }
            if let Some(link) = object.links.get(&relationship.name) {
                for target in linked_ids(link) {
                    if deletion.contains(&target) {
                        blockers.push(DeleteBlocker9 {
                            object: object.id,
                            relationship: relationship.name.clone(),
                            target,
                        });
                    }
                }
            }
        }
    }
    if !blockers.is_empty() {
        return Err(blockers);
    }
    // Nullify / count dangling on survivors.
    let mut nullified = 0usize;
    let mut dangling = 0usize;
    for object in store.values_mut() {
        if deletion.contains(&object.id) {
            continue;
        }
        let Some(entity) = model.entity(&object.entity).cloned() else {
            continue;
        };
        for relationship in &entity.relationships {
            let Some(link) = object.links.get(&relationship.name).cloned() else {
                continue;
            };
            let ids = linked_ids(&link);
            let kept: Vec<u64> = ids
                .iter()
                .copied()
                .filter(|id| !deletion.contains(id))
                .collect();
            if kept.len() == ids.len() {
                continue;
            }
            match relationship.delete_rule {
                DeleteRule::Nullify => {
                    nullified += ids.len() - kept.len();
                    if relationship.to_many {
                        object
                            .links
                            .insert(relationship.name.clone(), Value::References(kept));
                    } else {
                        object.links.remove(&relationship.name);
                    }
                }
                DeleteRule::NoAction => {
                    dangling += ids.len() - kept.len();
                }
                _ => {}
            }
        }
    }
    let mut deleted_ids: Vec<u64> = deletion.iter().copied().collect();
    deleted_ids.sort_unstable();
    let mut deleted_objects = Vec::new();
    for id in &deleted_ids {
        if let Some(object) = store.remove(id) {
            if result_type == BatchResultType9::DeletedObjects {
                deleted_objects.push(object);
            }
        }
    }
    Ok(BatchDeleteReport9 {
        matched: matched.len(),
        deleted: deleted_ids.len(),
        deleted_ids: if result_type == BatchResultType9::CountOnly {
            Vec::new()
        } else {
            deleted_ids
        },
        deleted_objects,
        nullified,
        dangling,
    })
}

/// The outcome of a batch update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchUpdateReport9 {
    pub matched: usize,
    pub updated_ids: Vec<u64>,
    /// Objects skipped because the update would set a
    /// non-optional attribute to nothing (removing it)
    /// or a value of the wrong type; named by id.
    pub refused: Vec<u64>,
}

/// Batch-update every object matching `predicate`:
/// set each `(attribute, value)` pair, where `None`
/// removes the attribute. An object is refused whole
/// when any pair names an unknown attribute, a value
/// of the wrong type, or removes a non-optional
/// attribute; refused objects keep their values and
/// are named in the report. Objects of an entity the
/// model does not know are refused too.
pub fn batch_update9(
    model: &ManagedObjectModel,
    store: &mut BTreeMap<u64, ManagedObject>,
    predicate: &Predicate9,
    updates: &[(String, Option<Value>)],
) -> BatchUpdateReport9 {
    let mut report = BatchUpdateReport9 {
        matched: 0,
        updated_ids: Vec::new(),
        refused: Vec::new(),
    };
    for object in store.values_mut() {
        if !matches9(predicate, object) {
            continue;
        }
        report.matched += 1;
        let Some(entity) = model.entity(&object.entity).cloned() else {
            report.refused.push(object.id);
            continue;
        };
        let mut valid = true;
        for (name, value) in updates {
            let Some(attribute) = entity.attribute(name) else {
                valid = false;
                break;
            };
            match value {
                Some(v) => {
                    if !value_matches_type9(v, attribute.ty) {
                        valid = false;
                        break;
                    }
                }
                None => {
                    if !attribute.optional {
                        valid = false;
                        break;
                    }
                }
            }
        }
        if !valid {
            report.refused.push(object.id);
            continue;
        }
        for (name, value) in updates {
            match value {
                Some(v) => {
                    object.values.insert(name.clone(), v.clone());
                }
                None => {
                    object.values.remove(name);
                }
            }
        }
        report.updated_ids.push(object.id);
    }
    report
}

fn value_matches_type9(value: &Value, ty: crate::AttributeType) -> bool {
    matches!(
        (value, ty),
        (Value::String(_), crate::AttributeType::String)
            | (Value::Integer(_), crate::AttributeType::Integer)
            | (Value::Double(_), crate::AttributeType::Double)
            | (Value::Bool(_), crate::AttributeType::Bool)
            | (Value::Date(_), crate::AttributeType::Date)
    )
}

// ---------------------------------------------------------------------
// Fetched-results diffing
// ---------------------------------------------------------------------

/// One section of a fetched-results snapshot: a key
/// (the section key-path value, stringified) and the
/// object ids in display order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section9 {
    pub key: String,
    pub object_ids: Vec<u64>,
}

/// An index path into a snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct IndexPath9 {
    pub section: usize,
    pub row: usize,
}

/// One object-level change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObjectChange9 {
    Insert { id: u64, at: IndexPath9 },
    Delete { id: u64, at: IndexPath9 },
    Update { id: u64, at: IndexPath9 },
    Move { id: u64, from: IndexPath9, to: IndexPath9 },
}

/// The diff between two snapshots.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FetchedDiff9 {
    pub section_inserts: Vec<usize>,
    pub section_deletes: Vec<usize>,
    pub changes: Vec<ObjectChange9>,
}

impl FetchedDiff9 {
    pub fn inserts9(&self) -> usize {
        self.changes
            .iter()
            .filter(|c| matches!(c, ObjectChange9::Insert { .. }))
            .count()
    }

    pub fn deletes9(&self) -> usize {
        self.changes
            .iter()
            .filter(|c| matches!(c, ObjectChange9::Delete { .. }))
            .count()
    }

    pub fn updates9(&self) -> usize {
        self.changes
            .iter()
            .filter(|c| matches!(c, ObjectChange9::Update { .. }))
            .count()
    }

    pub fn moves9(&self) -> usize {
        self.changes
            .iter()
            .filter(|c| matches!(c, ObjectChange9::Move { .. }))
            .count()
    }
}

fn positions9(sections: &[Section9]) -> HashMap<u64, IndexPath9> {
    let mut map = HashMap::new();
    for (section, s) in sections.iter().enumerate() {
        for (row, id) in s.object_ids.iter().enumerate() {
            map.insert(*id, IndexPath9 { section, row });
        }
    }
    map
}

/// Diff two fetched-results snapshots. `changed` names
/// object ids whose content changed (updates, or the
/// update half of a move). Sections are matched by
/// key: a key only in the new snapshot inserts, only
/// in the old deletes. Object moves come from a
/// longest-increasing-subsequence pass over the common
/// objects in new order keyed by old position, plus
/// any object that changed section; shifts from
/// inserts and deletes are not moves.
pub fn diff_fetched9(
    old: &[Section9],
    new: &[Section9],
    changed: &HashSet<u64>,
) -> FetchedDiff9 {
    let old_keys: HashSet<&str> = old.iter().map(|s| s.key.as_str()).collect();
    let new_keys: HashSet<&str> = new.iter().map(|s| s.key.as_str()).collect();
    let mut diff = FetchedDiff9 {
        section_inserts: new
            .iter()
            .enumerate()
            .filter(|(_, s)| !old_keys.contains(s.key.as_str()))
            .map(|(i, _)| i)
            .collect(),
        section_deletes: old
            .iter()
            .enumerate()
            .filter(|(_, s)| !new_keys.contains(s.key.as_str()))
            .map(|(i, _)| i)
            .collect(),
        changes: Vec::new(),
    };
    let old_pos = positions9(old);
    let new_pos = positions9(new);
    // Common objects in new order, keyed by old flat
    // position; the LIS of that sequence stays put.
    let old_flat: HashMap<u64, usize> = {
        let mut flat = HashMap::new();
        let mut index = 0;
        for section in old {
            for id in &section.object_ids {
                flat.insert(*id, index);
                index += 1;
            }
        }
        flat
    };
    let common_new_order: Vec<u64> = new
        .iter()
        .flat_map(|s| s.object_ids.iter().copied())
        .filter(|id| old_pos.contains_key(id))
        .collect();
    let sequence: Vec<usize> = common_new_order.iter().map(|id| old_flat[id]).collect();
    let stationary = lis_members9(&sequence);
    let stationary_ids: HashSet<u64> = stationary
        .iter()
        .map(|&i| common_new_order[i])
        .collect();
    // Deletes first (old index paths), then inserts,
    // updates, and moves in new order.
    for section in old {
        for id in &section.object_ids {
            if !new_pos.contains_key(id) {
                diff.changes.push(ObjectChange9::Delete {
                    id: *id,
                    at: old_pos[id],
                });
            }
        }
    }
    for section in new {
        for id in &section.object_ids {
            let to = new_pos[id];
            match old_pos.get(id) {
                None => diff.changes.push(ObjectChange9::Insert { id: *id, at: to }),
                Some(from) => {
                    let section_changed = old[from.section].key != new[to.section].key;
                    if section_changed || !stationary_ids.contains(id) {
                        diff.changes.push(ObjectChange9::Move {
                            id: *id,
                            from: *from,
                            to,
                        });
                    } else if changed.contains(id) {
                        diff.changes.push(ObjectChange9::Update { id: *id, at: to });
                    }
                }
            }
        }
    }
    diff
}

/// Indices of one longest strictly increasing
/// subsequence (patience algorithm with parent
/// pointers).
fn lis_members9(sequence: &[usize]) -> Vec<usize> {
    let mut tails: Vec<usize> = Vec::new(); // indices into sequence
    let mut parent: Vec<Option<usize>> = vec![None; sequence.len()];
    for (i, &value) in sequence.iter().enumerate() {
        let slot = tails.partition_point(|&t| sequence[t] < value);
        if slot > 0 {
            parent[i] = Some(tails[slot - 1]);
        }
        if slot == tails.len() {
            tails.push(i);
        } else {
            tails[slot] = i;
        }
    }
    let mut members = Vec::new();
    let mut cursor = tails.last().copied();
    while let Some(i) = cursor {
        members.push(i);
        cursor = parent[i];
    }
    members.reverse();
    members
}

/// A fetched-results snapshot built from a store:
/// objects of one entity grouped by a string
/// attribute's value, sections sorted by key, objects
/// sorted by a numeric attribute then id.
pub fn snapshot9(
    store: &BTreeMap<u64, ManagedObject>,
    entity: &str,
    section_attribute: &str,
    sort_attribute: &str,
) -> Result<Vec<Section9>, PersistenceError> {
    let mut by_key: BTreeMap<String, Vec<(f64, u64)>> = BTreeMap::new();
    for object in store.values() {
        if object.entity != entity {
            continue;
        }
        let key = match object.values.get(section_attribute) {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Integer(i)) => i.to_string(),
            Some(Value::Bool(b)) => b.to_string(),
            _ => String::new(),
        };
        let sort = object
            .values
            .get(sort_attribute)
            .and_then(value_as_f64)
            .unwrap_or(0.0);
        by_key.entry(key).or_default().push((sort, object.id));
    }
    Ok(by_key
        .into_iter()
        .map(|(key, mut rows)| {
            rows.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap().then(a.1.cmp(&b.1)));
            Section9 {
                key,
                object_ids: rows.into_iter().map(|(_, id)| id).collect(),
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Attribute, AttributeType, Entity, Relationship};

    fn model() -> ManagedObjectModel {
        ManagedObjectModel {
            entities: vec![
                Entity {
                    name: "Author".to_string(),
                    attributes: vec![
                        Attribute {
                            name: "name".to_string(),
                            ty: AttributeType::String,
                            optional: false,
                        },
                        Attribute {
                            name: "rating".to_string(),
                            ty: AttributeType::Double,
                            optional: true,
                        },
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
                        Attribute {
                            name: "genre".to_string(),
                            ty: AttributeType::String,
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
                Entity {
                    name: "Review".to_string(),
                    attributes: vec![Attribute {
                        name: "stars".to_string(),
                        ty: AttributeType::Integer,
                        optional: false,
                    }],
                    relationships: vec![Relationship {
                        name: "book".to_string(),
                        target_entity: "Book".to_string(),
                        to_many: false,
                        inverse: None,
                        delete_rule: DeleteRule::Deny,
                    }],
                },
            ],
        }
    }

    fn object(id: u64, entity: &str) -> ManagedObject {
        ManagedObject {
            id,
            entity: entity.to_string(),
            values: HashMap::new(),
            links: HashMap::new(),
        }
    }

    fn store() -> BTreeMap<u64, ManagedObject> {
        let mut store = BTreeMap::new();
        let mut author = object(1, "Author");
        author
            .values
            .insert("name".to_string(), Value::String("Ann".to_string()));
        author
            .links
            .insert("books".to_string(), Value::References(vec![10, 11]));
        store.insert(1, author);
        for (id, title, pages, genre) in [
            (10, "Alpha", 100, "sf"),
            (11, "Beta", 300, "sf"),
            (12, "Gamma", 200, "fantasy"),
        ] {
            let mut book = object(id, "Book");
            book.values
                .insert("title".to_string(), Value::String(title.to_string()));
            book.values
                .insert("pages".to_string(), Value::Integer(pages));
            book.values
                .insert("genre".to_string(), Value::String(genre.to_string()));
            if id != 12 {
                book.links.insert("author".to_string(), Value::Reference(1));
            }
            store.insert(id, book);
        }
        let mut review = object(20, "Review");
        review.values.insert("stars".to_string(), Value::Integer(5));
        review.links.insert("book".to_string(), Value::Reference(12));
        store.insert(20, review);
        store
    }

    #[test]
    fn predicates_compose() {
        let store = store();
        let book = &store[&11];
        assert!(matches9(&Predicate9::Entity("Book".to_string()), book));
        assert!(matches9(&Predicate9::Gt("pages".to_string(), 250.0), book));
        assert!(!matches9(&Predicate9::Lt("pages".to_string(), 250.0), book));
        let both = Predicate9::And(vec![
            Predicate9::Eq("genre".to_string(), Value::String("sf".to_string())),
            Predicate9::Gt("pages".to_string(), 150.0),
        ]);
        assert!(matches9(&both, book));
        assert!(!matches9(&both, &store[&10]));
        let not = Predicate9::Not(Box::new(Predicate9::Eq(
            "genre".to_string(),
            Value::String("sf".to_string()),
        )));
        assert!(matches9(&not, &store[&12]));
    }

    #[test]
    fn batch_delete_cascades_and_nullifies() {
        let model = model();
        let mut store = store();
        // Delete the author: books 10 and 11 point at
        // her through a Nullify relationship... the
        // cascade runs the other way: deleting a book
        // cascades to objects pointing at it through
        // Cascade. Here delete book 10: the author's
        // books link is Cascade, so the author joins
        // the deletion set; book 11's author link then
        // nullifies.
        let report = batch_delete9(
            &model,
            &mut store,
            &Predicate9::Eq("title".to_string(), Value::String("Alpha".to_string())),
            BatchResultType9::ObjectIds,
        )
        .unwrap();
        assert_eq!(report.matched, 1);
        assert_eq!(report.deleted_ids, vec![1, 10]);
        assert_eq!(report.deleted, 2);
        assert_eq!(report.nullified, 1);
        assert!(!store.contains_key(&1));
        assert!(!store[&11].links.contains_key("author"));
        assert!(store.contains_key(&11));
    }

    #[test]
    fn batch_delete_deny_refuses_atomically() {
        let model = model();
        let mut store = store();
        // Book 12 has a Deny review pointing at it.
        let result = batch_delete9(
            &model,
            &mut store,
            &Predicate9::Eq("title".to_string(), Value::String("Gamma".to_string())),
            BatchResultType9::CountOnly,
        );
        let blockers = result.unwrap_err();
        assert_eq!(blockers.len(), 1);
        assert_eq!(blockers[0].object, 20);
        assert_eq!(blockers[0].relationship, "book");
        assert_eq!(blockers[0].target, 12);
        // Nothing deleted.
        assert_eq!(store.len(), 5);
        // Deleting the review and the book together
        // succeeds.
        let report = batch_delete9(
            &model,
            &mut store,
            &Predicate9::Or(vec![
                Predicate9::Entity("Review".to_string()),
                Predicate9::Eq("title".to_string(), Value::String("Gamma".to_string())),
            ]),
            BatchResultType9::DeletedObjects,
        )
        .unwrap();
        assert_eq!(report.deleted, 2);
        assert_eq!(report.deleted_objects.len(), 2);
        assert_eq!(store.len(), 3);
    }

    #[test]
    fn batch_update_validates_per_object() {
        let model = model();
        let mut store = store();
        let report = batch_update9(
            &model,
            &mut store,
            &Predicate9::Entity("Book".to_string()),
            &[(
                "genre".to_string(),
                Some(Value::String("classic".to_string())),
            )],
        );
        assert_eq!(report.matched, 3);
        assert_eq!(report.updated_ids, vec![10, 11, 12]);
        assert!(report.refused.is_empty());
        assert_eq!(
            store[&10].values.get("genre"),
            Some(&Value::String("classic".to_string()))
        );
        // Removing a non-optional attribute refuses
        // every object and changes nothing.
        let report = batch_update9(
            &model,
            &mut store,
            &Predicate9::Entity("Book".to_string()),
            &[("title".to_string(), None)],
        );
        assert_eq!(report.refused, vec![10, 11, 12]);
        assert!(store[&10].values.contains_key("title"));
        // A wrong-typed value refuses too.
        let report = batch_update9(
            &model,
            &mut store,
            &Predicate9::Entity("Book".to_string()),
            &[("pages".to_string(), Some(Value::String("many".to_string())))],
        );
        assert_eq!(report.refused.len(), 3);
        // Removing an optional attribute works.
        let report = batch_update9(
            &model,
            &mut store,
            &Predicate9::Gt("pages".to_string(), 150.0),
            &[("genre".to_string(), None)],
        );
        assert_eq!(report.updated_ids, vec![11, 12]);
        assert!(!store[&11].values.contains_key("genre"));
        assert!(store[&10].values.contains_key("genre"));
    }

    fn section(key: &str, ids: &[u64]) -> Section9 {
        Section9 {
            key: key.to_string(),
            object_ids: ids.to_vec(),
        }
    }

    #[test]
    fn diff_reports_insert_delete_update() {
        let old = vec![section("sf", &[10, 11]), section("fantasy", &[12])];
        let new = vec![section("sf", &[10, 13]), section("fantasy", &[12])];
        let changed: HashSet<u64> = [10].into_iter().collect();
        let diff = diff_fetched9(&old, &new, &changed);
        assert!(diff.section_inserts.is_empty());
        assert!(diff.section_deletes.is_empty());
        assert_eq!(diff.deletes9(), 1);
        assert_eq!(diff.inserts9(), 1);
        assert_eq!(diff.updates9(), 1);
        assert_eq!(diff.moves9(), 0);
        assert!(diff.changes.contains(&ObjectChange9::Delete {
            id: 11,
            at: IndexPath9 { section: 0, row: 1 }
        }));
        assert!(diff.changes.contains(&ObjectChange9::Insert {
            id: 13,
            at: IndexPath9 { section: 0, row: 1 }
        }));
        assert!(diff.changes.contains(&ObjectChange9::Update {
            id: 10,
            at: IndexPath9 { section: 0, row: 0 }
        }));
    }

    #[test]
    fn diff_moves_ignore_insert_shifts() {
        // Inserting at the front shifts rows but is not
        // a move; swapping two objects is one move.
        let old = vec![section("a", &[1, 2, 3])];
        let new = vec![section("a", &[9, 1, 3, 2])];
        let diff = diff_fetched9(&old, &new, &HashSet::new());
        assert_eq!(diff.inserts9(), 1);
        assert_eq!(diff.moves9(), 1);
        let moved = diff
            .changes
            .iter()
            .find(|c| matches!(c, ObjectChange9::Move { .. }))
            .unwrap();
        assert!(matches!(
            moved,
            ObjectChange9::Move { id: 2, .. } | ObjectChange9::Move { id: 3, .. }
        ));
    }

    #[test]
    fn diff_section_changes_and_cross_section_moves() {
        let old = vec![section("sf", &[10, 11]), section("fantasy", &[12])];
        let new = vec![section("sf", &[10]), section("classic", &[11])];
        let diff = diff_fetched9(&old, &new, &HashSet::new());
        assert_eq!(diff.section_inserts, vec![1]);
        assert_eq!(diff.section_deletes, vec![1]);
        assert_eq!(diff.deletes9(), 1); // 12
        assert_eq!(diff.moves9(), 1); // 11 changed section
        assert!(diff.changes.contains(&ObjectChange9::Move {
            id: 11,
            from: IndexPath9 { section: 0, row: 1 },
            to: IndexPath9 { section: 1, row: 0 }
        }));
    }

    #[test]
    fn snapshot_groups_and_sorts() {
        let store = store();
        let sections = snapshot9(&store, "Book", "genre", "pages").unwrap();
        assert_eq!(sections.len(), 2);
        assert_eq!(sections[0].key, "fantasy");
        assert_eq!(sections[0].object_ids, vec![12]);
        assert_eq!(sections[1].key, "sf");
        assert_eq!(sections[1].object_ids, vec![10, 11]);
        // Round-trip: delete a book, re-snapshot, diff.
        let mut store = store;
        store.remove(&10);
        let after = snapshot9(&store, "Book", "genre", "pages").unwrap();
        let diff = diff_fetched9(&sections, &after, &HashSet::new());
        assert_eq!(diff.deletes9(), 1);
        assert_eq!(diff.moves9(), 0);
    }
}
