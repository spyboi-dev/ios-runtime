//! Persistence round 14 (Milestone 116):
//! `WalCheckpoint14`, SQLite WAL checkpointing
//! (frames appended with commit marks, reader
//! marks bounding how far a checkpoint may
//! advance, passive/full/restart/truncate modes,
//! the wal-index reset on restart);
//! `PredicateEval14`, NSPredicate-style
//! evaluation over attribute dictionaries
//! (comparison and string operators with case
//! and diacritic options, compound AND/OR/NOT,
//! IN and BETWEEN, ANY/ALL over to-many
//! values); `FaultFirer14`, relationship fault
//! firing with delete rules (faults fire on
//! access, batch prefetch fires a set at once,
//! inverse relationships maintained, cascade /
//! nullify / deny delete rules); and
//! `HistoryTracker14`, persistent history
//! (transactions recorded with author and
//! context, history fetched since a token,
//! purging bounded by the oldest live token).

use std::collections::{BTreeMap, HashMap, HashSet};

// ---------------------------------------------------------------------
// SQLite WAL checkpointing
// ---------------------------------------------------------------------

/// Checkpoint modes (SQLite `wal_checkpoint`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckpointMode14 {
    /// Copy what readers allow; never block.
    Passive,
    /// Copy all committed frames, blocking
    /// writers until done.
    Full,
    /// Full, then reset the WAL write position
    /// (requires no active readers).
    Restart,
    /// Restart, then truncate the WAL file to
    /// zero bytes.
    Truncate,
}

/// The outcome of a checkpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckpointReport14 {
    /// Frames now checkpointed into the
    /// database file.
    pub checkpointed_frames: u64,
    /// Frames remaining in the WAL.
    pub wal_frames: u64,
    /// Whether the WAL was reset (write position
    /// back to the start).
    pub wal_reset: bool,
    /// Whether the WAL file was truncated.
    pub truncated: bool,
    /// Whether readers blocked a full advance.
    pub blocked_by_readers: bool,
}

/// A WAL with frames, commit marks, and reader
/// marks. A reader's mark is the frame it has
/// read up to; a checkpoint may not advance the
/// database past the smallest reader mark,
/// because readers still need the WAL frames
/// after their mark... in fact readers need
/// frames up to their mark from the WAL or the
/// database interchangeably once checkpointed;
/// the binding constraint is that a restart
/// (reset) is only possible when every reader's
/// mark is at the end of the WAL.
#[derive(Debug, Clone)]
pub struct WalCheckpoint14 {
    frames: u64,
    committed_frames: u64,
    checkpointed: u64,
    readers: HashMap<u64, u64>,
    next_reader: u64,
    wal_size_bytes: u64,
}

impl WalCheckpoint14 {
    pub fn new() -> Self {
        Self {
            frames: 0,
            committed_frames: 0,
            checkpointed: 0,
            readers: HashMap::new(),
            next_reader: 1,
            wal_size_bytes: 0,
        }
    }

    /// Append a frame; `commit` marks the frame
    /// as ending a transaction.
    pub fn append_frame(&mut self, bytes: u64, commit: bool) {
        self.frames += 1;
        self.wal_size_bytes += bytes;
        if commit {
            self.committed_frames = self.frames;
        }
    }

    /// Open a reader; its mark starts at the
    /// current committed end.
    pub fn open_reader(&mut self) -> u64 {
        let id = self.next_reader;
        self.next_reader += 1;
        self.readers.insert(id, self.committed_frames);
        id
    }

    /// Advance a reader's mark to the current
    /// committed end (a new read transaction).
    pub fn advance_reader(&mut self, reader: u64) {
        if let Some(mark) = self.readers.get_mut(&reader) {
            *mark = self.committed_frames;
        }
    }

    pub fn close_reader(&mut self, reader: u64) {
        self.readers.remove(&reader);
    }

    fn min_reader_mark(&self) -> Option<u64> {
        self.readers.values().copied().min()
    }

