//! ObjC round 8 (Milestone 94): the per-class method
//! cache with epoch invalidation, associated-object policy
//! enforcement with weak zeroing, category load ordering
//! with duplicate-method provenance, and IMP swizzling.
//!
//! The method cache follows the real runtime's shape: a
//! power-of-two bucket table per class, filled on a chain
//! lookup miss, flushed when methods change. This round
//! makes the flush lazy through epochs: every entry
//! records the global and per-class epoch at fill time, a
//! swizzle or category load bumps the class epoch, and a
//! stale entry reads as a miss without walking the table.
//! Entries that keep hitting promote to hot, the way the
//! real cache keeps frequently used methods resident, and
//! the table doubles when occupancy passes three quarters.
//!
//! Associated objects use the real `objc_AssociationPolicy`
//! values (`OBJC_ASSOCIATION_ASSIGN` 0,
//! `RETAIN_NONATOMIC` 1, `COPY_NONATOMIC` 3, `RETAIN`
//! 0x301, `COPY` 0x303). Setting nil removes the
//! association. When an object deallocates, its
//! associations are removed and retained values released,
//! and assign associations elsewhere that point at the
//! dead object are zeroed, the weak-reference behavior
//! callers rely on to avoid dangling pointers. Atomic
//! policies take the association lock; nonatomic ones do
//! not, and the lock count makes the difference visible.
//!
//! Categories apply through `ObjCRuntime::add_category`,
//! which replaces same-name methods, so the last-loaded
//! category wins. This round records who wrote each
//! method so a resolution can name its source and the
//! writers it shadowed, and it computes `+load` order:
//! superclass before subclass, a class before its
//! categories, categories in load order.
//!
//! Swizzling exchanges two IMPs on one class. A method
//! inherited from a superclass is first added down to the
//! class with the superclass IMP (the `class_addMethod`
//! step every correct swizzle performs), so the exchange
//! never rewrites the superclass for other subclasses.
//! Exchanging twice restores the originals.

use std::collections::HashMap;

use crate::associated::AssociatedValue;
use crate::memory::ObjCMemory;
use crate::{ObjCError, ObjCMethod, ObjCRuntime};

// ---------------------------------------------------------------
// Chain lookup
// ---------------------------------------------------------------

/// Walk the superclass chain from `class_name` looking for
/// `selector`. Returns the method and the class that
/// defines it.
pub fn find_method8(
    runtime: &ObjCRuntime,
    class_name: &str,
    selector: &str,
) -> Option<(ObjCMethod, String)> {
    let mut current = Some(class_name.to_string());
    let mut seen = 0usize;
    while let Some(name) = current {
        seen += 1;
        if seen > 64 {
            return None;
        }
        let id = runtime.class_id(&name)?;
        let class = runtime.class(id)?;
        if let Some(method) = class.methods.iter().find(|m| m.name == selector) {
            return Some((method.clone(), name));
        }
        current = class.superclass.clone();
    }
    None
}

