//! Persistence round 15 (Milestone 120):
//! `BatchFetcher15`, fetch-request batching
//! (sorted, offset/limit-windowed results
//! materialized one batch at a time on access,
//! fault firing counted per batch, counting
//! without materializing); `UndoManager15`,
//! undo grouping (nested groups collapsing into
//! one undo step, redo registration, undo-level
//! caps, store values restored in reverse
//! order); `HistoryMerger15`, persistent
//! history merging (remote transactions folded
//! by object with insert/update/delete
//! compaction, local-versus-remote conflicts
//! reported, author exclusion); and
//! `StoreCoordinator15`, store routing
//! (configuration-scoped stores, entity routing
//! to every store that holds it, read-only
//! stores refusing saves, model-version
//! compatibility checks).

use std::collections::{BTreeMap, HashMap, HashSet};

// ---------------------------------------------------------------------
// Fetch batching
// ---------------------------------------------------------------------

/// One stored row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchRow15 {
    pub id: u64,
    pub sort_key: i64,
    pub value: i64,
}

/// A fetch request: window plus batch size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FetchRequest15 {
    pub fetch_offset: usize,
    pub fetch_limit: usize,
    pub batch_size: usize,
    pub ascending: bool,
}

/// Why a fetch access was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError15 {
    UnknownObject { id: u64 },
    /// The object sits outside the fetch window.
    OutsideWindow { id: u64 },
}

/// A batched fetch over rows. Results are sorted
/// and windowed once; rows start as faults and
/// materialize a whole batch at a time when any
/// row of the batch is accessed, as Core Data
/// fault firing does.
#[derive(Debug, Clone)]
pub struct BatchFetcher15 {
    window: Vec<FetchRow15>,
    batch_size: usize,
    materialized_batches: HashSet<usize>,
    pub faults_fired: u64,
    pub rows_materialized: u64,
}

impl BatchFetcher15 {
    pub fn new(mut rows: Vec<FetchRow15>, request: FetchRequest15) -> Self {
        rows.sort_by(|a, b| {
            let order = a.sort_key.cmp(&b.sort_key).then(a.id.cmp(&b.id));
            if request.ascending {
                order
            } else {
                order.reverse()
            }
        });
        let start = request.fetch_offset.min(rows.len());
        let end = if request.fetch_limit == 0 {
            rows.len()
        } else {
            (start + request.fetch_limit).min(rows.len())
        };
        Self {
            window: rows[start..end].to_vec(),
            batch_size: request.batch_size.max(1),
            materialized_batches: HashSet::new(),
            faults_fired: 0,
            rows_materialized: 0,
        }
    }

    /// Result count without materializing
    /// anything (a count fetch).
    pub fn count(&self) -> usize {
        self.window.len()
    }

    pub fn batch_count(&self) -> usize {
        self.window.len().div_ceil(self.batch_size)
    }

    fn batch_of(&self, index: usize) -> usize {
        index / self.batch_size
    }

    pub fn is_materialized(&self, id: u64) -> bool {
        match self.window.iter().position(|r| r.id == id) {
            Some(index) => self.materialized_batches.contains(&self.batch_of(index)),
            None => false,
        }
    }

    /// Access a row, firing its batch's fault
    /// when the batch is not yet materialized.
    pub fn access(&mut self, id: u64) -> Result<FetchRow15, FetchError15> {
        let index = self
            .window
            .iter()
            .position(|r| r.id == id)
            .ok_or(FetchError15::OutsideWindow { id })?;
        let batch = self.batch_of(index);
        if self.materialized_batches.insert(batch) {
            self.faults_fired += 1;
            let batch_rows = self
                .window
                .iter()
                .enumerate()
                .filter(|(i, _)| self.batch_of(*i) == batch)
                .count();
            self.rows_materialized += batch_rows as u64;
        }
        Ok(self.window[index].clone())
    }

