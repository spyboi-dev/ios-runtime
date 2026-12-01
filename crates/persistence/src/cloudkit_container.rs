//! `NSPersistentCloudKitContainer`: a CoreData container whose
//! store syncs through CloudKit.
//!
//! Milestone 39. The container owns a view context and a local
//! `CKDatabase`; `sync` pushes the context's objects to a shared
//! `CKServer` and pulls server records the local store lacks.
//! Conflicts resolve last-writer-wins on (`modified`, `version`),
//! like `CKDatabase::sync`, and every push, pull, and conflict is
//! recorded as a `CloudKitEvent`. The server is the same in-memory
//! stand-in as in `cloudkit`: no network, no Apple account, no
//! container in the cloud. The clock is caller-driven, like every
//! other clock in the runtime.

use crate::cloudkit::{CKDatabase, CKRecord, CKServer, SyncResult};
use crate::{ManagedObjectContext, ManagedObjectModel, PersistenceError};

/// One thing a sync did, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloudKitEvent {
    StoreLoaded(String),
    Pushed(String),
    Pulled(String),
    ConflictResolved(String),
}

/// A container: a view context over a CloudKit-backed store.
pub struct NSPersistentCloudKitContainer {
    pub name: String,
    context: ManagedObjectContext,
    database: CKDatabase,
    events: Vec<CloudKitEvent>,
    now: u64,
    loaded: bool,
}

impl NSPersistentCloudKitContainer {
    pub fn new(name: &str, model: ManagedObjectModel) -> Self {
        let mut context = ManagedObjectContext::new(model);
        context.set_store_name(name);
        Self {
            name: name.to_string(),
            context,
            database: CKDatabase::new(),
            events: Vec::new(),
            now: 0,
            loaded: false,
        }
    }

    /// Move the clock. Records saved after this carry the new
    /// time as their `modified` stamp.
    pub fn set_clock(&mut self, now: u64) {
        self.now = now;
        self.database.set_clock(now);
    }