fn fnv1a8(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in text.as_bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

// ---------------------------------------------------------------
// Method cache
// ---------------------------------------------------------------

/// Hits before a cache entry promotes to hot.
pub const HOT_THRESHOLD8: u32 = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
struct CacheEntry8 {
    selector: String,
    method: ObjCMethod,
    found_in: String,
    epoch: u64,
    class_epoch: u64,
    hits: u32,
    hot: bool,
}

#[derive(Debug, Clone)]
struct ClassCache8 {
    buckets: Vec<Option<CacheEntry8>>,
    occupied: usize,
    epoch: u64,
}

impl ClassCache8 {
    fn new8() -> Self {
        Self {
            buckets: vec![None; 16],
            occupied: 0,
            epoch: 0,
        }
    }

    fn bucket8(&self, selector: &str) -> usize {
        // Splitmix-style finalizer: FNV low bits cluster
        // for selectors that differ only in a suffix.
        let mut hash = fnv1a8(selector);
        hash ^= hash >> 33;
        hash = hash.wrapping_mul(0xff51_afd7_ed55_8ccd);
        hash ^= hash >> 33;
        (hash as usize) & (self.buckets.len() - 1)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheStats8 {
    pub hits: u64,
    pub misses: u64,
    pub fills: u64,
    pub evictions: u64,
    pub promotions: u64,
    pub flushes: u64,
    pub grows: u64,
}

/// Per-class method caches with lazy epoch invalidation.
#[derive(Debug, Default)]
pub struct MethodCache8 {
    caches: HashMap<String, ClassCache8>,
    epoch: u64,
    stats: CacheStats8,
}

impl MethodCache8 {
    pub fn new8() -> Self {
        Self::default()
    }

    pub fn stats8(&self) -> CacheStats8 {
        self.stats
    }

    pub fn bucket_count8(&self, class_name: &str) -> usize {
        self.caches
            .get(class_name)
            .map(|c| c.buckets.len())
            .unwrap_or(0)
    }

    /// Flush every cache (the runtime does this when a
    /// class is realized or methods change globally).
    /// Entries stay in place but read as misses.
    pub fn flush8(&mut self) {
        self.epoch += 1;
        self.stats.flushes += 1;
    }

    /// Invalidate one class's cache after its methods
    /// change (a swizzle, a category, `add_method`).
    pub fn invalidate_class8(&mut self, class_name: &str) {
        if let Some(cache) = self.caches.get_mut(class_name) {
            cache.epoch += 1;
        }
        self.stats.flushes += 1;
    }

    /// Look a method up through the cache. A hit returns
    /// the cached method; a miss walks the chain and fills
    /// the bucket. Returns None when no class in the chain
    /// defines the selector.
    pub fn lookup8(
        &mut self,
        runtime: &ObjCRuntime,
        class_name: &str,
        selector: &str,
    ) -> Option<ObjCMethod> {
        let epoch = self.epoch;
        let cache = self
            .caches
            .entry(class_name.to_string())
            .or_insert_with(ClassCache8::new8);
        let idx = cache.bucket8(selector);
        let class_epoch = cache.epoch;
        if let Some(entry) = &cache.buckets[idx] {
            if entry.selector == selector
                && entry.epoch == epoch
                && entry.class_epoch == class_epoch
            {
                let method = entry.method.clone();
                let entry = cache.buckets[idx].as_mut().unwrap();
                entry.hits += 1;
                if entry.hits >= HOT_THRESHOLD8 && !entry.hot {
                    entry.hot = true;
                    self.stats.promotions += 1;
                }
                self.stats.hits += 1;
                return Some(method);
            }
        }
        self.stats.misses += 1;
        let (method, found_in) = find_method8(runtime, class_name, selector)?;
        let cache = self.caches.get_mut(class_name).unwrap();
        if cache.buckets[idx].is_some() {
            self.stats.evictions += 1;
        } else {
            cache.occupied += 1;
        }
        cache.buckets[idx] = Some(CacheEntry8 {
            selector: selector.to_string(),
            method: method.clone(),
            found_in,
            epoch,
            class_epoch,
            hits: 0,
            hot: false,
        });
        self.stats.fills += 1;
        if cache.occupied * 4 > cache.buckets.len() * 3 {
            self.grow8(class_name);
        }
        Some(method)
    }

    fn grow8(&mut self, class_name: &str) {
        let cache = self.caches.get_mut(class_name).unwrap();
        let new_len = cache.buckets.len() * 2;
        let old = std::mem::replace(&mut cache.buckets, vec![None; new_len]);
        cache.occupied = 0;
        for entry in old.into_iter().flatten() {
            let idx = cache.bucket8(&entry.selector);
            if cache.buckets[idx].is_none() {
                cache.occupied += 1;
            }
            cache.buckets[idx] = Some(entry);
        }
        self.stats.grows += 1;
    }

    /// Whether the cached entry for a selector is hot.
    pub fn is_hot8(&self, class_name: &str, selector: &str) -> bool {
        let Some(cache) = self.caches.get(class_name) else {
            return false;
        };
        let idx = cache.bucket8(selector);
        matches!(&cache.buckets[idx], Some(e) if e.selector == selector && e.hot)
    }
}

// ---------------------------------------------------------------
// Associated objects with policy enforcement
// ---------------------------------------------------------------

/// `objc_AssociationPolicy` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy8 {
    Assign,
    RetainNonatomic,
    CopyNonatomic,
    Retain,
    Copy,
}

impl Policy8 {
    pub fn from_raw8(raw: u64) -> Option<Self> {
        Some(match raw {
            0 => Self::Assign,
            1 => Self::RetainNonatomic,
            3 => Self::CopyNonatomic,
            0x301 => Self::Retain,
            0x303 => Self::Copy,
            _ => return None,
        })
    }

    pub fn raw8(self) -> u64 {
        match self {
            Self::Assign => 0,
            Self::RetainNonatomic => 1,
            Self::CopyNonatomic => 3,
            Self::Retain => 0x301,
            Self::Copy => 0x303,
        }
    }

    pub fn retains8(self) -> bool {
        !matches!(self, Self::Assign)
    }

    pub fn copies8(self) -> bool {
        matches!(self, Self::Copy | Self::CopyNonatomic)
    }

    pub fn is_atomic8(self) -> bool {
        matches!(self, Self::Retain | Self::Copy)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AssocStats8 {
    pub sets: u64,
    pub gets: u64,
    pub removals: u64,
    pub releases: u64,
    pub zeroed: u64,
    pub lock_acquisitions: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SweepReport8 {
    /// Associations removed because their host died.
    pub removed: usize,
    /// Retained values released by the sweep.
    pub released: usize,
    /// Assign handles to dead objects, zeroed.
    pub zeroed: usize,
}

/// Associated objects with the real policy values, nil
/// removal, dealloc sweeping, and weak zeroing of assign
/// handles to dead objects.
#[derive(Debug, Default)]
pub struct AssocStore8 {
    entries: HashMap<(u64, u64), (AssociatedValue, Policy8)>,
    released: Vec<AssociatedValue>,
    stats: AssocStats8,
}

impl AssocStore8 {
    pub fn new8() -> Self {
        Self::default()
    }

    pub fn stats8(&self) -> AssocStats8 {
        self.stats
    }

    pub fn released8(&self) -> &[AssociatedValue] {
        &self.released
    }

    pub fn count_for8(&self, object: u64) -> usize {
        self.entries.keys().filter(|(o, _)| *o == object).count()
    }

    /// `objc_setAssociatedObject`. A None value removes
    /// the association, releasing a retained value. Copy
    /// policies store an owned snapshot.
    pub fn set8(
        &mut self,
        object: u64,
        key: u64,
        value: Option<AssociatedValue>,
        policy: Policy8,
    ) {
        if policy.is_atomic8() {
            self.stats.lock_acquisitions += 1;
        }
        self.stats.sets += 1;
        if let Some((old, old_policy)) = self.entries.remove(&(object, key)) {
            if old_policy.retains8() {
                self.released.push(old);
                self.stats.releases += 1;
            }
            self.stats.removals += 1;
        }
        if let Some(value) = value {
            let stored = if policy.copies8() {
                value.clone()
            } else {
                value
            };
            self.entries.insert((object, key), (stored, policy));
        }
    }

    /// `objc_getAssociatedObject`.
    pub fn get8(&mut self, object: u64, key: u64) -> Option<&AssociatedValue> {
        self.stats.gets += 1;
        if let Some((_, policy)) = self.entries.get(&(object, key)) {
            if policy.is_atomic8() {
                self.stats.lock_acquisitions += 1;
            }
        }
        self.entries.get(&(object, key)).map(|(v, _)| v)
    }

    /// Sweep after deallocations: associations on dead
    /// hosts are removed (retained values released), and
    /// assign handles elsewhere that point at a dead
    /// object are zeroed to `Handle(0)`.
    pub fn sweep_dealloc8(&mut self, memory: &ObjCMemory) -> SweepReport8 {
        let dead: std::collections::HashSet<u64> =
            memory.deallocations().iter().copied().collect();
        let mut report = SweepReport8::default();
        let keys: Vec<(u64, u64)> = self.entries.keys().copied().collect();
        for (object, key) in keys {
            if dead.contains(&object) {
                if let Some((value, policy)) = self.entries.remove(&(object, key)) {
                    report.removed += 1;
                    if policy.retains8() {
                        self.released.push(value);
                        report.released += 1;
                        self.stats.releases += 1;
                    }
                }
                continue;
            }
            if let Some((value, policy)) = self.entries.get_mut(&(object, key)) {
                if *policy == Policy8::Assign {
                    if let AssociatedValue::Handle(target) = value {
                        if *target != 0 && dead.contains(target) {
                            *target = 0;
                            report.zeroed += 1;
                            self.stats.zeroed += 1;
                        }
                    }
                }
            }
        }
        report
    }
}

// ---------------------------------------------------------------
// Category load ordering and provenance
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolution8 {
    pub imp: u64,
    /// The class that defines the winning method.
    pub found_in: String,
    /// Who wrote the winning method: the class name, or
    /// `Class(Category)`.
    pub source: String,
    /// Earlier writers the winner shadowed, oldest first.
    pub shadowed: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Writer8 {
    source: String,
    imp: u64,
}

/// Category registration with method provenance and
/// `+load` ordering. Methods apply through the runtime,
/// so dispatch sees the same last-loaded-wins result;
/// this layer remembers who wrote what.
#[derive(Debug, Default)]
pub struct CategoryLoader8 {
    writers: HashMap<(String, String), Vec<Writer8>>,
    categories: Vec<(String, String)>, // (class, category) in load order
    class_order: Vec<String>,
}

impl CategoryLoader8 {
    pub fn new8() -> Self {
        Self::default()
    }

    /// Record a class's own method (the baseline writer a
    /// category later shadows). Applies through the
    /// runtime.
    pub fn add_class_method8(
        &mut self,
        runtime: &mut ObjCRuntime,
        class_name: &str,
        method: ObjCMethod,
    ) -> Result<(), ObjCError> {
        runtime.add_method(class_name, method.clone())?;
        if !self.class_order.iter().any(|c| c == class_name) {
            self.class_order.push(class_name.to_string());
        }
        self.writers
            .entry((class_name.to_string(), method.name.clone()))
            .or_default()
            .push(Writer8 {
                source: class_name.to_string(),
                imp: method.imp,
            });
        Ok(())
    }

    /// Load a category: its methods replace same-name
    /// methods on the class, and each replacement is
    /// recorded against the writer it shadowed.
    pub fn load_category8(
        &mut self,
        runtime: &mut ObjCRuntime,
        class_name: &str,
        category_name: &str,
        methods: Vec<ObjCMethod>,
    ) -> Result<(), ObjCError> {
        runtime.add_category(class_name, methods.clone())?;
        if !self.class_order.iter().any(|c| c == class_name) {
            self.class_order.push(class_name.to_string());
        }
        self.categories
            .push((class_name.to_string(), category_name.to_string()));
        let source = format!("{class_name}({category_name})");
        for method in methods {
            self.writers
                .entry((class_name.to_string(), method.name.clone()))
                .or_default()
                .push(Writer8 {
                    source: source.clone(),
                    imp: method.imp,
                });
        }
        Ok(())
    }

    /// Resolve a selector with provenance: the chain is
    /// walked class by class, and on each class the last
    /// writer wins.
    pub fn resolve8(
        &self,
        runtime: &ObjCRuntime,
        class_name: &str,
        selector: &str,
    ) -> Option<Resolution8> {
        let mut current = Some(class_name.to_string());
        let mut seen = 0usize;
        while let Some(name) = current {
            seen += 1;
            if seen > 64 {
                return None;
            }
            if let Some(writers) = self.writers.get(&(name.clone(), selector.to_string())) {
                if let Some(winner) = writers.last() {
                    return Some(Resolution8 {
                        imp: winner.imp,
                        found_in: name.clone(),
                        source: winner.source.clone(),
                        shadowed: writers[..writers.len() - 1]
                            .iter()
                            .map(|w| w.source.clone())
                            .collect(),
                    });
                }
            }
            // Methods registered outside this loader still
            // resolve, with the class as their source.
            if let Some((method, found_in)) = find_method8(runtime, &name, selector) {
                if found_in == name {
                    return Some(Resolution8 {
                        imp: method.imp,
                        found_in: name.clone(),
                        source: name.clone(),
                        shadowed: Vec::new(),
                    });
                }
            }
            let id = runtime.class_id(&name)?;
            current = runtime.class(id)?.superclass.clone();
        }
        None
    }

    /// `+load` order: for each class in registration
    /// order, its superclass chain loads first, then the
    /// class, then its categories in load order. Each
    /// entry appears once.
    pub fn load_order8(&self, runtime: &ObjCRuntime) -> Vec<String> {
        let mut order: Vec<String> = Vec::new();
        let push = |entry: String, order: &mut Vec<String>| {
            if !order.contains(&entry) {
                order.push(entry);
            }
        };
        for class_name in &self.class_order {
            // Superclass chain, root first.
            let mut chain: Vec<String> = Vec::new();
            let mut current = Some(class_name.clone());
            let mut seen = 0usize;
            while let Some(name) = current {
                seen += 1;
                if seen > 64 {
                    break;
                }
                chain.push(name.clone());
                current = runtime
                    .class_id(&name)
                    .and_then(|id| runtime.class(id))
                    .and_then(|c| c.superclass.clone());
            }
            for name in chain.iter().rev() {
                push(name.clone(), &mut order);
                for (cls, cat) in &self.categories {
                    if cls == name {
                        push(format!("{cls}({cat})"), &mut order);
                    }
                }
            }
        }
        order
    }
}

// ---------------------------------------------------------------
// IMP swizzling
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwizzleRecord8 {
    pub class_name: String,
    pub selector_a: String,
    pub selector_b: String,
    pub imp_a_before: u64,
    pub imp_b_before: u64,
    /// Selectors that were inherited and had to be added
    /// down to the class before the exchange.
    pub added_down: Vec<String>,
    pub noop: bool,
}

/// `method_exchangeImplementations` with the add-down
/// step: an inherited method is first added to the class
/// with the superclass IMP, so the superclass keeps its
/// own implementation for other subclasses. Exchanging
/// the same pair twice restores both IMPs.
pub fn exchange_imps8(
    runtime: &mut ObjCRuntime,
    class_name: &str,
    selector_a: &str,
    selector_b: &str,
) -> Result<SwizzleRecord8, ObjCError> {
    let (method_a, found_a) = find_method8(runtime, class_name, selector_a).ok_or_else(|| {
        ObjCError::NoMethod {
            class: class_name.to_string(),
            selector: selector_a.to_string(),
        }
    })?;
    let (method_b, found_b) = find_method8(runtime, class_name, selector_b).ok_or_else(|| {
        ObjCError::NoMethod {
            class: class_name.to_string(),
            selector: selector_b.to_string(),
        }
    })?;
    if selector_a == selector_b {
        return Ok(SwizzleRecord8 {
            class_name: class_name.to_string(),
            selector_a: selector_a.to_string(),
            selector_b: selector_b.to_string(),
            imp_a_before: method_a.imp,
            imp_b_before: method_b.imp,
            added_down: Vec::new(),
            noop: true,
        });
    }
    let mut added_down = Vec::new();
    for (method, found_in) in [(&method_a, &found_a), (&method_b, &found_b)] {
        if found_in != class_name {
            runtime.add_method(class_name, method.clone())?;
            added_down.push(method.name.clone());
        }
    }
    let mut swapped_a = method_a.clone();
    swapped_a.imp = method_b.imp;
    let mut swapped_b = method_b.clone();
    swapped_b.imp = method_a.imp;
    runtime.add_method(class_name, swapped_a)?;
    runtime.add_method(class_name, swapped_b)?;
    Ok(SwizzleRecord8 {
        class_name: class_name.to_string(),
        selector_a: selector_a.to_string(),
        selector_b: selector_b.to_string(),
        imp_a_before: method_a.imp,
        imp_b_before: method_b.imp,
        added_down,
        noop: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn method(name: &str, imp: u64) -> ObjCMethod {
        ObjCMethod {
            name: name.to_string(),
            types: "v@:".to_string(),
            imp,
            sel_ptr: imp + 0x1000,
        }
    }

    fn runtime_with_chain() -> ObjCRuntime {
        let mut rt = ObjCRuntime::new();
        rt.register_class("NSObject", None);
        rt.register_class("Animal", Some("NSObject"));
        rt.register_class("Dog", Some("Animal"));
        rt.add_method("Animal", method("speak", 0xA1)).unwrap();
        rt.add_method("Dog", method("fetch", 0xD1)).unwrap();
        rt.add_method("Dog", method("bark", 0xD2)).unwrap();
        rt
    }

    #[test]
    fn cache_hit_miss_and_promotion() {
        let rt = runtime_with_chain();
        let mut cache = MethodCache8::new8();
        let m = cache.lookup8(&rt, "Dog", "speak").unwrap();
        assert_eq!(m.imp, 0xA1);
        for _ in 0..HOT_THRESHOLD8 {
            cache.lookup8(&rt, "Dog", "speak");
        }
        assert!(cache.is_hot8("Dog", "speak"));
        let stats = cache.stats8();
        assert_eq!(stats.misses, 1);
        assert_eq!(stats.fills, 1);
        assert_eq!(stats.hits, HOT_THRESHOLD8 as u64);
        assert_eq!(stats.promotions, 1);
        assert!(cache.lookup8(&rt, "Dog", "fly").is_none());
    }

    #[test]
    fn cache_epoch_invalidation_refills() {
        let mut rt = runtime_with_chain();
        let mut cache = MethodCache8::new8();
        assert_eq!(cache.lookup8(&rt, "Dog", "bark").unwrap().imp, 0xD2);
        rt.add_method("Dog", method("bark", 0xD9)).unwrap();
        // Stale until invalidated: the epoch has not moved.
        assert_eq!(cache.lookup8(&rt, "Dog", "bark").unwrap().imp, 0xD2);
        cache.invalidate_class8("Dog");
        assert_eq!(cache.lookup8(&rt, "Dog", "bark").unwrap().imp, 0xD9);
        // A global flush also refills.
        rt.add_method("Dog", method("bark", 0xDA)).unwrap();
        cache.flush8();
        assert_eq!(cache.lookup8(&rt, "Dog", "bark").unwrap().imp, 0xDA);
        assert_eq!(cache.stats8().flushes, 2);
    }

    #[test]
    fn cache_grows_past_three_quarters() {
        let mut rt = ObjCRuntime::new();
        rt.register_class("Wide", None);
        for i in 0..64 {
            rt.add_method("Wide", method(&format!("m{i}"), i as u64))
                .unwrap();
        }
        let mut cache = MethodCache8::new8();
        for i in 0..64 {
            assert!(cache.lookup8(&rt, "Wide", &format!("m{i}")).is_some());
        }
        assert!(cache.bucket_count8("Wide") >= 64);
        assert!(cache.stats8().grows >= 2);
        // Everything still resolves after growth.
        for i in 0..64 {
            assert_eq!(
                cache.lookup8(&rt, "Wide", &format!("m{i}")).unwrap().imp,
                i as u64
            );
        }
    }

    #[test]
    fn cache_twenty_one_promotions() {
        // The bridge proof shape: 21 selectors promoted.
        let mut rt = ObjCRuntime::new();
        rt.register_class("Promo", None);
        for i in 0..21 {
            rt.add_method("Promo", method(&format!("p{i}"), i as u64))
                .unwrap();
        }
        let mut cache = MethodCache8::new8();
        for i in 0..21 {
            for _ in 0..=HOT_THRESHOLD8 {
                cache.lookup8(&rt, "Promo", &format!("p{i}"));
            }
        }
        assert_eq!(cache.stats8().promotions, 21);
    }

    #[test]
    fn policy_raw_values_round_trip() {
        assert_eq!(Policy8::from_raw8(0), Some(Policy8::Assign));
        assert_eq!(Policy8::from_raw8(1), Some(Policy8::RetainNonatomic));
        assert_eq!(Policy8::from_raw8(3), Some(Policy8::CopyNonatomic));
        assert_eq!(Policy8::from_raw8(0x301), Some(Policy8::Retain));
        assert_eq!(Policy8::from_raw8(0x303), Some(Policy8::Copy));
        assert_eq!(Policy8::from_raw8(2), None);
        assert_eq!(Policy8::Copy.raw8(), 0x303);
        assert!(Policy8::Retain.is_atomic8());
        assert!(!Policy8::RetainNonatomic.is_atomic8());
    }

    #[test]
    fn assoc_nil_removes_and_releases() {
        let mut store = AssocStore8::new8();
        store.set8(0x100, 1, Some(AssociatedValue::Int(7)), Policy8::Retain);
        store.set8(0x100, 2, Some(AssociatedValue::Int(8)), Policy8::Assign);
        assert_eq!(store.get8(0x100, 1), Some(&AssociatedValue::Int(7)));
        store.set8(0x100, 1, None, Policy8::Retain);
        assert_eq!(store.get8(0x100, 1), None);
        assert_eq!(store.released8(), &[AssociatedValue::Int(7)]);
        store.set8(0x100, 2, None, Policy8::Assign);
        assert_eq!(store.released8().len(), 1);
        // Atomic set+get took the lock; assign did not.
        assert_eq!(store.stats8().lock_acquisitions, 3);
    }

    #[test]
    fn assoc_copy_snapshots_bytes() {
        let mut store = AssocStore8::new8();
        let mut bytes = vec![1u8, 2, 3];
        store.set8(
            0x100,
            1,
            Some(AssociatedValue::Bytes(bytes.clone())),
            Policy8::Copy,
        );
        bytes.push(4);
        assert_eq!(
            store.get8(0x100, 1),
            Some(&AssociatedValue::Bytes(vec![1, 2, 3]))
        );
    }

    #[test]
    fn assoc_sweep_removes_and_zeroes() {
        let mut rt = ObjCRuntime::new();
        rt.register_class("Host", None);
        let mut memory = ObjCMemory::new();
        let host = memory.objc_alloc(&rt, "Host").unwrap();
        let target = memory.objc_alloc(&rt, "Host").unwrap();
        let other = memory.objc_alloc(&rt, "Host").unwrap();
        let mut store = AssocStore8::new8();
        store.set8(host, 1, Some(AssociatedValue::Int(9)), Policy8::Retain);
        store.set8(
            other,
            2,
            Some(AssociatedValue::Handle(target)),
            Policy8::Assign,
        );
        store.set8(
            other,
            3,
            Some(AssociatedValue::Handle(host)),
            Policy8::Retain,
        );
        assert!(memory.objc_release(host).unwrap());
        assert!(memory.objc_release(target).unwrap());
        let report = store.sweep_dealloc8(&memory);
        assert_eq!(report.removed, 1);
        assert_eq!(report.released, 1);
        assert_eq!(report.zeroed, 1);
        assert_eq!(store.count_for8(host), 0);
        assert_eq!(store.get8(other, 2), Some(&AssociatedValue::Handle(0)));
        // Retained handles are not zeroed; the association
        // keeps its (now dangling) value until replaced.
        assert_eq!(store.get8(other, 3), Some(&AssociatedValue::Handle(host)));
    }

    #[test]
    fn category_last_loaded_wins_with_provenance() {
        let mut rt = ObjCRuntime::new();
        rt.register_class("Widget", None);
        let mut loader = CategoryLoader8::new8();
        loader
            .add_class_method8(&mut rt, "Widget", method("draw", 1))
            .unwrap();
        loader
            .load_category8(&mut rt, "Widget", "Theme", vec![method("draw", 2)])
            .unwrap();
        loader
            .load_category8(&mut rt, "Widget", "Debug", vec![method("draw", 3)])
            .unwrap();
        let res = loader.resolve8(&rt, "Widget", "draw").unwrap();
        assert_eq!(res.imp, 3);
        assert_eq!(res.source, "Widget(Debug)");
        assert_eq!(res.shadowed, vec!["Widget", "Widget(Theme)"]);
        // Dispatch agrees: the runtime holds imp 3.
        assert_eq!(find_method8(&rt, "Widget", "draw").unwrap().0.imp, 3);
    }

    #[test]
    fn subclass_method_beats_superclass_category() {
        let mut rt = runtime_with_chain();
        let mut loader = CategoryLoader8::new8();
        loader
            .load_category8(&mut rt, "Animal", "Tricks", vec![method("fetch", 0x77)])
            .unwrap();
        let res = loader.resolve8(&rt, "Dog", "fetch").unwrap();
        assert_eq!(res.imp, 0xD1);
        assert_eq!(res.found_in, "Dog");
        let res = loader.resolve8(&rt, "Animal", "fetch").unwrap();
        assert_eq!(res.imp, 0x77);
        assert_eq!(res.source, "Animal(Tricks)");
    }

    #[test]
    fn load_order_superclass_first_then_categories() {
        let mut rt = runtime_with_chain();
        let mut loader = CategoryLoader8::new8();
        loader
            .add_class_method8(&mut rt, "Dog", method("fetch", 0xD1))
            .unwrap();
        loader
            .load_category8(&mut rt, "Dog", "Tricks", vec![method("roll", 1)])
            .unwrap();
        loader
            .load_category8(&mut rt, "Animal", "Care", vec![method("groom", 2)])
            .unwrap();
        let order = loader.load_order8(&rt);
        assert_eq!(
            order,
            vec!["NSObject", "Animal", "Animal(Care)", "Dog", "Dog(Tricks)"]
        );
    }

    #[test]
    fn swizzle_exchanges_and_restores() {
        let mut rt = runtime_with_chain();
        let record = exchange_imps8(&mut rt, "Dog", "fetch", "bark").unwrap();
        assert_eq!(record.imp_a_before, 0xD1);
        assert_eq!(record.imp_b_before, 0xD2);
        assert!(record.added_down.is_empty());
        assert_eq!(find_method8(&rt, "Dog", "fetch").unwrap().0.imp, 0xD2);
        assert_eq!(find_method8(&rt, "Dog", "bark").unwrap().0.imp, 0xD1);
        exchange_imps8(&mut rt, "Dog", "fetch", "bark").unwrap();
        assert_eq!(find_method8(&rt, "Dog", "fetch").unwrap().0.imp, 0xD1);
        assert_eq!(find_method8(&rt, "Dog", "bark").unwrap().0.imp, 0xD2);
    }

    #[test]
    fn swizzle_adds_inherited_method_down() {
        let mut rt = runtime_with_chain();
        rt.register_class("Cat", Some("Animal"));
        let record = exchange_imps8(&mut rt, "Dog", "speak", "bark").unwrap();
        assert_eq!(record.added_down, vec!["speak"]);
        assert_eq!(find_method8(&rt, "Dog", "speak").unwrap().0.imp, 0xD2);
        // The superclass keeps its IMP for other subclasses.
        assert_eq!(find_method8(&rt, "Animal", "speak").unwrap().0.imp, 0xA1);
        assert_eq!(find_method8(&rt, "Cat", "speak").unwrap().0.imp, 0xA1);
        assert!(exchange_imps8(&mut rt, "Dog", "speak", "fly").is_err());
        let noop = exchange_imps8(&mut rt, "Dog", "bark", "bark").unwrap();
        assert!(noop.noop);
    }

    #[test]
    fn swizzle_visible_after_cache_invalidate() {
        let mut rt = runtime_with_chain();
        let mut cache = MethodCache8::new8();
        assert_eq!(cache.lookup8(&rt, "Dog", "fetch").unwrap().imp, 0xD1);
        exchange_imps8(&mut rt, "Dog", "fetch", "bark").unwrap();
        assert_eq!(cache.lookup8(&rt, "Dog", "fetch").unwrap().imp, 0xD1);
        cache.invalidate_class8("Dog");
        assert_eq!(cache.lookup8(&rt, "Dog", "fetch").unwrap().imp, 0xD2);
    }
}
