//! CloudKit sync: mock `CKRecord` transport between stores.
//!
//! Milestone 31. A `CKDatabase` holds records locally and syncs
//! them through a shared `CKServer`, which is the stand-in for
//! the CloudKit service: no network, no Apple account, no
//! container. Conflicts resolve last-writer-wins on
//! (`modified`, `version`), and `sync` reports how many records
//! went each way and how many conflicts it resolved. The clock
//! is caller-driven, like every other clock in the runtime:
//! `set_clock` stamps the records a database saves. The
//! `CKRecord::from_managed_object` bridge maps a CoreData object
//! to a record; reference values have no CloudKit equivalent
//! here and are skipped.

use crate::{ManagedObject, Value};
use std::collections::HashMap;

/// A record field value. Strings, integers, doubles, and bools
/// cross the bridge; dates cross as doubles (seconds since 1970).
#[derive(Debug, Clone, PartialEq)]
pub enum CKValue {
    String(String),
    Integer(i64),
    Double(f64),
    Bool(bool),
}

/// One CloudKit record: an id, a type, its fields, and the
/// (`modified`, `version`) pair last-writer-wins compares.
#[derive(Debug, Clone, PartialEq)]
pub struct CKRecord {
    pub record_id: String,
    pub record_type: String,
    pub fields: HashMap<String, CKValue>,
    /// Caller-driven clock time of the last save.
    pub modified: u64,
    /// Bumps on every local save of the same id.
    pub version: u64,
}

impl CKRecord {
    /// A record for a CoreData object: id `"<entity>:<id>"`,
    /// type the entity name, fields copied over. Reference and
    /// to-many values are skipped; they have no equivalent here.
    pub fn from_managed_object(obj: &ManagedObject) -> CKRecord {
        let mut fields = HashMap::new();
        for (name, value) in &obj.values {
            let converted = match value {
                Value::String(s) => Some(CKValue::String(s.clone())),
                Value::Integer(i) => Some(CKValue::Integer(*i)),
                Value::Double(d) => Some(CKValue::Double(*d)),
                Value::Bool(b) => Some(CKValue::Bool(*b)),
                Value::Date(t) => Some(CKValue::Double(*t)),
                Value::Reference(_) | Value::References(_) => None,
            };
            if let Some(v) = converted {
                fields.insert(name.clone(), v);
            }
        }
        CKRecord {
            record_id: format!("{}:{}", obj.entity, obj.id),
            record_type: obj.entity.clone(),
            fields,
            modified: 0,
            version: 1,
        }
    }

    /// The record's fields back as CoreData values. Dates come
    /// back as doubles; the caller knows which attributes are
    /// dates.
    pub fn to_values(&self) -> HashMap<String, Value> {
        self.fields
            .iter()
            .map(|(k, v)| {
                let value = match v {
                    CKValue::String(s) => Value::String(s.clone()),
                    CKValue::Integer(i) => Value::Integer(*i),
                    CKValue::Double(d) => Value::Double(*d),
                    CKValue::Bool(b) => Value::Bool(*b),
                };
                (k.clone(), value)
            })
            .collect()
    }
}

/// Newer wins: later `modified` first, then higher `version`
/// when the clocks agree.
fn newer(a: &CKRecord, b: &CKRecord) -> bool {
    (a.modified, a.version) > (b.modified, b.version)
}

/// What one `sync` did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncResult {
    pub pushed: usize,
    pub pulled: usize,
    pub conflicts_resolved: usize,
}

/// The shared server: every database syncs against the same one.
/// `push` only accepts a record newer than the one it holds, so
/// a stale write never overwrites a fresh one.
#[derive(Debug, Default)]
pub struct CKServer {
    records: HashMap<String, CKRecord>,
}

impl CKServer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Store the record when it is newer than the stored copy,
    /// or when there is no copy yet. Returns true when stored.
    pub fn push(&mut self, record: &CKRecord) -> bool {
        match self.records.get(&record.record_id) {
            Some(existing) if !newer(record, existing) => false,
            _ => {
                self.records
                    .insert(record.record_id.clone(), record.clone());
                true
            }
        }
    }

    pub fn fetch(&self, record_id: &str) -> Option<&CKRecord> {
        self.records.get(record_id)
    }

    pub fn records(&self) -> Vec<&CKRecord> {
        self.records.values().collect()
    }

    pub fn count(&self) -> usize {
        self.records.len()
    }
}

