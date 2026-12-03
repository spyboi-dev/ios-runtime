//! Persistence round 7 (Milestone 88): graph-level
//! CoreData behavior. Batch import of an object
//! graph whose rows reference each other by
//! temporary keys, validated whole before anything
//! is inserted, then inserted and linked with
//! inverse maintenance. Key-path predicates that
//! traverse relationships (`author.name`,
//! `ANY books.pages > 300`, `SUBQUERY` counts) and
//! evaluate over the object graph. Fetch with
//! prefetch paths that materialize related objects
//! alongside each result. Rounds 4 to 6 built
//! single-entity batch insert with conflict
//! policies, attribute predicates, and versioned
//! migrations; this round works across entities.

use std::collections::{HashMap, HashSet};

use crate::{
    Entity, FetchRequest, ManagedObject, ManagedObjectContext, ManagedObjectModel,
    PersistenceError, Value,
};

// ---------------------------------------------------------------------
// Graph import
// ---------------------------------------------------------------------

/// Where a link in an import row points: another row
/// in the same batch by its temporary key, or an
/// object already in the store by id.
#[derive(Debug, Clone, PartialEq)]
pub enum LinkTarget7 {
    Temp(String),
    Existing(u64),
}

/// One row of a graph import.
#[derive(Debug, Clone)]
pub struct ImportRow7 {
    pub key: String,
    pub entity: String,
    pub values: HashMap<String, Value>,
    /// (relationship name, targets) pairs. A to-one
    /// relationship takes at most one target.
    pub links: Vec<(String, Vec<LinkTarget7>)>,
}

impl ImportRow7 {
    pub fn new(key: &str, entity: &str, values: HashMap<String, Value>) -> Self {
        Self {
            key: key.to_string(),
            entity: entity.to_string(),
            values,
            links: Vec::new(),
        }
    }

    pub fn link(mut self, relationship: &str, targets: Vec<LinkTarget7>) -> Self {
        self.links.push((relationship.to_string(), targets));
        self
    }
}

/// What a graph import did: the temporary-key to
/// store-id map, and how many links were written.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportReport7 {
    pub id_map: HashMap<String, u64>,
    pub inserted: usize,
    pub links_made: usize,
}

fn validate_row_values7(entity: &Entity, values: &HashMap<String, Value>) -> Result<(), PersistenceError> {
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
                expected: format!("{:?}", attribute.ty),
            });
        }
    }
    for attribute in &entity.attributes {
        if !attribute.optional && !values.contains_key(&attribute.name) {
            return Err(PersistenceError::MissingRequired {
                attribute: attribute.name.clone(),
            });
        }
    }
    Ok(())
}

fn entity_of_id7(
    ctx: &ManagedObjectContext,
    model: &ManagedObjectModel,
    id: u64,
) -> Option<String> {
    for entity in &model.entities {
        let request = FetchRequest {
            entity: entity.name.clone(),
            predicate: None,
            filter: None,
            limit: None,
        };
        if let Ok(objects) = ctx.fetch(&request) {
            if objects.iter().any(|o| o.id == id) {
                return Some(entity.name.clone());
            }
        }
    }
    None
}

