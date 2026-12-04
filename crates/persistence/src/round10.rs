//! Persistence round 10 (Milestone 100): lightweight
//! migration mapping inference (comparing two model
//! versions the way Core Data's inferred mapping model
//! does: entities matched by name or by attribute
//! overlap for renames, attribute changes classified as
//! safe widenings, defaulted additions, or transforms,
//! and ambiguous renames refused rather than guessed);
//! and persistent history tracking (transactions with
//! monotonically increasing tokens, change records per
//! object, token-based fetching, and pruning that
//! never removes history a live token still needs).

use std::collections::BTreeMap;

use crate::PersistenceError;

fn migration_err(message: impl Into<String>) -> PersistenceError {
    PersistenceError::InvalidModel(message.into())
}

// ---------------------------------------------------------------------
// Lightweight migration inference
// ---------------------------------------------------------------------

/// An attribute's storage type, ordered by widening:
/// a value of a narrower type converts losslessly to a
/// wider one in the same family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttrType10 {
    Bool,
    Int16,
    Int32,
    Int64,
    Float,
    Double,
    Text,
    Date,
    Data,
    Uuid,
}

impl AttrType10 {
    /// Whether values of `self` convert losslessly to
    /// `other` without a transform.
    pub fn widens_to10(self, other: AttrType10) -> bool {
        use AttrType10::*;
        if self == other {
            return true;
        }
        matches!(
            (self, other),
            (Bool, Int16)
                | (Bool, Int32)
                | (Bool, Int64)
                | (Int16, Int32)
                | (Int16, Int64)
                | (Int32, Int64)
                | (Int16, Float)
                | (Int16, Double)
                | (Int32, Double)
                | (Float, Double)
        )
    }
}

/// One attribute in a model version.
#[derive(Debug, Clone)]
pub struct Attr10 {
    pub name: String,
    pub ty: AttrType10,
    pub optional: bool,
    pub has_default: bool,
    /// The renaming identifier from the old model, when
    /// the modeler set one.
    pub renaming_id: Option<String>,
}

impl Attr10 {
    pub fn new(name: &str, ty: AttrType10) -> Self {
        Self {
            name: name.to_string(),
            ty,
            optional: false,
            has_default: false,
            renaming_id: None,
        }
    }

    pub fn optional10(mut self) -> Self {
        self.optional = true;
        self
    }

    pub fn with_default10(mut self) -> Self {
        self.has_default = true;
        self
    }

    pub fn renamed_from10(mut self, old_name: &str) -> Self {
        self.renaming_id = Some(old_name.to_string());
        self
    }
}

/// One entity in a model version.
#[derive(Debug, Clone)]
pub struct Entity10 {
    pub name: String,
    pub attrs: Vec<Attr10>,
    pub renaming_id: Option<String>,
}

impl Entity10 {
    pub fn new(name: &str, attrs: Vec<Attr10>) -> Self {
        Self {
            name: name.to_string(),
            attrs,
            renaming_id: None,
        }
    }

    pub fn renamed_from10(mut self, old_name: &str) -> Self {
        self.renaming_id = Some(old_name.to_string());
        self
    }

    fn attr10(&self, name: &str) -> Option<&Attr10> {
        self.attrs.iter().find(|a| a.name == name)
    }
}

/// One inferred migration step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MigrationStep10 {
    CreateEntity(String),
    DropEntity(String),
    RenameEntity { from: String, to: String },
    AddAttribute { entity: String, attr: String },
    DropAttribute { entity: String, attr: String },
    RenameAttribute { entity: String, from: String, to: String },
    WidenAttribute { entity: String, attr: String },
    TransformAttribute { entity: String, attr: String },
    MakeOptional { entity: String, attr: String },
}

/// The inferred mapping between two model versions.
#[derive(Debug, Clone)]
pub struct InferredMapping10 {
    pub steps: Vec<MigrationStep10>,
    /// True when every step is one lightweight
    /// migration can perform (no transforms, no
    /// non-optional additions without defaults).
    pub lightweight: bool,
}

