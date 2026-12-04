//! Persistence round 13 (Milestone 112):
//! `MergePolicy13`, Core Data merge-policy
//! conflict resolution (object-trump and
//! store-trump at object and property level,
//! rollback, overwrite, error with named
//! conflicts); `ChangeCoalescer13`, fetched
//! results change coalescing (insert-then-delete
//! cancels, update-then-delete collapses to
//! delete, moves fold into updates, section
//! changes derived from object changes);
//! `infer_migration13`, lightweight migration
//! mapping inference (added entities and
//! attributes, renamed attributes by renaming
//! identifier, type changes that need a custom
//! mapping refused by name); and `BatchInsert13`,
//! batch insert execution (per-object validation
//! with failures collected, inserted ids
//! returned, duplicate unique keys refused or
//! skipped per policy).

use std::collections::{HashMap, HashSet};

// ---------------------------------------------------------------------
// Merge policies
// ---------------------------------------------------------------------

/// The merge policy, mirroring
/// NSMergePolicyType.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergePolicy13 {
    /// The in-memory (context) version wins per
    /// property.
    MergeByPropertyObjectTrump,
    /// The store version wins per property.
    MergeByPropertyStoreTrump,
    /// The context object wins wholesale.
    Overwrite,
    /// The store object wins wholesale; context
    /// changes are discarded.
    Rollback,
    /// Any conflict fails the save.
    Error,
}

/// One property conflict between the context's
/// value and the store's current value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropertyConflict13 {
    pub object_id: String,
    pub property: String,
    pub context_value: Option<String>,
    pub store_value: Option<String>,
    /// The value the property had when the context
    /// last read it (the merge base).
    pub base_value: Option<String>,
}

/// The outcome of resolving one conflict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConflictOutcome13 {
    UseContext,
    UseStore,
    /// The property was changed only on one side;
    /// no real conflict.
    OneSided { use_context: bool },
    /// The policy refuses to resolve this.
    Unresolved,
}

/// Resolve one conflict under a policy. A
/// property changed on only one side relative to
/// the base is one-sided and resolves to the
/// changed side under every policy except Error,
/// which still accepts one-sided changes (they
/// are not conflicts).
pub fn resolve_conflict13(
    policy: MergePolicy13,
    conflict: &PropertyConflict13,
) -> ConflictOutcome13 {
    let context_changed = conflict.context_value != conflict.base_value;
    let store_changed = conflict.store_value != conflict.base_value;
    match (context_changed, store_changed) {
        (true, false) => return ConflictOutcome13::OneSided { use_context: true },
        (false, true) => return ConflictOutcome13::OneSided { use_context: false },
        (false, false) => return ConflictOutcome13::OneSided { use_context: false },
        (true, true) => {}
    }
    if conflict.context_value == conflict.store_value {
        // Both sides made the same change.
        return ConflictOutcome13::OneSided { use_context: true };
    }
    match policy {
        MergePolicy13::MergeByPropertyObjectTrump => ConflictOutcome13::UseContext,
        MergePolicy13::MergeByPropertyStoreTrump => ConflictOutcome13::UseStore,
        MergePolicy13::Overwrite => ConflictOutcome13::UseContext,
        MergePolicy13::Rollback => ConflictOutcome13::UseStore,
        MergePolicy13::Error => ConflictOutcome13::Unresolved,
    }
}