/// Import a graph of rows in one batch. The whole
/// batch is validated first (entities, attributes,
/// link targets, to-one/to-many shapes), so a bad
/// batch inserts nothing. Rows are then inserted,
/// and links written through the context, which
/// maintains inverse relationships.
pub fn import_graph7(
    ctx: &mut ManagedObjectContext,
    rows: Vec<ImportRow7>,
) -> Result<ImportReport7, PersistenceError> {
    let model = ctx.model().clone();
    // Validate keys and entities.
    let mut keys: HashSet<&str> = HashSet::new();
    for row in &rows {
        if !keys.insert(row.key.as_str()) {
            return Err(PersistenceError::DuplicateItem(format!(
                "import key {} used twice",
                row.key
            )));
        }
        let entity = model
            .entity(&row.entity)
            .ok_or_else(|| PersistenceError::UnknownEntity(row.entity.clone()))?;
        validate_row_values7(entity, &row.values)?;
    }
    let entity_by_key: HashMap<&str, &str> = rows
        .iter()
        .map(|row| (row.key.as_str(), row.entity.as_str()))
        .collect();
    // Validate links.
    for row in &rows {
        let entity = model.entity(&row.entity).unwrap();
        let mut seen_relationships: HashSet<&str> = HashSet::new();
        for (relationship_name, targets) in &row.links {
            if !seen_relationships.insert(relationship_name.as_str()) {
                return Err(PersistenceError::InvalidModel(format!(
                    "row {} links {} twice",
                    row.key, relationship_name
                )));
            }
            let relationship = entity.relationship(relationship_name).ok_or_else(|| {
                PersistenceError::UnknownAttribute {
                    entity: row.entity.clone(),
                    attribute: relationship_name.clone(),
                }
            })?;
            if !relationship.to_many && targets.len() > 1 {
                return Err(PersistenceError::InvalidModel(format!(
                    "row {} gives {} targets to to-one relationship {}",
                    row.key,
                    targets.len(),
                    relationship_name
                )));
            }
            for target in targets {
                let target_entity = match target {
                    LinkTarget7::Temp(key) => entity_by_key
                        .get(key.as_str())
                        .map(|entity| entity.to_string())
                        .ok_or_else(|| {
                            PersistenceError::NotFound(format!("import key {key}"))
                        })?,
                    LinkTarget7::Existing(id) => entity_of_id7(ctx, &model, *id)
                        .ok_or_else(|| PersistenceError::NotFound(format!("object {id}")))?,
                };
                if target_entity != relationship.target_entity {
                    return Err(PersistenceError::TypeMismatch {
                        attribute: relationship_name.clone(),
                        expected: relationship.target_entity.clone(),
                    });
                }
            }
        }
    }
    // Insert every row, then write the links.
    let mut id_map: HashMap<String, u64> = HashMap::new();
    for row in &rows {
        let id = ctx.insert(&row.entity, row.values.clone())?;
        id_map.insert(row.key.clone(), id);
    }
    let mut links_made = 0;
    for row in &rows {
        let entity = model.entity(&row.entity).unwrap();
        let source_id = id_map[row.key.as_str()];
        for (relationship_name, targets) in &row.links {
            let relationship = entity.relationship(relationship_name).unwrap();
            let ids: Vec<u64> = targets
                .iter()
                .map(|target| match target {
                    LinkTarget7::Temp(key) => id_map[key.as_str()],
                    LinkTarget7::Existing(id) => *id,
                })
                .collect();
            if ids.is_empty() {
                continue;
            }
            let value = if relationship.to_many {
                Value::References(ids.clone())
            } else {
                Value::Reference(ids[0])
            };
            ctx.link(&row.entity, source_id, relationship_name, value)?;
            links_made += ids.len();
        }
    }
    Ok(ImportReport7 {
        inserted: rows.len(),
        id_map,
        links_made,
    })
}

// ---------------------------------------------------------------------
// Key-path graph predicates
// ---------------------------------------------------------------------

/// Comparison operators for graph predicates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmpOp7 {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl CmpOp7 {
    fn apply(&self, ordering: std::cmp::Ordering) -> bool {
        use std::cmp::Ordering::*;
        match self {
            Self::Eq => ordering == Equal,
            Self::Ne => ordering != Equal,
            Self::Lt => ordering == Less,
            Self::Le => ordering != Greater,
            Self::Gt => ordering == Greater,
            Self::Ge => ordering != Less,
        }
    }
}

/// How a comparison over a to-many traversal
/// aggregates: NSPredicate's ANY / ALL / NONE.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quantifier7 {
    Any,
    All,
    None,
}

/// A predicate over the object graph. `Compare`
/// walks a dotted key path: relationship segments
/// traverse links, the final segment names an
/// attribute. `Count` is the SUBQUERY count form
/// over one to-many relationship, optionally
/// filtered by a nested predicate.
#[derive(Debug, Clone)]
pub enum GraphPredicate7 {
    Compare {
        key_path: String,
        quantifier: Quantifier7,
        op: CmpOp7,
        value: Value,
    },
    Count {
        relationship: String,
        filter: Option<Box<GraphPredicate7>>,
        op: CmpOp7,
        count: u64,
    },
    And(Vec<GraphPredicate7>),
    Or(Vec<GraphPredicate7>),
    Not(Box<GraphPredicate7>),
}

