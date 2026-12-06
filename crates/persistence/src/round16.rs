//! Persistence round 16 (Milestone 124):
//! `FetchedResultsController16`, fetched
//! results controllers (fetch with sort
//! descriptors and section grouping, change
//! diffing into insert, delete, update, and
//! move events on refetch); `Predicate16`,
//! predicate evaluation trees (comparisons,
//! string matching with case and diacritic
//! options, IN and BETWEEN, ANY/ALL over
//! collections, AND/OR/NOT composition);
//! `MigrationPlanner16`, store migration
//! mapping (inferred attribute mappings,
//! renames, type transforms, required-attribute
//! validation, ordered migration steps);
//! `VersionedStore16`, optimistic locking
//! (version-checked saves, conflict detection,
//! merge policies: error, overwrite, rollback,
//! merge-by-property).

use std::collections::BTreeMap;

// ---------------------------------------------------------------------
// Fetched results controller
// ---------------------------------------------------------------------

/// One managed object snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedObject16 {
    pub id: u64,
    pub section: String,
    pub sort_key: i64,
    pub title: String,
    /// Change token: bumps on every edit.
    pub version: u64,
}

/// Sort direction for the controller's ordering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortOrder16 {
    Ascending,
    Descending,
}

/// One section of fetched results.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section16 {
    pub name: String,
    pub objects: Vec<ManagedObject16>,
}

/// One change reported by a refetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrcChange16 {
    Inserted { id: u64, section: String, index: usize },
    Deleted { id: u64, section: String, index: usize },
    Updated { id: u64, section: String, index: usize },
    Moved {
        id: u64,
        from_section: String,
        from_index: usize,
        to_section: String,
        to_index: usize,
    },
}

/// A fetched results controller over an in-memory object
/// list: fetch groups objects into sections sorted by
/// section name, objects ordered by sort key; refetch
/// diffs the new result against the old and reports
/// changes.
#[derive(Debug, Clone)]
pub struct FetchedResultsController16 {
    order: SortOrder16,
    sections: Vec<Section16>,
    fetch_count: u64,
}

impl FetchedResultsController16 {
    pub fn new(order: SortOrder16) -> Self {
        FetchedResultsController16 {
            order,
            sections: Vec::new(),
            fetch_count: 0,
        }
    }

    fn build_sections(&self, objects: &[ManagedObject16]) -> Vec<Section16> {
        let mut by_section: BTreeMap<String, Vec<ManagedObject16>> = BTreeMap::new();
        for object in objects {
            by_section
                .entry(object.section.clone())
                .or_default()
                .push(object.clone());
        }
        by_section
            .into_iter()
            .map(|(name, mut objects)| {
                objects.sort_by(|a, b| {
                    let ord = a.sort_key.cmp(&b.sort_key).then(a.id.cmp(&b.id));
                    match self.order {
                        SortOrder16::Ascending => ord,
                        SortOrder16::Descending => ord.reverse(),
                    }
                });
                Section16 { name, objects }
            })
            .collect()
    }

    /// Perform the initial fetch.
    pub fn perform_fetch16(&mut self, objects: &[ManagedObject16]) {
        self.sections = self.build_sections(objects);
        self.fetch_count += 1;
    }

    /// Refetch and diff: objects present only in the new
    /// result are inserts, only in the old are deletes,
    /// present in both with a new version are updates,
    /// and present in both at a different position are
    /// moves (an object that both moved and changed
    /// reports a move; the version change rides along).
    pub fn refetch16(&mut self, objects: &[ManagedObject16]) -> Vec<FrcChange16> {
        let new_sections = self.build_sections(objects);
        let locate = |sections: &[Section16], id: u64| -> Option<(String, usize, u64)> {
            for section in sections {
                if let Some(index) = section.objects.iter().position(|o| o.id == id) {
                    return Some((section.name.clone(), index, section.objects[index].version));
                }
            }
            None
        };
        let mut changes = Vec::new();
        // Deletes and moves/updates from the old side.
        for section in &self.sections {
            for (index, object) in section.objects.iter().enumerate() {
                match locate(&new_sections, object.id) {
                    None => changes.push(FrcChange16::Deleted {
                        id: object.id,
                        section: section.name.clone(),
                        index,
                    }),
                    Some((to_section, to_index, new_version)) => {
                        if to_section != section.name || to_index != index {
                            changes.push(FrcChange16::Moved {
                                id: object.id,
                                from_section: section.name.clone(),
                                from_index: index,
                                to_section,
                                to_index,
                            });
                        } else if new_version != object.version {
                            changes.push(FrcChange16::Updated {
                                id: object.id,
                                section: section.name.clone(),
                                index,
                            });
                        }
                    }
                }
            }
        }
        // Inserts from the new side.
        for section in &new_sections {
            for (index, object) in section.objects.iter().enumerate() {
                if locate(&self.sections, object.id).is_none() {
                    changes.push(FrcChange16::Inserted {
                        id: object.id,
                        section: section.name.clone(),
                        index,
                    });
                }
            }
        }
        self.sections = new_sections;
        self.fetch_count += 1;
        changes
    }