/// A local CloudKit database. Saves stamp records with the
/// caller-driven clock and bump the version on re-save; `sync`
/// pushes local records the server lacks or holds stale, then
/// pulls server records that are newer than the local copies.
/// A record that differs on both sides counts as a conflict
/// resolved in favor of the newer copy.
#[derive(Debug, Default)]
pub struct CKDatabase {
    records: HashMap<String, CKRecord>,
    now: u64,
}

impl CKDatabase {
    pub fn new() -> Self {
        Self::default()
    }

    /// Move the clock. Records saved after this carry the new
    /// time as their `modified` stamp.
    pub fn set_clock(&mut self, now: u64) {
        self.now = now;
    }

    pub fn now(&self) -> u64 {
        self.now
    }

    /// Save a record: a new id starts at version 1, a re-save
    /// keeps the fields given and bumps the version.
    pub fn save(
        &mut self,
        record_type: &str,
        record_id: &str,
        fields: HashMap<String, CKValue>,
    ) -> CKRecord {
        let version = self
            .records
            .get(record_id)
            .map(|r| r.version + 1)
            .unwrap_or(1);
        let record = CKRecord {
            record_id: record_id.to_string(),
            record_type: record_type.to_string(),
            fields,
            modified: self.now,
            version,
        };
        self.records
            .insert(record_id.to_string(), record.clone());
        record
    }

    pub fn fetch(&self, record_id: &str) -> Option<&CKRecord> {
        self.records.get(record_id)
    }

    /// Store a record exactly as given, without re-stamping it.
    /// Used when pulling a server record: the server's
    /// (`modified`, `version`) is the record's identity.
    pub fn put(&mut self, record: CKRecord) {
        self.records.insert(record.record_id.clone(), record);
    }

    pub fn fetch_all(&self, record_type: &str) -> Vec<&CKRecord> {
        self.records
            .values()
            .filter(|r| r.record_type == record_type)
            .collect()
    }

    pub fn delete(&mut self, record_id: &str) -> bool {
        self.records.remove(record_id).is_some()
    }

    pub fn count(&self) -> usize {
        self.records.len()
    }

