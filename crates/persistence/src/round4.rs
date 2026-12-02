//! Persistence round 4 (Milestone 76): fetched-results
//! diffing with object and section moves, batch insert with
//! conflict policies over the SQLite backend, consumer-aware
//! persistent-history pruning, and derived attribute
//! evaluation.
//!
//! The base `FetchedResultsController` reports inserts,
//! deletes, updates, and section inserts/deletes, but never a
//! move: an object that changes section or sort position shows
//! up as a delete plus an insert. `diff_fetched4` computes the
//! move-aware diff between two section snapshots the way
//! `NSFetchedResultsController` does, where a move means the
//! object's section changed or its order relative to the other
//! surviving objects changed; rows that only shift because a
//! neighbor was inserted or deleted are not moves. Batch
//! insert in round 2 stops at the first bad row; round 4 adds
//! the conflict policies `NSBatchInsertRequest` work needs
//! when rows carry a unique key. History pruning in round 2
//! deletes before a token blindly; round 4 tracks consumers
//! and prunes only what every consumer has passed.

use std::collections::HashMap;
use std::path::Path;

use crate::round2::HistoryStore;
use crate::{FetchRequest, FetchedResultsSection, ManagedObjectContext, PersistenceError, Value};

/// One object-level change between two fetched snapshots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObjectChange4 {
    Insert {
        id: u64,
        section: usize,
        row: usize,
    },
    Delete {
        id: u64,
        section: usize,
        row: usize,
    },
    Move {
        id: u64,
        from_section: usize,
        from_row: usize,
        to_section: usize,
        to_row: usize,
        /// True when the object's values also changed.
        updated: bool,
    },
    Update {
        id: u64,
        section: usize,
        row: usize,
    },
}

/// One section-level change between two fetched snapshots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SectionChange4 {
    Insert { name: String, index: usize },
    Delete { name: String, index: usize },
    Move { name: String, from: usize, to: usize },
}

/// The move-aware diff between two fetched snapshots. Object
/// changes are ordered deletes, moves, inserts, updates (the
/// order a table view applies them in); section changes are
/// ordered deletes, moves, inserts.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FetchedDiff4 {
    pub objects: Vec<ObjectChange4>,
    pub sections: Vec<SectionChange4>,
}

impl FetchedDiff4 {
    pub fn inserts(&self) -> usize {
        self.objects
            .iter()
            .filter(|c| matches!(c, ObjectChange4::Insert { .. }))
            .count()
    }

    pub fn deletes(&self) -> usize {
        self.objects
            .iter()
            .filter(|c| matches!(c, ObjectChange4::Delete { .. }))
            .count()
    }

    pub fn moves(&self) -> usize {
        self.objects
            .iter()
            .filter(|c| matches!(c, ObjectChange4::Move { .. }))
            .count()
    }

    pub fn updates(&self) -> usize {
        self.objects
            .iter()
            .filter(|c| {
                matches!(c, ObjectChange4::Update { .. })
                    || matches!(c, ObjectChange4::Move { updated: true, .. })
            })
            .count()
    }

    pub fn total_object_changes(&self) -> usize {
        self.objects.len()
    }

    pub fn is_empty(&self) -> bool {
        self.objects.is_empty() && self.sections.is_empty()
    }
}

/// Object id -> (section index, row, section name).
pub fn section_positions4(
    sections: &[FetchedResultsSection],
) -> HashMap<u64, (usize, usize, String)> {
    let mut out = HashMap::new();
    for (section, s) in sections.iter().enumerate() {
        for (row, id) in s.object_ids.iter().enumerate() {
            out.insert(*id, (section, row, s.name.clone()));
        }
    }
    out
}

fn flattened4(sections: &[FetchedResultsSection]) -> Vec<u64> {
    sections.iter().flat_map(|s| s.object_ids.iter().copied()).collect()
}

/// Snapshot every fetched object's values by id, for use as
/// the value side of a diff.
pub fn values_by_id4(
    ctx: &ManagedObjectContext,
    request: &FetchRequest,
) -> Result<HashMap<u64, HashMap<String, Value>>, PersistenceError> {
    Ok(ctx
        .fetch(request)?
        .into_iter()
        .map(|o| (o.id, o.values.clone()))
        .collect())
}