    pub fn sections16(&self) -> &[Section16] {
        &self.sections
    }

    pub fn section_count16(&self) -> usize {
        self.sections.len()
    }

    pub fn object_count16(&self) -> usize {
        self.sections.iter().map(|s| s.objects.len()).sum()
    }

    pub fn object_at16(&self, section: usize, index: usize) -> Option<&ManagedObject16> {
        self.sections.get(section)?.objects.get(index)
    }

    pub fn fetch_count16(&self) -> u64 {
        self.fetch_count
    }
}

// ---------------------------------------------------------------------
// Predicates
// ---------------------------------------------------------------------

/// A value a predicate can compare against.
#[derive(Debug, Clone, PartialEq)]
pub enum PredValue16 {
    Int(i64),
    Real(f64),
    Text(String),
    Bool(bool),
    List(Vec<PredValue16>),
    Null,
}

/// Comparison operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompareOp16 {
    Equal,
    NotEqual,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
    BeginsWith,
    EndsWith,
    Contains,
    Like,
    In,
    Between,
}

/// String matching options.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StringOptions16 {
    pub case_insensitive: bool,
    pub diacritic_insensitive: bool,
}

/// Quantifiers over collection key paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quantifier16 {
    Any,
    All,
    None,
}

/// A predicate tree.
#[derive(Debug, Clone, PartialEq)]
pub enum Predicate16 {
    True,
    False,
    Compare {
        key: String,
        op: CompareOp16,
        value: PredValue16,
        options: StringOptions16,
    },
    Quantified {
        quantifier: Quantifier16,
        key: String,
        op: CompareOp16,
        value: PredValue16,
        options: StringOptions16,
    },
    And(Vec<Predicate16>),
    Or(Vec<Predicate16>),
    Not(Box<Predicate16>),
}

/// Fold diacritics for the Latin-1 range the runtime
/// models: accented letters fold to their base letter.
fn fold_diacritics16(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            'à'..='å' | 'À'..='Å' => 'a',
            'è'..='ë' | 'È'..='Ë' => 'e',
            'ì'..='ï' | 'Ì'..='Ï' => 'i',
            'ò'..='ö' | 'Ò'..='Ö' => 'o',
            'ù'..='ü' | 'Ù'..='Ü' => 'u',
            'ý' | 'ÿ' | 'Ý' => 'y',
            'ñ' | 'Ñ' => 'n',
            'ç' | 'Ç' => 'c',
            other => other,
        })
        .collect()
}

fn normalize16(text: &str, options: StringOptions16) -> String {
    let mut out = text.to_string();
    if options.diacritic_insensitive {
        out = fold_diacritics16(&out);
    }
    if options.case_insensitive {
        out = out.to_lowercase();
    }
    out
}

/// LIKE matching: `%` matches any run, `_` one character.
fn like_match16(text: &str, pattern: &str) -> bool {
    fn inner(text: &[char], pattern: &[char]) -> bool {
        if pattern.is_empty() {
            return text.is_empty();
        }
        match pattern[0] {
            '%' => {
                for skip in 0..=text.len() {
                    if inner(&text[skip..], &pattern[1..]) {
                        return true;
                    }
                }
                false
            }
            '_' => !text.is_empty() && inner(&text[1..], &pattern[1..]),
            c => !text.is_empty() && text[0] == c && inner(&text[1..], &pattern[1..]),
        }
    }
    let text: Vec<char> = text.chars().collect();
    let pattern: Vec<char> = pattern.chars().collect();
    inner(&text, &pattern)
}