/// Resolve a batch of conflicts for one object.
/// Object-level policies (Overwrite, Rollback)
/// apply wholesale: every true conflict resolves
/// the same way. Error returns the unresolved
/// conflicts. Returns the winning value per
/// property, or the unresolved list under Error.
pub fn merge_object13(
    policy: MergePolicy13,
    conflicts: &[PropertyConflict13],
) -> Result<HashMap<String, Option<String>>, Vec<PropertyConflict13>> {
    let mut merged = HashMap::new();
    let mut unresolved = Vec::new();
    for conflict in conflicts {
        match resolve_conflict13(policy, conflict) {
            ConflictOutcome13::UseContext => {
                merged.insert(conflict.property.clone(), conflict.context_value.clone());
            }
            ConflictOutcome13::UseStore => {
                merged.insert(conflict.property.clone(), conflict.store_value.clone());
            }
            ConflictOutcome13::OneSided { use_context } => {
                let value = if use_context {
                    conflict.context_value.clone()
                } else {
                    conflict.store_value.clone()
                };
                merged.insert(conflict.property.clone(), value);
            }
            ConflictOutcome13::Unresolved => unresolved.push(conflict.clone()),
        }
    }
    if unresolved.is_empty() {
        Ok(merged)
    } else {
        Err(unresolved)
    }
}

// ---------------------------------------------------------------------
// Fetched-results change coalescing
// ---------------------------------------------------------------------

/// One change to a fetched object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObjectChange13 {
    Insert { id: String, section: String },
    Update { id: String },
    Delete { id: String },
    Move { id: String, from_section: String, to_section: String },
}

/// The coalesced result: final object changes and
/// the sections that gained or lost members.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoalescedChanges13 {
    pub inserts: Vec<String>,
    pub updates: Vec<String>,
    pub deletes: Vec<String>,
    pub moves: Vec<(String, String, String)>,
    /// Sections whose membership changed.
    pub sections_changed: Vec<String>,
    /// Changes that cancelled out entirely.
    pub cancelled: usize,
}

/// Coalesce a sequence of changes the way
/// NSFetchedResultsController batches them:
/// insert-then-delete cancels; update-then-delete
/// becomes delete; delete-then-insert becomes
/// update; a move of an inserted object stays an
/// insert (in the new section); a move followed
/// by an update stays a move; repeated updates
/// collapse to one.
pub struct ChangeCoalescer13 {
    known: HashSet<String>,
}

impl ChangeCoalescer13 {
    /// `existing` is the set of object ids the
    /// fetched results held before the batch.
    pub fn new(existing: &[&str]) -> Self {
        Self {
            known: existing.iter().map(|s| s.to_string()).collect(),
        }
    }

    pub fn coalesce(&self, changes: &[ObjectChange13]) -> CoalescedChanges13 {
        #[derive(Clone, PartialEq)]
        enum State {
            Inserted { section: String },
            Updated,
            Deleted,
            Moved { from: String, to: String },
            Cancelled,
        }
        let mut states: HashMap<String, State> = HashMap::new();
        let mut order: Vec<String> = Vec::new();
        let mut cancelled = 0usize;
        let mut sections_changed: Vec<String> = Vec::new();
        let mut note_section = |sections: &mut Vec<String>, section: &str| {
            if !sections.iter().any(|s| s == section) {
                sections.push(section.to_string());
            }
        };

        for change in changes {
            match change {
                ObjectChange13::Insert { id, section } => {
                    if !states.contains_key(id) {
                        order.push(id.clone());
                    }
                    match states.get(id) {
                        Some(State::Deleted) => {
                            states.insert(id.clone(), State::Updated);
                        }
                        _ => {
                            states.insert(
                                id.clone(),
                                State::Inserted {
                                    section: section.clone(),
                                },
                            );
                            note_section(&mut sections_changed, section);
                        }
                    }
                }
                ObjectChange13::Update { id } => {
                    if !states.contains_key(id) {
                        order.push(id.clone());
                    }
                    match states.get(id) {
                        Some(State::Inserted { .. })
                        | Some(State::Moved { .. })
                        | Some(State::Deleted) => {}
                        _ => {
                            states.insert(id.clone(), State::Updated);
                        }
                    }
                }
                ObjectChange13::Delete { id } => {
                    if !states.contains_key(id) {
                        order.push(id.clone());
                    }
                    match states.get(id) {
                        Some(State::Inserted { .. }) => {
                            states.insert(id.clone(), State::Cancelled);
                            cancelled += 1;
                        }
                        _ => {
                            states.insert(id.clone(), State::Deleted);
                        }
                    }
                }
                ObjectChange13::Move {
                    id,
                    from_section,
                    to_section,
                } => {
                    if !states.contains_key(id) {
                        order.push(id.clone());
                    }
                    match states.get(id) {
                        Some(State::Inserted { .. }) => {
                            states.insert(
                                id.clone(),
                                State::Inserted {
                                    section: to_section.clone(),
                                },
                            );
                            note_section(&mut sections_changed, to_section);
                        }
                        Some(State::Deleted) => {}
                        _ => {
                            states.insert(
                                id.clone(),
                                State::Moved {
                                    from: from_section.clone(),
                                    to: to_section.clone(),
                                },
                            );
                            note_section(&mut sections_changed, from_section);
                            note_section(&mut sections_changed, to_section);
                        }
                    }
                }
            }
        }

        let mut result = CoalescedChanges13 {
            inserts: Vec::new(),
            updates: Vec::new(),
            deletes: Vec::new(),
            moves: Vec::new(),
            sections_changed,
            cancelled,
        };
        for id in order {
            match states.get(&id) {
                Some(State::Inserted { .. }) => result.inserts.push(id),
                Some(State::Updated) => {
                    if self.known.contains(&id) {
                        result.updates.push(id);
                    } else {
                        result.inserts.push(id);
                    }
                }
                Some(State::Deleted) => {
                    if self.known.contains(&id) {
                        result.deletes.push(id);
                    }
                }
                Some(State::Moved { from, to }) => {
                    result.moves.push((id, from.clone(), to.clone()));
                }
                _ => {}
            }
        }
        result
    }
}