    /// Access by result index.
    pub fn access_at(&mut self, index: usize) -> Result<FetchRow15, FetchError15> {
        let id = self
            .window
            .get(index)
            .map(|r| r.id)
            .ok_or(FetchError15::UnknownObject { id: index as u64 })?;
        self.access(id)
    }

    /// IDs in result order, without firing faults.
    pub fn result_ids(&self) -> Vec<u64> {
        self.window.iter().map(|r| r.id).collect()
    }

    pub fn materialized_batch_count(&self) -> usize {
        self.materialized_batches.len()
    }

    /// Turn every row back into a fault.
    pub fn refresh(&mut self) {
        self.materialized_batches.clear();
    }
}

// ---------------------------------------------------------------------
// Undo grouping
// ---------------------------------------------------------------------

/// One recorded change: a key's value before a
/// mutation (None = the key was absent).
#[derive(Debug, Clone, PartialEq, Eq)]
struct UndoChange15 {
    key: String,
    before: Option<i64>,
}

/// An undo manager over a key/value store.
/// Changes register their inverse; groups
/// (nested) collapse into one undo step; undo
/// restores values in reverse order and records
/// the redo step. `levels` caps the undo stack
/// (0 = unlimited); the oldest steps drop off.
#[derive(Debug, Clone)]
pub struct UndoManager15 {
    store: HashMap<String, i64>,
    undo_stack: Vec<Vec<UndoChange15>>,
    redo_stack: Vec<Vec<UndoChange15>>,
    open_group: Option<Vec<UndoChange15>>,
    group_depth: usize,
    levels: usize,
    pub undos_performed: u64,
    pub redos_performed: u64,
}

impl UndoManager15 {
    pub fn new(levels: usize) -> Self {
        Self {
            store: HashMap::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            open_group: None,
            group_depth: 0,
            levels,
            undos_performed: 0,
            redos_performed: 0,
        }
    }

    pub fn get(&self, key: &str) -> Option<i64> {
        self.store.get(key).copied()
    }

    fn push_step(&mut self, step: Vec<UndoChange15>) {
        if step.is_empty() {
            return;
        }
        self.undo_stack.push(step);
        if self.levels > 0 {
            while self.undo_stack.len() > self.levels {
                self.undo_stack.remove(0);
            }
        }
    }

    fn record(&mut self, change: UndoChange15) {
        match &mut self.open_group {
            Some(group) => group.push(change),
            None => self.push_step(vec![change]),
        }
    }

    /// Set a key, registering the inverse.
    pub fn set(&mut self, key: &str, value: i64) {
        let before = self.store.insert(key.to_string(), value);
        if before == Some(value) {
            return;
        }
        self.redo_stack.clear();
        self.record(UndoChange15 {
            key: key.to_string(),
            before,
        });
    }

    pub fn remove(&mut self, key: &str) {
        if let Some(before) = self.store.remove(key) {
            self.redo_stack.clear();
            self.record(UndoChange15 {
                key: key.to_string(),
                before: Some(before),
            });
        }
    }

    pub fn begin_group(&mut self) {
        if self.group_depth == 0 {
            self.open_group = Some(Vec::new());
        }
        self.group_depth += 1;
    }

    /// Close one group level; the outermost close
    /// commits the whole group as one undo step.
    pub fn end_group(&mut self) {
        if self.group_depth == 0 {
            return;
        }
        self.group_depth -= 1;
        if self.group_depth == 0 {
            if let Some(group) = self.open_group.take() {
                self.push_step(group);
            }
        }
    }