fn compare16(left: &PredValue16, op: CompareOp16, right: &PredValue16, options: StringOptions16) -> bool {
    use CompareOp16::*;
    match op {
        In => match right {
            PredValue16::List(items) => items.iter().any(|item| compare16(left, Equal, item, options)),
            _ => false,
        },
        Between => match right {
            PredValue16::List(items) if items.len() == 2 => {
                compare16(left, GreaterOrEqual, &items[0], options)
                    && compare16(left, LessOrEqual, &items[1], options)
            }
            _ => false,
        },
        BeginsWith | EndsWith | Contains | Like => match (left, right) {
            (PredValue16::Text(a), PredValue16::Text(b)) => {
                let a = normalize16(a, options);
                let b = normalize16(b, options);
                match op {
                    BeginsWith => a.starts_with(&b),
                    EndsWith => a.ends_with(&b),
                    Contains => a.contains(&b),
                    Like => like_match16(&a, &b),
                    _ => unreachable!(),
                }
            }
            _ => false,
        },
        Equal | NotEqual => {
            let equal = match (left, right) {
                (PredValue16::Text(a), PredValue16::Text(b)) => {
                    normalize16(a, options) == normalize16(b, options)
                }
                (PredValue16::Int(a), PredValue16::Real(b)) => (*a as f64) == *b,
                (PredValue16::Real(a), PredValue16::Int(b)) => *a == (*b as f64),
                _ => left == right,
            };
            if op == Equal {
                equal
            } else {
                !equal
            }
        }
        Less | LessOrEqual | Greater | GreaterOrEqual => {
            let ordering = match (left, right) {
                (PredValue16::Int(a), PredValue16::Int(b)) => a.partial_cmp(b),
                (PredValue16::Real(a), PredValue16::Real(b)) => a.partial_cmp(b),
                (PredValue16::Int(a), PredValue16::Real(b)) => (*a as f64).partial_cmp(b),
                (PredValue16::Real(a), PredValue16::Int(b)) => a.partial_cmp(&(*b as f64)),
                (PredValue16::Text(a), PredValue16::Text(b)) => {
                    normalize16(a, options).partial_cmp(&normalize16(b, options))
                }
                _ => None,
            };
            match ordering {
                Some(std::cmp::Ordering::Less) => matches!(op, Less | LessOrEqual),
                Some(std::cmp::Ordering::Equal) => matches!(op, LessOrEqual | GreaterOrEqual),
                Some(std::cmp::Ordering::Greater) => matches!(op, Greater | GreaterOrEqual),
                None => false,
            }
        }
    }
}

impl Predicate16 {
    /// Evaluate against a record of key/value pairs. A
    /// missing key compares as Null.
    pub fn evaluate16(&self, record: &[(String, PredValue16)]) -> bool {
        match self {
            Predicate16::True => true,
            Predicate16::False => false,
            Predicate16::Compare {
                key,
                op,
                value,
                options,
            } => {
                let left = record
                    .iter()
                    .find(|(k, _)| k == key)
                    .map(|(_, v)| v.clone())
                    .unwrap_or(PredValue16::Null);
                compare16(&left, *op, value, *options)
            }
            Predicate16::Quantified {
                quantifier,
                key,
                op,
                value,
                options,
            } => {
                let items = match record.iter().find(|(k, _)| k == key) {
                    Some((_, PredValue16::List(items))) => items.clone(),
                    _ => Vec::new(),
                };
                let matches = items
                    .iter()
                    .filter(|item| compare16(item, *op, value, *options))
                    .count();
                match quantifier {
                    Quantifier16::Any => matches > 0,
                    Quantifier16::All => !items.is_empty() && matches == items.len(),
                    Quantifier16::None => matches == 0,
                }
            }
            Predicate16::And(parts) => parts.iter().all(|p| p.evaluate16(record)),
            Predicate16::Or(parts) => parts.iter().any(|p| p.evaluate16(record)),
            Predicate16::Not(inner) => !inner.evaluate16(record),
        }
    }
}

// ---------------------------------------------------------------------
// Migration mapping
// ---------------------------------------------------------------------

/// Attribute types in a model version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttributeType16 {
    Int16,
    Int32,
    Int64,
    Float,
    Double,
    Bool,
    String,
    Date,
    Data,
}

/// One attribute in a model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attribute16 {
    pub name: String,
    pub kind: AttributeType16,
    pub optional: bool,
    pub default_value: Option<String>,
    /// Renaming identifier from an older model version.
    pub renaming_id: Option<String>,
}

/// One entity in a model version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entity16 {
    pub name: String,
    pub attributes: Vec<Attribute16>,
    pub renaming_id: Option<String>,
}

/// One model version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelVersion16 {
    pub version: u32,
    pub entities: Vec<Entity16>,
}

/// How one attribute migrates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttributeMapping16 {
    /// Same name and type.
    Copy { name: String },
    /// Renamed through a renaming identifier.
    Rename { from: String, to: String },
    /// Type changed with a value transform.
    Transform {
        name: String,
        from: AttributeType16,
        to: AttributeType16,
    },
    /// New attribute filled from its default.
    Added { name: String, default_value: String },
    /// Attribute dropped.
    Dropped { name: String },
}

/// One entity's migration plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityMapping16 {
    pub from: String,
    pub to: String,
    pub attributes: Vec<AttributeMapping16>,
}

