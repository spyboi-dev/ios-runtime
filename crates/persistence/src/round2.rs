//! Persistence round 2: persistent history, batch insert, keychain
//! access metadata, app-group defaults suites, file attributes and
//! directory enumeration, and CloudKit zone changes plus modify
//! records operations.
//!
//! Everything here is real behaviour over the existing store types:
//! history is a token-ordered log the caller records as objects
//! change, batch insert runs through `ManagedObjectContext::insert`
//! so its validation still applies, file attributes come from the
//! real filesystem, and zone changes diff a `CKDatabase` against a
//! snapshot the tracker keeps.

use crate::cloudkit::{CKDatabase, CKRecord, CKValue};
use crate::{ManagedObjectContext, PersistenceError, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

// ------------------------------------------------------------ history

/// What one persistent-history transaction did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryKind {
    Inserted,
    Updated,
    Deleted,
}

/// One `NSPersistentHistoryTransaction`: a token that orders it
/// after every earlier transaction, the entity and object id it
/// touched, and what happened to the object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryTransaction {
    pub token: u64,
    pub entity: String,
    pub object_id: u64,
    pub kind: HistoryKind,
}

/// `NSPersistentHistoryTracking`: a token-ordered log. Tokens start
/// at 1 and increase by one per transaction, so `fetch_since(t)`
/// returns exactly the transactions after `t`.
#[derive(Debug, Default)]
pub struct HistoryStore {
    next_token: u64,
    transactions: Vec<HistoryTransaction>,
}

impl HistoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a change and return its token.
    pub fn record(&mut self, kind: HistoryKind, entity: &str, object_id: u64) -> u64 {
        self.next_token += 1;
        let token = self.next_token;
        self.transactions.push(HistoryTransaction {
            token,
            entity: entity.to_string(),
            object_id,
            kind,
        });
        token
    }

    /// Every transaction after `token`, oldest first.
    pub fn fetch_since(&self, token: u64) -> Vec<&HistoryTransaction> {
        self.transactions
            .iter()
            .filter(|t| t.token > token)
            .collect()
    }

    /// Drop every transaction at or before `token`; returns how
    /// many were dropped. Later tokens are unchanged.
    pub fn delete_before(&mut self, token: u64) -> usize {
        let before = self.transactions.len();
        self.transactions.retain(|t| t.token > token);
        before - self.transactions.len()
    }

    /// The newest token handed out, 0 when nothing was recorded.
    pub fn current_token(&self) -> u64 {
        self.next_token
    }

    pub fn len(&self) -> usize {
        self.transactions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.transactions.is_empty()
    }
}

// ------------------------------------------------------------ batch insert

/// `NSBatchInsertRequest`: one entity and the rows to insert. A row
/// is the same attribute map `ManagedObjectContext::insert` takes.
#[derive(Debug, Clone, Default)]
pub struct BatchInsertRequest {
    pub entity: String,
    pub rows: Vec<HashMap<String, Value>>,
}

impl BatchInsertRequest {
    pub fn new(entity: &str, rows: Vec<HashMap<String, Value>>) -> Self {
        Self {
            entity: entity.to_string(),
            rows,
        }
    }
}

/// Run a batch insert through `insert`, so each row is validated
/// against the model exactly like a single insert. Returns the new
/// object ids in row order. A row that fails validation stops the
/// batch with the error; rows already inserted stay inserted, which
/// matches CoreData: a batch insert is not a transaction.
pub fn execute_batch_insert(
    ctx: &mut ManagedObjectContext,
    request: &BatchInsertRequest,
) -> Result<Vec<u64>, PersistenceError> {
    let mut ids = Vec::with_capacity(request.rows.len());
    for row in &request.rows {
        ids.push(ctx.insert(&request.entity, row.clone())?);
    }
    Ok(ids)
}

// ------------------------------------------------------------ keychain access

/// `kSecAttrAccessible`: when a keychain item can be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessibleLevel {
    WhenUnlocked,
    AfterFirstUnlock,
    Always,
    WhenPasscodeSet,
    WhenUnlockedThisDeviceOnly,
    AfterFirstUnlockThisDeviceOnly,
}

/// `SecAccessControl` metadata for one keychain item: the
/// accessibility level, the access group it is shared with, and
/// whether it syncs through iCloud Keychain. The encrypted bytes
/// themselves still live in `Keychain`; this registry records the
/// policy the caller chose when the item was added.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeychainAccess {
    pub accessible: AccessibleLevel,
    pub access_group: Option<String>,
    pub synchronizable: bool,
}