    pub fn sync(&mut self, server: &mut CKServer) -> SyncResult {
        let mut result = SyncResult::default();
        for record in self.records.values() {
            match server.fetch(&record.record_id) {
                None => {
                    server.push(record);
                    result.pushed += 1;
                }
                Some(remote) if newer(record, remote) => {
                    if record.fields != remote.fields {
                        result.conflicts_resolved += 1;
                    }
                    server.push(record);
                    result.pushed += 1;
                }
                Some(_) => {}
            }
        }
        for remote in server.records() {
            match self.records.get(&remote.record_id) {
                None => {
                    self.records
                        .insert(remote.record_id.clone(), remote.clone());
                    result.pulled += 1;
                }
                Some(local) if newer(remote, local) => {
                    if remote.fields != local.fields {
                        result.conflicts_resolved += 1;
                    }
                    self.records
                        .insert(remote.record_id.clone(), remote.clone());
                    result.pulled += 1;
                }
                Some(_) => {}
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Attribute, AttributeType, Entity, ManagedObjectContext, ManagedObjectModel};

    fn fields(pairs: &[(&str, CKValue)]) -> HashMap<String, CKValue> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect()
    }

    #[test]
    fn save_bumps_version_and_stamps_the_clock() {
        let mut db = CKDatabase::new();
        db.set_clock(10);
        let first = db.save("Note", "n1", fields(&[("title", CKValue::String("a".into()))]));
        assert_eq!(first.version, 1);
        assert_eq!(first.modified, 10);
        db.set_clock(20);
        let second = db.save("Note", "n1", fields(&[("title", CKValue::String("b".into()))]));
        assert_eq!(second.version, 2);
        assert_eq!(second.modified, 20);
        assert_eq!(db.fetch("n1").unwrap().fields["title"], CKValue::String("b".into()));
    }

    #[test]
    fn two_databases_share_records_through_the_server() {
        let mut server = CKServer::new();
        let mut a = CKDatabase::new();
        let mut b = CKDatabase::new();
        a.set_clock(10);
        a.save("Note", "n1", fields(&[("title", CKValue::String("hello".into()))]));
        let pushed = a.sync(&mut server);
        assert_eq!(pushed.pushed, 1);
        assert_eq!(pushed.pulled, 0);
        let pulled = b.sync(&mut server);
        assert_eq!(pulled.pulled, 1);
        assert_eq!(
            b.fetch("n1").unwrap().fields["title"],
            CKValue::String("hello".into())
        );
        // B edits later; A picks it up on its next sync.
        b.set_clock(20);
        b.save("Note", "n1", fields(&[("title", CKValue::String("edited".into()))]));
        b.sync(&mut server);
        let again = a.sync(&mut server);
        assert_eq!(again.pulled, 1);
        assert_eq!(
            a.fetch("n1").unwrap().fields["title"],
            CKValue::String("edited".into())
        );
    }

    #[test]
    fn later_writer_wins_a_conflict_on_both_sides() {
        let mut server = CKServer::new();
        let mut a = CKDatabase::new();
        let mut b = CKDatabase::new();
        a.set_clock(10);
        a.save("Note", "n1", fields(&[("title", CKValue::String("base".into()))]));
        a.sync(&mut server);
        b.sync(&mut server);
        // Both edit from the same base; B's edit is earlier.
        b.set_clock(25);
        b.save("Note", "n1", fields(&[("title", CKValue::String("from-b".into()))]));
        b.sync(&mut server);
        a.set_clock(30);
        a.save("Note", "n1", fields(&[("title", CKValue::String("from-a".into()))]));
        let result = a.sync(&mut server);
        assert_eq!(result.conflicts_resolved, 1);
        assert_eq!(result.pushed, 1);
        // B's next sync pulls A's later write.
        let b_result = b.sync(&mut server);
        assert_eq!(b_result.pulled, 1);
        assert_eq!(
            b.fetch("n1").unwrap().fields["title"],
            CKValue::String("from-a".into())
        );
        assert_eq!(
            server.fetch("n1").unwrap().fields["title"],
            CKValue::String("from-a".into())
        );
    }

    #[test]
    fn stale_push_is_refused_by_the_server() {
        let mut server = CKServer::new();
        let mut db = CKDatabase::new();
        db.set_clock(30);
        let fresh = db.save("Note", "n1", fields(&[("title", CKValue::String("new".into()))]));
        assert!(server.push(&fresh));
        let stale = CKRecord {
            modified: 10,
            version: 1,
            ..fresh.clone()
        };
        assert!(!server.push(&stale));
        assert_eq!(
            server.fetch("n1").unwrap().fields["title"],
            CKValue::String("new".into())
        );
    }

    #[test]
    fn managed_object_bridges_to_a_record_and_back() {
        let model = ManagedObjectModel {
            entities: vec![Entity {
                name: "Note".to_string(),
                attributes: vec![
                    Attribute {
                        name: "title".to_string(),
                        ty: AttributeType::String,
                        optional: false,
                    },
                    Attribute {
                        name: "score".to_string(),
                        ty: AttributeType::Integer,
                        optional: false,
                    },
                ],
                relationships: vec![],
            }],
        };
        let mut ctx = ManagedObjectContext::new(model);
        let id = ctx
            .insert(
                "Note",
                HashMap::from([
                    ("title".to_string(), Value::String("bridged".to_string())),
                    ("score".to_string(), Value::Integer(21)),
                ]),
            )
            .unwrap();
        let obj = ctx
            .fetch(&crate::FetchRequest {
                entity: "Note".to_string(),
                predicate: None,
                filter: None,
                limit: None,
            })
            .unwrap()
            .into_iter()
            .find(|o| o.id == id)
            .unwrap()
            .clone();
        let record = CKRecord::from_managed_object(&obj);
        assert_eq!(record.record_id, format!("Note:{id}"));
        assert_eq!(record.record_type, "Note");
        assert_eq!(
            record.fields["title"],
            CKValue::String("bridged".to_string())
        );
        assert_eq!(record.fields["score"], CKValue::Integer(21));
        let back = record.to_values();
        assert_eq!(back["title"], Value::String("bridged".to_string()));
        assert_eq!(back["score"], Value::Integer(21));
    }
}