// ---------------------------------------------------------------------
// Lightweight migration inference
// ---------------------------------------------------------------------

/// One attribute in a model version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelAttribute13 {
    pub name: String,
    /// Renaming identifier: when a new attribute
    /// carries the old attribute's name here, the
    /// migration renames instead of add+drop.
    pub renaming_id: Option<String>,
    pub type_name: String,
    pub optional: bool,
    pub has_default: bool,
}

/// One entity in a model version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelEntity13 {
    pub name: String,
    pub renaming_id: Option<String>,
    pub attributes: Vec<ModelAttribute13>,
}

/// One inferred migration step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MigrationStep13 {
    AddEntity { name: String },
    DropEntity { name: String },
    RenameEntity { from: String, to: String },
    AddAttribute { entity: String, attribute: String },
    DropAttribute { entity: String, attribute: String },
    RenameAttribute { entity: String, from: String, to: String },
    MakeOptional { entity: String, attribute: String },
}

/// Why lightweight inference cannot handle a
/// change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MigrationRefusal13 {
    /// A new required attribute has no default;
    /// existing rows cannot be filled.
    RequiredAttributeWithoutDefault { entity: String, attribute: String },
    /// An attribute changed type; lightweight
    /// migration cannot convert values.
    TypeChange { entity: String, attribute: String, from: String, to: String },
    /// An attribute became required from optional;
    /// existing NULLs would violate it.
    BecameRequired { entity: String, attribute: String },
}

/// Infer a lightweight migration from the old
/// model to the new one. Returns the steps, or
/// every refusal (all are collected).
pub fn infer_migration13(
    old: &[ModelEntity13],
    new: &[ModelEntity13],
) -> Result<Vec<MigrationStep13>, Vec<MigrationRefusal13>> {
    let mut steps = Vec::new();
    let mut refusals = Vec::new();
    let mut matched_old: HashSet<&str> = HashSet::new();

    for new_entity in new {
        let old_entity = old.iter().find(|e| {
            e.name == new_entity.name
                || new_entity
                    .renaming_id
                    .as_ref()
                    .map(|rid| rid == &e.name)
                    .unwrap_or(false)
        });
        let Some(old_entity) = old_entity else {
            steps.push(MigrationStep13::AddEntity {
                name: new_entity.name.clone(),
            });
            continue;
        };
        matched_old.insert(old_entity.name.as_str());
        if old_entity.name != new_entity.name {
            steps.push(MigrationStep13::RenameEntity {
                from: old_entity.name.clone(),
                to: new_entity.name.clone(),
            });
        }
        infer_attribute_steps13(old_entity, new_entity, &mut steps, &mut refusals);
    }
    for old_entity in old {
        if !matched_old.contains(old_entity.name.as_str()) {
            steps.push(MigrationStep13::DropEntity {
                name: old_entity.name.clone(),
            });
        }
    }
    if refusals.is_empty() {
        Ok(steps)
    } else {
        Err(refusals)
    }
}

