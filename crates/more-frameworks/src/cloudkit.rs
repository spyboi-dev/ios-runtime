//! CloudKit: CKContainer, CKRecord save/fetch, query.
//!
//! Records live in an in-memory store; there is no server and no
//! sync. A record is a type, an id, and typed fields. When the
//! network is marked unavailable, save, fetch, and query fail
//! with `NetworkUnavailable` instead of silently working offline.

use crate::FrameworkError;
use std::collections::HashMap;

/// A typed record field value.
#[derive(Debug, Clone, PartialEq)]
pub enum CKValue {
    Str(String),
    Int(i64),
    Double(f64),
    Bool(bool),
    Data(Vec<u8>),
}

/// A CloudKit record.
#[derive(Debug, Clone, PartialEq)]
pub struct CKRecord {
    pub record_type: String,
    pub id: String,
    pub fields: HashMap<String, CKValue>,
}

impl CKRecord {
    pub fn new(record_type: &str, id: &str) -> Self {
        Self {
            record_type: record_type.to_string(),
            id: id.to_string(),
            fields: HashMap::new(),
        }
    }

    pub fn set(&mut self, key: &str, value: CKValue) {
        self.fields.insert(key.to_string(), value);
    }

    pub fn get(&self, key: &str) -> Option<&CKValue> {
        self.fields.get(key)
    }
}

/// An in-memory CloudKit database.
#[derive(Debug, Default)]
pub struct CKDatabase {
    records: HashMap<String, CKRecord>,
    network_available: bool,
}

impl CKDatabase {
    pub fn new() -> Self {
        Self {
            records: HashMap::new(),
            network_available: true,
        }
    }

    /// Simulate the network going away. While false, every
    /// operation that needs the server fails with
    /// `NetworkUnavailable`.
    pub fn set_network_available(&mut self, available: bool) {
        self.network_available = available;
    }

    pub fn is_network_available(&self) -> bool {
        self.network_available
    }

    fn require_network(&self) -> Result<(), FrameworkError> {
        if !self.network_available {
            return Err(FrameworkError::NetworkUnavailable(
                "CloudKit server is unreachable".to_string(),
            ));
        }
        Ok(())
    }

    /// Save a record, replacing any record with the same id.
    pub fn save_record(&mut self, record: CKRecord) -> Result<CKRecord, FrameworkError> {
        self.require_network()?;
        self.records.insert(record.id.clone(), record.clone());
        Ok(record)
    }

    pub fn fetch_record(&self, id: &str) -> Result<&CKRecord, FrameworkError> {
        self.require_network()?;
        self.records
            .get(id)
            .ok_or_else(|| FrameworkError::NotFound(format!("record {id} not found")))
    }

    pub fn delete_record(&mut self, id: &str) -> Result<(), FrameworkError> {
        self.require_network()?;
        if self.records.remove(id).is_none() {
            return Err(FrameworkError::NotFound(format!(
                "record {id} not found"
            )));
        }
        Ok(())
    }

    /// All records of one type, in id order.
    pub fn query(&self, record_type: &str) -> Result<Vec<&CKRecord>, FrameworkError> {
        self.require_network()?;
        let mut out: Vec<&CKRecord> = self
            .records
            .values()
            .filter(|r| r.record_type == record_type)
            .collect();
        out.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(out)
    }

    pub fn count(&self) -> usize {
        self.records.len()
    }
}

/// A CloudKit container with one database.
#[derive(Debug)]
pub struct CKContainer {
    pub id: String,
    pub database: CKDatabase,
}

impl CKContainer {
    pub fn new(id: &str) -> Self {
        Self {
            id: id.to_string(),
            database: CKDatabase::new(),
        }
    }

    pub fn default_container() -> Self {
        Self::new("iCloud.com.spyboy.runtime")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: &str) -> CKRecord {
        let mut r = CKRecord::new("Note", id);
        r.set("title", CKValue::Str("Hello".to_string()));
        r.set("score", CKValue::Int(42));
        r
    }

    #[test]
    fn save_fetch_query_and_delete() {
        let mut db = CKDatabase::new();
        db.save_record(record("note-1")).unwrap();
        db.save_record(record("note-2")).unwrap();
        let mut other = CKRecord::new("Task", "task-1");
        other.set("done", CKValue::Bool(false));
        db.save_record(other).unwrap();
        assert_eq!(db.count(), 3);
        let fetched = db.fetch_record("note-1").unwrap();
        assert_eq!(
            fetched.get("title"),
            Some(&CKValue::Str("Hello".to_string()))
        );
        assert_eq!(fetched.get("score"), Some(&CKValue::Int(42)));
        let notes = db.query("Note").unwrap();
        assert_eq!(notes.len(), 2);
        assert_eq!(notes[0].id, "note-1");
        assert_eq!(notes[1].id, "note-2");
        assert_eq!(db.query("Task").unwrap().len(), 1);
        db.delete_record("note-1").unwrap();
        assert!(db.fetch_record("note-1").is_err());
        assert!(db.delete_record("note-1").is_err());
    }

    #[test]
    fn save_replaces_same_id() {
        let mut db = CKDatabase::new();
        db.save_record(record("note-1")).unwrap();
        let mut updated = record("note-1");
        updated.set("score", CKValue::Int(7));
        db.save_record(updated).unwrap();
        assert_eq!(db.count(), 1);
        assert_eq!(
            db.fetch_record("note-1").unwrap().get("score"),
            Some(&CKValue::Int(7))
        );
    }

    #[test]
    fn offline_operations_fail_with_network_error() {
        let mut db = CKDatabase::new();
        db.set_network_available(false);
        assert!(matches!(
            db.save_record(record("note-1")),
            Err(FrameworkError::NetworkUnavailable(_))
        ));
        assert!(matches!(
            db.fetch_record("note-1"),
            Err(FrameworkError::NetworkUnavailable(_))
        ));
        assert!(matches!(
            db.query("Note"),
            Err(FrameworkError::NetworkUnavailable(_))
        ));
        db.set_network_available(true);
        db.save_record(record("note-1")).unwrap();
        assert_eq!(db.count(), 1);
    }

    #[test]
    fn default_container_id() {
        let container = CKContainer::default_container();
        assert_eq!(container.id, "iCloud.com.spyboy.runtime");
    }
}
