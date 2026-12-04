//! Persistence round 11 (Milestone 104):
//! `BatchInsert11`, batch inserts with conflict
//! resolution (fail atomically, skip, field-level
//! merge, or replace, with every conflict reported);
//! `diff_fetched11`, fetched-results change diffing
//! (inserts, deletes, updates, and moves computed
//! over ordered id lists, with an apply function that
//! reconstructs the new list); `MigrationRun11`,
//! checkpointed store migration (steps run in order,
//! a failure leaves the checkpoint at the last
//! completed step, and resume skips completed steps);
//! and `plan_query11`, query-plan index selection
//! (full scan versus index scan by estimated rows
//! examined, composite-index prefix usability, and
//! sort satisfaction by index order).

use std::collections::{BTreeMap, HashMap, HashSet};

// ---------------------------------------------------------------------
// Batch insert conflict resolution
// ---------------------------------------------------------------------

/// One record in a batch: a unique key and fields.
/// A `None` field value is a null.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchRecord11 {
    pub key: String,
    pub fields: BTreeMap<String, Option<String>>,
}

impl BatchRecord11 {
    pub fn new11(key: &str, fields: &[(&str, Option<&str>)]) -> Self {
        Self {
            key: key.to_string(),
            fields: fields
                .iter()
                .map(|(k, v)| (k.to_string(), v.map(|s| s.to_string())))
                .collect(),
        }
    }
}

/// How a batch insert treats a key that already
/// exists (the `NSBatchInsertRequest` conflict
/// policies, extended with merge).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictPolicy11 {
    /// Reject the whole batch, store untouched.
    Fail,
    /// Insert only non-conflicting records.
    Skip,
    /// Field-level merge: incoming non-null values
    /// win, existing values survive incoming nulls.
    Merge,
    /// Incoming record replaces the existing one.
    Replace,
}

/// The outcome of one batch insert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchOutcome11 {
    pub inserted: Vec<String>,
    pub skipped: Vec<String>,
    pub merged: Vec<String>,
    pub replaced: Vec<String>,
    pub conflicts: Vec<String>,
    /// True when the Fail policy rejected the batch.
    pub rejected: bool,
}

/// A keyed record store receiving batch inserts.
#[derive(Debug, Default)]
pub struct BatchStore11 {
    records: BTreeMap<String, BatchRecord11>,
}

impl BatchStore11 {
    pub fn new11() -> Self {
        Self::default()
    }

    pub fn get11(&self, key: &str) -> Option<&BatchRecord11> {
        self.records.get(key)
    }

    pub fn len11(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty11(&self) -> bool {
        self.records.is_empty()
    }

    pub fn keys11(&self) -> Vec<String> {
        self.records.keys().cloned().collect()
    }

    /// Insert a batch under a conflict policy.
    /// Duplicate keys inside the batch itself count as
    /// conflicts against the first occurrence. The
    /// Fail policy is atomic: any conflict rejects the
    /// whole batch with the store untouched.
    pub fn insert_batch11(
        &mut self,
        batch: &[BatchRecord11],
        policy: ConflictPolicy11,
    ) -> BatchOutcome11 {
        let mut outcome = BatchOutcome11 {
            inserted: Vec::new(),
            skipped: Vec::new(),
            merged: Vec::new(),
            replaced: Vec::new(),
            conflicts: Vec::new(),
            rejected: false,
        };
        // Find every conflict first: a key already in
        // the store, or repeated inside the batch.
        let mut seen: HashSet<&str> = HashSet::new();
        for record in batch {
            if self.records.contains_key(&record.key) || !seen.insert(&record.key) {
                outcome.conflicts.push(record.key.clone());
            }
        }
        if policy == ConflictPolicy11::Fail && !outcome.conflicts.is_empty() {
            outcome.rejected = true;
            return outcome;
        }
        for record in batch {
            let exists = self.records.contains_key(&record.key);
            if !exists {
                self.records.insert(record.key.clone(), record.clone());
                outcome.inserted.push(record.key.clone());
                continue;
            }
            match policy {
                ConflictPolicy11::Fail => unreachable!("fail rejects above"),
                ConflictPolicy11::Skip => outcome.skipped.push(record.key.clone()),
                ConflictPolicy11::Replace => {
                    self.records.insert(record.key.clone(), record.clone());
                    outcome.replaced.push(record.key.clone());
                }
                ConflictPolicy11::Merge => {
                    let existing = self.records.get_mut(&record.key).unwrap();
                    for (field, value) in &record.fields {
                        if value.is_some() {
                            existing.fields.insert(field.clone(), value.clone());
                        } else {
                            existing.fields.entry(field.clone()).or_insert(None);
                        }
                    }
                    outcome.merged.push(record.key.clone());
                }
            }
        }
        outcome
    }
}

// ---------------------------------------------------------------------
// Fetched-results diffing
// ---------------------------------------------------------------------

/// One fetched result: a stable id and a content
/// hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedItem11 {
    pub id: String,
    pub hash: u64,
}