impl KeychainAccess {
    pub fn new(accessible: AccessibleLevel) -> Self {
        Self {
            accessible,
            access_group: None,
            synchronizable: false,
        }
    }

    pub fn with_group(mut self, group: &str) -> Self {
        self.access_group = Some(group.to_string());
        self
    }

    pub fn synchronizable(mut self) -> Self {
        self.synchronizable = true;
        self
    }
}

/// The access policy recorded per (`service`, `account`) pair.
#[derive(Debug, Default)]
pub struct AccessRegistry {
    entries: HashMap<(String, String), KeychainAccess>,
}

impl AccessRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, service: &str, account: &str, access: KeychainAccess) {
        self.entries
            .insert((service.to_string(), account.to_string()), access);
    }

    pub fn access_for(&self, service: &str, account: &str) -> Option<&KeychainAccess> {
        self.entries.get(&(service.to_string(), account.to_string()))
    }

    /// True when the item may be read in the given state: an
    /// `AfterFirstUnlock` item is readable once the device has
    /// been unlocked once, `WhenUnlocked` only while unlocked,
    /// `WhenPasscodeSet` only when a passcode is set.
    pub fn readable(
        &self,
        service: &str,
        account: &str,
        unlocked: bool,
        unlocked_once: bool,
        passcode_set: bool,
    ) -> bool {
        match self.access_for(service, account) {
            None => false,
            Some(access) => match access.accessible {
                AccessibleLevel::WhenUnlocked
                | AccessibleLevel::WhenUnlockedThisDeviceOnly => unlocked,
                AccessibleLevel::AfterFirstUnlock
                | AccessibleLevel::AfterFirstUnlockThisDeviceOnly => unlocked_once,
                AccessibleLevel::Always => true,
                AccessibleLevel::WhenPasscodeSet => passcode_set,
            },
        }
    }

    pub fn remove(&mut self, service: &str, account: &str) -> bool {
        self.entries
            .remove(&(service.to_string(), account.to_string()))
            .is_some()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

// ------------------------------------------------------------ defaults suites

/// A value an app-group defaults suite can hold.
#[derive(Debug, Clone, PartialEq)]
pub enum DefaultsValue {
    String(String),
    Integer(i64),
    Double(f64),
    Bool(bool),
}

/// `NSUserDefaults(suiteName:)`: a named suite shared through an
/// app group. `register_defaults` provides fallback values that
/// lose to anything set explicitly, and `remove_persistent_domain`
/// clears the suite back to its registered defaults.
#[derive(Debug, Clone, Default)]
pub struct DefaultsSuite {
    pub name: String,
    values: HashMap<String, DefaultsValue>,
    registered: HashMap<String, DefaultsValue>,
}

impl DefaultsSuite {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            ..Default::default()
        }
    }

    pub fn set(&mut self, key: &str, value: DefaultsValue) {
        self.values.insert(key.to_string(), value);
    }

    /// An explicitly set value wins; otherwise a registered
    /// default; otherwise nothing.
    pub fn get(&self, key: &str) -> Option<&DefaultsValue> {
        self.values
            .get(key)
            .or_else(|| self.registered.get(key))
    }

    pub fn register_defaults(&mut self, defaults: HashMap<String, DefaultsValue>) {
        for (key, value) in defaults {
            self.registered.insert(key, value);
        }
    }

    pub fn remove(&mut self, key: &str) {
        self.values.remove(key);
    }

    /// Clear every explicitly set value, keeping registered
    /// defaults; returns how many values were cleared.
    pub fn remove_persistent_domain(&mut self) -> usize {
        let cleared = self.values.len();
        self.values.clear();
        cleared
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    /// The explicitly set keys, sorted. Registered defaults are
    /// not listed; they are fallbacks, not stored values.
    pub fn keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = self.values.keys().cloned().collect();
        keys.sort();
        keys
    }
}

// ------------------------------------------------------------ file attributes

/// `NSFileManager attributesOfItemAtPath`: what the real
/// filesystem reports for one path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileAttributes {
    pub size: u64,
    pub is_directory: bool,
    pub is_file: bool,
    /// Seconds since 1970 of the last modification, 0 when the
    /// filesystem does not report one.
    pub modified_secs: u64,
    pub readonly: bool,
}

pub fn attributes_of(path: &Path) -> std::io::Result<FileAttributes> {
    let metadata = std::fs::metadata(path)?;
    Ok(FileAttributes {
        size: metadata.len(),
        is_directory: metadata.is_dir(),
        is_file: metadata.is_file(),
        modified_secs: metadata
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0),
        readonly: metadata.permissions().readonly(),
    })
}