/// Compute the move-aware diff between two snapshots. An
/// object present in both is a move when its section name
/// changed or its position among the surviving objects
/// changed; pure row shifts from inserts and deletes are not
/// moves. `updated` is set when both value snapshots hold the
/// object and the values differ.
pub fn diff_fetched4(
    old_sections: &[FetchedResultsSection],
    new_sections: &[FetchedResultsSection],
    old_values: &HashMap<u64, HashMap<String, Value>>,
    new_values: &HashMap<u64, HashMap<String, Value>>,
) -> FetchedDiff4 {
    let old_pos = section_positions4(old_sections);
    let new_pos = section_positions4(new_sections);
    let old_flat = flattened4(old_sections);
    let new_flat = flattened4(new_sections);

    // Rank of each object among the objects that stay in its
    // section, in each snapshot. A rank change within the
    // same section is a real reorder; a section change is a
    // move by itself and needs no rank.
    fn object_section_ranks4(
        sections: &[FetchedResultsSection],
        other: &HashMap<u64, (usize, usize, String)>,
    ) -> HashMap<u64, usize> {
        let mut ranks = HashMap::new();
        for section in sections {
            let mut next = 0usize;
            for id in &section.object_ids {
                let stays = other
                    .get(id)
                    .is_some_and(|(_, _, name)| name == &section.name);
                if stays {
                    ranks.insert(*id, next);
                    next += 1;
                }
            }
        }
        ranks
    }
    let old_rank = object_section_ranks4(old_sections, &new_pos);
    let new_rank = object_section_ranks4(new_sections, &old_pos);

    let updated = |id: u64| match (old_values.get(&id), new_values.get(&id)) {
        (Some(a), Some(b)) => a != b,
        _ => false,
    };

    let mut deletes = Vec::new();
    let mut moves = Vec::new();
    let mut inserts = Vec::new();
    let mut updates = Vec::new();

    for id in &old_flat {
        if !new_pos.contains_key(id) {
            let (section, row, _) = &old_pos[id];
            deletes.push(ObjectChange4::Delete {
                id: *id,
                section: *section,
                row: *row,
            });
        }
    }
    for id in &new_flat {
        match old_pos.get(id) {
            None => {
                let (section, row, _) = &new_pos[id];
                inserts.push(ObjectChange4::Insert {
                    id: *id,
                    section: *section,
                    row: *row,
                });
            }
            Some((from_section, from_row, from_name)) => {
                let (to_section, to_row, to_name) = &new_pos[id];
                let moved = from_name != to_name
                    || matches!(
                        (old_rank.get(id), new_rank.get(id)),
                        (Some(a), Some(b)) if a != b
                    );
                if moved {
                    moves.push(ObjectChange4::Move {
                        id: *id,
                        from_section: *from_section,
                        from_row: *from_row,
                        to_section: *to_section,
                        to_row: *to_row,
                        updated: updated(*id),
                    });
                } else if updated(*id) {
                    updates.push(ObjectChange4::Update {
                        id: *id,
                        section: *to_section,
                        row: *to_row,
                    });
                }
            }
        }
    }

    // Section changes with the same relative-order rule: a
    // section moves only when its order among the surviving
    // sections changed.
    let old_names: Vec<&str> = old_sections.iter().map(|s| s.name.as_str()).collect();
    let new_names: Vec<&str> = new_sections.iter().map(|s| s.name.as_str()).collect();
    let old_index: HashMap<&str, usize> =
        old_names.iter().enumerate().map(|(i, n)| (*n, i)).collect();
    let new_index: HashMap<&str, usize> =
        new_names.iter().enumerate().map(|(i, n)| (*n, i)).collect();
    fn section_ranks4<'a>(
        names: &[&'a str],
        other: &HashMap<&str, usize>,
    ) -> HashMap<&'a str, usize> {
        let mut ranks = HashMap::new();
        let mut next = 0usize;
        for name in names {
            if other.contains_key(name) {
                ranks.insert(*name, next);
                next += 1;
            }
        }
        ranks
    }
    let old_srank = section_ranks4(&old_names, &new_index);
    let new_srank = section_ranks4(&new_names, &old_index);

    let mut section_changes = Vec::new();
    for (i, name) in old_names.iter().enumerate() {
        if !new_index.contains_key(name) {
            section_changes.push(SectionChange4::Delete {
                name: name.to_string(),
                index: i,
            });
        }
    }
    for (i, name) in new_names.iter().enumerate() {
        match old_index.get(name) {
            None => section_changes.push(SectionChange4::Insert {
                name: name.to_string(),
                index: i,
            }),
            Some(&from) => {
                if old_srank[name] != new_srank[name] {
                    section_changes.push(SectionChange4::Move {
                        name: name.to_string(),
                        from,
                        to: i,
                    });
                }
            }
        }
    }
    // Section order: deletes, moves, inserts.
    section_changes.sort_by_key(|c| match c {
        SectionChange4::Delete { .. } => 0,
        SectionChange4::Move { .. } => 1,
        SectionChange4::Insert { .. } => 2,
    });

    let mut objects = deletes;
    objects.extend(moves);
    objects.extend(inserts);
    objects.extend(updates);
    FetchedDiff4 {
        objects,
        sections: section_changes,
    }
}