impl FetchedItem11 {
    pub fn new11(id: &str, hash: u64) -> Self {
        Self {
            id: id.to_string(),
            hash,
        }
    }
}

/// One change in a fetched-results diff. Indexes are
/// positions in the old list for deletes, the new
/// list for inserts and updates, and (old, new) for
/// moves, matching `NSFetchedResultsController`
/// change reporting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchedChange11 {
    Insert { index: usize, id: String },
    Delete { index: usize, id: String },
    Update { index: usize, id: String },
    Move { from: usize, to: usize, id: String },
}

/// Diff two ordered result lists. Deletes and inserts
/// come from id set differences; updates from hash
/// changes; moves are the common ids outside the
/// longest subsequence that keeps its relative order,
/// so index shifts caused by inserts and deletes are
/// not reported as moves.
pub fn diff_fetched11(
    old: &[FetchedItem11],
    new: &[FetchedItem11],
) -> Vec<FetchedChange11> {
    let old_pos: HashMap<&str, usize> = old
        .iter()
        .enumerate()
        .map(|(i, item)| (item.id.as_str(), i))
        .collect();
    let new_pos: HashMap<&str, usize> = new
        .iter()
        .enumerate()
        .map(|(i, item)| (item.id.as_str(), i))
        .collect();
    let mut changes = Vec::new();

    for (index, item) in old.iter().enumerate() {
        if !new_pos.contains_key(item.id.as_str()) {
            changes.push(FetchedChange11::Delete {
                index,
                id: item.id.clone(),
            });
        }
    }
    for (index, item) in new.iter().enumerate() {
        match old_pos.get(item.id.as_str()) {
            None => changes.push(FetchedChange11::Insert {
                index,
                id: item.id.clone(),
            }),
            Some(&old_index) => {
                if old[old_index].hash != item.hash {
                    changes.push(FetchedChange11::Update {
                        index,
                        id: item.id.clone(),
                    });
                }
            }
        }
    }
    // Moves: common ids in new order, mapped to old
    // positions; the longest increasing subsequence
    // keeps its relative order and does not move.
    let common: Vec<(&str, usize, usize)> = new
        .iter()
        .enumerate()
        .filter_map(|(new_index, item)| {
            old_pos
                .get(item.id.as_str())
                .map(|&old_index| (item.id.as_str(), old_index, new_index))
        })
        .collect();
    let stationary = longest_increasing11(&common);
    for (position, (id, old_index, new_index)) in common.iter().enumerate() {
        if !stationary.contains(&position) {
            changes.push(FetchedChange11::Move {
                from: *old_index,
                to: *new_index,
                id: id.to_string(),
            });
        }
    }
    changes
}

/// Positions of one longest strictly increasing
/// subsequence over the old-position sequence.
fn longest_increasing11(common: &[(&str, usize, usize)]) -> HashSet<usize> {
    let n = common.len();
    if n == 0 {
        return HashSet::new();
    }
    let mut length = vec![1usize; n];
    let mut prev: Vec<Option<usize>> = vec![None; n];
    let mut best = 0;
    for i in 0..n {
        for j in 0..i {
            if common[j].1 < common[i].1 && length[j] + 1 > length[i] {
                length[i] = length[j] + 1;
                prev[i] = Some(j);
            }
        }
        if length[i] > length[best] {
            best = i;
        }
    }
    let mut keep = HashSet::new();
    let mut cursor = Some(best);
    while let Some(i) = cursor {
        keep.insert(i);
        cursor = prev[i];
    }
    keep
}