    /// Run a checkpoint. Passive copies up to
    /// the smallest reader mark (or all
    /// committed frames with no readers). Full
    /// copies all committed frames but reports
    /// blocked when readers lag (SQLite would
    /// wait for them; here the frames still copy
    /// because readers read through the wal-index
    /// either way, but a reset is refused).
    /// Restart/Truncate additionally reset the
    /// WAL when every reader is caught up.
    pub fn checkpoint(&mut self, mode: CheckpointMode14) -> CheckpointReport14 {
        let target = match mode {
            CheckpointMode14::Passive => self
                .min_reader_mark()
                .map(|m| m.min(self.committed_frames))
                .unwrap_or(self.committed_frames),
            _ => self.committed_frames,
        };
        let blocked = self
            .min_reader_mark()
            .map(|m| m < self.committed_frames)
            .unwrap_or(false);
        if target > self.checkpointed {
            self.checkpointed = target;
        }
        let mut wal_reset = false;
        let mut truncated = false;
        let readers_caught_up = !blocked;
        if matches!(mode, CheckpointMode14::Restart | CheckpointMode14::Truncate)
            && readers_caught_up
            && self.checkpointed == self.committed_frames
        {
            // Reset: the next frame overwrites the
            // WAL from the start.
            self.frames = 0;
            self.committed_frames = 0;
            self.checkpointed = 0;
            wal_reset = true;
            if mode == CheckpointMode14::Truncate {
                self.wal_size_bytes = 0;
                truncated = true;
            }
        }
        CheckpointReport14 {
            checkpointed_frames: self.checkpointed,
            wal_frames: self.frames,
            wal_reset,
            truncated,
            blocked_by_readers: blocked && mode != CheckpointMode14::Passive,
        }
    }

    pub fn wal_frames(&self) -> u64 {
        self.frames
    }

    pub fn checkpointed_frames(&self) -> u64 {
        self.checkpointed
    }

    pub fn wal_size_bytes(&self) -> u64 {
        self.wal_size_bytes
    }
}

impl Default for WalCheckpoint14 {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------
// Predicate evaluation
// ---------------------------------------------------------------------

/// Attribute values a predicate reads.
#[derive(Debug, Clone, PartialEq)]
pub enum PredValue14 {
    Int(i64),
    Text(String),
    Bool(bool),
    /// A to-many relationship's values.
    Many(Vec<PredValue14>),
    Null,
}

/// String comparison options (NSPredicate's
/// [c] and [d] modifiers).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StringOptions14 {
    pub case_insensitive: bool,
    pub diacritic_insensitive: bool,
}

impl StringOptions14 {
    pub const PLAIN: Self = Self {
        case_insensitive: false,
        diacritic_insensitive: false,
    };
    pub const CD: Self = Self {
        case_insensitive: true,
        diacritic_insensitive: true,
    };
}

/// Comparison operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompareOp14 {
    Equal,
    NotEqual,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
    BeginsWith,
    EndsWith,
    Contains,
}

/// A predicate tree.
#[derive(Debug, Clone, PartialEq)]
pub enum Predicate14 {
    Compare {
        key: String,
        op: CompareOp14,
        value: PredValue14,
        options: StringOptions14,
    },
    In {
        key: String,
        values: Vec<PredValue14>,
    },
    Between {
        key: String,
        low: i64,
        high: i64,
    },
    /// ANY relationship value satisfies the
    /// inner comparison against `value`.
    AnyCompare {
        key: String,
        op: CompareOp14,
        value: PredValue14,
        options: StringOptions14,
    },
    /// ALL relationship values satisfy it (an
    /// empty relationship satisfies ALL
    /// vacuously).
    AllCompare {
        key: String,
        op: CompareOp14,
        value: PredValue14,
        options: StringOptions14,
    },
    And(Vec<Predicate14>),
    Or(Vec<Predicate14>),
    Not(Box<Predicate14>),
    True,
    False,
}

