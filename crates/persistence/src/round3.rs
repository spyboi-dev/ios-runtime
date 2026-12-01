//! Persistence round 3: CoreData fetch paging, sort descriptors,
//! object faulting, and merge policies; a keychain vault with item
//! metadata and an access log; observed defaults with migration;
//! and a quota-limited file store.
//!
//! Everything here is real behaviour over the existing store types:
//! paging and sorting run over `ManagedObjectContext::fetch`
//! results, faults fire by loading the object from the context,
//! the vault wraps the real encrypted `Keychain`, observed defaults
//! diff the effective value of a `DefaultsSuite` around each write,
//! and the file store writes real files under a byte quota.

use crate::round2::{DefaultsSuite, DefaultsValue};
use crate::{
    FetchRequest, Keychain, ManagedObject, ManagedObjectContext, PersistenceError, Value,
};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

// ------------------------------------------------------------ CoreData round 6

/// One `NSSortDescriptor`: order objects by one attribute.
/// Numbers (integer, double, date) compare numerically, strings
/// lexicographically, bools false-before-true. An object missing
/// the attribute sorts last in both directions, the way a
/// descriptor over an optional attribute behaves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SortDescriptor3 {
    pub key: String,
    pub ascending: bool,
}

impl SortDescriptor3 {
    pub fn ascending(key: &str) -> Self {
        Self {
            key: key.to_string(),
            ascending: true,
        }
    }

    pub fn descending(key: &str) -> Self {
        Self {
            key: key.to_string(),
            ascending: false,
        }
    }
}

fn compare_values(a: Option<&Value>, b: Option<&Value>) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        // Missing sorts last regardless of direction; the caller
        // only reverses the ordering of present values.
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(Value::String(x)), Some(Value::String(y))) => x.cmp(y),
        (Some(Value::Bool(x)), Some(Value::Bool(y))) => x.cmp(y),
        (Some(x), Some(y)) => {
            let nx = numeric(x);
            let ny = numeric(y);
            match (nx, ny) {
                (Some(nx), Some(ny)) => nx.partial_cmp(&ny).unwrap_or(Ordering::Equal),
                _ => Ordering::Equal,
            }
        }
    }
}

fn numeric(value: &Value) -> Option<f64> {
    match value {
        Value::Integer(i) => Some(*i as f64),
        Value::Double(d) => Some(*d),
        Value::Date(t) => Some(*t),
        _ => None,
    }
}

/// Sort fetched objects by the descriptors in order: the first
/// descriptor decides, later ones break ties. The sort is stable,
/// so objects equal under every descriptor keep fetch order.
pub fn sort_objects3(objects: &mut Vec<&ManagedObject>, descriptors: &[SortDescriptor3]) {
    objects.sort_by(|a, b| {
        for descriptor in descriptors {
            let av = a.values.get(&descriptor.key);
            let bv = b.values.get(&descriptor.key);
            let ord = compare_values(av, bv);
            if ord != Ordering::Equal {
                // Missing values stay last in both directions:
                // only reverse when both values are present.
                if av.is_some() && bv.is_some() && !descriptor.ascending {
                    return ord.reverse();
                }
                return ord;
            }
        }
        Ordering::Equal
    });
}

/// One page of a paged fetch: the object ids on the page plus
/// where the page sits in the full result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchPage3 {
    pub object_ids: Vec<u64>,
    pub total: usize,
    pub page: usize,
    pub page_count: usize,
    pub has_more: bool,
}

/// Paged fetching over a context: `fetch_limit` / `fetch_offset`
/// as a page API. Pages are zero-based; a page past the end is
/// empty but still reports the true total and page count.
pub struct FetchPager3;

impl FetchPager3 {
    pub fn page(
        ctx: &ManagedObjectContext,
        request: &FetchRequest,
        page: usize,
        page_size: usize,
    ) -> Result<FetchPage3, PersistenceError> {
        if page_size == 0 {
            return Err(PersistenceError::InvalidModel(
                "page size must be at least 1".to_string(),
            ));
        }
        let all = ctx.fetch(request)?;
        let total = all.len();
        let page_count = total.div_ceil(page_size);
        let start = page.saturating_mul(page_size);
        let object_ids: Vec<u64> = if start >= total {
            Vec::new()
        } else {
            all[start..(start + page_size).min(total)]
                .iter()
                .map(|o| o.id)
                .collect()
        };
        Ok(FetchPage3 {
            has_more: page + 1 < page_count,
            object_ids,
            total,
            page,
            page_count,
        })
    }
}