/// Apply a diff to the old list, reconstructing the
/// new list's ids and hashes. Inserts take their
/// hash from `new_hashes`; updates refresh hashes.
pub fn apply_diff11(
    old: &[FetchedItem11],
    changes: &[FetchedChange11],
    new_hashes: &HashMap<String, u64>,
) -> Vec<FetchedItem11> {
    let mut deleted: HashSet<&str> = HashSet::new();
    let mut moved: HashMap<&str, usize> = HashMap::new();
    let mut updated: HashSet<&str> = HashSet::new();
    let mut inserts: Vec<(usize, &str)> = Vec::new();
    for change in changes {
        match change {
            FetchedChange11::Delete { id, .. } => {
                deleted.insert(id);
            }
            FetchedChange11::Move { id, to, .. } => {
                moved.insert(id, *to);
            }
            FetchedChange11::Update { id, .. } => {
                updated.insert(id);
            }
            FetchedChange11::Insert { index, id } => inserts.push((*index, id)),
        }
    }
    // Survivors in old order, minus deletes and moves.
    let mut survivors: Vec<FetchedItem11> = old
        .iter()
        .filter(|item| !deleted.contains(item.id.as_str()) && !moved.contains_key(item.id.as_str()))
        .map(|item| {
            let mut item = item.clone();
            if updated.contains(item.id.as_str()) {
                if let Some(hash) = new_hashes.get(&item.id) {
                    item.hash = *hash;
                }
            }
            item
        })
        .collect();
    // Place moves and inserts at their new indexes,
    // lowest first; each placement shifts survivors.
    let mut placements: Vec<(usize, FetchedItem11)> = inserts
        .into_iter()
        .map(|(index, id)| {
            (
                index,
                FetchedItem11 {
                    id: id.to_string(),
                    hash: new_hashes.get(id).copied().unwrap_or(0),
                },
            )
        })
        .collect();
    for (id, to) in &moved {
        let mut item = old.iter().find(|i| i.id == *id).unwrap().clone();
        if updated.contains(*id) {
            if let Some(hash) = new_hashes.get(*id) {
                item.hash = *hash;
            }
        }
        placements.push((*to, item));
    }
    placements.sort_by_key(|(index, _)| *index);
    for (index, item) in placements {
        survivors.insert(index.min(survivors.len()), item);
    }
    survivors
}

// ---------------------------------------------------------------------
// Checkpointed migration
// ---------------------------------------------------------------------

/// One migration step.
#[derive(Debug, Clone)]
pub struct MigrationStep11 {
    pub name: String,
    /// Whether this attempt at the step fails (the
    /// caller models the failure; the runner records
    /// the checkpoint behavior).
    pub fails: bool,
}

impl MigrationStep11 {
    pub fn new11(name: &str) -> Self {
        Self {
            name: name.to_string(),
            fails: false,
        }
    }

    pub fn failing11(name: &str) -> Self {
        Self {
            name: name.to_string(),
            fails: true,
        }
    }
}

/// The result of running (or resuming) a migration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MigrationOutcome11 {
    Complete { steps_run: usize },
    Failed { step: String, checkpoint: usize },
}

/// A checkpointed migration runner. Steps run in
/// order; after each step the checkpoint advances. A
/// failing step stops the run with the checkpoint at
/// the last completed step; resuming continues from
/// the checkpoint and never re-runs a completed step.
#[derive(Debug)]
pub struct MigrationRun11 {
    steps: Vec<MigrationStep11>,
    checkpoint: usize,
    run_counts: Vec<u64>,
}

impl MigrationRun11 {
    pub fn new11(steps: Vec<MigrationStep11>) -> Self {
        let counts = vec![0; steps.len()];
        Self {
            steps,
            checkpoint: 0,
            run_counts: counts,
        }
    }

    pub fn checkpoint11(&self) -> usize {
        self.checkpoint
    }