    /// Load the persistent stores. The real API is asynchronous
    /// with a completion handler; here it is synchronous and
    /// records a `StoreLoaded` event. Syncing before this is a
    /// typed error.
    pub fn load_persistent_stores(&mut self) -> Result<(), PersistenceError> {
        self.loaded = true;
        self.events
            .push(CloudKitEvent::StoreLoaded(self.name.clone()));
        Ok(())
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    /// The container's view context: the context apps read and
    /// write. Its store name is the container name, so object
    /// ID URIs carry it.
    pub fn view_context(&mut self) -> &mut ManagedObjectContext {
        &mut self.context
    }

    /// Sync events so far, in order.
    pub fn events(&self) -> &[CloudKitEvent] {
        &self.events
    }

    /// How many records the local database holds.
    pub fn local_count(&self) -> usize {
        self.database.count()
    }

    /// Push the context's objects to the server and pull what the
    /// server has that the local store lacks. A server record
    /// newer than the local copy wins the conflict and is written
    /// into the context; a local record newer than the server
    /// copy overwrites the server.
    pub fn sync(&mut self, server: &mut CKServer) -> Result<SyncResult, PersistenceError> {
        if !self.loaded {
            return Err(PersistenceError::NotFound(
                "persistent stores not loaded".to_string(),
            ));
        }
        let mut result = SyncResult::default();
        let local: Vec<CKRecord> = self
            .context
            .all_objects()
            .iter()
            .map(|obj| {
                let mut record = CKRecord::from_managed_object(obj);
                record.modified = self.now;
                record
            })
            .collect();
        for record in local {
            let saved = self.database.save(
                &record.record_type,
                &record.record_id,
                record.fields.clone(),
            );
            match server.fetch(&saved.record_id) {
                None => {
                    server.push(&saved);
                    self.events.push(CloudKitEvent::Pushed(saved.record_id.clone()));
                    result.pushed += 1;
                }
                Some(remote) if (saved.modified, saved.version) > (remote.modified, remote.version) => {
                    if saved.fields != remote.fields {
                        self.events.push(CloudKitEvent::ConflictResolved(
                            saved.record_id.clone(),
                        ));
                        result.conflicts_resolved += 1;
                    }
                    server.push(&saved);
                    self.events.push(CloudKitEvent::Pushed(saved.record_id.clone()));
                    result.pushed += 1;
                }
                Some(remote) => {
                    if remote.fields != saved.fields {
                        self.events.push(CloudKitEvent::ConflictResolved(
                            saved.record_id.clone(),
                        ));
                        result.conflicts_resolved += 1;
                    }
                    let remote = remote.clone();
                    self.database.put(remote.clone());
                    let _ = self.import_record(&remote);
                }
            }
        }
        let remotes: Vec<CKRecord> = server.records().iter().map(|r| (*r).clone()).collect();
        for remote in remotes {
            if self.database.fetch(&remote.record_id).is_none() {
                self.database.put(remote.clone());
                let _ = self.import_record(&remote);
                self.events.push(CloudKitEvent::Pulled(remote.record_id.clone()));
                result.pulled += 1;
            }
        }
        Ok(result)
    }

    fn import_record(&mut self, record: &CKRecord) -> Result<(), PersistenceError> {
        let Some((entity, row)) = record.record_id.split_once(':') else {
            return Err(PersistenceError::CorruptStore(format!(
                "bad record id: {}",
                record.record_id
            )));
        };
        let row_id: u64 = row.parse().map_err(|_| {
            PersistenceError::CorruptStore(format!("bad record id: {}", record.record_id))
        })?;
        self.context
            .import_record(entity, row_id, record.to_values())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Attribute, AttributeType, Entity, Value};
    use std::collections::HashMap;

    fn note_model() -> ManagedObjectModel {
        ManagedObjectModel {
            entities: vec![Entity {
                name: "Note".to_string(),
                attributes: vec![
                    Attribute {
                        name: "title".to_string(),
                        ty: AttributeType::String,
                        optional: true,
                    },
                    Attribute {
                        name: "score".to_string(),
                        ty: AttributeType::Integer,
                        optional: true,
                    },
                ],
                relationships: vec![],
            }],
        }
    }

    fn note_values(title: &str, score: i64) -> HashMap<String, Value> {
        [
            ("title".to_string(), Value::String(title.to_string())),
            ("score".to_string(), Value::Integer(score)),
        ]
        .into_iter()
        .collect()
    }

    #[test]
    fn sync_before_load_is_an_error() {
        let mut c = NSPersistentCloudKitContainer::new("notes", note_model());
        let mut server = CKServer::new();
        assert!(matches!(
            c.sync(&mut server),
            Err(PersistenceError::NotFound(_))
        ));
    }

    #[test]
    fn two_containers_share_notes_through_the_server() {
        let mut server = CKServer::new();
        let mut a = NSPersistentCloudKitContainer::new("notes", note_model());
        a.load_persistent_stores().unwrap();
        a.set_clock(10);
        a.view_context()
            .insert("Note", note_values("first", 21))
            .unwrap();
        a.view_context()
            .insert("Note", note_values("second", 21))
            .unwrap();
        let pushed = a.sync(&mut server).unwrap();
        assert_eq!((pushed.pushed, pushed.pulled), (2, 0));
        assert_eq!(server.count(), 2);

        let mut b = NSPersistentCloudKitContainer::new("notes", note_model());
        b.load_persistent_stores().unwrap();
        b.set_clock(10);
        let pulled = b.sync(&mut server).unwrap();
        assert_eq!((pulled.pushed, pulled.pulled), (0, 2));
        assert_eq!(b.view_context().count("Note"), 2);
        let titles: Vec<String> = b
            .view_context()
            .all_objects()
            .iter()
            .map(|o| match o.get("title") {
                Some(Value::String(s)) => s.clone(),
                _ => String::new(),
            })
            .collect();
        assert!(titles.contains(&"first".to_string()));
        assert!(titles.contains(&"second".to_string()));
        assert!(b
            .events()
            .iter()
            .any(|e| matches!(e, CloudKitEvent::Pulled(_))));
    }

    #[test]
    fn newer_write_wins_a_conflict_and_the_event_is_recorded() {
        let mut server = CKServer::new();
        let mut a = NSPersistentCloudKitContainer::new("notes", note_model());
        a.load_persistent_stores().unwrap();
        a.set_clock(10);
        let id = a
            .view_context()
            .insert("Note", note_values("from-a", 1))
            .unwrap();
        a.sync(&mut server).unwrap();

        let mut b = NSPersistentCloudKitContainer::new("notes", note_model());
        b.load_persistent_stores().unwrap();
        b.set_clock(10);
        b.sync(&mut server).unwrap();

        // A edits at t=10, B edits at t=20. B syncs first, so the
        // server holds B's title; A's sync then loses.
        a.view_context()
            .update("Note", id, note_values("from-a-edited", 1))
            .unwrap();
        b.view_context()
            .update("Note", id, note_values("from-b-edited", 1))
            .unwrap();
        b.set_clock(20);
        let b_sync = b.sync(&mut server).unwrap();
        assert_eq!(b_sync.pushed, 1);
        a.set_clock(10);
        let a_sync = a.sync(&mut server).unwrap();
        assert_eq!(a_sync.conflicts_resolved, 1);
        assert!(a
            .events()
            .iter()
            .any(|e| matches!(e, CloudKitEvent::ConflictResolved(_))));
        let title = a
            .view_context()
            .object_with_id(&crate::NSManagedObjectID::permanent("notes", "Note", id))
            .and_then(|o| o.get("title"))
            .cloned();
        assert_eq!(title, Some(Value::String("from-b-edited".to_string())));
    }

    #[test]
    fn object_ids_go_from_temporary_to_permanent() {
        let mut c = NSPersistentCloudKitContainer::new("notes", note_model());
        c.load_persistent_stores().unwrap();
        let id = c
            .view_context()
            .insert("Note", note_values("one", 1))
            .unwrap();
        let temp = c
            .view_context()
            .object_id("Note", id)
            .expect("insert registers an id")
            .clone();
        assert!(temp.is_temporary());
        assert_eq!(temp.uri_representation(), "x-coredata://notes/Note/t1");
        let changed = c.view_context().obtain_permanent_ids().unwrap();
        assert_eq!(changed.len(), 1);
        assert!(!changed[0].is_temporary());
        assert_eq!(
            changed[0].uri_representation(),
            "x-coredata://notes/Note/p1"
        );
        let found = c
            .view_context()
            .object_with_id(&changed[0])
            .expect("permanent id resolves");
        assert_eq!(found.id, id);
    }
}