/// Check the count invariant of a diff: old total plus inserts
/// minus deletes equals the new total.
pub fn diff_reconciles4(
    old_sections: &[FetchedResultsSection],
    new_sections: &[FetchedResultsSection],
    diff: &FetchedDiff4,
) -> bool {
    let old_total: usize = old_sections.iter().map(|s| s.object_ids.len()).sum();
    let new_total: usize = new_sections.iter().map(|s| s.object_ids.len()).sum();
    old_total + diff.inserts() == new_total + diff.deletes()
}

/// What a batch insert does when a row's unique key already
/// exists in the store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchConflictPolicy4 {
    /// Stop at the conflicting row with a `DuplicateItem`
    /// error. Rows before it stay inserted.
    Abort,
    /// Skip conflicting rows, and rows that fail validation,
    /// recording their indexes.
    Skip,
    /// Merge the row over the existing object with the same
    /// unique key. Validation errors still stop the batch.
    Replace,
}

/// Outcome of a policy batch insert.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BatchInsertReport4 {
    pub inserted: Vec<u64>,
    pub replaced: Vec<u64>,
    pub skipped_rows: Vec<usize>,
}

impl BatchInsertReport4 {
    pub fn total_written(&self) -> usize {
        self.inserted.len() + self.replaced.len()
    }
}

fn find_by_unique_key4(
    ctx: &ManagedObjectContext,
    entity: &str,
    key: &str,
    value: &Value,
) -> Result<Option<u64>, PersistenceError> {
    let request = FetchRequest {
        entity: entity.to_string(),
        predicate: Some((key.to_string(), value.clone())),
        filter: None,
        limit: None,
    };
    Ok(ctx.fetch(&request)?.first().map(|o| o.id))
}

/// Insert `rows` under a conflict policy. When `unique_key`
/// names an attribute, a row whose key value matches an
/// existing object (including one inserted earlier in this
/// batch) is a conflict and the policy decides its fate. A
/// row without the key, or a batch with no unique key, goes
/// through plain insert validation.
pub fn execute_batch_insert_policy4(
    ctx: &mut ManagedObjectContext,
    entity: &str,
    rows: Vec<HashMap<String, Value>>,
    unique_key: Option<&str>,
    policy: BatchConflictPolicy4,
) -> Result<BatchInsertReport4, PersistenceError> {
    let mut report = BatchInsertReport4::default();
    for (i, row) in rows.into_iter().enumerate() {
        let conflict = match unique_key.and_then(|key| row.get(key).map(|v| (key, v.clone()))) {
            Some((key, value)) => find_by_unique_key4(ctx, entity, key, &value)?,
            None => None,
        };
        if let Some(existing_id) = conflict {
            match policy {
                BatchConflictPolicy4::Abort => {
                    return Err(PersistenceError::DuplicateItem(format!(
                        "{entity} row {i} conflicts on unique key"
                    )));
                }
                BatchConflictPolicy4::Skip => {
                    report.skipped_rows.push(i);
                    continue;
                }
                BatchConflictPolicy4::Replace => {
                    ctx.update(entity, existing_id, row)?;
                    report.replaced.push(existing_id);
                    continue;
                }
            }
        }
        match ctx.insert(entity, row) {
            Ok(id) => report.inserted.push(id),
            Err(e) => match policy {
                BatchConflictPolicy4::Skip => report.skipped_rows.push(i),
                _ => return Err(e),
            },
        }
    }
    Ok(report)
}