/// Infer the mapping from `old` to `new`.
///
/// Entity matching: renaming identifier first, then
/// exact name, then attribute overlap of at least half
/// the smaller entity's attributes (a rename). Two
/// candidates tying on overlap are refused as
/// ambiguous. Attribute matching inside a matched
/// entity: renaming identifier, then name.
pub fn infer_mapping10(
    old: &[Entity10],
    new: &[Entity10],
) -> Result<InferredMapping10, PersistenceError> {
    let mut steps = Vec::new();
    let mut lightweight = true;
    let mut matched_old: Vec<bool> = vec![false; old.len()];
    let mut pairs: Vec<(usize, usize)> = Vec::new(); // (old idx, new idx)

    // Pass 1: renaming identifiers and exact names.
    for (new_idx, new_entity) in new.iter().enumerate() {
        let mut found = None;
        if let Some(renaming) = &new_entity.renaming_id {
            found = old.iter().position(|e| &e.name == renaming);
        }
        if found.is_none() {
            found = old.iter().position(|e| e.name == new_entity.name);
        }
        if let Some(old_idx) = found {
            if !matched_old[old_idx] {
                matched_old[old_idx] = true;
                pairs.push((old_idx, new_idx));
            }
        }
    }

    // Pass 2: overlap renames for the rest.
    for (new_idx, new_entity) in new.iter().enumerate() {
        if pairs.iter().any(|(_, n)| *n == new_idx) {
            continue;
        }
        let mut best: Option<(usize, usize)> = None; // (old idx, overlap)
        let mut tied = false;
        for (old_idx, old_entity) in old.iter().enumerate() {
            if matched_old[old_idx] {
                continue;
            }
            let overlap = new_entity
                .attrs
                .iter()
                .filter(|a| old_entity.attr10(&a.name).is_some())
                .count();
            let smaller = old_entity.attrs.len().min(new_entity.attrs.len());
            if smaller == 0 || overlap * 2 < smaller {
                continue;
            }
            match best {
                None => {
                    best = Some((old_idx, overlap));
                    tied = false;
                }
                Some((_, best_overlap)) if overlap > best_overlap => {
                    best = Some((old_idx, overlap));
                    tied = false;
                }
                Some((_, best_overlap)) if overlap == best_overlap => {
                    tied = true;
                }
                _ => {}
            }
        }
        if tied {
            return Err(migration_err(format!(
                "entity {} matches two old entities equally; set a renaming identifier",
                new_entity.name
            )));
        }
        if let Some((old_idx, _)) = best {
            matched_old[old_idx] = true;
            pairs.push((old_idx, new_idx));
        }
    }

    // Steps for matched pairs.
    for (old_idx, new_idx) in &pairs {
        let old_entity = &old[*old_idx];
        let new_entity = &new[*new_idx];
        if old_entity.name != new_entity.name {
            steps.push(MigrationStep10::RenameEntity {
                from: old_entity.name.clone(),
                to: new_entity.name.clone(),
            });
        }
        let mut matched_attrs: Vec<bool> = vec![false; old_entity.attrs.len()];
        for new_attr in &new_entity.attrs {
            let mut found = None;
            if let Some(renaming) = &new_attr.renaming_id {
                found = old_entity.attrs.iter().position(|a| &a.name == renaming);
            }
            if found.is_none() {
                found = old_entity.attrs.iter().position(|a| a.name == new_attr.name);
            }
            match found {
                Some(old_attr_idx) => {
                    matched_attrs[old_attr_idx] = true;
                    let old_attr = &old_entity.attrs[old_attr_idx];
                    if old_attr.name != new_attr.name {
                        steps.push(MigrationStep10::RenameAttribute {
                            entity: new_entity.name.clone(),
                            from: old_attr.name.clone(),
                            to: new_attr.name.clone(),
                        });
                    }
                    if old_attr.ty != new_attr.ty {
                        if old_attr.ty.widens_to10(new_attr.ty) {
                            steps.push(MigrationStep10::WidenAttribute {
                                entity: new_entity.name.clone(),
                                attr: new_attr.name.clone(),
                            });
                        } else {
                            steps.push(MigrationStep10::TransformAttribute {
                                entity: new_entity.name.clone(),
                                attr: new_attr.name.clone(),
                            });
                            lightweight = false;
                        }
                    }
                    if !old_attr.optional && new_attr.optional {
                        steps.push(MigrationStep10::MakeOptional {
                            entity: new_entity.name.clone(),
                            attr: new_attr.name.clone(),
                        });
                    }
                    if old_attr.optional && !new_attr.optional && !new_attr.has_default {
                        // Tightening without a default can
                        // fail on existing nils: not
                        // lightweight-safe.
                        lightweight = false;
                    }
                }
                None => {
                    steps.push(MigrationStep10::AddAttribute {
                        entity: new_entity.name.clone(),
                        attr: new_attr.name.clone(),
                    });
                    if !new_attr.optional && !new_attr.has_default {
                        lightweight = false;
                    }
                }
            }
        }
        for (idx, old_attr) in old_entity.attrs.iter().enumerate() {
            if !matched_attrs[idx] {
                steps.push(MigrationStep10::DropAttribute {
                    entity: new_entity.name.clone(),
                    attr: old_attr.name.clone(),
                });
            }
        }
    }

    // Unmatched new entities are creations; unmatched
    // old entities are drops.
    for (new_idx, new_entity) in new.iter().enumerate() {
        if !pairs.iter().any(|(_, n)| *n == new_idx) {
            steps.push(MigrationStep10::CreateEntity(new_entity.name.clone()));
        }
    }
    for (old_idx, old_entity) in old.iter().enumerate() {
        if !matched_old[old_idx] {
            steps.push(MigrationStep10::DropEntity(old_entity.name.clone()));
        }
    }

    Ok(InferredMapping10 { steps, lightweight })
}