/// Why a migration cannot be inferred.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MigrationError16 {
    /// A required new attribute has no default.
    RequiredWithoutDefault { entity: String, attribute: String },
    /// A type change with no known transform.
    NoTransform {
        entity: String,
        attribute: String,
        from: AttributeType16,
        to: AttributeType16,
    },
    /// The destination model has an entity with no source
    /// and no renaming identifier: it starts empty, which
    /// is fine, but two source entities claim one target.
    AmbiguousEntity { target: String },
}

/// Whether a type change has a value transform: numeric
/// widening, numeric to string, bool to int, and date to
/// string are transformable.
fn transformable16(from: AttributeType16, to: AttributeType16) -> bool {
    use AttributeType16::*;
    if from == to {
        return true;
    }
    matches!(
        (from, to),
        (Int16, Int32)
            | (Int16, Int64)
            | (Int32, Int64)
            | (Int16, Double)
            | (Int32, Double)
            | (Int64, Double)
            | (Float, Double)
            | (Int16 | Int32 | Int64 | Float | Double | Bool, String)
            | (Bool, Int16 | Int32 | Int64)
            | (Date, String)
    )
}

/// Infer the migration from one model version to the
/// next. Entities match by name or renaming identifier;
/// attributes match the same way. New entities start
/// empty and are not errors.
pub fn infer_migration16(
    source: &ModelVersion16,
    destination: &ModelVersion16,
) -> Result<Vec<EntityMapping16>, MigrationError16> {
    let mut mappings = Vec::new();
    for dest_entity in &destination.entities {
        let source_entity = source.entities.iter().find(|e| {
            e.name == dest_entity.name
                || dest_entity
                    .renaming_id
                    .as_ref()
                    .is_some_and(|id| &e.name == id)
        });
        let source_entity = match source_entity {
            Some(e) => e,
            None => continue, // new entity: starts empty
        };
        let mut attributes = Vec::new();
        for dest_attr in &dest_entity.attributes {
            let source_attr = source_entity.attributes.iter().find(|a| {
                a.name == dest_attr.name
                    || dest_attr
                        .renaming_id
                        .as_ref()
                        .is_some_and(|id| &a.name == id)
            });
            match source_attr {
                Some(src) => {
                    if src.kind != dest_attr.kind {
                        if !transformable16(src.kind, dest_attr.kind) {
                            return Err(MigrationError16::NoTransform {
                                entity: dest_entity.name.clone(),
                                attribute: dest_attr.name.clone(),
                                from: src.kind,
                                to: dest_attr.kind,
                            });
                        }
                        attributes.push(AttributeMapping16::Transform {
                            name: dest_attr.name.clone(),
                            from: src.kind,
                            to: dest_attr.kind,
                        });
                    } else if src.name != dest_attr.name {
                        attributes.push(AttributeMapping16::Rename {
                            from: src.name.clone(),
                            to: dest_attr.name.clone(),
                        });
                    } else {
                        attributes.push(AttributeMapping16::Copy {
                            name: dest_attr.name.clone(),
                        });
                    }
                }
                None => {
                    if !dest_attr.optional && dest_attr.default_value.is_none() {
                        return Err(MigrationError16::RequiredWithoutDefault {
                            entity: dest_entity.name.clone(),
                            attribute: dest_attr.name.clone(),
                        });
                    }
                    attributes.push(AttributeMapping16::Added {
                        name: dest_attr.name.clone(),
                        default_value: dest_attr.default_value.clone().unwrap_or_default(),
                    });
                }
            }
        }
        for src_attr in &source_entity.attributes {
            let kept = dest_entity.attributes.iter().any(|a| {
                a.name == src_attr.name
                    || a.renaming_id.as_ref().is_some_and(|id| id == &src_attr.name)
            });
            if !kept {
                attributes.push(AttributeMapping16::Dropped {
                    name: src_attr.name.clone(),
                });
            }
        }
        mappings.push(EntityMapping16 {
            from: source_entity.name.clone(),
            to: dest_entity.name.clone(),
            attributes,
        });
    }
    // Two source entities mapping to one target is
    // ambiguous.
    for (i, a) in mappings.iter().enumerate() {
        for b in &mappings[i + 1..] {
            if a.to == b.to && a.from != b.from {
                return Err(MigrationError16::AmbiguousEntity {
                    target: a.to.clone(),
                });
            }
        }
    }
    Ok(mappings)
}

/// Ordered migration steps across a version chain.
pub fn migration_steps16(versions: &[ModelVersion16]) -> Result<Vec<(u32, u32)>, MigrationError16> {
    let mut steps = Vec::new();
    for pair in versions.windows(2) {
        infer_migration16(&pair[0], &pair[1])?;
        steps.push((pair[0].version, pair[1].version));
    }
    Ok(steps)
}

