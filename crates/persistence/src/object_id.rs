//! `NSManagedObjectID`: the identity of a CoreData object.
//!
//! Milestone 39. An id names a store, an entity, and a row. Newly
//! inserted objects carry temporary ids; `obtain_permanent_ids`
//! on the context swaps them for permanent ones backed by the
//! store. The URI form is the `x-coredata://` form CoreData
//! uses: `x-coredata://<store>/<entity>/p<row>` for permanent
//! ids, `x-coredata://<store>/<entity>/t<temp>` for temporary
//! ones. A temporary id is only meaningful inside the context
//! that made it; `from_uri` parses any well-formed URI but the
//! context is what decides whether the object exists.

use crate::PersistenceError;
use std::fmt;

/// The identity of one managed object.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NSManagedObjectID {
    pub store: String,
    pub entity: String,
    pub id: u64,
    pub temporary: bool,
}

impl NSManagedObjectID {
    /// A temporary id: `temp` is a per-context counter, not a row.
    pub fn temporary(store: &str, entity: &str, temp: u64) -> Self {
        Self {
            store: store.to_string(),
            entity: entity.to_string(),
            id: temp,
            temporary: true,
        }
    }

    /// A permanent id: `id` is the object's row id in the store.
    pub fn permanent(store: &str, entity: &str, id: u64) -> Self {
        Self {
            store: store.to_string(),
            entity: entity.to_string(),
            id,
            temporary: false,
        }
    }

    pub fn is_temporary(&self) -> bool {
        self.temporary
    }

    /// The `x-coredata://` URI for this id.
    pub fn uri_representation(&self) -> String {
        let kind = if self.temporary { 't' } else { 'p' };
        format!(
            "x-coredata://{}/{}/{}{}",
            self.store, self.entity, kind, self.id
        )
    }

    /// Parse a URI produced by `uri_representation`. Anything
    /// else is a typed `CorruptStore` error.
    pub fn from_uri(uri: &str) -> Result<Self, PersistenceError> {
        let rest = uri.strip_prefix("x-coredata://").ok_or_else(|| {
            PersistenceError::CorruptStore(format!("not a CoreData URI: {uri}"))
        })?;
        let mut parts = rest.splitn(3, '/');
        let store = parts.next().unwrap_or("");
        let entity = parts.next().unwrap_or("");
        let tail = parts.next().unwrap_or("");
        if store.is_empty() || entity.is_empty() || tail.len() < 2 {
            return Err(PersistenceError::CorruptStore(format!(
                "not a CoreData URI: {uri}"
            )));
        }
        let (kind, digits) = tail.split_at(1);
        let temporary = match kind {
            "t" => true,
            "p" => false,
            _ => {
                return Err(PersistenceError::CorruptStore(format!(
                    "not a CoreData URI: {uri}"
                )));
            }
        };
        let id: u64 = digits.parse().map_err(|_| {
            PersistenceError::CorruptStore(format!("not a CoreData URI: {uri}"))
        })?;
        Ok(Self {
            store: store.to_string(),
            entity: entity.to_string(),
            id,
            temporary,
        })
    }
}

impl fmt::Display for NSManagedObjectID {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.uri_representation())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temporary_and_permanent_uris_round_trip() {
        let temp = NSManagedObjectID::temporary("main", "Note", 7);
        assert!(temp.is_temporary());
        assert_eq!(temp.uri_representation(), "x-coredata://main/Note/t7");
        let back = NSManagedObjectID::from_uri(&temp.uri_representation()).unwrap();
        assert_eq!(back, temp);

        let perm = NSManagedObjectID::permanent("main", "Note", 42);
        assert!(!perm.is_temporary());
        assert_eq!(perm.uri_representation(), "x-coredata://main/Note/p42");
        let back = NSManagedObjectID::from_uri(&perm.uri_representation()).unwrap();
        assert_eq!(back, perm);
    }

    #[test]
    fn malformed_uris_are_typed_errors() {
        for bad in [
            "https://example.com/Note/p1",
            "x-coredata://main/Note",
            "x-coredata:///Note/p1",
            "x-coredata://main/Note/x1",
            "x-coredata://main/Note/pabc",
        ] {
            assert!(
                NSManagedObjectID::from_uri(bad).is_err(),
                "{bad} should not parse"
            );
        }
    }
}