    fn apply(&mut self, step: &[UndoChange15]) -> Vec<UndoChange15> {
        // Apply inverses in reverse order,
        // collecting the counter-inverses.
        let mut counter = Vec::new();
        for change in step.iter().rev() {
            let current = self.store.get(&change.key).copied();
            counter.push(UndoChange15 {
                key: change.key.clone(),
                before: current,
            });
            match change.before {
                Some(value) => {
                    self.store.insert(change.key.clone(), value);
                }
                None => {
                    self.store.remove(&change.key);
                }
            }
        }
        counter
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn undo_depth(&self) -> usize {
        self.undo_stack.len()
    }

    /// Undo the newest step (or the open group,
    /// after closing it). Returns false when
    /// there is nothing to undo.
    pub fn undo(&mut self) -> bool {
        while self.group_depth > 0 {
            self.end_group();
        }
        let Some(step) = self.undo_stack.pop() else {
            return false;
        };
        let counter = self.apply(&step);
        self.redo_stack.push(counter);
        self.undos_performed += 1;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(step) = self.redo_stack.pop() else {
            return false;
        };
        let counter = self.apply(&step);
        self.push_step(counter);
        self.redos_performed += 1;
        true
    }

    pub fn remove_all(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.open_group = None;
        self.group_depth = 0;
    }
}

// ---------------------------------------------------------------------
// Persistent history merging
// ---------------------------------------------------------------------

/// How an object changed in a transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryChangeKind15 {
    Insert,
    Update,
    Delete,
}

/// One object change inside a transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryChange15 {
    pub entity: String,
    pub id: u64,
    pub kind: HistoryChangeKind15,
}

/// One history transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryTransaction15 {
    pub token: u64,
    pub author: String,
    pub changes: Vec<HistoryChange15>,
}

/// The merged outcome for one object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergedKind15 {
    Insert,
    Update,
    Delete,
    /// Inserted and deleted inside the window:
    /// the object never needs to materialize.
    Vanished,
}

/// A local-versus-remote conflict on one object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeConflict15 {
    pub entity: String,
    pub id: u64,
    pub local: MergedKind15,
    pub remote: MergedKind15,
}

/// The result of folding history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeResult15 {
    pub merged: Vec<(String, u64, MergedKind15)>,
    pub conflicts: Vec<MergeConflict15>,
    pub transactions_applied: usize,
    pub last_token: u64,
}

fn fold_kind15(current: Option<MergedKind15>, next: HistoryChangeKind15) -> MergedKind15 {
    match (current, next) {
        (None, HistoryChangeKind15::Insert) => MergedKind15::Insert,
        (None, HistoryChangeKind15::Update) => MergedKind15::Update,
        (None, HistoryChangeKind15::Delete) => MergedKind15::Delete,
        (Some(MergedKind15::Insert), HistoryChangeKind15::Update) => MergedKind15::Insert,
        (Some(MergedKind15::Insert), HistoryChangeKind15::Delete) => MergedKind15::Vanished,
        (Some(MergedKind15::Vanished), HistoryChangeKind15::Insert) => MergedKind15::Insert,
        (Some(MergedKind15::Delete), HistoryChangeKind15::Insert) => MergedKind15::Update,
        (Some(_), HistoryChangeKind15::Delete) => MergedKind15::Delete,
        (Some(kind), _) => kind,
    }
}

/// Folds persistent-history transactions into a
/// per-object change set, the way a context
/// merging remote history compacts it.
#[derive(Debug, Clone, Default)]
pub struct HistoryMerger15 {
    transactions: Vec<HistoryTransaction15>,
}