/// A CoreData fault: an object reference whose values are not
/// loaded until first use. `value` returns `None` while the
/// fault is unfired; `fire` loads the object's values from the
/// context, after which `value` answers from the snapshot.
#[derive(Debug, Clone)]
pub struct ObjectFault3 {
    pub entity: String,
    pub id: u64,
    snapshot: Option<HashMap<String, Value>>,
}

impl ObjectFault3 {
    pub fn new(entity: &str, id: u64) -> Self {
        Self {
            entity: entity.to_string(),
            id,
            snapshot: None,
        }
    }

    pub fn is_fault(&self) -> bool {
        self.snapshot.is_none()
    }

    /// Fire the fault: load the object's values from the context.
    /// An id the context does not hold is `NotFound`.
    pub fn fire(&mut self, ctx: &ManagedObjectContext) -> Result<(), PersistenceError> {
        let objects = ctx.fetch(&FetchRequest {
            entity: self.entity.clone(),
            predicate: None,
            filter: None,
            limit: None,
        })?;
        let object = objects
            .iter()
            .find(|o| o.id == self.id)
            .ok_or_else(|| PersistenceError::NotFound(format!("{} {}", self.entity, self.id)))?;
        self.snapshot = Some(object.values.clone());
        Ok(())
    }

    /// The loaded value of one attribute, or `None` while the
    /// fault is unfired or the attribute is absent.
    pub fn value(&self, attribute: &str) -> Option<&Value> {
        self.snapshot.as_ref().and_then(|s| s.get(attribute))
    }

    /// Turn the object back into a fault, dropping the snapshot.
    pub fn refault(&mut self) {
        self.snapshot = None;
    }
}

/// How a save resolves conflicts between the store's values and
/// the context's values for one object, as `NSMergePolicy` does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergePolicy3 {
    /// The store's value wins every conflict.
    StoreWins,
    /// The context's value wins every conflict.
    ContextWins,
    /// The context wins per property it changed; properties only
    /// in the store survive. This is the property-merge policy.
    PropertyMerge,
}

/// The keys present in both maps with different values, sorted.
pub fn merge_conflicts3(
    store: &HashMap<String, Value>,
    context: &HashMap<String, Value>,
) -> Vec<String> {
    let mut conflicts: Vec<String> = store
        .iter()
        .filter(|(key, value)| context.get(*key).is_some_and(|other| other != *value))
        .map(|(key, _)| key.clone())
        .collect();
    conflicts.sort();
    conflicts
}

/// Merge one object's store and context values under a policy.
/// Keys present on only one side are always kept.
pub fn merge_values3(
    store: &HashMap<String, Value>,
    context: &HashMap<String, Value>,
    policy: MergePolicy3,
) -> HashMap<String, Value> {
    let mut merged = store.clone();
    for (key, value) in context {
        match policy {
            MergePolicy3::StoreWins => {
                merged.entry(key.clone()).or_insert_with(|| value.clone());
            }
            MergePolicy3::ContextWins | MergePolicy3::PropertyMerge => {
                merged.insert(key.clone(), value.clone());
            }
        }
    }
    merged
}

// ------------------------------------------------------------ Keychain round 3

/// What one keychain access did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeychainOp3 {
    Add,
    Get,
    Update,
    Delete,
}

/// One entry in the vault's access log: the operation, the item,
/// the caller-clock time, and whether it succeeded.
#[derive(Debug, Clone, PartialEq)]
pub struct KeychainAccess3 {
    pub op: KeychainOp3,
    pub service: String,
    pub account: String,
    pub time: f64,
    pub success: bool,
}

/// Item metadata the vault keeps beside the encrypted value:
/// creation and modification times on the caller's clock, the
/// synchronizable flag, and the plaintext size.
#[derive(Debug, Clone, PartialEq)]
pub struct KeychainItemMeta3 {
    pub created: f64,
    pub modified: f64,
    pub synchronizable: bool,
    pub size: usize,
}