fn fold14(text: &str, options: StringOptions14) -> String {
    text.chars()
        .map(|c| {
            let mut c = c;
            if options.diacritic_insensitive {
                c = match c {
                    'à' | 'á' | 'â' | 'ä' => 'a',
                    'è' | 'é' | 'ê' | 'ë' => 'e',
                    'ì' | 'í' | 'î' | 'ï' => 'i',
                    'ò' | 'ó' | 'ô' | 'ö' => 'o',
                    'ù' | 'ú' | 'û' | 'ü' => 'u',
                    'ñ' => 'n',
                    'ç' => 'c',
                    'À' | 'Á' | 'Â' | 'Ä' => 'A',
                    'È' | 'É' | 'Ê' | 'Ë' => 'E',
                    other => other,
                };
            }
            if options.case_insensitive {
                c.to_lowercase().next().unwrap_or(c)
            } else {
                c
            }
        })
        .collect()
}

fn compare_values14(
    actual: &PredValue14,
    op: CompareOp14,
    expected: &PredValue14,
    options: StringOptions14,
) -> bool {
    match (actual, expected) {
        (PredValue14::Int(a), PredValue14::Int(b)) => match op {
            CompareOp14::Equal => a == b,
            CompareOp14::NotEqual => a != b,
            CompareOp14::Less => a < b,
            CompareOp14::LessOrEqual => a <= b,
            CompareOp14::Greater => a > b,
            CompareOp14::GreaterOrEqual => a >= b,
            _ => false,
        },
        (PredValue14::Text(a), PredValue14::Text(b)) => {
            let a = fold14(a, options);
            let b = fold14(b, options);
            match op {
                CompareOp14::Equal => a == b,
                CompareOp14::NotEqual => a != b,
                CompareOp14::Less => a < b,
                CompareOp14::LessOrEqual => a <= b,
                CompareOp14::Greater => a > b,
                CompareOp14::GreaterOrEqual => a >= b,
                CompareOp14::BeginsWith => a.starts_with(&b),
                CompareOp14::EndsWith => a.ends_with(&b),
                CompareOp14::Contains => a.contains(&b),
            }
        }
        (PredValue14::Bool(a), PredValue14::Bool(b)) => match op {
            CompareOp14::Equal => a == b,
            CompareOp14::NotEqual => a != b,
            _ => false,
        },
        (PredValue14::Null, PredValue14::Null) => op == CompareOp14::Equal,
        (PredValue14::Null, _) => op == CompareOp14::NotEqual,
        (_, PredValue14::Null) => op == CompareOp14::NotEqual,
        _ => false,
    }
}

/// Evaluate a predicate against an attribute
/// dictionary. A missing key reads as Null.
pub fn evaluate_predicate14(
    predicate: &Predicate14,
    attributes: &HashMap<String, PredValue14>,
) -> bool {
    match predicate {
        Predicate14::True => true,
        Predicate14::False => false,
        Predicate14::Compare {
            key,
            op,
            value,
            options,
        } => {
            let actual = attributes.get(key).cloned().unwrap_or(PredValue14::Null);
            compare_values14(&actual, *op, value, *options)
        }
        Predicate14::In { key, values } => {
            let actual = attributes.get(key).cloned().unwrap_or(PredValue14::Null);
            values
                .iter()
                .any(|v| compare_values14(&actual, CompareOp14::Equal, v, StringOptions14::PLAIN))
        }
        Predicate14::Between { key, low, high } => {
            matches!(attributes.get(key), Some(PredValue14::Int(v)) if v >= low && v <= high)
        }
        Predicate14::AnyCompare {
            key,
            op,
            value,
            options,
        } => match attributes.get(key) {
            Some(PredValue14::Many(values)) => values
                .iter()
                .any(|v| compare_values14(v, *op, value, *options)),
            _ => false,
        },
        Predicate14::AllCompare {
            key,
            op,
            value,
            options,
        } => match attributes.get(key) {
            Some(PredValue14::Many(values)) => values
                .iter()
                .all(|v| compare_values14(v, *op, value, *options)),
            _ => false,
        },
        Predicate14::And(parts) => parts
            .iter()
            .all(|p| evaluate_predicate14(p, attributes)),
        Predicate14::Or(parts) => parts
            .iter()
            .any(|p| evaluate_predicate14(p, attributes)),
        Predicate14::Not(inner) => !evaluate_predicate14(inner, attributes),
    }
}