impl HistoryMerger15 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, transaction: HistoryTransaction15) {
        self.transactions.push(transaction);
        self.transactions.sort_by_key(|t| t.token);
    }

    /// Fold transactions after `since_token`,
    /// skipping the caller's own author (a context
    /// never merges its own history back).
    pub fn fold_since(&self, since_token: u64, excluding_author: &str) -> MergeResult15 {
        let mut folded: BTreeMap<(String, u64), MergedKind15> = BTreeMap::new();
        let mut applied = 0;
        let mut last_token = since_token;
        for transaction in &self.transactions {
            if transaction.token <= since_token || transaction.author == excluding_author {
                continue;
            }
            applied += 1;
            last_token = last_token.max(transaction.token);
            for change in &transaction.changes {
                let key = (change.entity.clone(), change.id);
                let next = fold_kind15(folded.get(&key).copied(), change.kind);
                folded.insert(key, next);
            }
        }
        MergeResult15 {
            merged: folded
                .into_iter()
                .map(|((entity, id), kind)| (entity, id, kind))
                .collect(),
            conflicts: Vec::new(),
            transactions_applied: applied,
            last_token,
        }
    }

    /// Merge remote history against local unsaved
    /// changes. Objects changed on both sides are
    /// conflicts; the remote kind wins in the
    /// merged set and the conflict is reported.
    pub fn merge_with_local(
        &self,
        since_token: u64,
        excluding_author: &str,
        local: &[HistoryChange15],
    ) -> MergeResult15 {
        let mut result = self.fold_since(since_token, excluding_author);
        let mut local_folded: BTreeMap<(String, u64), MergedKind15> = BTreeMap::new();
        for change in local {
            let key = (change.entity.clone(), change.id);
            let next = fold_kind15(local_folded.get(&key).copied(), change.kind);
            local_folded.insert(key, next);
        }
        let remote: BTreeMap<(String, u64), MergedKind15> = result
            .merged
            .iter()
            .map(|(entity, id, kind)| ((entity.clone(), *id), *kind))
            .collect();
        let mut conflicts = Vec::new();
        let mut merged = remote.clone();
        for (key, local_kind) in &local_folded {
            match remote.get(key) {
                Some(remote_kind) => {
                    if *local_kind != MergedKind15::Vanished
                        && *remote_kind != MergedKind15::Vanished
                    {
                        conflicts.push(MergeConflict15 {
                            entity: key.0.clone(),
                            id: key.1,
                            local: *local_kind,
                            remote: *remote_kind,
                        });
                    }
                }
                None => {
                    merged.insert(key.clone(), *local_kind);
                }
            }
        }
        result.merged = merged
            .into_iter()
            .map(|((entity, id), kind)| (entity, id, kind))
            .collect();
        result.conflicts = conflicts;
        result
    }
}

// ---------------------------------------------------------------------
// Store coordinator routing
// ---------------------------------------------------------------------

/// One persistent store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Store15 {
    pub name: String,
    pub configuration: String,
    pub entities: HashSet<String>,
    pub read_only: bool,
    pub model_version: u32,
}

/// Why a coordinator step was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoordinatorError15 {
    DuplicateStore { name: String },
    UnknownStore { name: String },
    /// No store holds the entity (in the given
    /// configuration, when one is named).
    NoStoreForEntity { entity: String },
    ReadOnlyStore { name: String },
    ModelVersionMismatch { name: String, store_version: u32 },
}

/// Routes fetches and saves across stores by
/// entity and configuration, as
/// `NSPersistentStoreCoordinator` does.
#[derive(Debug, Clone)]
pub struct StoreCoordinator15 {
    stores: Vec<Store15>,
    model_version: u32,
    pub saves_routed: u64,
}

impl StoreCoordinator15 {
    pub fn new(model_version: u32) -> Self {
        Self {
            stores: Vec::new(),
            model_version,
            saves_routed: 0,
        }
    }

    pub fn add_store(&mut self, store: Store15) -> Result<(), CoordinatorError15> {
        if self.stores.iter().any(|s| s.name == store.name) {
            return Err(CoordinatorError15::DuplicateStore { name: store.name });
        }
        if store.model_version != self.model_version {
            return Err(CoordinatorError15::ModelVersionMismatch {
                name: store.name,
                store_version: store.model_version,
            });
        }
        self.stores.push(store);
        Ok(())
    }

    pub fn store_names(&self) -> Vec<String> {
        self.stores.iter().map(|s| s.name.clone()).collect()
    }

    /// Stores a fetch for `entity` must visit:
    /// every store holding the entity, narrowed
    /// to `configuration` when one is given.
    pub fn route_fetch(
        &self,
        entity: &str,
        configuration: Option<&str>,
    ) -> Result<Vec<String>, CoordinatorError15> {
        let names: Vec<String> = self
            .stores
            .iter()
            .filter(|s| {
                s.entities.contains(entity)
                    && configuration.map(|c| c == s.configuration).unwrap_or(true)
            })
            .map(|s| s.name.clone())
            .collect();
        if names.is_empty() {
            return Err(CoordinatorError15::NoStoreForEntity {
                entity: entity.to_string(),
            });
        }
        Ok(names)
    }