/// Policy batch insert, then write the store through the
/// SQLite backend so the batch lands on disk.
pub fn batch_insert_and_save_sqlite4(
    ctx: &mut ManagedObjectContext,
    entity: &str,
    rows: Vec<HashMap<String, Value>>,
    unique_key: Option<&str>,
    policy: BatchConflictPolicy4,
    path: &Path,
) -> Result<BatchInsertReport4, PersistenceError> {
    let report = execute_batch_insert_policy4(ctx, entity, rows, unique_key, policy)?;
    ctx.save_sqlite(path)?;
    Ok(report)
}

/// Consumer-aware history pruning. Each registered consumer
/// holds the newest history token it has processed; pruning
/// deletes only transactions at or below the slowest
/// consumer's token, so no consumer loses history it has not
/// seen. With no consumers registered nothing is pruned.
#[derive(Debug, Clone, Default)]
pub struct HistoryPruner4 {
    consumers: HashMap<String, u64>,
}

/// Outcome of one prune pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PruneReport4 {
    pub pruned: usize,
    pub safe_token: u64,
    /// Per-consumer lag behind the store's current token,
    /// sorted by consumer name.
    pub lags: Vec<(String, u64)>,
}

impl HistoryPruner4 {
    pub fn new() -> HistoryPruner4 {
        HistoryPruner4::default()
    }

    /// Register a consumer at token 0 (nothing processed).
    /// Re-registering keeps the existing token.
    pub fn register(&mut self, consumer: &str) {
        self.consumers.entry(consumer.to_string()).or_insert(0);
    }

    /// Advance a consumer to `token`. Tokens only move
    /// forward; moving backward is an error, as is naming an
    /// unregistered consumer.
    pub fn advance(&mut self, consumer: &str, token: u64) -> Result<(), PersistenceError> {
        let current = self
            .consumers
            .get_mut(consumer)
            .ok_or_else(|| PersistenceError::NotFound(format!("history consumer {consumer}")))?;
        if token < *current {
            return Err(PersistenceError::InvalidModel(format!(
                "history token for {consumer} cannot move backward from {current} to {token}"
            )));
        }
        *current = token;
        Ok(())
    }

    pub fn token_of(&self, consumer: &str) -> Option<u64> {
        self.consumers.get(consumer).copied()
    }

    pub fn consumer_count(&self) -> usize {
        self.consumers.len()
    }

    /// The newest token every consumer has passed: the minimum
    /// consumer token, or 0 with no consumers.
    pub fn safe_token(&self) -> u64 {
        self.consumers.values().copied().min().unwrap_or(0)
    }

    /// Delete every transaction at or below the safe token
    /// and report per-consumer lag.
    pub fn prune(&self, store: &mut HistoryStore) -> PruneReport4 {
        let safe_token = self.safe_token();
        let pruned = store.delete_before(safe_token);
        let current = store.current_token();
        let mut lags: Vec<(String, u64)> = self
            .consumers
            .iter()
            .map(|(name, token)| (name.clone(), current.saturating_sub(*token)))
            .collect();
        lags.sort();
        PruneReport4 {
            pruned,
            safe_token,
            lags,
        }
    }
}