// ---------------------------------------------------------------------
// Relationship fault firing and delete rules
// ---------------------------------------------------------------------

/// Delete rules for relationships.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteRule14 {
    /// Deleting the source deletes targets.
    Cascade,
    /// Deleting the source clears the
    /// relationship.
    Nullify,
    /// Deleting is refused while targets exist.
    Deny,
    /// No action (the relationship is left
    /// dangling in the model; refused here for
    /// safety when targets exist).
    NoAction,
}

/// Why a delete was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeleteError14 {
    /// A Deny (or NoAction) relationship still
    /// has targets.
    DeniedByRelationship { relationship: String, targets: usize },
    /// The object does not exist.
    UnknownObject { id: u64 },
}

/// One relationship of an object: target ids,
/// whether the fault has fired, and the delete
/// rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relationship14 {
    pub targets: Vec<u64>,
    pub fired: bool,
    pub rule: DeleteRule14,
    pub inverse: Option<String>,
}

/// The outcome of a successful delete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteOutcome14 {
    /// Objects deleted (the root plus cascades),
    /// in deletion order.
    pub deleted: Vec<u64>,
    /// Relationships nullified: (object,
    /// relationship) pairs whose target lists
    /// lost a deleted object.
    pub nullified: Vec<(u64, String)>,
}

/// A small object graph with faulted
/// relationships. Accessing a relationship
/// fires its fault (counted); prefetch fires a
/// set of faults at once. Inverses are
/// maintained on link/unlink. Deletion applies
/// each relationship's rule, cascading
/// recursively, and removes the deleted object
/// from every inverse list.
#[derive(Debug, Clone, Default)]
pub struct FaultFirer14 {
    objects: HashMap<u64, HashMap<String, Relationship14>>,
    faults_fired: u64,
}

