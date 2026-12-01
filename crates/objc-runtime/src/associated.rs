//! Associated objects: `objc_setAssociatedObject` /
//! `objc_getAssociatedObject` / `objc_removeAssociatedObjects`.
//!
//! Milestone 25. Values are host-side Rust values, keyed by
//! (object address, key pointer). Policies match the runtime:
//! Assign stores without retaining, Retain keeps the value alive
//! until it is replaced or removed, Copy stores an owned copy.
//! Retain counts are observable so tests can tell the policies
//! apart; a released value is recorded in `released`.

use std::collections::HashMap;

/// Association policy, as in `objc/runtime.h`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssociationPolicy {
    Assign,
    Retain,
    Copy,
}

/// One associated value.
#[derive(Debug, Clone, PartialEq)]
pub enum AssociatedValue {
    Int(i64),
    Text(String),
    Bytes(Vec<u8>),
    Handle(u64),
}

/// Associated objects for every (object, key) pair.
#[derive(Debug, Default)]
pub struct AssociatedObjects {
    /// (object, key) -> (value, policy, retain count).
    entries: HashMap<(u64, u64), (AssociatedValue, AssociationPolicy, u32)>,
    /// Values whose retain count reached 0, in release order.
    pub released: Vec<AssociatedValue>,
}

impl AssociatedObjects {
    pub fn new() -> Self {
        Self::default()
    }

    /// Set an association. Replacing a retained value releases the
    /// old one. Setting a value with Assign never retains. Copy
    /// stores an owned copy, so later mutation of the caller's
    /// value cannot reach the stored one.
    pub fn set(
        &mut self,
        object: u64,
        key: u64,
        value: AssociatedValue,
        policy: AssociationPolicy,
    ) {
        let old = self.entries.remove(&(object, key));
        if let Some((old_value, old_policy, count)) = old {
            if old_policy != AssociationPolicy::Assign && count > 0 {
                self.released.push(old_value);
            }
        }
        let count = match policy {
            AssociationPolicy::Assign => 0,
            _ => 1,
        };
        self.entries
            .insert((object, key), (value, policy, count));
    }

    /// The associated value, if one is set.
    pub fn get(&self, object: u64, key: u64) -> Option<&AssociatedValue> {
        self.entries.get(&(object, key)).map(|(v, _, _)| v)
    }

    /// Retain count of the association: 1 for Retain/Copy, 0 for
    /// Assign, and None when nothing is set.
    pub fn retain_count(&self, object: u64, key: u64) -> Option<u32> {
        self.entries.get(&(object, key)).map(|(_, _, c)| *c)
    }

    /// Remove one association, releasing a retained value.
    /// Returns true when one was set.
    pub fn remove(&mut self, object: u64, key: u64) -> bool {
        match self.entries.remove(&(object, key)) {
            Some((value, policy, count)) => {
                if policy != AssociationPolicy::Assign && count > 0 {
                    self.released.push(value);
                }
                true
            }
            None => false,
        }
    }

    /// Remove every association on an object, releasing the
    /// retained ones in key order. Returns how many were removed.
    pub fn remove_all(&mut self, object: u64) -> usize {
        let mut keys: Vec<(u64, u64)> = self
            .entries
            .keys()
            .filter(|(o, _)| *o == object)
            .copied()
            .collect();
        keys.sort_unstable();
        let count = keys.len();
        for key in keys {
            self.remove(key.0, key.1);
        }
        count
    }

    /// Associations on one object.
    pub fn count_for(&self, object: u64) -> usize {
        self.entries.keys().filter(|(o, _)| *o == object).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retain_and_assign_policies_differ() {
        let mut assoc = AssociatedObjects::new();
        assoc.set(0x100, 1, AssociatedValue::Int(21), AssociationPolicy::Retain);
        assoc.set(0x100, 2, AssociatedValue::Int(22), AssociationPolicy::Assign);
        assert_eq!(assoc.get(0x100, 1), Some(&AssociatedValue::Int(21)));
        assert_eq!(assoc.retain_count(0x100, 1), Some(1));
        assert_eq!(assoc.retain_count(0x100, 2), Some(0));
        // Removing the retained one releases it; the assigned one
        // does not appear in the released log.
        assert!(assoc.remove(0x100, 1));
        assert_eq!(assoc.released, vec![AssociatedValue::Int(21)]);
        assert!(assoc.remove(0x100, 2));
        assert_eq!(assoc.released.len(), 1);
        assert!(!assoc.remove(0x100, 2));
        assert_eq!(assoc.get(0x100, 1), None);
    }

    #[test]
    fn copy_stores_an_owned_copy_and_replace_releases() {
        let mut assoc = AssociatedObjects::new();
        assoc.set(
            0x200,
            5,
            AssociatedValue::Text("first".to_string()),
            AssociationPolicy::Copy,
        );
        assert_eq!(assoc.retain_count(0x200, 5), Some(1));
        assoc.set(
            0x200,
            5,
            AssociatedValue::Text("second".to_string()),
            AssociationPolicy::Copy,
        );
        assert_eq!(
            assoc.get(0x200, 5),
            Some(&AssociatedValue::Text("second".to_string()))
        );
        assert_eq!(assoc.released, vec![AssociatedValue::Text("first".to_string())]);
    }

    #[test]
    fn remove_all_releases_retained_in_key_order() {
        let mut assoc = AssociatedObjects::new();
        assoc.set(0x300, 3, AssociatedValue::Int(3), AssociationPolicy::Retain);
        assoc.set(0x300, 1, AssociatedValue::Int(1), AssociationPolicy::Retain);
        assoc.set(0x300, 2, AssociatedValue::Int(2), AssociationPolicy::Assign);
        assoc.set(0x400, 1, AssociatedValue::Int(9), AssociationPolicy::Retain);
        assert_eq!(assoc.count_for(0x300), 3);
        assert_eq!(assoc.remove_all(0x300), 3);
        assert_eq!(
            assoc.released,
            vec![AssociatedValue::Int(1), AssociatedValue::Int(3)]
        );
        assert_eq!(assoc.count_for(0x300), 0);
        assert_eq!(assoc.count_for(0x400), 1);
    }
}