/// A keychain with an item index and an access log. Values live
/// in the real encrypted `Keychain`; the vault adds metadata,
/// enumeration, and a record of every access, including failed
/// ones. Times are on a caller-driven clock, like the rest of
/// the runtime.
pub struct KeychainVault3 {
    keychain: Keychain,
    items: HashMap<(String, String), KeychainItemMeta3>,
    log: Vec<KeychainAccess3>,
}

impl KeychainVault3 {
    pub fn new(root: PathBuf, device_secret: &[u8]) -> Result<Self, PersistenceError> {
        Ok(Self {
            keychain: Keychain::new(root, device_secret)?,
            items: HashMap::new(),
            log: Vec::new(),
        })
    }

    fn record(&mut self, op: KeychainOp3, service: &str, account: &str, now: f64, success: bool) {
        self.log.push(KeychainAccess3 {
            op,
            service: service.to_string(),
            account: account.to_string(),
            time: now,
            success,
        });
    }

    pub fn add(
        &mut self,
        service: &str,
        account: &str,
        data: &[u8],
        now: f64,
    ) -> Result<(), PersistenceError> {
        let result = self.keychain.add(service, account, data);
        self.record(KeychainOp3::Add, service, account, now, result.is_ok());
        result?;
        self.items.insert(
            (service.to_string(), account.to_string()),
            KeychainItemMeta3 {
                created: now,
                modified: now,
                synchronizable: false,
                size: data.len(),
            },
        );
        Ok(())
    }

    pub fn get(
        &mut self,
        service: &str,
        account: &str,
        now: f64,
    ) -> Result<Option<Vec<u8>>, PersistenceError> {
        let result = self.keychain.get(service, account);
        let success = matches!(&result, Ok(Some(_)));
        self.record(KeychainOp3::Get, service, account, now, success);
        result
    }

    pub fn update(
        &mut self,
        service: &str,
        account: &str,
        data: &[u8],
        now: f64,
    ) -> Result<(), PersistenceError> {
        let result = self.keychain.update(service, account, data);
        self.record(KeychainOp3::Update, service, account, now, result.is_ok());
        result?;
        if let Some(meta) = self.items.get_mut(&(service.to_string(), account.to_string())) {
            meta.modified = now;
            meta.size = data.len();
        }
        Ok(())
    }

    pub fn delete(
        &mut self,
        service: &str,
        account: &str,
        now: f64,
    ) -> Result<(), PersistenceError> {
        let result = self.keychain.delete(service, account);
        self.record(KeychainOp3::Delete, service, account, now, result.is_ok());
        result?;
        self.items.remove(&(service.to_string(), account.to_string()));
        Ok(())
    }

    pub fn set_synchronizable(
        &mut self,
        service: &str,
        account: &str,
        synchronizable: bool,
    ) -> Result<(), PersistenceError> {
        let meta = self
            .items
            .get_mut(&(service.to_string(), account.to_string()))
            .ok_or_else(|| PersistenceError::NotFound(format!("{service}:{account}")))?;
        meta.synchronizable = synchronizable;
        Ok(())
    }

    pub fn meta(&self, service: &str, account: &str) -> Option<&KeychainItemMeta3> {
        self.items.get(&(service.to_string(), account.to_string()))
    }

    /// Every item as (service, account), sorted.
    pub fn items(&self) -> Vec<(String, String)> {
        let mut items: Vec<(String, String)> = self.items.keys().cloned().collect();
        items.sort();
        items
    }

    /// The distinct services holding items, sorted.
    pub fn services(&self) -> Vec<String> {
        let mut services: Vec<String> =
            self.items.keys().map(|(service, _)| service.clone()).collect();
        services.sort();
        services.dedup();
        services
    }

    pub fn item_count(&self) -> usize {
        self.items.len()
    }

    /// Total plaintext bytes across all items.
    pub fn total_bytes(&self) -> usize {
        self.items.values().map(|m| m.size).sum()
    }

    pub fn access_log(&self) -> &[KeychainAccess3] {
        &self.log
    }

    pub fn failed_accesses(&self) -> usize {
        self.log.iter().filter(|entry| !entry.success).count()
    }
}