impl GraphPredicate7 {
    pub fn compare(key_path: &str, op: CmpOp7, value: Value) -> Self {
        Self::Compare {
            key_path: key_path.to_string(),
            quantifier: Quantifier7::Any,
            op,
            value,
        }
    }

    pub fn compare_all(key_path: &str, op: CmpOp7, value: Value) -> Self {
        Self::Compare {
            key_path: key_path.to_string(),
            quantifier: Quantifier7::All,
            op,
            value,
        }
    }

    pub fn compare_none(key_path: &str, op: CmpOp7, value: Value) -> Self {
        Self::Compare {
            key_path: key_path.to_string(),
            quantifier: Quantifier7::None,
            op,
            value,
        }
    }
}

fn compare_values7(left: &Value, right: &Value) -> Option<std::cmp::Ordering> {
    use std::cmp::Ordering;
    match (left, right) {
        (Value::Integer(a), Value::Integer(b)) => Some(a.cmp(b)),
        (Value::Double(a), Value::Double(b)) => a.partial_cmp(b),
        (Value::Integer(a), Value::Double(b)) => (*a as f64).partial_cmp(b),
        (Value::Double(a), Value::Integer(b)) => a.partial_cmp(&(*b as f64)),
        (Value::Date(a), Value::Date(b)) => a.partial_cmp(b),
        (Value::String(a), Value::String(b)) => Some(a.cmp(b)),
        (Value::Bool(a), Value::Bool(b)) => Some(a.cmp(b)),
        _ => {
            let _ = Ordering::Equal;
            None
        }
    }
}

fn find_object7<'a>(
    ctx: &'a ManagedObjectContext,
    model: &ManagedObjectModel,
    id: u64,
) -> Option<(&'a ManagedObject, String)> {
    for entity in &model.entities {
        let request = FetchRequest {
            entity: entity.name.clone(),
            predicate: None,
            filter: None,
            limit: None,
        };
        if let Ok(objects) = ctx.fetch(&request) {
            if let Some(object) = objects.iter().find(|o| o.id == id) {
                return Some((*object, entity.name.clone()));
            }
        }
    }
    None
}

fn linked_ids7(object: &ManagedObject, relationship: &str) -> Vec<u64> {
    match object.links.get(relationship) {
        Some(Value::Reference(id)) => vec![*id],
        Some(Value::References(ids)) => ids.clone(),
        _ => Vec::new(),
    }
}

/// Walk a key path from an object, collecting the
/// attribute values it reaches. Errors name the bad
/// segment; a path that ends at a relationship or
/// crosses an attribute is invalid.
fn walk_key_path7(
    ctx: &ManagedObjectContext,
    model: &ManagedObjectModel,
    start: &ManagedObject,
    start_entity: &str,
    key_path: &str,
) -> Result<Vec<Value>, PersistenceError> {
    let segments: Vec<&str> = key_path.split('.').collect();
    if segments.is_empty() || segments.iter().any(|s| s.is_empty()) {
        return Err(PersistenceError::InvalidModel(format!(
            "bad key path {key_path}"
        )));
    }
    let mut current: Vec<(ManagedObject, String)> = vec![(start.clone(), start_entity.to_string())];
    for (index, segment) in segments.iter().enumerate() {
        let last = index + 1 == segments.len();
        if last {
            let mut values = Vec::new();
            for (object, entity_name) in &current {
                let entity = model.entity(entity_name).ok_or_else(|| {
                    PersistenceError::UnknownEntity(entity_name.clone())
                })?;
                if entity.attribute(segment).is_none() {
                    return Err(PersistenceError::UnknownAttribute {
                        entity: entity_name.clone(),
                        attribute: segment.to_string(),
                    });
                }
                if let Some(value) = object.values.get(*segment) {
                    values.push(value.clone());
                }
            }
            return Ok(values);
        }
        let mut next: Vec<(ManagedObject, String)> = Vec::new();
        for (object, entity_name) in &current {
            let entity = model
                .entity(entity_name)
                .ok_or_else(|| PersistenceError::UnknownEntity(entity_name.clone()))?;
            let relationship = entity.relationship(segment).ok_or_else(|| {
                PersistenceError::UnknownAttribute {
                    entity: entity_name.clone(),
                    attribute: segment.to_string(),
                }
            })?;
            for id in linked_ids7(object, segment) {
                if let Some((target, target_entity)) = find_object7(ctx, model, id) {
                    if target_entity == relationship.target_entity {
                        next.push((target.clone(), target_entity));
                    }
                }
            }
        }
        current = next;
    }
    Ok(Vec::new())
}