fn infer_attribute_steps13(
    old_entity: &ModelEntity13,
    new_entity: &ModelEntity13,
    steps: &mut Vec<MigrationStep13>,
    refusals: &mut Vec<MigrationRefusal13>,
) {
    let mut matched_old: HashSet<&str> = HashSet::new();
    for new_attr in &new_entity.attributes {
        let old_attr = old_entity.attributes.iter().find(|a| {
            a.name == new_attr.name
                || new_attr
                    .renaming_id
                    .as_ref()
                    .map(|rid| rid == &a.name)
                    .unwrap_or(false)
        });
        let Some(old_attr) = old_attr else {
            if !new_attr.optional && !new_attr.has_default {
                refusals.push(MigrationRefusal13::RequiredAttributeWithoutDefault {
                    entity: new_entity.name.clone(),
                    attribute: new_attr.name.clone(),
                });
            } else {
                steps.push(MigrationStep13::AddAttribute {
                    entity: new_entity.name.clone(),
                    attribute: new_attr.name.clone(),
                });
            }
            continue;
        };
        matched_old.insert(old_attr.name.as_str());
        if old_attr.name != new_attr.name {
            steps.push(MigrationStep13::RenameAttribute {
                entity: new_entity.name.clone(),
                from: old_attr.name.clone(),
                to: new_attr.name.clone(),
            });
        }
        if old_attr.type_name != new_attr.type_name {
            refusals.push(MigrationRefusal13::TypeChange {
                entity: new_entity.name.clone(),
                attribute: new_attr.name.clone(),
                from: old_attr.type_name.clone(),
                to: new_attr.type_name.clone(),
            });
        }
        if old_attr.optional && !new_attr.optional {
            refusals.push(MigrationRefusal13::BecameRequired {
                entity: new_entity.name.clone(),
                attribute: new_attr.name.clone(),
            });
        }
        if !old_attr.optional && new_attr.optional {
            steps.push(MigrationStep13::MakeOptional {
                entity: new_entity.name.clone(),
                attribute: new_attr.name.clone(),
            });
        }
    }
    for old_attr in &old_entity.attributes {
        if !matched_old.contains(old_attr.name.as_str()) {
            steps.push(MigrationStep13::DropAttribute {
                entity: new_entity.name.clone(),
                attribute: old_attr.name.clone(),
            });
        }
    }
}

// ---------------------------------------------------------------------
// Batch insert
// ---------------------------------------------------------------------

/// What to do when a batch object duplicates a
/// unique key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DuplicatePolicy13 {
    /// Refuse the whole batch on the first
    /// duplicate (atomic failure).
    FailBatch,
    /// Skip duplicates, insert the rest.
    SkipDuplicates,
}

/// One object to insert: a unique key and its
/// attribute values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchObject13 {
    pub unique_key: String,
    pub values: HashMap<String, String>,
}

/// Why one object failed validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchFailure13 {
    pub unique_key: String,
    pub reason: String,
}

/// The batch outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchResult13 {
    /// Ids (unique keys) inserted, in batch
    /// order.
    pub inserted: Vec<String>,
    pub failures: Vec<BatchFailure13>,
    pub skipped_duplicates: usize,
}