/// A `SecItemCopyMatching` query over the vault's index: every
/// set filter must match.
#[derive(Debug, Clone, Default)]
pub struct KeychainQuery3 {
    pub service_prefix: Option<String>,
    pub account_contains: Option<String>,
    pub synchronizable_only: bool,
}

impl KeychainQuery3 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn service_prefix(mut self, prefix: &str) -> Self {
        self.service_prefix = Some(prefix.to_string());
        self
    }

    pub fn account_contains(mut self, needle: &str) -> Self {
        self.account_contains = Some(needle.to_string());
        self
    }

    pub fn synchronizable_only(mut self) -> Self {
        self.synchronizable_only = true;
        self
    }

    /// Matching (service, account) pairs, sorted.
    pub fn run(&self, vault: &KeychainVault3) -> Vec<(String, String)> {
        vault
            .items()
            .into_iter()
            .filter(|(service, account)| {
                if let Some(prefix) = &self.service_prefix {
                    if !service.starts_with(prefix.as_str()) {
                        return false;
                    }
                }
                if let Some(needle) = &self.account_contains {
                    if !account.contains(needle.as_str()) {
                        return false;
                    }
                }
                if self.synchronizable_only {
                    match vault.meta(service, account) {
                        Some(meta) if meta.synchronizable => {}
                        _ => return false,
                    }
                }
                true
            })
            .collect()
    }
}

// ------------------------------------------------------------ defaults round 3

/// One effective change to a defaults key: the value before and
/// after, where `None` means no effective value (neither set nor
/// registered).
#[derive(Debug, Clone, PartialEq)]
pub struct DefaultsChange3 {
    pub key: String,
    pub old: Option<DefaultsValue>,
    pub new: Option<DefaultsValue>,
}

/// A defaults suite that records effective changes. A write that
/// leaves the effective value unchanged (setting the value a
/// registered default already provides, removing an unset key)
/// records nothing, the way KVO on `NSUserDefaults` stays quiet
/// for no-op writes.
#[derive(Debug, Clone)]
pub struct ObservedDefaults3 {
    suite: DefaultsSuite,
    changes: Vec<DefaultsChange3>,
}

impl ObservedDefaults3 {
    pub fn new(name: &str) -> Self {
        Self {
            suite: DefaultsSuite::new(name),
            changes: Vec::new(),
        }
    }

    pub fn register_defaults(&mut self, defaults: HashMap<String, DefaultsValue>) {
        self.suite.register_defaults(defaults);
    }

    pub fn get(&self, key: &str) -> Option<&DefaultsValue> {
        self.suite.get(key)
    }

    pub fn set(&mut self, key: &str, value: DefaultsValue) {
        let old = self.suite.get(key).cloned();
        self.suite.set(key, value);
        let new = self.suite.get(key).cloned();
        if old != new {
            self.changes.push(DefaultsChange3 {
                key: key.to_string(),
                old,
                new,
            });
        }
    }

    pub fn remove(&mut self, key: &str) {
        let old = self.suite.get(key).cloned();
        self.suite.remove(key);
        let new = self.suite.get(key).cloned();
        if old != new {
            self.changes.push(DefaultsChange3 {
                key: key.to_string(),
                old,
                new,
            });
        }
    }

    pub fn changes(&self) -> &[DefaultsChange3] {
        &self.changes
    }

    pub fn change_count_for(&self, key: &str) -> usize {
        self.changes.iter().filter(|c| c.key == key).count()
    }

    pub fn clear_changes(&mut self) {
        self.changes.clear();
    }

    pub fn suite(&self) -> &DefaultsSuite {
        &self.suite
    }

    pub fn suite_mut(&mut self) -> &mut DefaultsSuite {
        &mut self.suite
    }
}

/// The outcome of a defaults migration: which renames landed and
/// which were skipped because the source key had no value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationReport3 {
    pub migrated: Vec<String>,
    pub skipped: Vec<String>,
}

/// Moves defaults between suites: renames for keys that changed
/// name across app versions, and a bulk copy for suite moves.
pub struct DefaultsMigrator3;