impl FaultFirer14 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_object(&mut self, id: u64) {
        self.objects.entry(id).or_default();
    }

    pub fn define_relationship(
        &mut self,
        object: u64,
        name: &str,
        rule: DeleteRule14,
        inverse: Option<&str>,
    ) {
        self.add_object(object);
        if let Some(rels) = self.objects.get_mut(&object) {
            rels.insert(
                name.to_string(),
                Relationship14 {
                    targets: Vec::new(),
                    fired: false,
                    rule,
                    inverse: inverse.map(|s| s.to_string()),
                },
            );
        }
    }

    /// Link source.relationship -> target,
    /// maintaining the inverse when named.
    pub fn link(&mut self, source: u64, relationship: &str, target: u64) {
        self.add_object(target);
        let inverse = self
            .objects
            .get(&source)
            .and_then(|rels| rels.get(relationship))
            .and_then(|r| r.inverse.clone());
        if let Some(rel) = self
            .objects
            .get_mut(&source)
            .and_then(|rels| rels.get_mut(relationship))
        {
            if !rel.targets.contains(&target) {
                rel.targets.push(target);
            }
        }
        if let Some(inverse) = inverse {
            if let Some(rel) = self
                .objects
                .get_mut(&target)
                .and_then(|rels| rels.get_mut(&inverse))
            {
                if !rel.targets.contains(&source) {
                    rel.targets.push(source);
                }
            }
        }
    }

    /// Access a relationship, firing its fault
    /// if it has not fired. Returns the targets.
    pub fn access(&mut self, object: u64, relationship: &str) -> Vec<u64> {
        if let Some(rel) = self
            .objects
            .get_mut(&object)
            .and_then(|rels| rels.get_mut(relationship))
        {
            if !rel.fired {
                rel.fired = true;
                self.faults_fired += 1;
            }
            return rel.targets.clone();
        }
        Vec::new()
    }

    /// Prefetch: fire the faults of several
    /// objects' relationship at once; returns
    /// how many faults this call fired.
    pub fn prefetch(&mut self, objects: &[u64], relationship: &str) -> u64 {
        let mut fired = 0;
        for object in objects {
            if let Some(rel) = self
                .objects
                .get_mut(object)
                .and_then(|rels| rels.get_mut(relationship))
            {
                if !rel.fired {
                    rel.fired = true;
                    fired += 1;
                }
            }
        }
        self.faults_fired += fired;
        fired
    }

    pub fn faults_fired(&self) -> u64 {
        self.faults_fired
    }

    pub fn is_fired(&self, object: u64, relationship: &str) -> bool {
        self.objects
            .get(&object)
            .and_then(|rels| rels.get(relationship))
            .map(|r| r.fired)
            .unwrap_or(false)
    }

    /// Delete an object applying delete rules.
    /// The whole cascade is validated first: a
    /// Deny anywhere in the cascade refuses the
    /// delete with nothing changed.
    pub fn delete(&mut self, root: u64) -> Result<DeleteOutcome14, DeleteError14> {
        if !self.objects.contains_key(&root) {
            return Err(DeleteError14::UnknownObject { id: root });
        }
        // Collect the cascade set and validate.
        let mut cascade: Vec<u64> = Vec::new();
        let mut seen: HashSet<u64> = HashSet::new();
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            if !seen.insert(id) {
                continue;
            }
            cascade.push(id);
            if let Some(rels) = self.objects.get(&id) {
                for (name, rel) in rels {
                    if rel.targets.is_empty() {
                        continue;
                    }
                    match rel.rule {
                        DeleteRule14::Cascade => {
                            for target in &rel.targets {
                                stack.push(*target);
                            }
                        }
                        DeleteRule14::Deny | DeleteRule14::NoAction => {
                            return Err(DeleteError14::DeniedByRelationship {
                                relationship: name.clone(),
                                targets: rel.targets.len(),
                            });
                        }
                        DeleteRule14::Nullify => {}
                    }
                }
            }
        }
        // Remove deleted objects from every
        // remaining relationship list.
        let mut nullified = Vec::new();
        for (id, rels) in self.objects.iter_mut() {
            if seen.contains(id) {
                continue;
            }
            for (name, rel) in rels.iter_mut() {
                let before = rel.targets.len();
                rel.targets.retain(|t| !seen.contains(t));
                if rel.targets.len() != before {
                    nullified.push((*id, name.clone()));
                }
            }
        }
        for id in &cascade {
            self.objects.remove(id);
        }
        Ok(DeleteOutcome14 {
            deleted: cascade,
            nullified,
        })
    }

    pub fn contains(&self, id: u64) -> bool {
        self.objects.contains_key(&id)
    }
}

// ---------------------------------------------------------------------
// Persistent history
// ---------------------------------------------------------------------

/// One recorded history transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryTransaction14 {
    pub token: u64,
    pub author: String,
    pub context: String,
    pub changed_objects: Vec<u64>,
    pub timestamp_ms: u64,
}

/// Persistent history: every save appends a
/// transaction with a monotonically increasing
/// token. Contexts fetch transactions after
/// their token to merge remote changes.
/// Purging removes transactions at or before a
/// token, but never past the oldest token a
/// live context still needs.
#[derive(Debug, Clone, Default)]
pub struct HistoryTracker14 {
    transactions: BTreeMap<u64, HistoryTransaction14>,
    next_token: u64,
    live_tokens: HashMap<String, u64>,
}

impl HistoryTracker14 {
    pub fn new() -> Self {
        Self {
            transactions: BTreeMap::new(),
            next_token: 1,
            live_tokens: HashMap::new(),
        }
    }