// ---------------------------------------------------------------------
// Persistent history tracking
// ---------------------------------------------------------------------

/// The kind of one recorded change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind10 {
    Insert,
    Update,
    Delete,
}

/// One object's change inside a transaction.
#[derive(Debug, Clone)]
pub struct HistoryChange10 {
    pub object_id: u64,
    pub entity: String,
    pub kind: ChangeKind10,
    pub changed_attrs: Vec<String>,
}

/// One committed transaction in the history.
#[derive(Debug, Clone)]
pub struct HistoryTransaction10 {
    pub token: u64,
    pub author: String,
    pub timestamp: i64,
    pub changes: Vec<HistoryChange10>,
}

/// Persistent history with token-based fetching and
/// pruning.
#[derive(Debug, Default)]
pub struct HistoryTracker10 {
    transactions: Vec<HistoryTransaction10>,
    next_token: u64,
    pruned_through: u64,
}

impl HistoryTracker10 {
    pub fn new() -> Self {
        Self {
            transactions: Vec::new(),
            next_token: 1,
            pruned_through: 0,
        }
    }

    /// Record a transaction; returns its token.
    pub fn record10(
        &mut self,
        author: &str,
        timestamp: i64,
        changes: Vec<HistoryChange10>,
    ) -> u64 {
        let token = self.next_token;
        self.next_token += 1;
        self.transactions.push(HistoryTransaction10 {
            token,
            author: author.to_string(),
            timestamp,
            changes,
        });
        token
    }

    /// The token of the most recent transaction (0
    /// when the history is empty).
    pub fn current_token10(&self) -> u64 {
        self.next_token - 1
    }

    /// Transactions after `token`, optionally filtered
    /// to one author. Fetching from a token whose
    /// history was pruned is an error: the caller must
    /// re-fetch from scratch.
    pub fn fetch_since10(
        &self,
        token: u64,
        author: Option<&str>,
    ) -> Result<Vec<HistoryTransaction10>, PersistenceError> {
        if token < self.pruned_through {
            return Err(migration_err(format!(
                "history token {token} was pruned through {}; re-fetch required",
                self.pruned_through
            )));
        }
        Ok(self
            .transactions
            .iter()
            .filter(|t| t.token > token)
            .filter(|t| author.is_none() || author == Some(t.author.as_str()))
            .cloned()
            .collect())
    }