/// `NSDirectoryEnumerator`: walk a directory, optionally
/// recursing, returning every path found in sorted order.
/// Symlinks are not followed.
pub struct DirectoryEnumerator;

impl DirectoryEnumerator {
    pub fn enumerate(path: &Path, recursive: bool) -> std::io::Result<Vec<PathBuf>> {
        let mut found = Vec::new();
        Self::walk(path, recursive, &mut found)?;
        found.sort();
        Ok(found)
    }

    fn walk(path: &Path, recursive: bool, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
        for entry in std::fs::read_dir(path)? {
            let entry = entry?;
            let entry_path = entry.path();
            let is_dir = entry.file_type()?.is_dir();
            out.push(entry_path.clone());
            if recursive && is_dir {
                Self::walk(&entry_path, true, out)?;
            }
        }
        Ok(())
    }
}

/// Move a file or directory. On this host it is `rename(2)`; the
/// destination must not already exist.
pub fn move_item(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::rename(from, to)
}

// ------------------------------------------------------------ CloudKit zone changes

/// What one `CKFetchRecordZoneChangesOperation` found: records
/// that are new or newer than the tracker's snapshot, record ids
/// that vanished since the last fetch, and the new change token.
#[derive(Debug, Clone, Default)]
pub struct ZoneChange {
    pub changed: Vec<CKRecord>,
    pub deleted: Vec<String>,
    pub token: u64,
}

/// Tracks one zone (here a record type) of a `CKDatabase` across
/// fetches. A record counts as changed when it is new or its
/// (`modified`, `version`) is newer than the snapshot; a record in
/// the snapshot that is gone from the database counts as deleted.
/// The token bumps on every fetch that finds anything.
#[derive(Debug, Default)]
pub struct ZoneChangeTracker {
    snapshot: HashMap<String, CKRecord>,
    token: u64,
}

impl ZoneChangeTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn token(&self) -> u64 {
        self.token
    }

    pub fn fetch_changes(&mut self, db: &CKDatabase, record_type: &str) -> ZoneChange {
        let mut changed = Vec::new();
        let mut deleted = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        for record in db.fetch_all(record_type) {
            seen.push(record.record_id.clone());
            match self.snapshot.get(&record.record_id) {
                None => changed.push(record.clone()),
                Some(old)
                    if (record.modified, record.version) > (old.modified, old.version) =>
                {
                    changed.push(record.clone())
                }
                Some(_) => {}
            }
        }
        for id in self.snapshot.keys() {
            if !seen.contains(id) {
                deleted.push(id.clone());
            }
        }
        changed.sort_by(|a, b| a.record_id.cmp(&b.record_id));
        deleted.sort();
        if !changed.is_empty() || !deleted.is_empty() {
            self.token += 1;
        }
        for record in &changed {
            self.snapshot
                .insert(record.record_id.clone(), record.clone());
        }
        for id in &deleted {
            self.snapshot.remove(id);
        }
        ZoneChange {
            changed,
            deleted,
            token: self.token,
        }
    }
}

/// `CKModifyRecordsOperation` save policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SavePolicy {
    /// Save every key, overwriting the server copy.
    #[default]
    AllKeys,
    /// Save only when the database holds no newer copy of the
    /// record; a newer copy refuses the save.
    IfServerRecordUnchanged,
}

/// One record's outcome from a modify operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModifyResult {
    Saved(String),
    Deleted(String),
    /// Refused by `IfServerRecordUnchanged`: the database holds a
    /// newer (`modified`, `version`) copy.
    Conflict(String),
}

/// `CKModifyRecordsOperation`: save records and delete ids in one
/// call, recording one result per record. Saves go through
/// `CKDatabase::save`, so a re-save bumps the version and stamps
/// the caller-driven clock.
#[derive(Debug, Default)]
pub struct ModifyRecordsOperation {
    pub to_save: Vec<(String, String, HashMap<String, CKValue>)>,
    pub to_delete: Vec<String>,
    pub policy: SavePolicy,
}

impl ModifyRecordsOperation {
    pub fn new(policy: SavePolicy) -> Self {
        Self {
            policy,
            ..Default::default()
        }
    }

    pub fn save(&mut self, record_type: &str, record_id: &str, fields: HashMap<String, CKValue>) {
        self.to_save.push((
            record_type.to_string(),
            record_id.to_string(),
            fields,
        ));
    }