impl DefaultsMigrator3 {
    /// For each (old key, new key) pair, copy the source suite's
    /// effective value to the new key in the target. A source key
    /// with no effective value is skipped, not an error.
    pub fn migrate_renames(
        from: &DefaultsSuite,
        to: &mut DefaultsSuite,
        renames: &[(String, String)],
    ) -> MigrationReport3 {
        let mut report = MigrationReport3 {
            migrated: Vec::new(),
            skipped: Vec::new(),
        };
        for (old_key, new_key) in renames {
            match from.get(old_key) {
                Some(value) => {
                    to.set(new_key, value.clone());
                    report.migrated.push(new_key.clone());
                }
                None => report.skipped.push(old_key.clone()),
            }
        }
        report
    }

    /// Copy every explicitly set key from one suite to another.
    /// With `overwrite` false, keys the target already holds are
    /// left alone. Returns how many keys were copied.
    pub fn copy_all(from: &DefaultsSuite, to: &mut DefaultsSuite, overwrite: bool) -> usize {
        let mut copied = 0;
        for key in from.keys() {
            if !overwrite && to.get(&key).is_some() {
                continue;
            }
            if let Some(value) = from.get(&key) {
                to.set(&key, value.clone());
                copied += 1;
            }
        }
        copied
    }
}

// ------------------------------------------------------------ file store round 3

/// A named-blob store over a directory, with a byte quota.
/// Writes are atomic: bytes land in a temp file first and are
/// renamed over the target, so a reader never sees a partial
/// blob. Names must be single path components.
pub struct FileStore3 {
    root: PathBuf,
    quota_bytes: u64,
}

impl FileStore3 {
    pub fn new(root: PathBuf, quota_bytes: u64) -> Result<Self, PersistenceError> {
        std::fs::create_dir_all(&root)
            .map_err(|e| PersistenceError::Io(e.to_string()))?;
        Ok(Self { root, quota_bytes })
    }

    fn validate_name(name: &str) -> Result<(), PersistenceError> {
        if name.is_empty()
            || name.contains('/')
            || name.contains('\\')
            || name == "."
            || name == ".."
            || name.ends_with(".tmp")
        {
            return Err(PersistenceError::InvalidModel(format!(
                "invalid store name: {name}"
            )));
        }
        Ok(())
    }

    fn path_for(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    pub fn write(&self, name: &str, bytes: &[u8]) -> Result<(), PersistenceError> {
        Self::validate_name(name)?;
        let existing = self.size_of(name);
        let projected = self.total_bytes() - existing + bytes.len() as u64;
        if projected > self.quota_bytes {
            return Err(PersistenceError::InvalidModel(format!(
                "write of {} bytes to {name} exceeds the {} byte quota",
                bytes.len(),
                self.quota_bytes
            )));
        }
        let tmp = self.root.join(format!("{name}.tmp"));
        std::fs::write(&tmp, bytes).map_err(|e| PersistenceError::Io(e.to_string()))?;
        std::fs::rename(&tmp, self.path_for(name))
            .map_err(|e| PersistenceError::Io(e.to_string()))?;
        Ok(())
    }

    pub fn read(&self, name: &str) -> Result<Option<Vec<u8>>, PersistenceError> {
        Self::validate_name(name)?;
        let path = self.path_for(name);
        if !path.exists() {
            return Ok(None);
        }
        std::fs::read(&path)
            .map(Some)
            .map_err(|e| PersistenceError::Io(e.to_string()))
    }

    pub fn delete(&self, name: &str) -> Result<bool, PersistenceError> {
        Self::validate_name(name)?;
        let path = self.path_for(name);
        if !path.exists() {
            return Ok(false);
        }
        std::fs::remove_file(&path).map_err(|e| PersistenceError::Io(e.to_string()))?;
        Ok(true)
    }

    pub fn exists(&self, name: &str) -> bool {
        Self::validate_name(name).is_ok() && self.path_for(name).exists()
    }

    fn size_of(&self, name: &str) -> u64 {
        std::fs::metadata(self.path_for(name))
            .map(|m| m.len())
            .unwrap_or(0)
    }

    /// Stored blob names, sorted. Temp files from in-flight
    /// writes are not listed.
    pub fn names(&self) -> Vec<String> {
        let mut names = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&self.root) {
            for entry in entries.flatten() {
                if let Some(name) = entry.file_name().to_str() {
                    if !name.ends_with(".tmp") {
                        names.push(name.to_string());
                    }
                }
            }
        }
        names.sort();
        names
    }

