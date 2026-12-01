//! Zeroing weak references.
//!
//! Milestone 35. A weak reference does not retain its target:
//! when the target deallocates, every weak reference to it reads
//! back as nil. The registry owns the objects and their values;
//! `weak` hands out a token that reads the value only while the
//! object is still alive, and `dealloc` drops the object and
//! zeroes all tokens pointing at it.

use std::collections::HashMap;

/// A weak reference to a registered object. It holds no value
/// itself; `WeakRegistry::read` resolves it, returning `None`
/// once the target has deallocated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WeakRef {
    target: u64,
}

impl WeakRef {
    pub fn target(&self) -> u64 {
        self.target
    }
}

/// Registry of objects with their values, plus the weak
/// references pointing at them. Values here are plain `i64`
/// payloads: the registry models lifetime, not the object graph.
pub struct WeakRegistry {
    objects: HashMap<u64, i64>,
    next: u64,
}

impl WeakRegistry {
    pub fn new() -> Self {
        Self {
            objects: HashMap::new(),
            next: 1,
        }
    }

    /// Register an object with a payload value, returning its
    /// handle.
    pub fn alloc(&mut self, value: i64) -> u64 {
        let id = self.next;
        self.next += 1;
        self.objects.insert(id, value);
        id
    }

    /// The payload of a live object, if it is still alive.
    pub fn read_strong(&self, id: u64) -> Option<i64> {
        self.objects.get(&id).copied()
    }

    /// A weak reference to an object. It stays readable while the
    /// object is alive and zeroes when it deallocates. A weak
    /// reference to an unknown handle reads as nil immediately.
    pub fn weak(&self, id: u64) -> WeakRef {
        WeakRef { target: id }
    }

    /// Read through a weak reference: the payload while the
    /// target is alive, `None` after it deallocates.
    pub fn read(&self, weak: WeakRef) -> Option<i64> {
        self.objects.get(&weak.target).copied()
    }

    /// Whether the target of a weak reference is still alive.
    pub fn is_alive(&self, weak: WeakRef) -> bool {
        self.objects.contains_key(&weak.target)
    }

    /// Deallocate an object. Every weak reference to it zeroes
    /// from here on. Deallocating an unknown handle is a no-op.
    pub fn dealloc(&mut self, id: u64) {
        self.objects.remove(&id);
    }

    pub fn live_count(&self) -> usize {
        self.objects.len()
    }
}

impl Default for WeakRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weak_reads_value_while_target_lives() {
        let mut registry = WeakRegistry::new();
        let id = registry.alloc(21);
        let weak = registry.weak(id);
        assert_eq!(registry.read(weak), Some(21));
        assert!(registry.is_alive(weak));
        assert_eq!(registry.read_strong(id), Some(21));
    }

    #[test]
    fn weak_zeroes_when_target_deallocates() {
        let mut registry = WeakRegistry::new();
        let id = registry.alloc(21);
        let weak = registry.weak(id);
        registry.dealloc(id);
        assert_eq!(registry.read(weak), None);
        assert!(!registry.is_alive(weak));
        assert_eq!(registry.read_strong(id), None);
    }

    #[test]
    fn all_weak_refs_to_one_object_zero_together() {
        let mut registry = WeakRegistry::new();
        let id = registry.alloc(42);
        let refs: Vec<WeakRef> = (0..21).map(|_| registry.weak(id)).collect();
        assert!(refs.iter().all(|w| registry.read(*w) == Some(42)));
        registry.dealloc(id);
        assert!(refs.iter().all(|w| registry.read(*w).is_none()));
        assert_eq!(registry.live_count(), 0);
    }

    #[test]
    fn weak_to_unknown_handle_reads_nil() {
        let registry = WeakRegistry::new();
        let weak = registry.weak(999);
        assert_eq!(registry.read(weak), None);
        assert!(!registry.is_alive(weak));
    }

    #[test]
    fn dealloc_unknown_handle_is_a_noop() {
        let mut registry = WeakRegistry::new();
        let id = registry.alloc(7);
        registry.dealloc(999);
        assert_eq!(registry.read_strong(id), Some(7));
        assert_eq!(registry.live_count(), 1);
    }
}