    pub fn record(
        &mut self,
        author: &str,
        context: &str,
        changed_objects: Vec<u64>,
        timestamp_ms: u64,
    ) -> u64 {
        let token = self.next_token;
        self.next_token += 1;
        self.transactions.insert(
            token,
            HistoryTransaction14 {
                token,
                author: author.to_string(),
                context: context.to_string(),
                changed_objects,
                timestamp_ms,
            },
        );
        token
    }

    /// Register a context's current token (the
    /// last transaction it has merged).
    pub fn register_context(&mut self, context: &str, token: u64) {
        self.live_tokens.insert(context.to_string(), token);
    }

    pub fn unregister_context(&mut self, context: &str) {
        self.live_tokens.remove(context);
    }

    /// Transactions after `token`, optionally
    /// excluding one author's (a context does
    /// not merge its own saves).
    pub fn fetch_since(&self, token: u64, exclude_author: Option<&str>) -> Vec<HistoryTransaction14> {
        self.transactions
            .values()
            .filter(|t| t.token > token)
            .filter(|t| exclude_author.map(|a| t.author != a).unwrap_or(true))
            .cloned()
            .collect()
    }

    /// The distinct objects changed after
    /// `token` (what a merging context must
    /// refresh).
    pub fn changed_objects_since(&self, token: u64, exclude_author: Option<&str>) -> Vec<u64> {
        let mut objects: Vec<u64> = Vec::new();
        for t in self.fetch_since(token, exclude_author) {
            for id in t.changed_objects {
                if !objects.contains(&id) {
                    objects.push(id);
                }
            }
        }
        objects
    }

    /// Purge transactions with token <=
    /// `through`, bounded by the oldest live
    /// context token: transactions a live
    /// context has not merged yet are kept.
    /// Returns how many were purged.
    pub fn purge(&mut self, through: u64) -> usize {
        let bound = self
            .live_tokens
            .values()
            .copied()
            .min()
            .map(|oldest| oldest.min(through))
            .unwrap_or(through);
        let before = self.transactions.len();
        self.transactions.retain(|token, _| *token > bound);
        before - self.transactions.len()
    }

    pub fn latest_token(&self) -> u64 {
        self.next_token - 1
    }

