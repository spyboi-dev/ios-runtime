//! Objective-C memory management: `objc_alloc`, `objc_retain`,
//! `objc_release` with real refcounts.
//!
//! Milestone 43. The runtime tracks every object it allocates:
//! `objc_alloc` returns a fresh guest address with a retain
//! count of 1, `objc_retain` increments it, `objc_release`
//! decrements it and deallocates the object when the count
//! reaches 0. Releasing an address that was never allocated, or
//! one already deallocated, is a typed error, not a silent
//! no-op: a use-after-free is a bug the caller should see.
//! Addresses are synthetic guest addresses, not host pointers;
//! nothing here touches real memory.

use super::{ClassId, ObjCError, ObjCRuntime};
use std::collections::HashMap;

/// One live object: its guest address, its class, and its
/// retain count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjCObject {
    pub address: u64,
    pub class_id: ClassId,
    pub retain_count: u32,
}

/// The object table. Allocations start at 0x1000_0000 and grow
/// by 0x100 so addresses stay distinct and readable in logs.
#[derive(Debug, Default)]
pub struct ObjCMemory {
    objects: HashMap<u64, ObjCObject>,
    dealloc_log: Vec<u64>,
    next_addr: u64,
}

impl ObjCMemory {
    pub fn new() -> Self {
        Self {
            objects: HashMap::new(),
            dealloc_log: Vec::new(),
            next_addr: 0x1000_0000,
        }
    }

    /// `objc_alloc`: allocate an instance of a registered class.
    /// The object starts with a retain count of 1.
    pub fn objc_alloc(
        &mut self,
        runtime: &ObjCRuntime,
        class_name: &str,
    ) -> Result<u64, ObjCError> {
        let class_id = runtime
            .class_id(class_name)
            .ok_or_else(|| ObjCError::UnknownClass(class_name.to_string()))?;
        let addr = self.next_addr;
        self.next_addr += 0x100;
        self.objects.insert(
            addr,
            ObjCObject {
                address: addr,
                class_id,
                retain_count: 1,
            },
        );
        Ok(addr)
    }

    /// `objc_retain`: increment the retain count and return the
    /// new count.
    pub fn objc_retain(&mut self, address: u64) -> Result<u32, ObjCError> {
        let object = self
            .objects
            .get_mut(&address)
            .ok_or(ObjCError::UnknownObject(address))?;
        object.retain_count = object.retain_count.saturating_add(1);
        Ok(object.retain_count)
    }

    /// `objc_release`: decrement the retain count. Returns true
    /// when the count reached 0 and the object was deallocated.
    pub fn objc_release(&mut self, address: u64) -> Result<bool, ObjCError> {
        let object = self
            .objects
            .get_mut(&address)
            .ok_or(ObjCError::UnknownObject(address))?;
        object.retain_count = object.retain_count.saturating_sub(1);
        if object.retain_count == 0 {
            self.objects.remove(&address);
            self.dealloc_log.push(address);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// The current retain count, or None when the address is not
    /// a live object.
    pub fn retain_count(&self, address: u64) -> Option<u32> {
        self.objects.get(&address).map(|o| o.retain_count)
    }

    /// True when the address is a live object.
    pub fn is_alive(&self, address: u64) -> bool {
        self.objects.contains_key(&address)
    }

    /// How many objects are live.
    pub fn live_count(&self) -> usize {
        self.objects.len()
    }

    /// Addresses deallocated so far, in order.
    pub fn deallocations(&self) -> &[u64] {
        &self.dealloc_log
    }

    /// The class of a live object.
    pub fn class_of(&self, address: u64) -> Result<ClassId, ObjCError> {
        self.objects
            .get(&address)
            .map(|o| o.class_id)
            .ok_or(ObjCError::UnknownObject(address))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ObjCRuntime;

    fn setup() -> (ObjCRuntime, ObjCMemory) {
        let mut rt = ObjCRuntime::new();
        rt.register_class("Widget", None);
        rt.register_class("Gadget", Some("Widget"));
        (rt, ObjCMemory::new())
    }

    #[test]
    fn alloc_starts_at_retain_count_one() {
        let (rt, mut mem) = setup();
        let addr = mem.objc_alloc(&rt, "Widget").unwrap();
        assert_eq!(addr, 0x1000_0000);
        assert_eq!(mem.retain_count(addr), Some(1));
        assert!(mem.is_alive(addr));
        assert_eq!(mem.live_count(), 1);
        assert_eq!(mem.class_of(addr).unwrap(), rt.class_id("Widget").unwrap());
        assert!(mem.objc_alloc(&rt, "Missing").is_err());
    }

    #[test]
    fn retain_and_release_track_the_count() {
        let (rt, mut mem) = setup();
        let addr = mem.objc_alloc(&rt, "Widget").unwrap();
        assert_eq!(mem.objc_retain(addr).unwrap(), 2);
        assert_eq!(mem.objc_retain(addr).unwrap(), 3);
        assert!(!mem.objc_release(addr).unwrap());
        assert_eq!(mem.retain_count(addr), Some(2));
        assert!(!mem.objc_release(addr).unwrap());
        assert_eq!(mem.retain_count(addr), Some(1));
        assert!(mem.is_alive(addr));
    }

    #[test]
    fn release_to_zero_deallocates() {
        let (rt, mut mem) = setup();
        let a = mem.objc_alloc(&rt, "Widget").unwrap();
        let b = mem.objc_alloc(&rt, "Gadget").unwrap();
        assert_ne!(a, b);
        assert!(mem.objc_release(a).unwrap());
        assert!(!mem.is_alive(a));
        assert_eq!(mem.retain_count(a), None);
        assert_eq!(mem.deallocations(), &[a]);
        assert!(mem.is_alive(b));
        assert_eq!(mem.live_count(), 1);
        // Releasing a dead object is an error, not a double free.
        assert!(matches!(
            mem.objc_release(a),
            Err(ObjCError::UnknownObject(_))
        ));
        assert!(matches!(
            mem.objc_retain(a),
            Err(ObjCError::UnknownObject(_))
        ));
        assert!(matches!(
            mem.class_of(a),
            Err(ObjCError::UnknownObject(_))
        ));
    }

    #[test]
    fn retain_count_saturates_instead_of_wrapping() {
        let (rt, mut mem) = setup();
        let addr = mem.objc_alloc(&rt, "Widget").unwrap();
        mem.objects.get_mut(&addr).unwrap().retain_count = u32::MAX;
        assert_eq!(mem.objc_retain(addr).unwrap(), u32::MAX);
    }
}