    /// Route a save of objects grouped by entity:
    /// each entity goes to the first writable
    /// store holding it (configuration order is
    /// add order). Returns the per-store object
    /// counts. A read-only-only entity refuses
    /// the whole save.
    pub fn route_save(
        &mut self,
        objects: &[(String, u64)],
    ) -> Result<BTreeMap<String, usize>, CoordinatorError15> {
        let mut routed: BTreeMap<String, usize> = BTreeMap::new();
        // Validate every entity first so a refusal
        // routes nothing.
        let mut assignments: Vec<String> = Vec::new();
        for (entity, _) in objects {
            let candidates: Vec<&Store15> = self
                .stores
                .iter()
                .filter(|s| s.entities.contains(entity))
                .collect();
            if candidates.is_empty() {
                return Err(CoordinatorError15::NoStoreForEntity {
                    entity: entity.clone(),
                });
            }
            match candidates.iter().find(|s| !s.read_only) {
                Some(store) => assignments.push(store.name.clone()),
                None => {
                    return Err(CoordinatorError15::ReadOnlyStore {
                        name: candidates[0].name.clone(),
                    })
                }
            }
        }
        for name in assignments {
            *routed.entry(name).or_insert(0) += 1;
        }
        self.saves_routed += 1;
        Ok(routed)
    }