/// A derived attribute expression over an object's own values,
/// in the spirit of `NSDerivedAttributeDescription`.
#[derive(Debug, Clone, PartialEq)]
pub enum DerivedExpr4 {
    /// Join the present values, stringified, with a separator.
    Concat { keys: Vec<String>, separator: String },
    /// Sum the present numeric values.
    Sum { keys: Vec<String> },
    /// Multiply the present numeric values.
    Product { keys: Vec<String> },
    Upper { key: String },
    Lower { key: String },
    /// Character count of a string value.
    Length { key: String },
    /// The first present value.
    Coalesce { keys: Vec<String> },
    /// A numeric value times a factor.
    Scaled { key: String, factor: f64 },
}

/// One derived attribute: a name and how to compute it.
#[derive(Debug, Clone, PartialEq)]
pub struct DerivedAttribute4 {
    pub name: String,
    pub expr: DerivedExpr4,
}

fn stringify4(value: &Value) -> String {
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

fn numeric4(value: &Value) -> Option<(f64, bool)> {
    match value {
        Value::Integer(i) => Some((*i as f64, true)),
        Value::Double(d) => Some((*d, false)),
        Value::Date(d) => Some((*d, false)),
        _ => None,
    }
}

fn evaluate_expr4(values: &HashMap<String, Value>, expr: &DerivedExpr4) -> Option<Value> {
    match expr {
        DerivedExpr4::Concat { keys, separator } => {
            let parts: Vec<String> = keys
                .iter()
                .filter_map(|k| values.get(k))
                .map(stringify4)
                .collect();
            if parts.is_empty() {
                None
            } else {
                Some(Value::String(parts.join(separator)))
            }
        }
        DerivedExpr4::Sum { keys } => {
            let mut total = 0.0f64;
            let mut all_integer = true;
            let mut any = false;
            for key in keys {
                if let Some((n, is_int)) = values.get(key).and_then(numeric4) {
                    total += n;
                    all_integer &= is_int;
                    any = true;
                }
            }
            if !any {
                None
            } else if all_integer {
                Some(Value::Integer(total as i64))
            } else {
                Some(Value::Double(total))
            }
        }
        DerivedExpr4::Product { keys } => {
            let mut total = 1.0f64;
            let mut all_integer = true;
            let mut any = false;
            for key in keys {
                if let Some((n, is_int)) = values.get(key).and_then(numeric4) {
                    total *= n;
                    all_integer &= is_int;
                    any = true;
                }
            }
            if !any {
                None
            } else if all_integer {
                Some(Value::Integer(total as i64))
            } else {
                Some(Value::Double(total))
            }
        }
        DerivedExpr4::Upper { key } => match values.get(key) {
            Some(Value::String(s)) => Some(Value::String(s.to_uppercase())),
            _ => None,
        },
        DerivedExpr4::Lower { key } => match values.get(key) {
            Some(Value::String(s)) => Some(Value::String(s.to_lowercase())),
            _ => None,
        },
        DerivedExpr4::Length { key } => match values.get(key) {
            Some(Value::String(s)) => Some(Value::Integer(s.chars().count() as i64)),
            _ => None,
        },
        DerivedExpr4::Coalesce { keys } => {
            keys.iter().find_map(|k| values.get(k)).cloned()
        }
        DerivedExpr4::Scaled { key, factor } => values
            .get(key)
            .and_then(numeric4)
            .map(|(n, _)| Value::Double(n * factor)),
    }
}

/// Evaluate every derived attribute over one object's values.
/// Attributes whose inputs are missing or the wrong type are
/// absent from the result, not errors.
pub fn evaluate_derived4(
    values: &HashMap<String, Value>,
    derived: &[DerivedAttribute4],
) -> HashMap<String, Value> {
    derived
        .iter()
        .filter_map(|d| evaluate_expr4(values, &d.expr).map(|v| (d.name.clone(), v)))
        .collect()
}

/// Evaluate derived attributes for every object of `entity`
/// and write the results back through the context. The
/// derived attributes must be declared in the model, the same
/// way Core Data derived attributes are. Returns how many
/// objects were updated.
pub fn materialize_derived4(
    ctx: &mut ManagedObjectContext,
    entity: &str,
    derived: &[DerivedAttribute4],
) -> Result<usize, PersistenceError> {
    let request = FetchRequest {
        entity: entity.to_string(),
        predicate: None,
        filter: None,
        limit: None,
    };
    let pending: Vec<(u64, HashMap<String, Value>)> = ctx
        .fetch(&request)?
        .into_iter()
        .map(|o| (o.id, evaluate_derived4(&o.values, derived)))
        .filter(|(_, values)| !values.is_empty())
        .collect();
    let mut updated = 0;
    for (id, values) in pending {
        ctx.update(entity, id, values)?;
        updated += 1;
    }
    Ok(updated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::round2::HistoryKind;
    use crate::{Attribute, AttributeType, Entity, ManagedObjectModel};

    fn note_model() -> ManagedObjectModel {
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
                    Attribute {
                        name: "label".to_string(),
                        ty: AttributeType::String,
                        optional: true,
                    },
                ],
                relationships: vec![],
            }],
        }
    }

    fn note(title: &str, answer: i64) -> HashMap<String, Value> {
        HashMap::from([
            ("title".to_string(), Value::String(title.to_string())),
            ("answer".to_string(), Value::Integer(answer)),
        ])
    }

    fn section(name: &str, ids: Vec<u64>) -> FetchedResultsSection {
        FetchedResultsSection {
            name: name.to_string(),
            object_ids: ids,
        }
    }

    #[test]
    fn diff_reports_move_update_insert_delete() {
        let old = vec![section("a", vec![1, 2, 3]), section("b", vec![4])];
        // 2 moves to section b, 3 is deleted, 5 inserted, 1 updated.
        let new = vec![section("a", vec![1]), section("b", vec![4, 2, 5])];
        let old_values: HashMap<u64, HashMap<String, Value>> = HashMap::from([
            (1, note("one", 1)),
            (2, note("two", 2)),
            (3, note("three", 3)),
            (4, note("four", 4)),
        ]);
        let new_values: HashMap<u64, HashMap<String, Value>> = HashMap::from([
            (1, note("one!", 1)),
            (2, note("two", 2)),
            (4, note("four", 4)),
            (5, note("five", 5)),
        ]);
        let diff = diff_fetched4(&old, &new, &old_values, &new_values);
        assert_eq!(diff.deletes(), 1);
        assert_eq!(diff.inserts(), 1);
        assert_eq!(diff.moves(), 1);
        assert_eq!(diff.updates(), 1);
        assert!(diff.objects.contains(&ObjectChange4::Move {
            id: 2,
            from_section: 0,
            from_row: 1,
            to_section: 1,
            to_row: 1,
            updated: false,
        }));
        assert!(diff.objects.contains(&ObjectChange4::Update {
            id: 1,
            section: 0,
            row: 0,
        }));
        assert!(diff_reconciles4(&old, &new, &diff));
    }

    #[test]
    fn diff_row_shifts_are_not_moves() {
        // Inserting at the head shifts every row but reorders
        // nothing: only the insert is reported.
        let old = vec![section("", vec![1, 2, 3])];
        let new = vec![section("", vec![9, 1, 2, 3])];
        let empty = HashMap::new();
        let diff = diff_fetched4(&old, &new, &empty, &empty);
        assert_eq!(diff.moves(), 0);
        assert_eq!(diff.inserts(), 1);
        assert_eq!(diff.total_object_changes(), 1);
        // A genuine reorder is a move.
        let reordered = vec![section("", vec![3, 1, 2])];
        let diff = diff_fetched4(&old, &reordered, &empty, &empty);
        assert_eq!(diff.moves(), 3);
        assert_eq!(diff.inserts(), 0);
        assert_eq!(diff.deletes(), 0);
    }

    #[test]
    fn diff_section_insert_delete_and_move() {
        let old = vec![section("a", vec![1]), section("b", vec![2])];
        let new = vec![section("b", vec![2]), section("c", vec![3])];
        let empty = HashMap::new();
        let diff = diff_fetched4(&old, &new, &empty, &empty);
        assert!(diff.sections.contains(&SectionChange4::Delete {
            name: "a".to_string(),
            index: 0,
        }));
        assert!(diff.sections.contains(&SectionChange4::Insert {
            name: "c".to_string(),
            index: 1,
        }));
        // b only shifted because a vanished; not a move.
        assert!(!diff
            .sections
            .iter()
            .any(|c| matches!(c, SectionChange4::Move { .. })));
        // Swapping two surviving sections is a move for both.
        let swapped = vec![section("b", vec![2]), section("a", vec![1])];
        let diff = diff_fetched4(&old, &swapped, &empty, &empty);
        let moves = diff
            .sections
            .iter()
            .filter(|c| matches!(c, SectionChange4::Move { .. }))
            .count();
        assert_eq!(moves, 2);
    }

    #[test]
    fn batch_insert_skip_policy_skips_conflicts() {
        let mut ctx = ManagedObjectContext::new(note_model());
        let rows = vec![
            note("a", 1),
            note("b", 2),
            note("a", 3), // conflicts on title with row 0
            note("c", 4),
        ];
        let report = execute_batch_insert_policy4(
            &mut ctx,
            "Note",
            rows,
            Some("title"),
            BatchConflictPolicy4::Skip,
        )
        .unwrap();
        assert_eq!(report.inserted.len(), 3);
        assert_eq!(report.skipped_rows, vec![2]);
        let request = FetchRequest {
            entity: "Note".to_string(),
            predicate: Some(("title".to_string(), Value::String("a".to_string()))),
            filter: None,
            limit: None,
        };
        let found = ctx.fetch(&request).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].values["answer"], Value::Integer(1));
    }

    #[test]
    fn batch_insert_replace_policy_updates_existing() {
        let mut ctx = ManagedObjectContext::new(note_model());
        let first = ctx.insert("Note", note("a", 1)).unwrap();
        let report = execute_batch_insert_policy4(
            &mut ctx,
            "Note",
            vec![note("a", 42), note("b", 2)],
            Some("title"),
            BatchConflictPolicy4::Replace,
        )
        .unwrap();
        assert_eq!(report.replaced, vec![first]);
        assert_eq!(report.inserted.len(), 1);
        assert_eq!(report.total_written(), 2);
        let request = FetchRequest {
            entity: "Note".to_string(),
            predicate: Some(("title".to_string(), Value::String("a".to_string()))),
            filter: None,
            limit: None,
        };
        let found = ctx.fetch(&request).unwrap();
        assert_eq!(found[0].id, first);
        assert_eq!(found[0].values["answer"], Value::Integer(42));
    }

    #[test]
    fn batch_insert_abort_policy_stops_at_conflict() {
        let mut ctx = ManagedObjectContext::new(note_model());
        ctx.insert("Note", note("a", 1)).unwrap();
        let result = execute_batch_insert_policy4(
            &mut ctx,
            "Note",
            vec![note("b", 2), note("a", 3), note("c", 4)],
            Some("title"),
            BatchConflictPolicy4::Abort,
        );
        assert!(matches!(result, Err(PersistenceError::DuplicateItem(_))));
        // Row 0 landed before the conflict; row 2 never ran.
        let request = FetchRequest {
            entity: "Note".to_string(),
            predicate: None,
            filter: None,
            limit: None,
        };
        assert_eq!(ctx.fetch(&request).unwrap().len(), 2);
    }

    #[test]
    fn batch_insert_skip_policy_survives_sqlite_round_trip() {
        let mut ctx = ManagedObjectContext::new(note_model());
        let path = std::env::temp_dir().join("ios-runtime-m76-batch.sqlite");
        let rows = vec![note("x", 1), note("x", 2), note("y", 3)];
        let report = batch_insert_and_save_sqlite4(
            &mut ctx,
            "Note",
            rows,
            Some("title"),
            BatchConflictPolicy4::Skip,
            &path,
        )
        .unwrap();
        assert_eq!(report.inserted.len(), 2);
        let mut loaded = ManagedObjectContext::new(note_model());
        loaded.load_sqlite(&path).unwrap();
        let request = FetchRequest {
            entity: "Note".to_string(),
            predicate: None,
            filter: None,
            limit: None,
        };
        assert_eq!(loaded.fetch(&request).unwrap().len(), 2);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn history_pruner_respects_slowest_consumer() {
        let mut store = HistoryStore::new();
        for id in 1..=10u64 {
            store.record(HistoryKind::Inserted, "Note", id);
        }
        let mut pruner = HistoryPruner4::new();
        pruner.register("sync");
        pruner.register("audit");
        pruner.advance("sync", 8).unwrap();
        pruner.advance("audit", 3).unwrap();
        assert_eq!(pruner.safe_token(), 3);
        let report = pruner.prune(&mut store);
        assert_eq!(report.pruned, 3);
        assert_eq!(report.safe_token, 3);
        assert_eq!(store.len(), 7);
        assert_eq!(
            report.lags,
            vec![("audit".to_string(), 7), ("sync".to_string(), 2)]
        );
        // The slowest consumer can still read everything it missed.
        assert_eq!(store.fetch_since(3).len(), 7);
        // Tokens never move backward.
        assert!(pruner.advance("audit", 2).is_err());
        assert!(pruner.advance("ghost", 1).is_err());
        pruner.advance("audit", 10).unwrap();
        let report = pruner.prune(&mut store);
        assert_eq!(report.safe_token, 8);
        assert_eq!(report.pruned, 5);
        assert_eq!(store.len(), 2);
    }

    #[test]
    fn history_pruner_without_consumers_prunes_nothing() {
        let mut store = HistoryStore::new();
        store.record(HistoryKind::Updated, "Note", 1);
        let pruner = HistoryPruner4::new();
        let report = pruner.prune(&mut store);
        assert_eq!(report.pruned, 0);
        assert_eq!(store.len(), 1);
    }

    #[test]
    fn derived_attributes_evaluate() {
        let values = note("hello", 6);
        let derived = vec![
            DerivedAttribute4 {
                name: "shout".to_string(),
                expr: DerivedExpr4::Upper {
                    key: "title".to_string(),
                },
            },
            DerivedAttribute4 {
                name: "len".to_string(),
                expr: DerivedExpr4::Length {
                    key: "title".to_string(),
                },
            },
            DerivedAttribute4 {
                name: "label".to_string(),
                expr: DerivedExpr4::Concat {
                    keys: vec!["title".to_string(), "answer".to_string()],
                    separator: ":".to_string(),
                },
            },
            DerivedAttribute4 {
                name: "scaled".to_string(),
                expr: DerivedExpr4::Scaled {
                    key: "answer".to_string(),
                    factor: 0.5,
                },
            },
            DerivedAttribute4 {
                name: "missing".to_string(),
                expr: DerivedExpr4::Upper {
                    key: "nope".to_string(),
                },
            },
        ];
        let out = evaluate_derived4(&values, &derived);
        assert_eq!(out["shout"], Value::String("HELLO".to_string()));
        assert_eq!(out["len"], Value::Integer(5));
        assert_eq!(out["label"], Value::String("hello:6".to_string()));
        assert_eq!(out["scaled"], Value::Double(3.0));
        assert!(!out.contains_key("missing"));
    }

    #[test]
    fn derived_attributes_materialize_into_context() {
        let mut ctx = ManagedObjectContext::new(note_model());
        ctx.insert("Note", note("abc", 1)).unwrap();
        ctx.insert("Note", note("de", 2)).unwrap();
        let derived = vec![DerivedAttribute4 {
            name: "label".to_string(),
            expr: DerivedExpr4::Upper {
                key: "title".to_string(),
            },
        }];
        let updated = materialize_derived4(&mut ctx, "Note", &derived).unwrap();
        assert_eq!(updated, 2);
        let request = FetchRequest {
            entity: "Note".to_string(),
            predicate: Some(("label".to_string(), Value::String("ABC".to_string()))),
            filter: None,
            limit: None,
        };
        assert_eq!(ctx.fetch(&request).unwrap().len(), 1);
    }
}