    pub fn progress11(&self) -> f64 {
        if self.steps.is_empty() {
            return 1.0;
        }
        self.checkpoint as f64 / self.steps.len() as f64
    }

    pub fn run_count11(&self, step: usize) -> u64 {
        self.run_counts.get(step).copied().unwrap_or(0)
    }

    pub fn is_complete11(&self) -> bool {
        self.checkpoint >= self.steps.len()
    }

    /// Run from the checkpoint. `fixed` names steps
    /// whose failure has been repaired since the last
    /// attempt; a step still failing stops the run.
    pub fn run11(&mut self, fixed: &HashSet<String>) -> MigrationOutcome11 {
        let mut steps_run = 0;
        while self.checkpoint < self.steps.len() {
            let step = &self.steps[self.checkpoint];
            self.run_counts[self.checkpoint] += 1;
            if step.fails && !fixed.contains(&step.name) {
                return MigrationOutcome11::Failed {
                    step: step.name.clone(),
                    checkpoint: self.checkpoint,
                };
            }
            self.checkpoint += 1;
            steps_run += 1;
        }
        MigrationOutcome11::Complete { steps_run }
    }

    /// Rewind to a checkpoint (for example after
    /// restoring a backup). Rewinding past completed
    /// steps makes them run again on the next run.
    pub fn rewind11(&mut self, checkpoint: usize) {
        self.checkpoint = checkpoint.min(self.steps.len());
    }
}

// ---------------------------------------------------------------------
// Query plan selection
// ---------------------------------------------------------------------

/// Table statistics for planning.
#[derive(Debug, Clone)]
pub struct TableStats11 {
    pub rows: u64,
    /// Distinct values per column.
    pub cardinality: BTreeMap<String, u64>,
    /// Indexes as ordered column lists.
    pub indexes: Vec<Vec<String>>,
}

/// One predicate term.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Predicate11 {
    Eq(String),
    Range(String),
}

/// A query: predicate terms and an optional sort
/// column (ascending).
#[derive(Debug, Clone)]
pub struct Query11 {
    pub predicates: Vec<Predicate11>,
    pub sort: Option<String>,
}

/// The chosen plan.
#[derive(Debug, Clone, PartialEq)]
pub struct QueryPlan11 {
    /// The index used, or `None` for a full scan.
    pub index: Option<Vec<String>>,
    pub estimated_rows: f64,
    pub sort_needed: bool,
    /// Predicate columns the index could not use.
    pub residual: Vec<String>,
}