    /// The merged change set since `token`: the last
    /// change per object wins, inserts followed by
    /// deletes cancel out, and updates to an inserted
    /// object stay inserts.
    pub fn merged_changes10(
        &self,
        token: u64,
    ) -> Result<BTreeMap<u64, HistoryChange10>, PersistenceError> {
        let transactions = self.fetch_since10(token, None)?;
        let mut merged: BTreeMap<u64, HistoryChange10> = BTreeMap::new();
        for transaction in transactions {
            for change in transaction.changes {
                match merged.get(&change.object_id) {
                    Some(existing) => {
                        let kind = match (existing.kind, change.kind) {
                            (ChangeKind10::Insert, ChangeKind10::Delete) => {
                                merged.remove(&change.object_id);
                                continue;
                            }
                            (ChangeKind10::Insert, _) => ChangeKind10::Insert,
                            (_, ChangeKind10::Delete) => ChangeKind10::Delete,
                            _ => ChangeKind10::Update,
                        };
                        let mut attrs = existing.changed_attrs.clone();
                        for attr in &change.changed_attrs {
                            if !attrs.contains(attr) {
                                attrs.push(attr.clone());
                            }
                        }
                        merged.insert(
                            change.object_id,
                            HistoryChange10 {
                                object_id: change.object_id,
                                entity: change.entity.clone(),
                                kind,
                                changed_attrs: attrs,
                            },
                        );
                    }
                    None => {
                        merged.insert(change.object_id, change);
                    }
                }
            }
        }
        Ok(merged)
    }

    /// Prune transactions at or before `token`, but
    /// never past the oldest live token in
    /// `live_tokens` (a consumer holding that token
    /// still needs everything after it). Returns the
    /// number of transactions removed.
    pub fn prune10(&mut self, token: u64, live_tokens: &[u64]) -> usize {
        let ceiling = live_tokens.iter().min().copied().unwrap_or(u64::MAX);
        let effective = token.min(ceiling);
        if effective <= self.pruned_through {
            return 0;
        }
        let before = self.transactions.len();
        self.transactions.retain(|t| t.token > effective);
        self.pruned_through = effective;
        before - self.transactions.len()
    }

    pub fn transaction_count10(&self) -> usize {
        self.transactions.len()
    }