/// Execute a batch insert against the set of
/// existing unique keys. Every object is
/// validated (required attributes present and
/// non-empty); failures are collected and those
/// objects are not inserted. Duplicates follow
/// the policy. With FailBatch, a duplicate
/// aborts everything: nothing is inserted.
pub fn batch_insert13(
    batch: &[BatchObject13],
    existing_keys: &HashSet<String>,
    required_attributes: &[&str],
    policy: DuplicatePolicy13,
) -> BatchResult13 {
    let mut result = BatchResult13 {
        inserted: Vec::new(),
        failures: Vec::new(),
        skipped_duplicates: 0,
    };
    let mut seen: HashSet<&str> = HashSet::new();
    for object in batch {
        let missing = required_attributes.iter().find(|attr| {
            object
                .values
                .get(**attr)
                .map(|v| v.is_empty())
                .unwrap_or(true)
        });
        if let Some(attr) = missing {
            result.failures.push(BatchFailure13 {
                unique_key: object.unique_key.clone(),
                reason: format!("missing required attribute {attr}"),
            });
            continue;
        }
        let duplicate =
            existing_keys.contains(&object.unique_key) || seen.contains(object.unique_key.as_str());
        if duplicate {
            match policy {
                DuplicatePolicy13::FailBatch => {
                    result.failures.push(BatchFailure13 {
                        unique_key: object.unique_key.clone(),
                        reason: "duplicate unique key".into(),
                    });
                    result.inserted.clear();
                    return result;
                }
                DuplicatePolicy13::SkipDuplicates => {
                    result.skipped_duplicates += 1;
                    continue;
                }
            }
        }
        seen.insert(object.unique_key.as_str());
        result.inserted.push(object.unique_key.clone());
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conflict(
        property: &str,
        context: Option<&str>,
        store: Option<&str>,
        base: Option<&str>,
    ) -> PropertyConflict13 {
        PropertyConflict13 {
            object_id: "obj1".into(),
            property: property.into(),
            context_value: context.map(|s| s.to_string()),
            store_value: store.map(|s| s.to_string()),
            base_value: base.map(|s| s.to_string()),
        }
    }

    #[test]
    fn merge_one_sided_changes_always_resolve() {
        let context_only = conflict("title", Some("new"), Some("old"), Some("old"));
        assert_eq!(
            resolve_conflict13(MergePolicy13::Error, &context_only),
            ConflictOutcome13::OneSided { use_context: true }
        );
        let store_only = conflict("title", Some("old"), Some("new"), Some("old"));
        assert_eq!(
            resolve_conflict13(MergePolicy13::MergeByPropertyObjectTrump, &store_only),
            ConflictOutcome13::OneSided { use_context: false }
        );
        let same_change = conflict("title", Some("new"), Some("new"), Some("old"));
        assert_eq!(
            resolve_conflict13(MergePolicy13::Error, &same_change),
            ConflictOutcome13::OneSided { use_context: true }
        );
    }

    #[test]
    fn merge_policies_on_true_conflict() {
        let both = conflict("title", Some("mine"), Some("theirs"), Some("old"));
        assert_eq!(
            resolve_conflict13(MergePolicy13::MergeByPropertyObjectTrump, &both),
            ConflictOutcome13::UseContext
        );
        assert_eq!(
            resolve_conflict13(MergePolicy13::MergeByPropertyStoreTrump, &both),
            ConflictOutcome13::UseStore
        );
        assert_eq!(
            resolve_conflict13(MergePolicy13::Overwrite, &both),
            ConflictOutcome13::UseContext
        );
        assert_eq!(
            resolve_conflict13(MergePolicy13::Rollback, &both),
            ConflictOutcome13::UseStore
        );
        assert_eq!(
            resolve_conflict13(MergePolicy13::Error, &both),
            ConflictOutcome13::Unresolved
        );
    }

    #[test]
    fn merge_object_collects_unresolved_under_error() {
        let conflicts = vec![
            conflict("title", Some("mine"), Some("theirs"), Some("old")),
            conflict("body", Some("b"), Some("old"), Some("old")),
        ];
        let err = merge_object13(MergePolicy13::Error, &conflicts).unwrap_err();
        assert_eq!(err.len(), 1);
        assert_eq!(err[0].property, "title");
        let merged =
            merge_object13(MergePolicy13::MergeByPropertyStoreTrump, &conflicts).unwrap();
        assert_eq!(merged["title"], Some("theirs".to_string()));
        assert_eq!(merged["body"], Some("b".to_string()));
    }

    #[test]
    fn coalesce_insert_then_delete_cancels() {
        let coalescer = ChangeCoalescer13::new(&["a"]);
        let result = coalescer.coalesce(&[
            ObjectChange13::Insert {
                id: "b".into(),
                section: "s1".into(),
            },
            ObjectChange13::Delete { id: "b".into() },
        ]);
        assert!(result.inserts.is_empty());
        assert!(result.deletes.is_empty());
        assert_eq!(result.cancelled, 1);
    }

    #[test]
    fn coalesce_update_then_delete_and_delete_then_insert() {
        let coalescer = ChangeCoalescer13::new(&["a", "b"]);
        let result = coalescer.coalesce(&[
            ObjectChange13::Update { id: "a".into() },
            ObjectChange13::Delete { id: "a".into() },
            ObjectChange13::Delete { id: "b".into() },
            ObjectChange13::Insert {
                id: "b".into(),
                section: "s1".into(),
            },
        ]);
        assert_eq!(result.deletes, vec!["a".to_string()]);
        assert_eq!(result.updates, vec!["b".to_string()]);
        assert!(result.inserts.is_empty());
    }

    #[test]
    fn coalesce_moves_and_sections() {
        let coalescer = ChangeCoalescer13::new(&["a"]);
        let result = coalescer.coalesce(&[
            ObjectChange13::Insert {
                id: "b".into(),
                section: "s1".into(),
            },
            ObjectChange13::Move {
                id: "b".into(),
                from_section: "s1".into(),
                to_section: "s2".into(),
            },
            ObjectChange13::Move {
                id: "a".into(),
                from_section: "s1".into(),
                to_section: "s2".into(),
            },
            ObjectChange13::Update { id: "a".into() },
        ]);
        assert_eq!(result.inserts, vec!["b".to_string()]);
        assert_eq!(
            result.moves,
            vec![("a".to_string(), "s1".to_string(), "s2".to_string())]
        );
        assert!(result.sections_changed.contains(&"s1".to_string()));
        assert!(result.sections_changed.contains(&"s2".to_string()));
    }

    fn attr(name: &str, type_name: &str, optional: bool, default: bool) -> ModelAttribute13 {
        ModelAttribute13 {
            name: name.into(),
            renaming_id: None,
            type_name: type_name.into(),
            optional,
            has_default: default,
        }
    }

    fn entity(name: &str, attributes: Vec<ModelAttribute13>) -> ModelEntity13 {
        ModelEntity13 {
            name: name.into(),
            renaming_id: None,
            attributes,
        }
    }

    #[test]
    fn migration_add_drop_and_rename() {
        let old = vec![entity("Note", vec![attr("title", "String", false, false)])];
        let mut renamed = attr("headline", "String", false, false);
        renamed.renaming_id = Some("title".into());
        let new = vec![
            entity(
                "Note",
                vec![renamed, attr("body", "String", true, false)],
            ),
            entity("Tag", vec![attr("name", "String", false, false)]),
        ];
        let steps = infer_migration13(&old, &new).unwrap();
        assert!(steps.contains(&MigrationStep13::RenameAttribute {
            entity: "Note".into(),
            from: "title".into(),
            to: "headline".into(),
        }));
        assert!(steps.contains(&MigrationStep13::AddAttribute {
            entity: "Note".into(),
            attribute: "body".into(),
        }));
        assert!(steps.contains(&MigrationStep13::AddEntity { name: "Tag".into() }));
    }

    #[test]
    fn migration_refusals_collected() {
        let old = vec![entity(
            "Note",
            vec![
                attr("count", "Integer", true, false),
                attr("title", "String", true, false),
            ],
        )];
        let new = vec![entity(
            "Note",
            vec![
                attr("count", "Double", true, false),
                attr("title", "String", false, false),
                attr("slug", "String", false, false),
            ],
        )];
        let refusals = infer_migration13(&old, &new).unwrap_err();
        assert_eq!(refusals.len(), 3);
        assert!(refusals.iter().any(|r| matches!(
            r,
            MigrationRefusal13::TypeChange { attribute, .. } if attribute == "count"
        )));
        assert!(refusals.iter().any(|r| matches!(
            r,
            MigrationRefusal13::BecameRequired { attribute, .. } if attribute == "title"
        )));
        assert!(refusals.iter().any(|r| matches!(
            r,
            MigrationRefusal13::RequiredAttributeWithoutDefault { attribute, .. } if attribute == "slug"
        )));
    }

    #[test]
    fn migration_make_optional_and_drop_entity() {
        let old = vec![
            entity("Note", vec![attr("title", "String", false, false)]),
            entity("Legacy", vec![]),
        ];
        let new = vec![entity("Note", vec![attr("title", "String", true, false)])];
        let steps = infer_migration13(&old, &new).unwrap();
        assert!(steps.contains(&MigrationStep13::MakeOptional {
            entity: "Note".into(),
            attribute: "title".into(),
        }));
        assert!(steps.contains(&MigrationStep13::DropEntity {
            name: "Legacy".into()
        }));
    }

    fn batch_obj(key: &str, title: Option<&str>) -> BatchObject13 {
        let mut values = HashMap::new();
        if let Some(t) = title {
            values.insert("title".to_string(), t.to_string());
        }
        BatchObject13 {
            unique_key: key.into(),
            values,
        }
    }

    #[test]
    fn batch_insert_validates_and_reports() {
        let batch = vec![
            batch_obj("k1", Some("one")),
            batch_obj("k2", None),
            batch_obj("k3", Some("")),
            batch_obj("k4", Some("four")),
        ];
        let result = batch_insert13(
            &batch,
            &HashSet::new(),
            &["title"],
            DuplicatePolicy13::SkipDuplicates,
        );
        assert_eq!(result.inserted, vec!["k1".to_string(), "k4".to_string()]);
        assert_eq!(result.failures.len(), 2);
        assert_eq!(result.failures[0].unique_key, "k2");
    }

    #[test]
    fn batch_insert_duplicate_policies() {
        let existing: HashSet<String> = ["k1".to_string()].into_iter().collect();
        let batch = vec![batch_obj("k1", Some("dup")), batch_obj("k2", Some("ok"))];
        let skipped = batch_insert13(
            &batch,
            &existing,
            &["title"],
            DuplicatePolicy13::SkipDuplicates,
        );
        assert_eq!(skipped.inserted, vec!["k2".to_string()]);
        assert_eq!(skipped.skipped_duplicates, 1);

        let failed = batch_insert13(
            &batch,
            &existing,
            &["title"],
            DuplicatePolicy13::FailBatch,
        );
        assert!(failed.inserted.is_empty());
        assert_eq!(failed.failures.len(), 1);
    }

    #[test]
    fn batch_insert_intra_batch_duplicate() {
        let batch = vec![batch_obj("k1", Some("one")), batch_obj("k1", Some("again"))];
        let result = batch_insert13(
            &batch,
            &HashSet::new(),
            &["title"],
            DuplicatePolicy13::SkipDuplicates,
        );
        assert_eq!(result.inserted, vec!["k1".to_string()]);
        assert_eq!(result.skipped_duplicates, 1);
    }
}