/// Choose between a full scan and the best index.
/// An index is usable when a prefix of its columns
/// carries equality predicates, optionally followed
/// by one range column; estimated rows divide by each
/// equality column's cardinality (a range divides by
/// 4). The index wins when it examines fewer rows
/// than the scan, and an index whose column order
/// starts with the equality prefix and then the sort
/// column satisfies the sort.
pub fn plan_query11(stats: &TableStats11, query: &Query11) -> QueryPlan11 {
    let eq_columns: HashSet<&str> = query
        .predicates
        .iter()
        .filter_map(|p| match p {
            Predicate11::Eq(c) => Some(c.as_str()),
            _ => None,
        })
        .collect();
    let range_columns: HashSet<&str> = query
        .predicates
        .iter()
        .filter_map(|p| match p {
            Predicate11::Range(c) => Some(c.as_str()),
            _ => None,
        })
        .collect();

    let mut best: Option<QueryPlan11> = None;
    for index in &stats.indexes {
        // Usable prefix: equality columns, then at
        // most one range column.
        let mut used = 0;
        let mut estimate = stats.rows as f64;
        let mut used_columns: Vec<&str> = Vec::new();
        for column in index {
            if eq_columns.contains(column.as_str()) {
                let card = stats.cardinality.get(column).copied().unwrap_or(1).max(1);
                estimate /= card as f64;
                used += 1;
                used_columns.push(column);
            } else if range_columns.contains(column.as_str()) {
                estimate /= 4.0;
                used += 1;
                used_columns.push(column);
                break;
            } else {
                break;
            }
        }
        if used == 0 {
            continue;
        }
        // Sort is satisfied when the index columns
        // after the equality prefix start with the sort
        // column (and no range term consumed it).
        let sort_needed = match &query.sort {
            None => false,
            Some(sort_col) => {
                let eq_prefix = index
                    .iter()
                    .take_while(|c| eq_columns.contains(c.as_str()))
                    .count();
                !(index.get(eq_prefix).map(|c| c.as_str()) == Some(sort_col.as_str())
                    && !range_columns.contains(sort_col.as_str()))
            }
        };
        let residual: Vec<String> = query
            .predicates
            .iter()
            .map(|p| match p {
                Predicate11::Eq(c) | Predicate11::Range(c) => c.clone(),
            })
            .filter(|c| !used_columns.contains(&c.as_str()))
            .collect();
        let plan = QueryPlan11 {
            index: Some(index.clone()),
            estimated_rows: estimate.max(1.0),
            sort_needed,
            residual,
        };
        let better = match &best {
            None => true,
            Some(current) => {
                plan.estimated_rows < current.estimated_rows
                    || (plan.estimated_rows == current.estimated_rows
                        && !plan.sort_needed
                        && current.sort_needed)
            }
        };
        if better {
            best = Some(plan);
        }
    }
    match best {
        Some(plan) if plan.estimated_rows < stats.rows as f64 => plan,
        _ => QueryPlan11 {
            index: None,
            estimated_rows: stats.rows as f64,
            sort_needed: query.sort.is_some(),
            residual: query
                .predicates
                .iter()
                .map(|p| match p {
                    Predicate11::Eq(c) | Predicate11::Range(c) => c.clone(),
                })
                .collect(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(key: &str, fields: &[(&str, Option<&str>)]) -> BatchRecord11 {
        BatchRecord11::new11(key, fields)
    }

    #[test]
    fn batch_fail_is_atomic() {
        let mut store = BatchStore11::new11();
        store.insert_batch11(&[rec("a", &[("v", Some("1"))])], ConflictPolicy11::Fail);
        let outcome = store.insert_batch11(
            &[
                rec("b", &[("v", Some("2"))]),
                rec("a", &[("v", Some("3"))]),
            ],
            ConflictPolicy11::Fail,
        );
        assert!(outcome.rejected);
        assert_eq!(outcome.conflicts, vec!["a"]);
        // Nothing landed, not even the clean record.
        assert_eq!(store.len11(), 1);
        assert!(store.get11("b").is_none());
        assert_eq!(store.get11("a").unwrap().fields["v"], Some("1".into()));
    }

    #[test]
    fn batch_skip_and_replace() {
        let mut store = BatchStore11::new11();
        store.insert_batch11(&[rec("a", &[("v", Some("1"))])], ConflictPolicy11::Skip);
        let outcome = store.insert_batch11(
            &[
                rec("a", &[("v", Some("9"))]),
                rec("b", &[("v", Some("2"))]),
            ],
            ConflictPolicy11::Skip,
        );
        assert_eq!(outcome.skipped, vec!["a"]);
        assert_eq!(outcome.inserted, vec!["b"]);
        assert_eq!(store.get11("a").unwrap().fields["v"], Some("1".into()));

        let outcome = store.insert_batch11(
            &[rec("a", &[("w", Some("x"))])],
            ConflictPolicy11::Replace,
        );
        assert_eq!(outcome.replaced, vec!["a"]);
        // Replace drops fields the incoming record
        // lacks.
        assert!(!store.get11("a").unwrap().fields.contains_key("v"));
        assert_eq!(store.get11("a").unwrap().fields["w"], Some("x".into()));
    }

    #[test]
    fn batch_merge_keeps_existing_under_nulls() {
        let mut store = BatchStore11::new11();
        store.insert_batch11(
            &[rec("a", &[("name", Some("old")), ("city", Some("Pune"))])],
            ConflictPolicy11::Merge,
        );
        let outcome = store.insert_batch11(
            &[rec("a", &[("name", Some("new")), ("city", None), ("zip", Some("411001"))])],
            ConflictPolicy11::Merge,
        );
        assert_eq!(outcome.merged, vec!["a"]);
        let record = store.get11("a").unwrap();
        assert_eq!(record.fields["name"], Some("new".into()));
        assert_eq!(record.fields["city"], Some("Pune".into()));
        assert_eq!(record.fields["zip"], Some("411001".into()));
    }

    #[test]
    fn batch_internal_duplicates_conflict() {
        let mut store = BatchStore11::new11();
        let outcome = store.insert_batch11(
            &[
                rec("a", &[("v", Some("1"))]),
                rec("a", &[("v", Some("2"))]),
            ],
            ConflictPolicy11::Skip,
        );
        assert_eq!(outcome.conflicts, vec!["a"]);
        assert_eq!(outcome.inserted, vec!["a"]);
        assert_eq!(outcome.skipped, vec!["a"]);
        assert_eq!(store.get11("a").unwrap().fields["v"], Some("1".into()));
    }

    fn items(ids: &[(&str, u64)]) -> Vec<FetchedItem11> {
        ids.iter().map(|(id, h)| FetchedItem11::new11(id, *h)).collect()
    }

    #[test]
    fn fetched_diff_insert_delete_update() {
        let old = items(&[("a", 1), ("b", 1), ("c", 1)]);
        let new = items(&[("a", 1), ("c", 2), ("d", 1)]);
        let changes = diff_fetched11(&old, &new);
        assert!(changes.contains(&FetchedChange11::Delete {
            index: 1,
            id: "b".into()
        }));
        assert!(changes.contains(&FetchedChange11::Insert {
            index: 2,
            id: "d".into()
        }));
        assert!(changes.contains(&FetchedChange11::Update {
            index: 1,
            id: "c".into()
        }));
        // c shifted index only because b left: no move.
        assert!(!changes
            .iter()
            .any(|c| matches!(c, FetchedChange11::Move { .. })));
        let hashes: HashMap<String, u64> =
            new.iter().map(|i| (i.id.clone(), i.hash)).collect();
        assert_eq!(apply_diff11(&old, &changes, &hashes), new);
    }

    #[test]
    fn fetched_diff_moves() {
        let old = items(&[("a", 1), ("b", 1), ("c", 1), ("d", 1)]);
        let new = items(&[("c", 1), ("a", 1), ("b", 1), ("d", 1)]);
        let changes = diff_fetched11(&old, &new);
        let moves: Vec<&FetchedChange11> = changes
            .iter()
            .filter(|c| matches!(c, FetchedChange11::Move { .. }))
            .collect();
        assert_eq!(moves.len(), 1);
        assert_eq!(
            moves[0],
            &FetchedChange11::Move {
                from: 2,
                to: 0,
                id: "c".into()
            }
        );
        let hashes: HashMap<String, u64> =
            new.iter().map(|i| (i.id.clone(), i.hash)).collect();
        assert_eq!(apply_diff11(&old, &changes, &hashes), new);
    }

    #[test]
    fn fetched_diff_combined_roundtrip() {
        let old = items(&[("a", 1), ("b", 1), ("c", 1), ("d", 1), ("e", 1)]);
        let new = items(&[("e", 2), ("a", 1), ("x", 1), ("c", 1)]);
        let changes = diff_fetched11(&old, &new);
        let hashes: HashMap<String, u64> =
            new.iter().map(|i| (i.id.clone(), i.hash)).collect();
        assert_eq!(apply_diff11(&old, &changes, &hashes), new);
        // Identical lists diff empty.
        assert!(diff_fetched11(&old, &old).is_empty());
    }

    #[test]
    fn migration_checkpoint_resume() {
        let mut run = MigrationRun11::new11(vec![
            MigrationStep11::new11("create"),
            MigrationStep11::failing11("backfill"),
            MigrationStep11::new11("index"),
        ]);
        let outcome = run.run11(&HashSet::new());
        assert_eq!(
            outcome,
            MigrationOutcome11::Failed {
                step: "backfill".into(),
                checkpoint: 1
            }
        );
        assert_eq!(run.run_count11(0), 1);
        assert_eq!(run.run_count11(1), 1);
        assert!((run.progress11() - 1.0 / 3.0).abs() < 1e-9);
        // Resume with the failure fixed: completed
        // steps do not re-run.
        let fixed: HashSet<String> = ["backfill".to_string()].into_iter().collect();
        let outcome = run.run11(&fixed);
        assert_eq!(outcome, MigrationOutcome11::Complete { steps_run: 2 });
        assert_eq!(run.run_count11(0), 1);
        assert_eq!(run.run_count11(1), 2);
        assert!(run.is_complete11());
        // Running a complete migration is a no-op.
        assert_eq!(
            run.run11(&fixed),
            MigrationOutcome11::Complete { steps_run: 0 }
        );
    }

    #[test]
    fn migration_rewind_reruns() {
        let mut run = MigrationRun11::new11(vec![
            MigrationStep11::new11("a"),
            MigrationStep11::new11("b"),
        ]);
        run.run11(&HashSet::new());
        run.rewind11(1);
        assert_eq!(run.checkpoint11(), 1);
        let outcome = run.run11(&HashSet::new());
        assert_eq!(outcome, MigrationOutcome11::Complete { steps_run: 1 });
        assert_eq!(run.run_count11(1), 2);
    }

    fn stats() -> TableStats11 {
        TableStats11 {
            rows: 100_000,
            cardinality: [
                ("city".to_string(), 100),
                ("zip".to_string(), 10_000),
                ("name".to_string(), 50_000),
                ("age".to_string(), 80),
            ]
            .into_iter()
            .collect(),
            indexes: vec![
                vec!["city".into(), "name".into()],
                vec!["zip".into()],
                vec!["age".into()],
            ],
        }
    }

    #[test]
    fn query_plan_picks_selective_index() {
        let plan = plan_query11(
            &stats(),
            &Query11 {
                predicates: vec![Predicate11::Eq("zip".into())],
                sort: None,
            },
        );
        assert_eq!(plan.index, Some(vec!["zip".to_string()]));
        assert_eq!(plan.estimated_rows, 10.0);
        assert!(!plan.sort_needed);
        assert!(plan.residual.is_empty());
    }

    #[test]
    fn query_plan_composite_prefix_and_sort() {
        // city equality + name sort: the composite
        // index serves both.
        let plan = plan_query11(
            &stats(),
            &Query11 {
                predicates: vec![Predicate11::Eq("city".into())],
                sort: Some("name".into()),
            },
        );
        assert_eq!(
            plan.index,
            Some(vec!["city".to_string(), "name".to_string()])
        );
        assert_eq!(plan.estimated_rows, 1000.0);
        assert!(!plan.sort_needed);
        // Sorting by age is not satisfied by that index.
        let plan = plan_query11(
            &stats(),
            &Query11 {
                predicates: vec![Predicate11::Eq("city".into())],
                sort: Some("age".into()),
            },
        );
        assert!(plan.sort_needed);
        // A name-only predicate cannot use the composite
        // index (prefix rule): full scan.
        let plan = plan_query11(
            &stats(),
            &Query11 {
                predicates: vec![Predicate11::Eq("name".into())],
                sort: None,
            },
        );
        assert_eq!(plan.index, None);
        assert_eq!(plan.residual, vec!["name"]);
    }

    #[test]
    fn query_plan_range_and_residual() {
        let plan = plan_query11(
            &stats(),
            &Query11 {
                predicates: vec![
                    Predicate11::Eq("city".into()),
                    Predicate11::Range("age".into()),
                ],
                sort: None,
            },
        );
        // city index: 100k/100 = 1000 rows, age stays
        // residual; age index: 100k/4 = 25000. City wins.
        assert_eq!(
            plan.index,
            Some(vec!["city".to_string(), "name".to_string()])
        );
        assert_eq!(plan.estimated_rows, 1000.0);
        assert_eq!(plan.residual, vec!["age"]);
        // A range on the composite's second column is
        // usable after the equality prefix.
        let mut stats = stats();
        stats.indexes = vec![vec!["city".into(), "age".into()]];
        let plan = plan_query11(
            &stats,
            &Query11 {
                predicates: vec![
                    Predicate11::Eq("city".into()),
                    Predicate11::Range("age".into()),
                ],
                sort: None,
            },
        );
        assert_eq!(plan.estimated_rows, 250.0);
        assert!(plan.residual.is_empty());
    }
}