    pub fn delete(&mut self, record_id: &str) {
        self.to_delete.push(record_id.to_string());
    }

    pub fn execute(&self, db: &mut CKDatabase) -> Vec<ModifyResult> {
        let mut results = Vec::new();
        for (record_type, record_id, fields) in &self.to_save {
            let conflict = match self.policy {
                SavePolicy::AllKeys => false,
                SavePolicy::IfServerRecordUnchanged => match db.fetch(record_id) {
                    Some(existing) => {
                        // The incoming save would stamp `now` with
                        // version `existing.version + 1`, so it is
                        // newer than the stored copy exactly when
                        // the clock has moved past it.
                        existing.modified > db.now()
                    }
                    None => false,
                },
            };
            if conflict {
                results.push(ModifyResult::Conflict(record_id.clone()));
            } else {
                db.save(record_type, record_id, fields.clone());
                results.push(ModifyResult::Saved(record_id.clone()));
            }
        }
        for record_id in &self.to_delete {
            if db.delete(record_id) {
                results.push(ModifyResult::Deleted(record_id.clone()));
            }
        }
        results
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Attribute, AttributeType, Entity, ManagedObjectModel};

    fn model() -> ManagedObjectModel {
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
                        name: "count".to_string(),
                        ty: AttributeType::Integer,
                        optional: true,
                },
            ],
            relationships: vec![],
            }],
        }
    }

    fn note(title: &str) -> HashMap<String, Value> {
        let mut row = HashMap::new();
        row.insert("title".to_string(), Value::String(title.to_string()));
        row
    }

    #[test]
    fn history_tokens_order_and_prune() {
        let mut store = HistoryStore::new();
        assert_eq!(store.current_token(), 0);
        let t1 = store.record(HistoryKind::Inserted, "Note", 1);
        let t2 = store.record(HistoryKind::Updated, "Note", 1);
        let t3 = store.record(HistoryKind::Deleted, "Note", 1);
        assert_eq!((t1, t2, t3), (1, 2, 3));
        assert_eq!(store.fetch_since(1).len(), 2);
        assert_eq!(store.fetch_since(3).len(), 0);
        assert_eq!(store.fetch_since(0)[0].kind, HistoryKind::Inserted);
        assert_eq!(store.delete_before(2), 2);
        assert_eq!(store.len(), 1);
        assert_eq!(store.fetch_since(0)[0].token, 3);
    }

    #[test]
    fn batch_insert_inserts_every_row_in_order() {
        let mut ctx = ManagedObjectContext::new(model());
        let request = BatchInsertRequest::new(
            "Note",
            vec![note("one"), note("two"), note("three")],
        );
        let ids = execute_batch_insert(&mut ctx, &request).unwrap();
        assert_eq!(ids, vec![1, 2, 3]);
        assert_eq!(ctx.count("Note"), 3);
    }

    #[test]
    fn batch_insert_stops_at_a_bad_row() {
        let mut ctx = ManagedObjectContext::new(model());
        let mut bad = HashMap::new();
        bad.insert("nope".to_string(), Value::String("x".to_string()));
        let request = BatchInsertRequest::new("Note", vec![note("ok"), bad]);
        let err = execute_batch_insert(&mut ctx, &request).unwrap_err();
        assert!(matches!(
            err,
            PersistenceError::UnknownAttribute { .. }
        ));
        // The first row stayed inserted; a batch insert is not a
        // transaction.
        assert_eq!(ctx.count("Note"), 1);
    }

    #[test]
    fn keychain_access_readability_rules() {
        let mut registry = AccessRegistry::new();
        registry.register(
            "svc",
            "acct",
            KeychainAccess::new(AccessibleLevel::AfterFirstUnlock),
        );
        registry.register(
            "svc",
            "locked",
            KeychainAccess::new(AccessibleLevel::WhenUnlocked).with_group("grp"),
        );
        assert!(!registry.readable("svc", "acct", false, false, true));
        assert!(registry.readable("svc", "acct", false, true, true));
        assert!(!registry.readable("svc", "locked", false, true, true));
        assert!(registry.readable("svc", "locked", true, true, true));
        assert!(!registry.readable("svc", "missing", true, true, true));
        assert_eq!(
            registry.access_for("svc", "locked").unwrap().access_group,
            Some("grp".to_string())
        );
        assert!(registry.remove("svc", "locked"));
        assert_eq!(registry.len(), 1);
    }

    #[test]
    fn defaults_suite_registered_fallback_and_clear() {
        let mut suite = DefaultsSuite::new("group.dev.spyboy.app");
        let mut registered = HashMap::new();
        registered.insert(
            "theme".to_string(),
            DefaultsValue::String("dark".to_string()),
        );
        registered.insert("retries".to_string(), DefaultsValue::Integer(3));
        suite.register_defaults(registered);
        assert_eq!(
            suite.get("theme"),
            Some(&DefaultsValue::String("dark".to_string()))
        );
        suite.set("theme", DefaultsValue::String("light".to_string()));
        assert_eq!(
            suite.get("theme"),
            Some(&DefaultsValue::String("light".to_string()))
        );
        assert_eq!(suite.remove_persistent_domain(), 1);
        assert_eq!(
            suite.get("theme"),
            Some(&DefaultsValue::String("dark".to_string()))
        );
        assert_eq!(suite.get("retries"), Some(&DefaultsValue::Integer(3)));
    }

    #[test]
    fn file_attributes_and_enumerator_read_real_files() {
        let dir = std::env::temp_dir().join("ios-runtime-round2-persistence");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.txt"), b"hello").unwrap();
        std::fs::write(dir.join("sub").join("b.txt"), b"world!").unwrap();
        let attrs = attributes_of(&dir.join("a.txt")).unwrap();
        assert_eq!(attrs.size, 5);
        assert!(attrs.is_file);
        assert!(!attrs.is_directory);
        assert!(attrs.modified_secs > 0);
        let flat = DirectoryEnumerator::enumerate(&dir, false).unwrap();
        assert_eq!(flat.len(), 2);
        let deep = DirectoryEnumerator::enumerate(&dir, true).unwrap();
        assert_eq!(deep.len(), 3);
        assert!(deep.iter().any(|p| p.ends_with("b.txt")));
        move_item(&dir.join("a.txt"), &dir.join("a2.txt")).unwrap();
        assert!(attributes_of(&dir.join("a2.txt")).is_ok());
        assert!(attributes_of(&dir.join("a.txt")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn zone_changes_find_new_updated_and_deleted() {
        let mut db = CKDatabase::new();
        let mut tracker = ZoneChangeTracker::new();
        db.set_clock(10);
        let mut fields = HashMap::new();
        fields.insert("title".to_string(), CKValue::String("a".to_string()));
        db.save("Note", "Note:1", fields.clone());
        let first = tracker.fetch_changes(&db, "Note");
        assert_eq!(first.changed.len(), 1);
        assert!(first.deleted.is_empty());
        assert_eq!(first.token, 1);
        // Nothing new: the token does not move.
        let quiet = tracker.fetch_changes(&db, "Note");
        assert!(quiet.changed.is_empty());
        assert_eq!(quiet.token, 1);
        // An update and a new record, then a delete.
        db.set_clock(20);
        db.save("Note", "Note:1", fields.clone());
        db.save("Note", "Note:2", fields);
        let second = tracker.fetch_changes(&db, "Note");
        assert_eq!(second.changed.len(), 2);
        assert_eq!(second.token, 2);
        db.delete("Note:1");
        let third = tracker.fetch_changes(&db, "Note");
        assert_eq!(third.deleted, vec!["Note:1".to_string()]);
        assert_eq!(third.token, 3);
    }

    #[test]
    fn modify_records_respects_unchanged_policy() {
        let mut db = CKDatabase::new();
        db.set_clock(5);
        let mut op = ModifyRecordsOperation::new(SavePolicy::AllKeys);
        let mut fields = HashMap::new();
        fields.insert("title".to_string(), CKValue::String("x".to_string()));
        op.save("Note", "Note:1", fields.clone());
        op.save("Note", "Note:2", fields.clone());
        let results = op.execute(&mut db);
        assert_eq!(results.len(), 2);
        assert!(results
            .iter()
            .all(|r| matches!(r, ModifyResult::Saved(_))));
        assert_eq!(db.count(), 2);
        // The stored copy is stamped at 5; the clock is still 5,
        // so an unchanged-policy save is not a conflict.
        let mut op2 = ModifyRecordsOperation::new(SavePolicy::IfServerRecordUnchanged);
        op2.save("Note", "Note:1", fields);
        op2.delete("Note:2");
        let results2 = op2.execute(&mut db);
        assert!(results2.contains(&ModifyResult::Saved("Note:1".to_string())));
        assert!(results2.contains(&ModifyResult::Deleted("Note:2".to_string())));
        assert_eq!(db.count(), 1);
    }
}