    /// Merge fetch results from several stores:
    /// rows concatenated in store order, then
    /// sorted by sort key with the id tie-break.
    pub fn merge_fetch_results(&self, per_store: Vec<Vec<FetchRow15>>) -> Vec<FetchRow15> {
        let mut merged: Vec<FetchRow15> = per_store.into_iter().flatten().collect();
        merged.sort_by(|a, b| a.sort_key.cmp(&b.sort_key).then(a.id.cmp(&b.id)));
        merged
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(n: u64) -> Vec<FetchRow15> {
        (0..n)
            .map(|i| FetchRow15 {
                id: i,
                sort_key: i as i64,
                value: i as i64 * 10,
            })
            .collect()
    }

    #[test]
    fn fetch_batches_fire_on_access() {
        let mut fetch = BatchFetcher15::new(
            rows(25),
            FetchRequest15 {
                fetch_offset: 0,
                fetch_limit: 0,
                batch_size: 10,
                ascending: true,
            },
        );
        assert_eq!(fetch.count(), 25);
        assert_eq!(fetch.batch_count(), 3);
        assert_eq!(fetch.faults_fired, 0);
        assert_eq!(fetch.access(3).unwrap().value, 30);
        assert_eq!(fetch.faults_fired, 1);
        assert_eq!(fetch.rows_materialized, 10);
        assert!(fetch.is_materialized(9));
        assert!(!fetch.is_materialized(10));
        // Same batch again: no new fault.
        fetch.access(5).unwrap();
        assert_eq!(fetch.faults_fired, 1);
        fetch.access_at(24).unwrap();
        assert_eq!(fetch.faults_fired, 2);
        assert_eq!(fetch.rows_materialized, 15);
        fetch.refresh();
        assert!(!fetch.is_materialized(3));
    }

    #[test]
    fn fetch_window_offset_limit_and_descending() {
        let fetch = BatchFetcher15::new(
            rows(20),
            FetchRequest15 {
                fetch_offset: 5,
                fetch_limit: 4,
                batch_size: 2,
                ascending: false,
            },
        );
        // Descending order 19..0, window skips 5.
        assert_eq!(fetch.result_ids(), vec![14, 13, 12, 11]);
        let mut fetch = fetch;
        assert!(matches!(
            fetch.access(19),
            Err(FetchError15::OutsideWindow { .. })
        ));
        assert_eq!(fetch.access_at(0).unwrap().id, 14);
    }

    #[test]
    fn undo_single_changes_and_redo() {
        let mut undo = UndoManager15::new(0);
        undo.set("a", 1);
        undo.set("a", 2);
        assert_eq!(undo.get("a"), Some(2));
        assert!(undo.undo());
        assert_eq!(undo.get("a"), Some(1));
        assert!(undo.can_redo());
        assert!(undo.redo());
        assert_eq!(undo.get("a"), Some(2));
        assert!(undo.undo());
        assert!(undo.undo());
        assert_eq!(undo.get("a"), None);
        assert!(!undo.undo());
        // A fresh change clears redo.
        undo.set("b", 5);
        assert!(!undo.can_redo());
    }

    #[test]
    fn undo_groups_collapse_into_one_step() {
        let mut undo = UndoManager15::new(0);
        undo.set("x", 1);
        undo.begin_group();
        undo.set("x", 2);
        undo.begin_group();
        undo.set("y", 9);
        undo.set("x", 3);
        undo.end_group();
        undo.end_group();
        assert_eq!(undo.undo_depth(), 2);
        assert!(undo.undo());
        // The whole group reverts, in reverse order.
        assert_eq!(undo.get("x"), Some(1));
        assert_eq!(undo.get("y"), None);
        assert!(undo.redo());
        assert_eq!(undo.get("x"), Some(3));
        assert_eq!(undo.get("y"), Some(9));
    }

    #[test]
    fn undo_levels_cap_drops_oldest() {
        let mut undo = UndoManager15::new(2);
        undo.set("a", 1);
        undo.set("b", 2);
        undo.set("c", 3);
        assert_eq!(undo.undo_depth(), 2);
        assert!(undo.undo());
        assert!(undo.undo());
        assert!(!undo.undo());
        // "a" survives: its step fell off the cap.
        assert_eq!(undo.get("a"), Some(1));
        assert_eq!(undo.get("b"), None);
        undo.remove_all();
        assert!(!undo.can_undo());
    }

    fn change(entity: &str, id: u64, kind: HistoryChangeKind15) -> HistoryChange15 {
        HistoryChange15 {
            entity: entity.to_string(),
            id,
            kind,
        }
    }

    #[test]
    fn history_folds_and_compacts() {
        let mut merger = HistoryMerger15::new();
        merger.record(HistoryTransaction15 {
            token: 1,
            author: "remote".to_string(),
            changes: vec![
                change("Note", 1, HistoryChangeKind15::Insert),
                change("Note", 2, HistoryChangeKind15::Insert),
            ],
        });
        merger.record(HistoryTransaction15 {
            token: 2,
            author: "remote".to_string(),
            changes: vec![
                change("Note", 1, HistoryChangeKind15::Update),
                change("Note", 2, HistoryChangeKind15::Delete),
                change("Note", 3, HistoryChangeKind15::Delete),
            ],
        });
        let result = merger.fold_since(0, "me");
        assert_eq!(result.transactions_applied, 2);
        assert_eq!(result.last_token, 2);
        assert_eq!(
            result.merged,
            vec![
                ("Note".to_string(), 1, MergedKind15::Insert),
                ("Note".to_string(), 2, MergedKind15::Vanished),
                ("Note".to_string(), 3, MergedKind15::Delete),
            ]
        );
    }

    #[test]
    fn history_excludes_own_author_and_since_token() {
        let mut merger = HistoryMerger15::new();
        merger.record(HistoryTransaction15 {
            token: 1,
            author: "me".to_string(),
            changes: vec![change("Note", 1, HistoryChangeKind15::Insert)],
        });
        merger.record(HistoryTransaction15 {
            token: 2,
            author: "remote".to_string(),
            changes: vec![change("Note", 2, HistoryChangeKind15::Insert)],
        });
        let result = merger.fold_since(0, "me");
        assert_eq!(result.transactions_applied, 1);
        assert_eq!(
            result.merged,
            vec![("Note".to_string(), 2, MergedKind15::Insert)]
        );
        let result = merger.fold_since(2, "me");
        assert_eq!(result.transactions_applied, 0);
        assert!(result.merged.is_empty());
    }

    #[test]
    fn history_merge_reports_conflicts_remote_wins() {
        let mut merger = HistoryMerger15::new();
        merger.record(HistoryTransaction15 {
            token: 1,
            author: "remote".to_string(),
            changes: vec![change("Note", 1, HistoryChangeKind15::Delete)],
        });
        let local = vec![
            change("Note", 1, HistoryChangeKind15::Update),
            change("Note", 9, HistoryChangeKind15::Insert),
        ];
        let result = merger.merge_with_local(0, "me", &local);
        assert_eq!(result.conflicts.len(), 1);
        assert_eq!(result.conflicts[0].local, MergedKind15::Update);
        assert_eq!(result.conflicts[0].remote, MergedKind15::Delete);
        assert!(result
            .merged
            .contains(&("Note".to_string(), 1, MergedKind15::Delete)));
        assert!(result
            .merged
            .contains(&("Note".to_string(), 9, MergedKind15::Insert)));
    }

    fn store(name: &str, config: &str, entities: &[&str], read_only: bool) -> Store15 {
        Store15 {
            name: name.to_string(),
            configuration: config.to_string(),
            entities: entities.iter().map(|e| e.to_string()).collect(),
            read_only,
            model_version: 3,
        }
    }

    #[test]
    fn coordinator_routes_fetch_by_entity_and_configuration() {
        let mut coord = StoreCoordinator15::new(3);
        coord.add_store(store("main", "Default", &["Note", "Tag"], false)).unwrap();
        coord.add_store(store("archive", "Archive", &["Note"], true)).unwrap();
        assert_eq!(
            coord.route_fetch("Note", None).unwrap(),
            vec!["main".to_string(), "archive".to_string()]
        );
        assert_eq!(
            coord.route_fetch("Note", Some("Archive")).unwrap(),
            vec!["archive".to_string()]
        );
        assert!(matches!(
            coord.route_fetch("Tag", Some("Archive")),
            Err(CoordinatorError15::NoStoreForEntity { .. })
        ));
        assert!(matches!(
            coord.add_store(store("main", "Default", &[], false)),
            Err(CoordinatorError15::DuplicateStore { .. })
        ));
        let mut old = store("old", "Default", &[], false);
        old.model_version = 2;
        assert!(matches!(
            coord.add_store(old),
            Err(CoordinatorError15::ModelVersionMismatch { .. })
        ));
    }

    #[test]
    fn coordinator_save_routing_and_read_only_refusal() {
        let mut coord = StoreCoordinator15::new(3);
        coord.add_store(store("main", "Default", &["Note"], false)).unwrap();
        coord.add_store(store("archive", "Archive", &["Note", "Photo"], true)).unwrap();
        let routed = coord
            .route_save(&[("Note".to_string(), 1), ("Note".to_string(), 2)])
            .unwrap();
        assert_eq!(routed.get("main"), Some(&2));
        // Photo lives only in the read-only store.
        assert!(matches!(
            coord.route_save(&[("Photo".to_string(), 1)]),
            Err(CoordinatorError15::ReadOnlyStore { .. })
        ));
        assert!(matches!(
            coord.route_save(&[("Video".to_string(), 1)]),
            Err(CoordinatorError15::NoStoreForEntity { .. })
        ));
        assert_eq!(coord.saves_routed, 1);
    }

    #[test]
    fn coordinator_merges_fetch_results_sorted() {
        let coord = StoreCoordinator15::new(3);
        let merged = coord.merge_fetch_results(vec![
            vec![
                FetchRow15 { id: 2, sort_key: 20, value: 0 },
                FetchRow15 { id: 1, sort_key: 10, value: 0 },
            ],
            vec![FetchRow15 { id: 3, sort_key: 10, value: 0 }],
        ]);
        let ids: Vec<u64> = merged.iter().map(|r| r.id).collect();
        assert_eq!(ids, vec![1, 3, 2]);
    }
}