    pub fn len(&self) -> usize {
        self.transactions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.transactions.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wal_with(frames: u64) -> WalCheckpoint14 {
        let mut wal = WalCheckpoint14::new();
        for i in 0..frames {
            wal.append_frame(100, i == frames - 1);
        }
        wal
    }

    #[test]
    fn passive_checkpoint_stops_at_reader_mark() {
        let mut wal = wal_with(5);
        let reader = wal.open_reader();
        // Reader mark is 5; more frames arrive.
        for _ in 0..3 {
            wal.append_frame(100, false);
        }
        wal.append_frame(100, true);
        let report = wal.checkpoint(CheckpointMode14::Passive);
        assert_eq!(report.checkpointed_frames, 5);
        assert_eq!(report.wal_frames, 9);
        assert!(!report.wal_reset);
        wal.advance_reader(reader);
        let report = wal.checkpoint(CheckpointMode14::Passive);
        assert_eq!(report.checkpointed_frames, 9);
    }

    #[test]
    fn restart_resets_only_when_readers_caught_up() {
        let mut wal = wal_with(4);
        let reader = wal.open_reader();
        wal.append_frame(100, true);
        let report = wal.checkpoint(CheckpointMode14::Restart);
        assert!(report.blocked_by_readers);
        assert!(!report.wal_reset);
        assert_eq!(report.checkpointed_frames, 5);
        wal.advance_reader(reader);
        let report = wal.checkpoint(CheckpointMode14::Restart);
        assert!(report.wal_reset);
        assert_eq!(report.wal_frames, 0);
        // New frames start from the beginning.
        wal.append_frame(50, true);
        assert_eq!(wal.wal_frames(), 1);
    }

    #[test]
    fn truncate_zeroes_the_wal_file() {
        let mut wal = wal_with(3);
        assert_eq!(wal.wal_size_bytes(), 300);
        let report = wal.checkpoint(CheckpointMode14::Truncate);
        assert!(report.truncated);
        assert_eq!(wal.wal_size_bytes(), 0);
    }

    #[test]
    fn uncommitted_frames_are_not_checkpointed() {
        let mut wal = WalCheckpoint14::new();
        wal.append_frame(100, true);
        wal.append_frame(100, false);
        wal.append_frame(100, false);
        let report = wal.checkpoint(CheckpointMode14::Full);
        assert_eq!(report.checkpointed_frames, 1);
        assert_eq!(report.wal_frames, 3);
    }

    fn attrs() -> HashMap<String, PredValue14> {
        let mut m = HashMap::new();
        m.insert("age".to_string(), PredValue14::Int(30));
        m.insert("name".to_string(), PredValue14::Text("Café".to_string()));
        m.insert("active".to_string(), PredValue14::Bool(true));
        m.insert(
            "scores".to_string(),
            PredValue14::Many(vec![
                PredValue14::Int(10),
                PredValue14::Int(50),
                PredValue14::Int(90),
            ]),
        );
        m
    }

    #[test]
    fn predicate_comparisons_and_compounds() {
        let a = attrs();
        let p = Predicate14::And(vec![
            Predicate14::Compare {
                key: "age".to_string(),
                op: CompareOp14::GreaterOrEqual,
                value: PredValue14::Int(18),
                options: StringOptions14::PLAIN,
            },
            Predicate14::Compare {
                key: "active".to_string(),
                op: CompareOp14::Equal,
                value: PredValue14::Bool(true),
                options: StringOptions14::PLAIN,
            },
        ]);
        assert!(evaluate_predicate14(&p, &a));
        let p = Predicate14::Or(vec![
            Predicate14::Compare {
                key: "age".to_string(),
                op: CompareOp14::Less,
                value: PredValue14::Int(18),
                options: StringOptions14::PLAIN,
            },
            Predicate14::Not(Box::new(Predicate14::True)),
        ]);
        assert!(!evaluate_predicate14(&p, &a));
    }

    #[test]
    fn predicate_string_options_fold() {
        let a = attrs();
        let folded = Predicate14::Compare {
            key: "name".to_string(),
            op: CompareOp14::Equal,
            value: PredValue14::Text("cafe".to_string()),
            options: StringOptions14::CD,
        };
        assert!(evaluate_predicate14(&folded, &a));
        let plain = Predicate14::Compare {
            key: "name".to_string(),
            op: CompareOp14::Equal,
            value: PredValue14::Text("cafe".to_string()),
            options: StringOptions14::PLAIN,
        };
        assert!(!evaluate_predicate14(&plain, &a));
        let contains = Predicate14::Compare {
            key: "name".to_string(),
            op: CompareOp14::Contains,
            value: PredValue14::Text("af".to_string()),
            options: StringOptions14::PLAIN,
        };
        assert!(evaluate_predicate14(&contains, &a));
    }

    #[test]
    fn predicate_in_between_and_quantifiers() {
        let a = attrs();
        assert!(evaluate_predicate14(
            &Predicate14::In {
                key: "age".to_string(),
                values: vec![PredValue14::Int(25), PredValue14::Int(30)],
            },
            &a
        ));
        assert!(evaluate_predicate14(
            &Predicate14::Between {
                key: "age".to_string(),
                low: 18,
                high: 65,
            },
            &a
        ));
        assert!(evaluate_predicate14(
            &Predicate14::AnyCompare {
                key: "scores".to_string(),
                op: CompareOp14::Greater,
                value: PredValue14::Int(80),
                options: StringOptions14::PLAIN,
            },
            &a
        ));
        assert!(!evaluate_predicate14(
            &Predicate14::AllCompare {
                key: "scores".to_string(),
                op: CompareOp14::Greater,
                value: PredValue14::Int(80),
                options: StringOptions14::PLAIN,
            },
            &a
        ));
        // Missing keys read as Null.
        assert!(evaluate_predicate14(
            &Predicate14::Compare {
                key: "missing".to_string(),
                op: CompareOp14::Equal,
                value: PredValue14::Null,
                options: StringOptions14::PLAIN,
            },
            &a
        ));
    }

    fn graph() -> FaultFirer14 {
        let mut g = FaultFirer14::new();
        // Department 1 has employees 2,3 (cascade).
        g.define_relationship(1, "employees", DeleteRule14::Cascade, Some("department"));
        g.define_relationship(2, "department", DeleteRule14::Nullify, Some("employees"));
        g.define_relationship(3, "department", DeleteRule14::Nullify, Some("employees"));
        g.link(1, "employees", 2);
        g.link(1, "employees", 3);
        g
    }

    #[test]
    fn faults_fire_once_and_prefetch_batches() {
        let mut g = graph();
        assert!(!g.is_fired(1, "employees"));
        assert_eq!(g.access(1, "employees"), vec![2, 3]);
        assert_eq!(g.faults_fired(), 1);
        g.access(1, "employees");
        assert_eq!(g.faults_fired(), 1);
        assert_eq!(g.prefetch(&[2, 3], "department"), 2);
        assert_eq!(g.prefetch(&[2, 3], "department"), 0);
        assert_eq!(g.faults_fired(), 3);
    }

    #[test]
    fn inverses_are_maintained() {
        let mut g = graph();
        assert_eq!(g.access(2, "department"), vec![1]);
        assert_eq!(g.access(3, "department"), vec![1]);
    }

    #[test]
    fn cascade_delete_removes_the_subtree() {
        let mut g = graph();
        let outcome = g.delete(1).unwrap();
        assert_eq!(outcome.deleted.len(), 3);
        assert!(!g.contains(1) && !g.contains(2) && !g.contains(3));
    }

    #[test]
    fn deny_rule_refuses_atomically() {
        let mut g = graph();
        g.define_relationship(2, "badge", DeleteRule14::Deny, None);
        g.add_object(9);
        g.link(2, "badge", 9);
        // Deleting the department would cascade
        // to employee 2, whose badge denies.
        assert_eq!(
            g.delete(1),
            Err(DeleteError14::DeniedByRelationship {
                relationship: "badge".to_string(),
                targets: 1
            })
        );
        assert!(g.contains(1) && g.contains(2) && g.contains(9));
    }

    #[test]
    fn nullify_clears_inverse_lists() {
        let mut g = graph();
        let outcome = g.delete(2).unwrap();
        assert_eq!(outcome.deleted, vec![2]);
        assert_eq!(
            outcome.nullified,
            vec![(1, "employees".to_string())]
        );
        assert_eq!(g.access(1, "employees"), vec![3]);
    }

    #[test]
    fn history_fetch_since_token_excludes_own_author() {
        let mut h = HistoryTracker14::new();
        h.record("app", "main", vec![1, 2], 100);
        h.record("sync", "bg", vec![2, 3], 200);
        h.record("app", "main", vec![4], 300);
        assert_eq!(h.latest_token(), 3);
        let fetched = h.fetch_since(1, Some("app"));
        assert_eq!(fetched.len(), 1);
        assert_eq!(fetched[0].token, 2);
        assert_eq!(h.changed_objects_since(0, None), vec![1, 2, 3, 4]);
    }

    #[test]
    fn history_purge_respects_live_contexts() {
        let mut h = HistoryTracker14::new();
        h.record("app", "main", vec![1], 100);
        h.record("app", "main", vec![2], 200);
        h.record("app", "main", vec![3], 300);
        h.register_context("slow", 1);
        // Purge through 3 is bounded by the live
        // token 1: only token 1 goes.
        assert_eq!(h.purge(3), 1);
        assert_eq!(h.len(), 2);
        h.unregister_context("slow");
        assert_eq!(h.purge(3), 2);
        assert!(h.is_empty());
    }
}