    pub fn pruned_through10(&self) -> u64 {
        self.pruned_through
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person_v1() -> Vec<Entity10> {
        vec![Entity10::new(
            "Person",
            vec![
                Attr10::new("name", AttrType10::Text),
                Attr10::new("age", AttrType10::Int16),
                Attr10::new("nickname", AttrType10::Text).optional10(),
            ],
        )]
    }

    #[test]
    fn widening_and_additions_are_lightweight() {
        let old = person_v1();
        let new = vec![Entity10::new(
            "Person",
            vec![
                Attr10::new("name", AttrType10::Text),
                Attr10::new("age", AttrType10::Int64),
                Attr10::new("email", AttrType10::Text).optional10(),
            ],
        )];
        let mapping = infer_mapping10(&old, &new).unwrap();
        assert!(mapping.lightweight);
        assert!(mapping.steps.contains(&MigrationStep10::WidenAttribute {
            entity: "Person".into(),
            attr: "age".into(),
        }));
        assert!(mapping.steps.contains(&MigrationStep10::AddAttribute {
            entity: "Person".into(),
            attr: "email".into(),
        }));
        assert!(mapping.steps.contains(&MigrationStep10::DropAttribute {
            entity: "Person".into(),
            attr: "nickname".into(),
        }));
    }

    #[test]
    fn non_optional_addition_without_default_is_not_lightweight() {
        let old = person_v1();
        let new = vec![Entity10::new(
            "Person",
            vec![
                Attr10::new("name", AttrType10::Text),
                Attr10::new("age", AttrType10::Int16),
                Attr10::new("ssn", AttrType10::Text),
            ],
        )];
        let mapping = infer_mapping10(&old, &new).unwrap();
        assert!(!mapping.lightweight);
        let new = vec![Entity10::new(
            "Person",
            vec![
                Attr10::new("name", AttrType10::Text),
                Attr10::new("age", AttrType10::Int16),
                Attr10::new("ssn", AttrType10::Text).with_default10(),
            ],
        )];
        assert!(infer_mapping10(&old, &new).unwrap().lightweight);
    }

    #[test]
    fn transform_breaks_lightweight() {
        let old = person_v1();
        let new = vec![Entity10::new(
            "Person",
            vec![
                Attr10::new("name", AttrType10::Text),
                Attr10::new("age", AttrType10::Text), // Int16 -> Text
            ],
        )];
        let mapping = infer_mapping10(&old, &new).unwrap();
        assert!(!mapping.lightweight);
        assert!(mapping.steps.contains(&MigrationStep10::TransformAttribute {
            entity: "Person".into(),
            attr: "age".into(),
        }));
    }

    #[test]
    fn renames_by_id_and_overlap() {
        let old = person_v1();
        let new = vec![Entity10::new(
            "Individual",
            vec![
                Attr10::new("fullName", AttrType10::Text).renamed_from10("name"),
                Attr10::new("age", AttrType10::Int32),
            ],
        )];
        let mapping = infer_mapping10(&old, &new).unwrap();
        assert!(mapping.steps.contains(&MigrationStep10::RenameEntity {
            from: "Person".into(),
            to: "Individual".into(),
        }));
        assert!(mapping.steps.contains(&MigrationStep10::RenameAttribute {
            entity: "Individual".into(),
            from: "name".into(),
            to: "fullName".into(),
        }));
        assert!(mapping.lightweight);
    }

    #[test]
    fn ambiguous_rename_refused() {
        let old = vec![
            Entity10::new("A", vec![Attr10::new("x", AttrType10::Int32), Attr10::new("y", AttrType10::Text)]),
            Entity10::new("B", vec![Attr10::new("x", AttrType10::Int32), Attr10::new("y", AttrType10::Text)]),
        ];
        let new = vec![Entity10::new(
            "C",
            vec![Attr10::new("x", AttrType10::Int32), Attr10::new("y", AttrType10::Text)],
        )];
        assert!(infer_mapping10(&old, &new).is_err());
        // A renaming identifier resolves it.
        let new = vec![Entity10::new(
            "C",
            vec![Attr10::new("x", AttrType10::Int32), Attr10::new("y", AttrType10::Text)],
        )
        .renamed_from10("B")];
        let mapping = infer_mapping10(&old, &new).unwrap();
        assert!(mapping.steps.contains(&MigrationStep10::RenameEntity {
            from: "B".into(),
            to: "C".into(),
        }));
        assert!(mapping.steps.contains(&MigrationStep10::DropEntity("A".into())));
    }

    #[test]
    fn history_fetch_and_merge() {
        let mut history = HistoryTracker10::new();
        let change = |id: u64, kind: ChangeKind10, attrs: &[&str]| HistoryChange10 {
            object_id: id,
            entity: "Person".into(),
            kind,
            changed_attrs: attrs.iter().map(|a| a.to_string()).collect(),
        };
        let t1 = history.record10("app", 100, vec![change(1, ChangeKind10::Insert, &["name"])]);
        let t2 = history.record10(
            "sync",
            200,
            vec![
                change(1, ChangeKind10::Update, &["age"]),
                change(2, ChangeKind10::Insert, &["name"]),
            ],
        );
        let _t3 = history.record10("app", 300, vec![change(2, ChangeKind10::Delete, &[])]);
        assert_eq!(history.current_token10(), 3);
        assert_eq!(history.fetch_since10(t1, None).unwrap().len(), 2);
        assert_eq!(history.fetch_since10(0, Some("sync")).unwrap().len(), 1);
        let merged = history.merged_changes10(0).unwrap();
        // Object 2 was inserted then deleted: cancels.
        assert_eq!(merged.len(), 1);
        let one = &merged[&1];
        assert_eq!(one.kind, ChangeKind10::Insert);
        assert_eq!(one.changed_attrs, vec!["name".to_string(), "age".to_string()]);
        let merged = history.merged_changes10(t2).unwrap();
        assert_eq!(merged[&2].kind, ChangeKind10::Delete);
    }

    #[test]
    fn history_pruning_respects_live_tokens() {
        let mut history = HistoryTracker10::new();
        for i in 0..5 {
            history.record10("app", i, vec![]);
        }
        // A consumer holds token 2: pruning to 4 stops at 2.
        assert_eq!(history.prune10(4, &[2, 5]), 2);
        assert_eq!(history.pruned_through10(), 2);
        assert_eq!(history.transaction_count10(), 3);
        // Fetching from a pruned token is an error.
        assert!(history.fetch_since10(1, None).is_err());
        assert!(history.fetch_since10(2, None).is_ok());
        // With no live tokens, prune to the end.
        assert_eq!(history.prune10(5, &[]), 3);
        assert_eq!(history.transaction_count10(), 0);
    }
}