/// Evaluate a graph predicate against one object.
pub fn matches_graph7(
    ctx: &ManagedObjectContext,
    object: &ManagedObject,
    predicate: &GraphPredicate7,
) -> Result<bool, PersistenceError> {
    let model = ctx.model().clone();
    matches_graph_inner7(ctx, &model, object, &object.entity.clone(), predicate)
}

fn matches_graph_inner7(
    ctx: &ManagedObjectContext,
    model: &ManagedObjectModel,
    object: &ManagedObject,
    entity_name: &str,
    predicate: &GraphPredicate7,
) -> Result<bool, PersistenceError> {
    match predicate {
        GraphPredicate7::Compare {
            key_path,
            quantifier,
            op,
            value,
        } => {
            let values = walk_key_path7(ctx, model, object, entity_name, key_path)?;
            let hits: Vec<bool> = values
                .iter()
                .map(|candidate| {
                    compare_values7(candidate, value)
                        .map(|ordering| op.apply(ordering))
                        .unwrap_or(false)
                })
                .collect();
            Ok(match quantifier {
                Quantifier7::Any => hits.iter().any(|hit| *hit),
                // ALL over no values is false in
                // NSPredicate terms for a comparison
                // that never ran; an empty to-many
                // cannot satisfy ALL.
                Quantifier7::All => !hits.is_empty() && hits.iter().all(|hit| *hit),
                Quantifier7::None => hits.iter().all(|hit| !*hit),
            })
        }
        GraphPredicate7::Count {
            relationship,
            filter,
            op,
            count,
        } => {
            let entity = model
                .entity(entity_name)
                .ok_or_else(|| PersistenceError::UnknownEntity(entity_name.to_string()))?;
            let rel = entity.relationship(relationship).ok_or_else(|| {
                PersistenceError::UnknownAttribute {
                    entity: entity_name.to_string(),
                    attribute: relationship.clone(),
                }
            })?;
            let mut matched = 0u64;
            for id in linked_ids7(object, relationship) {
                let Some((target, target_entity)) = find_object7(ctx, model, id) else {
                    continue;
                };
                if target_entity != rel.target_entity {
                    continue;
                }
                let include = match filter {
                    None => true,
                    Some(filter) => {
                        matches_graph_inner7(ctx, model, target, &target_entity, filter)?
                    }
                };
                if include {
                    matched += 1;
                }
            }
            Ok(op.apply(matched.cmp(count)))
        }
        GraphPredicate7::And(parts) => {
            for part in parts {
                if !matches_graph_inner7(ctx, model, object, entity_name, part)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        GraphPredicate7::Or(parts) => {
            for part in parts {
                if matches_graph_inner7(ctx, model, object, entity_name, part)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        GraphPredicate7::Not(inner) => {
            Ok(!matches_graph_inner7(ctx, model, object, entity_name, inner)?)
        }
    }
}

// ---------------------------------------------------------------------
// Fetch with prefetch
// ---------------------------------------------------------------------

/// One fetched object with its prefetched
/// relationships materialized: each prefetch path
/// maps to the objects it reached.
#[derive(Debug, Clone)]
pub struct GraphObject7 {
    pub object: ManagedObject,
    pub prefetched: HashMap<String, Vec<ManagedObject>>,
}

/// Fetch objects of an entity, filter by a graph
/// predicate, and prefetch relationship paths (each
/// a dotted path of relationships). Returns the
/// results and the total number of objects
/// materialized (results plus prefetched).
pub fn fetch_graph7(
    ctx: &ManagedObjectContext,
    entity: &str,
    predicate: Option<&GraphPredicate7>,
    prefetch_paths: &[&str],
) -> Result<(Vec<GraphObject7>, usize), PersistenceError> {
    let model = ctx.model().clone();
    if model.entity(entity).is_none() {
        return Err(PersistenceError::UnknownEntity(entity.to_string()));
    }
    // Validate prefetch paths against the model up
    // front: every segment must be a relationship.
    for path in prefetch_paths {
        let mut current_entity = entity.to_string();
        for segment in path.split('.') {
            let entity_desc = model.entity(&current_entity).ok_or_else(|| {
                PersistenceError::UnknownEntity(current_entity.clone())
            })?;
            let relationship = entity_desc.relationship(segment).ok_or_else(|| {
                PersistenceError::UnknownAttribute {
                    entity: current_entity.clone(),
                    attribute: segment.to_string(),
                }
            })?;
            current_entity = relationship.target_entity.clone();
        }
    }
    let request = FetchRequest {
        entity: entity.to_string(),
        predicate: None,
        filter: None,
        limit: None,
    };
    let objects = ctx.fetch(&request)?;
    let mut results = Vec::new();
    let mut materialized = 0usize;
    for object in objects {
        if let Some(predicate) = predicate {
            if !matches_graph_inner7(ctx, &model, object, entity, predicate)? {
                continue;
            }
        }
        materialized += 1;
        let mut prefetched: HashMap<String, Vec<ManagedObject>> = HashMap::new();
        for path in prefetch_paths {
            let mut current: Vec<ManagedObject> = vec![object.clone()];
            let mut current_entity = entity.to_string();
            for segment in path.split('.') {
                let entity_desc = model.entity(&current_entity).unwrap();
                let relationship = entity_desc.relationship(segment).unwrap();
                let mut next = Vec::new();
                for holder in &current {
                    for id in linked_ids7(holder, segment) {
                        if let Some((target, target_entity)) = find_object7(ctx, &model, id) {
                            if target_entity == relationship.target_entity {
                                next.push(target.clone());
                            }
                        }
                    }
                }
                current = next;
                current_entity = relationship.target_entity.clone();
            }
            materialized += current.len();
            prefetched.insert(path.to_string(), current);
        }
        results.push(GraphObject7 {
            object: object.clone(),
            prefetched,
        });
    }
    Ok((results, materialized))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Attribute, AttributeType, DeleteRule, Entity, Relationship};

    fn library_model7() -> ManagedObjectModel {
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
                    ],
                    relationships: vec![rel("books", "Book", true, "author")],
                },
                Entity {
                    name: "Book".to_string(),
                    attributes: vec![
                        attr("title", AttributeType::String, false),
                        attr("pages", AttributeType::Integer, false),
                    ],
                    relationships: vec![
                        rel("author", "Author", false, "books"),
                        rel("publisher", "Publisher", false, "books"),
                    ],
                },
                Entity {
                    name: "Publisher".to_string(),
                    attributes: vec![attr("name", AttributeType::String, false)],
                    relationships: vec![rel("books", "Book", true, "publisher")],
                },
            ],
        }
    }

    fn author7(name: &str) -> HashMap<String, Value> {
        HashMap::from([("name".to_string(), Value::String(name.to_string()))])
    }

    fn book7(title: &str, pages: i64) -> HashMap<String, Value> {
        HashMap::from([
            ("title".to_string(), Value::String(title.to_string())),
            ("pages".to_string(), Value::Integer(pages)),
        ])
    }

    fn seed_library7() -> (ManagedObjectContext, ImportReport7) {
        let mut ctx = ManagedObjectContext::new(library_model7());
        let report = import_graph7(
            &mut ctx,
            vec![
                ImportRow7::new("ada", "Author", author7("Ada")),
                ImportRow7::new("alan", "Author", author7("Alan")),
                ImportRow7::new("acme", "Publisher", author7("Acme")),
                ImportRow7::new("b1", "Book", book7("Notes", 120))
                    .link("author", vec![LinkTarget7::Temp("ada".to_string())])
                    .link("publisher", vec![LinkTarget7::Temp("acme".to_string())]),
                ImportRow7::new("b2", "Book", book7("Engine", 450))
                    .link("author", vec![LinkTarget7::Temp("ada".to_string())])
                    .link("publisher", vec![LinkTarget7::Temp("acme".to_string())]),
                ImportRow7::new("b3", "Book", book7("Machines", 80))
                    .link("author", vec![LinkTarget7::Temp("alan".to_string())]),
            ],
        )
        .unwrap();
        (ctx, report)
    }

    fn fetch_all7<'a>(ctx: &'a ManagedObjectContext, entity: &str) -> Vec<&'a ManagedObject> {
        ctx.fetch(&FetchRequest {
            entity: entity.to_string(),
            predicate: None,
            filter: None,
            limit: None,
        })
        .unwrap()
    }

    #[test]
    fn import_graph_inserts_and_links_with_inverses() {
        let (ctx, report) = seed_library7();
        assert_eq!(report.inserted, 6);
        assert_eq!(report.links_made, 5);
        let ada_id = report.id_map["ada"];
        let b1_id = report.id_map["b1"];
        let books = fetch_all7(&ctx, "Book");
        let b1 = books.iter().find(|b| b.id == b1_id).unwrap();
        assert_eq!(b1.links.get("author"), Some(&Value::Reference(ada_id)));
        // The inverse side was maintained by link.
        let authors = fetch_all7(&ctx, "Author");
        let ada = authors.iter().find(|a| a.id == ada_id).unwrap();
        let ada_books = match ada.links.get("books") {
            Some(Value::References(ids)) => ids.clone(),
            other => panic!("expected references, got {other:?}"),
        };
        assert_eq!(ada_books.len(), 2);
        assert!(ada_books.contains(&b1_id));
        assert!(ada_books.contains(&report.id_map["b2"]));
    }

    #[test]
    fn import_graph_is_all_or_nothing() {
        let mut ctx = ManagedObjectContext::new(library_model7());
        // Unknown temp key.
        let bad = import_graph7(
            &mut ctx,
            vec![
                ImportRow7::new("ada", "Author", author7("Ada")),
                ImportRow7::new("b1", "Book", book7("Notes", 10))
                    .link("author", vec![LinkTarget7::Temp("nobody".to_string())]),
            ],
        );
        assert!(matches!(bad, Err(PersistenceError::NotFound(_))));
        assert!(fetch_all7(&ctx, "Author").is_empty());
        assert!(fetch_all7(&ctx, "Book").is_empty());
        // Two targets for a to-one relationship.
        let bad = import_graph7(
            &mut ctx,
            vec![
                ImportRow7::new("ada", "Author", author7("Ada")),
                ImportRow7::new("alan", "Author", author7("Alan")),
                ImportRow7::new("b1", "Book", book7("Notes", 10)).link(
                    "author",
                    vec![
                        LinkTarget7::Temp("ada".to_string()),
                        LinkTarget7::Temp("alan".to_string()),
                    ],
                ),
            ],
        );
        assert!(matches!(bad, Err(PersistenceError::InvalidModel(_))));
        // Wrong target entity.
        let bad = import_graph7(
            &mut ctx,
            vec![
                ImportRow7::new("acme", "Publisher", author7("Acme")),
                ImportRow7::new("b1", "Book", book7("Notes", 10))
                    .link("author", vec![LinkTarget7::Temp("acme".to_string())]),
            ],
        );
        assert!(matches!(bad, Err(PersistenceError::TypeMismatch { .. })));
        // Duplicate key, missing required, unknown attribute.
        let bad = import_graph7(
            &mut ctx,
            vec![
                ImportRow7::new("x", "Author", author7("Ada")),
                ImportRow7::new("x", "Author", author7("Alan")),
            ],
        );
        assert!(matches!(bad, Err(PersistenceError::DuplicateItem(_))));
        let bad = import_graph7(
            &mut ctx,
            vec![ImportRow7::new("x", "Book", HashMap::from([(
                "title".to_string(),
                Value::String("T".to_string()),
            )]))],
        );
        assert!(matches!(bad, Err(PersistenceError::MissingRequired { .. })));
        assert!(fetch_all7(&ctx, "Book").is_empty());
    }

    #[test]
    fn import_graph_links_to_existing_objects() {
        let mut ctx = ManagedObjectContext::new(library_model7());
        let ada_id = ctx.insert("Author", author7("Ada")).unwrap();
        let report = import_graph7(
            &mut ctx,
            vec![ImportRow7::new("b1", "Book", book7("Notes", 10))
                .link("author", vec![LinkTarget7::Existing(ada_id)])],
        )
        .unwrap();
        assert_eq!(report.inserted, 1);
        let authors = fetch_all7(&ctx, "Author");
        let ada = authors.iter().find(|a| a.id == ada_id).unwrap();
        assert_eq!(
            ada.links.get("books"),
            Some(&Value::References(vec![report.id_map["b1"]]))
        );
        // A missing existing id refuses the batch.
        let bad = import_graph7(
            &mut ctx,
            vec![ImportRow7::new("b2", "Book", book7("More", 10))
                .link("author", vec![LinkTarget7::Existing(999)])],
        );
        assert!(matches!(bad, Err(PersistenceError::NotFound(_))));
    }

    #[test]
    fn key_path_predicate_traverses_to_one() {
        let (ctx, _) = seed_library7();
        let by_ada = GraphPredicate7::compare(
            "author.name",
            CmpOp7::Eq,
            Value::String("Ada".to_string()),
        );
        let (results, _) = fetch_graph7(&ctx, "Book", Some(&by_ada), &[]).unwrap();
        let mut titles: Vec<&str> = results
            .iter()
            .map(|r| match r.object.values.get("title") {
                Some(Value::String(t)) => t.as_str(),
                _ => "",
            })
            .collect();
        titles.sort();
        assert_eq!(titles, vec!["Engine", "Notes"]);
        // Two hops: book -> publisher -> name.
        let acme = GraphPredicate7::compare(
            "publisher.name",
            CmpOp7::Eq,
            Value::String("Acme".to_string()),
        );
        let (results, _) = fetch_graph7(&ctx, "Book", Some(&acme), &[]).unwrap();
        assert_eq!(results.len(), 2);
        // Direct attribute comparison still works.
        let long = GraphPredicate7::compare("pages", CmpOp7::Gt, Value::Integer(100));
        let (results, _) = fetch_graph7(&ctx, "Book", Some(&long), &[]).unwrap();
        assert_eq!(results.len(), 2);
    }

    #[test]
    fn quantifiers_over_to_many() {
        let (ctx, _) = seed_library7();
        let names = |ctx: &ManagedObjectContext, predicate: &GraphPredicate7| -> Vec<String> {
            let (results, _) = fetch_graph7(ctx, "Author", Some(predicate), &[]).unwrap();
            let mut names: Vec<String> = results
                .iter()
                .map(|r| match r.object.values.get("name") {
                    Some(Value::String(n)) => n.clone(),
                    _ => String::new(),
                })
                .collect();
            names.sort();
            names
        };
        // ANY book over 300 pages: only Ada (450).
        let any = GraphPredicate7::compare("books.pages", CmpOp7::Gt, Value::Integer(300));
        assert_eq!(names(&ctx, &any), vec!["Ada".to_string()]);
        // ALL books over 100 pages: Ada (120, 450);
        // Alan's only book is 80.
        let all = GraphPredicate7::compare_all("books.pages", CmpOp7::Gt, Value::Integer(100));
        assert_eq!(names(&ctx, &all), vec!["Ada".to_string()]);
        // NONE over 1000 pages: both.
        let none = GraphPredicate7::compare_none("books.pages", CmpOp7::Gt, Value::Integer(1000));
        assert_eq!(names(&ctx, &none), vec!["Ada".to_string(), "Alan".to_string()]);
        // ALL over an author with no books is false.
        let mut ctx = ctx;
        ctx.insert("Author", author7("New")).unwrap();
        assert_eq!(names(&ctx, &all), vec!["Ada".to_string()]);
        assert_eq!(
            names(&ctx, &none),
            vec!["Ada".to_string(), "Alan".to_string(), "New".to_string()]
        );
    }

    #[test]
    fn subquery_count_predicates() {
        let (ctx, _) = seed_library7();
        // Authors with at least 2 books.
        let two_books = GraphPredicate7::Count {
            relationship: "books".to_string(),
            filter: None,
            op: CmpOp7::Ge,
            count: 2,
        };
        let (results, _) = fetch_graph7(&ctx, "Author", Some(&two_books), &[]).unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(
            results[0].object.values.get("name"),
            Some(&Value::String("Ada".to_string()))
        );
        // Authors with at least 1 book over 400 pages.
        let big_book = GraphPredicate7::Count {
            relationship: "books".to_string(),
            filter: Some(Box::new(GraphPredicate7::compare(
                "pages",
                CmpOp7::Gt,
                Value::Integer(400),
            ))),
            op: CmpOp7::Ge,
            count: 1,
        };
        let (results, _) = fetch_graph7(&ctx, "Author", Some(&big_book), &[]).unwrap();
        assert_eq!(results.len(), 1);
        // Publishers with exactly 2 books: Acme.
        let two = GraphPredicate7::Count {
            relationship: "books".to_string(),
            filter: None,
            op: CmpOp7::Eq,
            count: 2,
        };
        let (results, _) = fetch_graph7(&ctx, "Publisher", Some(&two), &[]).unwrap();
        assert_eq!(results.len(), 1);
    }

    #[test]
    fn predicate_composition_and_bad_paths() {
        let (ctx, report) = seed_library7();
        let ada_id = report.id_map["ada"];
        let authors = fetch_all7(&ctx, "Author");
        let ada = authors.iter().find(|a| a.id == ada_id).unwrap();
        let composed = GraphPredicate7::And(vec![
            GraphPredicate7::compare("name", CmpOp7::Eq, Value::String("Ada".to_string())),
            GraphPredicate7::Not(Box::new(GraphPredicate7::compare(
                "books.pages",
                CmpOp7::Lt,
                Value::Integer(50),
            ))),
        ]);
        assert!(matches_graph7(&ctx, ada, &composed).unwrap());
        let either = GraphPredicate7::Or(vec![
            GraphPredicate7::compare("name", CmpOp7::Eq, Value::String("Alan".to_string())),
            GraphPredicate7::compare("books.pages", CmpOp7::Gt, Value::Integer(400)),
        ]);
        assert!(matches_graph7(&ctx, ada, &either).unwrap());
        // Bad paths error instead of matching nothing.
        let bad = GraphPredicate7::compare("name.length", CmpOp7::Eq, Value::Integer(3));
        assert!(matches!(
            matches_graph7(&ctx, ada, &bad),
            Err(PersistenceError::UnknownAttribute { .. })
        ));
        let bad = GraphPredicate7::compare("books", CmpOp7::Eq, Value::Integer(1));
        assert!(matches!(
            matches_graph7(&ctx, ada, &bad),
            Err(PersistenceError::UnknownAttribute { .. })
        ));
        let bad = GraphPredicate7::compare("editor.name", CmpOp7::Eq, Value::String("x".into()));
        assert!(matches!(
            matches_graph7(&ctx, ada, &bad),
            Err(PersistenceError::UnknownAttribute { .. })
        ));
    }

    #[test]
    fn fetch_graph_prefetches_relationships() {
        let (ctx, _) = seed_library7();
        let (results, materialized) =
            fetch_graph7(&ctx, "Author", None, &["books", "books.publisher"]).unwrap();
        assert_eq!(results.len(), 2);
        // 2 authors + 3 books + 2 publishers reached
        // (Alan's book has none).
        assert_eq!(materialized, 2 + 3 + 2);
        let ada = results
            .iter()
            .find(|r| r.object.values.get("name") == Some(&Value::String("Ada".to_string())))
            .unwrap();
        assert_eq!(ada.prefetched["books"].len(), 2);
        assert_eq!(ada.prefetched["books.publisher"].len(), 2);
        // Filtered fetch prefetches only for matches.
        let alan_only = GraphPredicate7::compare(
            "name",
            CmpOp7::Eq,
            Value::String("Alan".to_string()),
        );
        let (results, materialized) =
            fetch_graph7(&ctx, "Author", Some(&alan_only), &["books"]).unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(materialized, 2);
        // A bad prefetch path errors before fetching.
        assert!(matches!(
            fetch_graph7(&ctx, "Author", None, &["name"]),
            Err(PersistenceError::UnknownAttribute { .. })
        ));
        assert!(matches!(
            fetch_graph7(&ctx, "Nope", None, &[]),
            Err(PersistenceError::UnknownEntity(_))
        ));
    }
}