    pub fn total_bytes(&self) -> u64 {
        self.names().iter().map(|name| self.size_of(name)).sum()
    }

    pub fn remaining_bytes(&self) -> u64 {
        self.quota_bytes.saturating_sub(self.total_bytes())
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Attribute, AttributeType, Entity, ManagedObjectModel};

    fn test_model() -> ManagedObjectModel {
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
                ],
                relationships: vec![],
            }],
        }
    }

    fn note(title: &str, answer: i64) -> HashMap<String, Value> {
        let mut values = HashMap::new();
        values.insert("title".to_string(), Value::String(title.to_string()));
        values.insert("answer".to_string(), Value::Integer(answer));
        values
    }

    fn fetch_all(ctx: &ManagedObjectContext) -> Vec<&ManagedObject> {
        ctx.fetch(&FetchRequest {
            entity: "Note".to_string(),
            predicate: None,
            filter: None,
            limit: None,
        })
        .unwrap()
    }

    #[test]
    fn sort_descriptors_order_values_with_missing_last() {
        let mut ctx = ManagedObjectContext::new(test_model());
        ctx.insert("Note", note("bravo", 30)).unwrap();
        let mut pinned = note("alpha", 30);
        pinned.insert("pinned".to_string(), Value::Bool(true));
        ctx.insert("Note", pinned).unwrap();
        ctx.insert("Note", note("charlie", 10)).unwrap();

        // answer ascending, then title ascending for the tie.
        let mut objects = fetch_all(&ctx);
        sort_objects3(
            &mut objects,
            &[
                SortDescriptor3::ascending("answer"),
                SortDescriptor3::ascending("title"),
            ],
        );
        let titles: Vec<&str> = objects
            .iter()
            .map(|o| match o.get("title") {
                Some(Value::String(s)) => s.as_str(),
                _ => "?",
            })
            .collect();
        assert_eq!(titles, vec!["charlie", "alpha", "bravo"]);

        // pinned descending: the one pinned object first, the
        // missing ones last in fetch order.
        let mut objects = fetch_all(&ctx);
        sort_objects3(&mut objects, &[SortDescriptor3::descending("pinned")]);
        assert_eq!(objects[0].get("title"), Some(&Value::String("alpha".into())));
        assert_eq!(objects[1].get("title"), Some(&Value::String("bravo".into())));
        assert_eq!(objects[2].get("title"), Some(&Value::String("charlie".into())));
    }

    #[test]
    fn fetch_pager_pages_results() {
        let mut ctx = ManagedObjectContext::new(test_model());
        for i in 0..10 {
            ctx.insert("Note", note(&format!("n{i}"), i)).unwrap();
        }
        let request = FetchRequest {
            entity: "Note".to_string(),
            predicate: None,
            filter: None,
            limit: None,
        };
        let first = FetchPager3::page(&ctx, &request, 0, 3).unwrap();
        assert_eq!(first.total, 10);
        assert_eq!(first.page_count, 4);
        assert_eq!(first.object_ids.len(), 3);
        assert!(first.has_more);
        let last = FetchPager3::page(&ctx, &request, 3, 3).unwrap();
        assert_eq!(last.object_ids.len(), 1);
        assert!(!last.has_more);
        let past = FetchPager3::page(&ctx, &request, 4, 3).unwrap();
        assert!(past.object_ids.is_empty());
        assert_eq!(past.total, 10);
        assert!(FetchPager3::page(&ctx, &request, 0, 0).is_err());
        // Pages partition the result with no overlap.
        let mut seen = Vec::new();
        for page in 0..4 {
            seen.extend(FetchPager3::page(&ctx, &request, page, 3).unwrap().object_ids);
        }
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), 10);
    }

    #[test]
    fn object_fault_fires_on_demand() {
        let mut ctx = ManagedObjectContext::new(test_model());
        let id = ctx.insert("Note", note("faulty", 42)).unwrap();
        let mut fault = ObjectFault3::new("Note", id);
        assert!(fault.is_fault());
        assert_eq!(fault.value("title"), None);
        fault.fire(&ctx).unwrap();
        assert!(!fault.is_fault());
        assert_eq!(fault.value("title"), Some(&Value::String("faulty".into())));
        assert_eq!(fault.value("answer"), Some(&Value::Integer(42)));
        fault.refault();
        assert!(fault.is_fault());
        let mut missing = ObjectFault3::new("Note", 999);
        assert!(matches!(
            missing.fire(&ctx),
            Err(PersistenceError::NotFound(_))
        ));
    }

    #[test]
    fn merge_policies_resolve_conflicts() {
        let mut store = HashMap::new();
        store.insert("title".to_string(), Value::String("store".into()));
        store.insert("answer".to_string(), Value::Integer(1));
        store.insert("pinned".to_string(), Value::Bool(true));
        let mut context = HashMap::new();
        context.insert("title".to_string(), Value::String("context".into()));
        context.insert("answer".to_string(), Value::Integer(1));
        context.insert("extra".to_string(), Value::Integer(9));

        assert_eq!(merge_conflicts3(&store, &context), vec!["title".to_string()]);

        let store_wins = merge_values3(&store, &context, MergePolicy3::StoreWins);
        assert_eq!(store_wins.get("title"), Some(&Value::String("store".into())));
        assert_eq!(store_wins.get("extra"), Some(&Value::Integer(9)));

        let context_wins = merge_values3(&store, &context, MergePolicy3::ContextWins);
        assert_eq!(
            context_wins.get("title"),
            Some(&Value::String("context".into()))
        );
        assert_eq!(context_wins.get("pinned"), Some(&Value::Bool(true)));

        let merged = merge_values3(&store, &context, MergePolicy3::PropertyMerge);
        assert_eq!(merged.len(), 4);
        assert_eq!(merged.get("title"), Some(&Value::String("context".into())));
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn keychain_vault_tracks_items_and_access_log() {
        let dir = temp_dir("ios-runtime-m70-keychain-vault");
        let mut vault = KeychainVault3::new(dir.clone(), b"device-secret").unwrap();
        vault.add("com.app", "alice", b"token-1", 100.0).unwrap();
        vault.add("com.app", "bob", b"token-22", 110.0).unwrap();
        assert!(vault.add("com.app", "alice", b"again", 120.0).is_err());
        assert_eq!(
            vault.get("com.app", "alice", 130.0).unwrap(),
            Some(b"token-1".to_vec())
        );
        assert_eq!(vault.get("com.app", "nobody", 131.0).unwrap(), None);
        vault.update("com.app", "alice", b"token-111", 140.0).unwrap();
        let meta = vault.meta("com.app", "alice").unwrap();
        assert_eq!(meta.created, 100.0);
        assert_eq!(meta.modified, 140.0);
        assert_eq!(meta.size, 9);
        assert_eq!(vault.item_count(), 2);
        assert_eq!(vault.total_bytes(), 9 + 8);
        assert_eq!(vault.services(), vec!["com.app".to_string()]);
        assert_eq!(vault.failed_accesses(), 2);
        assert_eq!(vault.access_log().len(), 6);
        vault.delete("com.app", "bob", 150.0).unwrap();
        assert_eq!(vault.item_count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keychain_query_filters_items() {
        let dir = temp_dir("ios-runtime-m70-keychain-query");
        let mut vault = KeychainVault3::new(dir.clone(), b"device-secret").unwrap();
        vault.add("com.app", "alice", b"a", 1.0).unwrap();
        vault.add("com.app", "alicia", b"b", 2.0).unwrap();
        vault.add("org.other", "alice", b"c", 3.0).unwrap();
        vault.set_synchronizable("com.app", "alicia", true).unwrap();

        let by_service = KeychainQuery3::new().service_prefix("com.").run(&vault);
        assert_eq!(by_service.len(), 2);
        let by_account = KeychainQuery3::new().account_contains("ali").run(&vault);
        assert_eq!(by_account.len(), 3);
        let synced = KeychainQuery3::new().synchronizable_only().run(&vault);
        assert_eq!(
            synced,
            vec![("com.app".to_string(), "alicia".to_string())]
        );
        let both = KeychainQuery3::new()
            .service_prefix("com.")
            .account_contains("alice")
            .run(&vault);
        assert_eq!(both, vec![("com.app".to_string(), "alice".to_string())]);
        assert!(vault.set_synchronizable("com.app", "ghost", true).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn observed_defaults_records_effective_changes_only() {
        let mut defaults = ObservedDefaults3::new("group.test");
        let mut registered = HashMap::new();
        registered.insert("theme".to_string(), DefaultsValue::String("light".into()));
        defaults.register_defaults(registered);

        // Setting the value the registered default already gives
        // is not an effective change.
        defaults.set("theme", DefaultsValue::String("light".into()));
        assert!(defaults.changes().is_empty());

        defaults.set("theme", DefaultsValue::String("dark".into()));
        assert_eq!(defaults.changes().len(), 1);
        assert_eq!(
            defaults.changes()[0].old,
            Some(DefaultsValue::String("light".into()))
        );
        assert_eq!(
            defaults.changes()[0].new,
            Some(DefaultsValue::String("dark".into()))
        );

        // Removing falls back to the registered default.
        defaults.remove("theme");
        assert_eq!(defaults.changes().len(), 2);
        assert_eq!(
            defaults.changes()[1].new,
            Some(DefaultsValue::String("light".into()))
        );
        assert_eq!(defaults.change_count_for("theme"), 2);

        // Removing an unset key changes nothing.
        defaults.remove("never-set");
        assert_eq!(defaults.changes().len(), 2);
        defaults.clear_changes();
        assert!(defaults.changes().is_empty());
    }

    #[test]
    fn defaults_migrator_renames_and_copies() {
        let mut from = DefaultsSuite::new("old");
        from.set("user_name", DefaultsValue::String("spy".into()));
        from.set("volume", DefaultsValue::Integer(7));
        let mut to = DefaultsSuite::new("new");
        to.set("volume", DefaultsValue::Integer(3));

        let report = DefaultsMigrator3::migrate_renames(
            &from,
            &mut to,
            &[
                ("user_name".to_string(), "username".to_string()),
                ("missing".to_string(), "whatever".to_string()),
            ],
        );
        assert_eq!(report.migrated, vec!["username".to_string()]);
        assert_eq!(report.skipped, vec!["missing".to_string()]);
        assert_eq!(
            to.get("username"),
            Some(&DefaultsValue::String("spy".into()))
        );

        // copy_all without overwrite keeps the target's volume.
        let copied = DefaultsMigrator3::copy_all(&from, &mut to, false);
        assert_eq!(copied, 1);
        assert_eq!(to.get("volume"), Some(&DefaultsValue::Integer(3)));
        let copied = DefaultsMigrator3::copy_all(&from, &mut to, true);
        assert_eq!(copied, 2);
        assert_eq!(to.get("volume"), Some(&DefaultsValue::Integer(7)));
    }

    #[test]
    fn file_store_enforces_quota_and_writes_atomically() {
        let dir = temp_dir("ios-runtime-m70-file-store");
        let store = FileStore3::new(dir.clone(), 16).unwrap();
        store.write("a.bin", b"12345678").unwrap();
        store.write("b.bin", b"1234").unwrap();
        assert_eq!(store.total_bytes(), 12);
        assert_eq!(store.remaining_bytes(), 4);
        assert_eq!(store.names(), vec!["a.bin".to_string(), "b.bin".to_string()]);
        // 12 + 8 would exceed the 16 byte quota.
        assert!(store.write("c.bin", b"12345678").is_err());
        // Overwriting accounts for the replaced size: 12 - 8 + 12 = 16.
        store.write("a.bin", b"123456789012").unwrap();
        assert_eq!(store.total_bytes(), 16);
        assert_eq!(store.read("a.bin").unwrap(), Some(b"123456789012".to_vec()));
        assert_eq!(store.read("missing").unwrap(), None);
        assert!(store.write("../escape", b"x").is_err());
        assert!(store.write("a/b", b"x").is_err());
        assert!(store.delete("b.bin").unwrap());
        assert!(!store.delete("b.bin").unwrap());
        assert_eq!(store.names(), vec!["a.bin".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