// ---------------------------------------------------------------------
// Optimistic locking
// ---------------------------------------------------------------------

/// Merge policies for a save conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergePolicy16 {
    /// Refuse the save; the caller resolves.
    Error,
    /// The saving context wins outright.
    Overwrite,
    /// The store wins; the context rolls back.
    Rollback,
    /// Per property: properties the context changed win,
    /// the rest keep the store's newer values.
    MergeByProperty,
}

/// One versioned record in the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionedRecord16 {
    pub id: u64,
    pub properties: Vec<(String, String)>,
    pub version: u64,
}

/// The outcome of a save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveOutcome16 {
    Saved { new_version: u64 },
    Conflict { store_version: u64 },
    Merged { new_version: u64, kept_from_store: Vec<String> },
    RolledBack { store_version: u64 },
}

/// Why a save could not proceed at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveError16 {
    UnknownRecord(u64),
}

/// A store with optimistic locking: a context saves
/// against the version it fetched; if the store moved
/// on, the merge policy decides.
#[derive(Debug, Clone, Default)]
pub struct VersionedStore16 {
    records: BTreeMap<u64, VersionedRecord16>,
    conflicts: u64,
    saves: u64,
}

impl VersionedStore16 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert16(&mut self, id: u64, properties: Vec<(String, String)>) -> VersionedRecord16 {
        let record = VersionedRecord16 {
            id,
            properties,
            version: 1,
        };
        self.records.insert(id, record.clone());
        record
    }

    pub fn fetch16(&self, id: u64) -> Option<VersionedRecord16> {
        self.records.get(&id).cloned()
    }

    /// Save `edited` (the context's copy) against
    /// `fetched_version`, with `changed` naming the
    /// properties the context modified.
    pub fn save16(
        &mut self,
        edited: &VersionedRecord16,
        fetched_version: u64,
        changed: &[String],
        policy: MergePolicy16,
    ) -> Result<SaveOutcome16, SaveError16> {
        let stored = self
            .records
            .get(&edited.id)
            .ok_or(SaveError16::UnknownRecord(edited.id))?
            .clone();
        if stored.version == fetched_version {
            let new_version = stored.version + 1;
            self.records.insert(
                edited.id,
                VersionedRecord16 {
                    version: new_version,
                    ..edited.clone()
                },
            );
            self.saves += 1;
            return Ok(SaveOutcome16::Saved { new_version });
        }
        self.conflicts += 1;
        match policy {
            MergePolicy16::Error => Ok(SaveOutcome16::Conflict {
                store_version: stored.version,
            }),
            MergePolicy16::Rollback => Ok(SaveOutcome16::RolledBack {
                store_version: stored.version,
            }),
            MergePolicy16::Overwrite => {
                let new_version = stored.version + 1;
                self.records.insert(
                    edited.id,
                    VersionedRecord16 {
                        version: new_version,
                        ..edited.clone()
                    },
                );
                self.saves += 1;
                Ok(SaveOutcome16::Saved { new_version })
            }
            MergePolicy16::MergeByProperty => {
                let mut merged = stored.properties.clone();
                let mut kept_from_store = Vec::new();
                for (key, store_value) in &stored.properties {
                    let context_value = edited
                        .properties
                        .iter()
                        .find(|(k, _)| k == key)
                        .map(|(_, v)| v);
                    if changed.contains(key) {
                        if let Some(value) = context_value {
                            if let Some(slot) = merged.iter_mut().find(|(k, _)| k == key) {
                                slot.1 = value.clone();
                            }
                        }
                    } else if context_value != Some(store_value) {
                        kept_from_store.push(key.clone());
                    }
                }
                // Properties only the context has are added.
                for (key, value) in &edited.properties {
                    if !merged.iter().any(|(k, _)| k == key) {
                        merged.push((key.clone(), value.clone()));
                    }
                }
                let new_version = stored.version + 1;
                self.records.insert(
                    edited.id,
                    VersionedRecord16 {
                        id: edited.id,
                        properties: merged,
                        version: new_version,
                    },
                );
                self.saves += 1;
                Ok(SaveOutcome16::Merged {
                    new_version,
                    kept_from_store,
                })
            }
        }
    }

    pub fn conflict_count16(&self) -> u64 {
        self.conflicts
    }

    pub fn save_count16(&self) -> u64 {
        self.saves
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(id: u64, section: &str, sort_key: i64, version: u64) -> ManagedObject16 {
        ManagedObject16 {
            id,
            section: section.to_string(),
            sort_key,
            title: format!("object {id}"),
            version,
        }
    }

    #[test]
    fn frc_sections_and_sorting() {
        let mut frc = FetchedResultsController16::new(SortOrder16::Ascending);
        frc.perform_fetch16(&[
            object(1, "B", 2, 1),
            object(2, "A", 5, 1),
            object(3, "B", 1, 1),
            object(4, "A", 3, 1),
        ]);
        assert_eq!(frc.section_count16(), 2);
        assert_eq!(frc.object_count16(), 4);
        assert_eq!(frc.sections16()[0].name, "A");
        assert_eq!(frc.object_at16(0, 0).unwrap().id, 4);
        assert_eq!(frc.object_at16(1, 0).unwrap().id, 3);
        let mut frc = FetchedResultsController16::new(SortOrder16::Descending);
        frc.perform_fetch16(&[object(1, "A", 2, 1), object(2, "A", 5, 1)]);
        assert_eq!(frc.object_at16(0, 0).unwrap().id, 2);
    }

    #[test]
    fn frc_refetch_diffs() {
        let mut frc = FetchedResultsController16::new(SortOrder16::Ascending);
        frc.perform_fetch16(&[object(1, "A", 1, 1), object(2, "A", 2, 1), object(3, "A", 3, 1)]);
        let changes = frc.refetch16(&[
            object(1, "A", 1, 2), // updated in place
            object(3, "A", 3, 1), // shifted up by the delete
            object(4, "A", 4, 1), // inserted
        ]);
        assert!(changes.contains(&FrcChange16::Updated {
            id: 1,
            section: "A".into(),
            index: 0,
        }));
        assert!(changes.contains(&FrcChange16::Deleted {
            id: 2,
            section: "A".into(),
            index: 1,
        }));
        assert!(changes.contains(&FrcChange16::Moved {
            id: 3,
            from_section: "A".into(),
            from_index: 2,
            to_section: "A".into(),
            to_index: 1,
        }));
        assert!(changes.contains(&FrcChange16::Inserted {
            id: 4,
            section: "A".into(),
            index: 2,
        }));
        assert_eq!(frc.object_count16(), 3);
        assert_eq!(frc.fetch_count16(), 2);
        // A no-change refetch reports nothing.
        let changes = frc.refetch16(&[
            object(1, "A", 1, 2),
            object(3, "A", 3, 1),
            object(4, "A", 4, 1),
        ]);
        assert!(changes.is_empty());
    }

    #[test]
    fn frc_move_across_sections() {
        let mut frc = FetchedResultsController16::new(SortOrder16::Ascending);
        frc.perform_fetch16(&[object(1, "A", 1, 1), object(2, "B", 1, 1)]);
        let changes = frc.refetch16(&[object(1, "B", 2, 1), object(2, "B", 1, 1)]);
        assert!(changes.contains(&FrcChange16::Moved {
            id: 1,
            from_section: "A".into(),
            from_index: 0,
            to_section: "B".into(),
            to_index: 1,
        }));
        assert_eq!(frc.section_count16(), 1);
    }

    fn record() -> Vec<(String, PredValue16)> {
        vec![
            ("name".into(), PredValue16::Text("Café Müller".into())),
            ("age".into(), PredValue16::Int(34)),
            ("score".into(), PredValue16::Real(9.5)),
            ("member".into(), PredValue16::Bool(true)),
            (
                "tags".into(),
                PredValue16::List(vec![
                    PredValue16::Text("red".into()),
                    PredValue16::Text("blue".into()),
                ]),
            ),
            (
                "prices".into(),
                PredValue16::List(vec![PredValue16::Int(10), PredValue16::Int(20)]),
            ),
        ]
    }

    fn compare(key: &str, op: CompareOp16, value: PredValue16) -> Predicate16 {
        Predicate16::Compare {
            key: key.into(),
            op,
            value,
            options: StringOptions16::default(),
        }
    }

    #[test]
    fn predicate_comparisons() {
        let rec = record();
        assert!(compare("age", CompareOp16::GreaterOrEqual, PredValue16::Int(34)).evaluate16(&rec));
        assert!(!compare("age", CompareOp16::Less, PredValue16::Int(34)).evaluate16(&rec));
        assert!(compare("score", CompareOp16::Greater, PredValue16::Int(9)).evaluate16(&rec));
        assert!(compare("member", CompareOp16::Equal, PredValue16::Bool(true)).evaluate16(&rec));
        assert!(compare(
            "age",
            CompareOp16::Between,
            PredValue16::List(vec![PredValue16::Int(18), PredValue16::Int(65)])
        )
        .evaluate16(&rec));
        assert!(compare(
            "age",
            CompareOp16::In,
            PredValue16::List(vec![PredValue16::Int(33), PredValue16::Int(34)])
        )
        .evaluate16(&rec));
        // Missing keys compare as Null.
        assert!(compare("missing", CompareOp16::Equal, PredValue16::Null).evaluate16(&rec));
        assert!(!compare("missing", CompareOp16::Less, PredValue16::Int(1)).evaluate16(&rec));
    }

    #[test]
    fn predicate_string_options() {
        let rec = record();
        let ci = StringOptions16 {
            case_insensitive: true,
            diacritic_insensitive: true,
        };
        let pred = Predicate16::Compare {
            key: "name".into(),
            op: CompareOp16::Contains,
            value: PredValue16::Text("cafe muller".into()),
            options: ci,
        };
        assert!(pred.evaluate16(&rec));
        let strict = Predicate16::Compare {
            key: "name".into(),
            op: CompareOp16::Contains,
            value: PredValue16::Text("cafe".into()),
            options: StringOptions16::default(),
        };
        assert!(!strict.evaluate16(&rec));
        let like = Predicate16::Compare {
            key: "name".into(),
            op: CompareOp16::Like,
            value: PredValue16::Text("Caf%M_ller".into()),
            options: StringOptions16::default(),
        };
        assert!(like.evaluate16(&rec));
        assert!(compare("name", CompareOp16::BeginsWith, PredValue16::Text("Café".into())).evaluate16(&rec));
        assert!(compare("name", CompareOp16::EndsWith, PredValue16::Text("Müller".into())).evaluate16(&rec));
    }

    #[test]
    fn predicate_quantifiers_and_composition() {
        let rec = record();
        let any_red = Predicate16::Quantified {
            quantifier: Quantifier16::Any,
            key: "tags".into(),
            op: CompareOp16::Equal,
            value: PredValue16::Text("red".into()),
            options: StringOptions16::default(),
        };
        assert!(any_red.evaluate16(&rec));
        let all_cheap = Predicate16::Quantified {
            quantifier: Quantifier16::All,
            key: "prices".into(),
            op: CompareOp16::LessOrEqual,
            value: PredValue16::Int(20),
            options: StringOptions16::default(),
        };
        assert!(all_cheap.evaluate16(&rec));
        let none_expensive = Predicate16::Quantified {
            quantifier: Quantifier16::None,
            key: "prices".into(),
            op: CompareOp16::Greater,
            value: PredValue16::Int(100),
            options: StringOptions16::default(),
        };
        assert!(none_expensive.evaluate16(&rec));
        // ALL over an empty collection is false.
        let all_missing = Predicate16::Quantified {
            quantifier: Quantifier16::All,
            key: "nope".into(),
            op: CompareOp16::Equal,
            value: PredValue16::Int(1),
            options: StringOptions16::default(),
        };
        assert!(!all_missing.evaluate16(&rec));
        let combined = Predicate16::And(vec![
            compare("age", CompareOp16::Greater, PredValue16::Int(18)),
            Predicate16::Or(vec![
                compare("member", CompareOp16::Equal, PredValue16::Bool(false)),
                compare("score", CompareOp16::Greater, PredValue16::Real(9.0)),
            ]),
            Predicate16::Not(Box::new(compare("age", CompareOp16::Equal, PredValue16::Int(99)))),
        ]);
        assert!(combined.evaluate16(&rec));
    }

    fn attr(name: &str, kind: AttributeType16, optional: bool) -> Attribute16 {
        Attribute16 {
            name: name.into(),
            kind,
            optional,
            default_value: None,
            renaming_id: None,
        }
    }

    #[test]
    fn migration_inference() {
        let v1 = ModelVersion16 {
            version: 1,
            entities: vec![Entity16 {
                name: "Person".into(),
                renaming_id: None,
                attributes: vec![
                    attr("name", AttributeType16::String, false),
                    attr("age", AttributeType16::Int32, false),
                    attr("legacy", AttributeType16::String, true),
                ],
            }],
        };
        let mut full_name = attr("fullName", AttributeType16::String, false);
        full_name.renaming_id = Some("name".into());
        let mut email = attr("email", AttributeType16::String, false);
        email.default_value = Some("".into());
        let v2 = ModelVersion16 {
            version: 2,
            entities: vec![
                Entity16 {
                    name: "Person".into(),
                    renaming_id: None,
                    attributes: vec![
                        full_name,
                        attr("age", AttributeType16::Int64, false),
                        email,
                    ],
                },
                Entity16 {
                    name: "Team".into(),
                    renaming_id: None,
                    attributes: vec![attr("title", AttributeType16::String, false)],
                },
            ],
        };
        let mappings = infer_migration16(&v1, &v2).unwrap();
        assert_eq!(mappings.len(), 1, "the new Team entity starts empty");
        let attrs = &mappings[0].attributes;
        assert!(attrs.contains(&AttributeMapping16::Rename {
            from: "name".into(),
            to: "fullName".into(),
        }));
        assert!(attrs.contains(&AttributeMapping16::Transform {
            name: "age".into(),
            from: AttributeType16::Int32,
            to: AttributeType16::Int64,
        }));
        assert!(attrs.contains(&AttributeMapping16::Added {
            name: "email".into(),
            default_value: "".into(),
        }));
        assert!(attrs.contains(&AttributeMapping16::Dropped { name: "legacy".into() }));
        assert_eq!(migration_steps16(&[v1, v2]).unwrap(), vec![(1, 2)]);
    }

    #[test]
    fn migration_refusals() {
        let v1 = ModelVersion16 {
            version: 1,
            entities: vec![Entity16 {
                name: "Person".into(),
                renaming_id: None,
                attributes: vec![attr("name", AttributeType16::String, false)],
            }],
        };
        let v2 = ModelVersion16 {
            version: 2,
            entities: vec![Entity16 {
                name: "Person".into(),
                renaming_id: None,
                attributes: vec![
                    attr("name", AttributeType16::String, false),
                    attr("ssn", AttributeType16::String, false),
                ],
            }],
        };
        assert_eq!(
            infer_migration16(&v1, &v2),
            Err(MigrationError16::RequiredWithoutDefault {
                entity: "Person".into(),
                attribute: "ssn".into(),
            })
        );
        let v2b = ModelVersion16 {
            version: 2,
            entities: vec![Entity16 {
                name: "Person".into(),
                renaming_id: None,
                attributes: vec![attr("name", AttributeType16::Data, false)],
            }],
        };
        assert!(matches!(
            infer_migration16(&v1, &v2b),
            Err(MigrationError16::NoTransform { .. })
        ));
    }

    #[test]
    fn optimistic_locking_policies() {
        let mut store = VersionedStore16::new();
        let fetched = store.insert16(
            1,
            vec![
                ("name".into(), "Ada".into()),
                ("city".into(), "Paris".into()),
            ],
        );
        assert_eq!(fetched.version, 1);
        // Another context saves first.
        let mut other = fetched.clone();
        other.properties[1].1 = "Lyon".into();
        assert_eq!(
            store.save16(&other, 1, &["city".into()], MergePolicy16::Error),
            Ok(SaveOutcome16::Saved { new_version: 2 })
        );
        // Our context edits name against version 1.
        let mut ours = fetched.clone();
        ours.properties[0].1 = "Grace".into();
        assert_eq!(
            store.save16(&ours, 1, &["name".into()], MergePolicy16::Error),
            Ok(SaveOutcome16::Conflict { store_version: 2 })
        );
        assert_eq!(
            store.save16(&ours, 1, &["name".into()], MergePolicy16::Rollback),
            Ok(SaveOutcome16::RolledBack { store_version: 2 })
        );
        // Merge by property: name from us, city stays Lyon.
        match store.save16(&ours, 1, &["name".into()], MergePolicy16::MergeByProperty) {
            Ok(SaveOutcome16::Merged {
                new_version,
                kept_from_store,
            }) => {
                assert_eq!(new_version, 3);
                assert_eq!(kept_from_store, vec!["city".to_string()]);
            }
            other => panic!("expected merge, got {other:?}"),
        }
        let final_record = store.fetch16(1).unwrap();
        assert_eq!(final_record.properties[0].1, "Grace");
        assert_eq!(final_record.properties[1].1, "Lyon");
        assert_eq!(store.conflict_count16(), 3);
        assert_eq!(store.save_count16(), 2);
        // Unknown records refuse.
        let ghost = VersionedRecord16 {
            id: 99,
            properties: vec![],
            version: 1,
        };
        assert_eq!(
            store.save16(&ghost, 1, &[], MergePolicy16::Error),
            Err(SaveError16::UnknownRecord(99))
        );
    }

    #[test]
    fn optimistic_locking_overwrite() {
        let mut store = VersionedStore16::new();
        let fetched = store.insert16(1, vec![("name".into(), "Ada".into())]);
        let mut other = fetched.clone();
        other.properties[0].1 = "Other".into();
        store.save16(&other, 1, &["name".into()], MergePolicy16::Error).unwrap();
        let mut ours = fetched.clone();
        ours.properties[0].1 = "Ours".into();
        assert_eq!(
            store.save16(&ours, 1, &["name".into()], MergePolicy16::Overwrite),
            Ok(SaveOutcome16::Saved { new_version: 3 })
        );
        assert_eq!(store.fetch16(1).unwrap().properties[0].1, "Ours");
    }
}
