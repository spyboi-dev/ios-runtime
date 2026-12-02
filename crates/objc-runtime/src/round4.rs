//! ObjC round 4 (Milestone 78): swizzling audit, association
//! policy enforcement, dealloc ordering with weak zeroing,
//! and conformance/method caches with generation invalidation.
//!
//! The runtime's exchange, associated-object, memory, and
//! conformance machinery already exists; this round adds the
//! checking layer real apps' debugging relies on. A swizzle
//! ledger records every exchange made through it and audits
//! the runtime against the ledger, so a second swap that
//! silently restores the original implementation, or an IMP
//! changed behind the ledger's back, shows up as a finding
//! instead of a mystery. The policy checker proves Copy
//! snapshot isolation and exact release accounting against
//! the real `AssociatedObjects`. The dealloc sequencer runs
//! the teardown order the runtime promises: associations
//! release first, weak references zero, then the object
//! deallocates. The caches answer from a generation-stamped
//! table and recompute when a mutation bumps the generation,
//! which is how the real runtime keeps its method and
//! conformance caches honest.

use super::associated::{AssociatedObjects, AssociatedValue, AssociationPolicy};
use super::memory::ObjCMemory;
use super::{ObjCError, ObjCMethod, ObjCRuntime};
use std::collections::HashMap;

// ---------------------------------------------------------------
// Swizzle ledger and audit
// ---------------------------------------------------------------

/// One recorded exchange: the class, both selectors, and the
/// IMPs as they stood before the swap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwizzleRecord4 {
    pub class_name: String,
    pub selector_a: String,
    pub selector_b: String,
    pub imp_a_before: u64,
    pub imp_b_before: u64,
}

/// What an audit found for one (class, selector) pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwizzleFinding4 {
    /// Odd number of swaps: the IMP is the exchanged one.
    Exchanged { class_name: String, selector: String, imp: u64 },
    /// Even number of swaps: the IMP is back to the original.
    Restored { class_name: String, selector: String, imp: u64 },
    /// The IMP matches neither the original nor the exchanged
    /// value: something changed it outside the ledger.
    Drifted {
        class_name: String,
        selector: String,
        expected: u64,
        found: u64,
    },
    /// The method no longer exists on the class.
    Missing { class_name: String, selector: String },
}

/// Records exchanges and audits the runtime against them.
#[derive(Debug, Default)]
pub struct SwizzleLedger4 {
    records: Vec<SwizzleRecord4>,
}

impl SwizzleLedger4 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Exchange two implementations through the ledger: the
    /// pre-swap IMPs are captured first, then the real
    /// exchange runs.
    pub fn exchange(
        &mut self,
        runtime: &mut ObjCRuntime,
        class_name: &str,
        selector_a: &str,
        selector_b: &str,
    ) -> Result<(), ObjCError> {
        let imp_a = imp_of(runtime, class_name, selector_a)?;
        let imp_b = imp_of(runtime, class_name, selector_b)?;
        runtime.exchange_implementations(class_name, selector_a, selector_b)?;
        self.records.push(SwizzleRecord4 {
            class_name: class_name.to_string(),
            selector_a: selector_a.to_string(),
            selector_b: selector_b.to_string(),
            imp_a_before: imp_a,
            imp_b_before: imp_b,
        });
        Ok(())
    }

    /// Exchanges recorded so far.
    pub fn records(&self) -> &[SwizzleRecord4] {
        &self.records
    }

    /// Audit every ledgered (class, selector) pair against
    /// the runtime's current IMPs. For each pair the expected
    /// IMP is the original when the swap count is even and
    /// the exchanged one when it is odd; anything else is
    /// drift.
    pub fn audit(&self, runtime: &ObjCRuntime) -> Vec<SwizzleFinding4> {
        // (class, selector) -> (original imp, swapped imp, swaps)
        let mut state: HashMap<(String, String), (u64, u64, usize)> = HashMap::new();
        for r in &self.records {
            let a = state
                .entry((r.class_name.clone(), r.selector_a.clone()))
                .or_insert((r.imp_a_before, r.imp_b_before, 0));
            a.2 += 1;
            let b = state
                .entry((r.class_name.clone(), r.selector_b.clone()))
                .or_insert((r.imp_b_before, r.imp_a_before, 0));
            b.2 += 1;
        }
        let mut findings = Vec::new();
        let mut keys: Vec<(String, String)> = state.keys().cloned().collect();
        keys.sort();
        for (class_name, selector) in keys {
            let (original, swapped, swaps) = state[&(class_name.clone(), selector.clone())];
            let expected = if swaps % 2 == 1 { swapped } else { original };
            match imp_of(runtime, &class_name, &selector) {
                Ok(found) if found == expected => {
                    if swaps % 2 == 1 {
                        findings.push(SwizzleFinding4::Exchanged {
                            class_name,
                            selector,
                            imp: found,
                        });
                    } else {
                        findings.push(SwizzleFinding4::Restored {
                            class_name,
                            selector,
                            imp: found,
                        });
                    }
                }
                Ok(found) => findings.push(SwizzleFinding4::Drifted {
                    class_name,
                    selector,
                    expected,
                    found,
                }),
                Err(_) => findings.push(SwizzleFinding4::Missing {
                    class_name,
                    selector,
                }),
            }
        }
        findings
    }
}

fn imp_of(runtime: &ObjCRuntime, class_name: &str, selector: &str) -> Result<u64, ObjCError> {
    let class = runtime
        .class_id(class_name)
        .ok_or_else(|| ObjCError::UnknownClass(class_name.to_string()))?;
    let sel = runtime
        .selector_id(selector)
        .ok_or_else(|| ObjCError::UnknownSelector(selector.to_string()))?;
    runtime
        .lookup_method(class, sel)
        .map(|m| m.imp)
        .ok_or_else(|| ObjCError::NoMethod {
            class: class_name.to_string(),
            selector: selector.to_string(),
        })
}

// ---------------------------------------------------------------
// Association policy enforcement
// ---------------------------------------------------------------

/// Policy checks over the real associated-object store:
/// each check performs the operation and verifies the
/// observable contract (stored value, retain count, and the
/// release log), returning what it proved.
pub struct AssociationPolicy4;

impl AssociationPolicy4 {
    /// Copy stores a snapshot: mutating the caller's bytes
    /// after the set does not reach the stored value, and
    /// the association carries a retain count of 1.
    pub fn copy_isolates_snapshot(store: &mut AssociatedObjects, object: u64, key: u64) -> bool {
        let mut caller = vec![1u8, 2, 3];
        store.set(
            object,
            key,
            AssociatedValue::Bytes(caller.clone()),
            AssociationPolicy::Copy,
        );
        caller[0] = 99;
        caller.push(4);
        matches!(store.get(object, key), Some(AssociatedValue::Bytes(b)) if b == &[1, 2, 3])
            && store.retain_count(object, key) == Some(1)
    }

    /// Replacing a retained value releases the old one
    /// exactly once; replacing an Assign value releases
    /// nothing.
    pub fn replace_releases_once(
        store: &mut AssociatedObjects,
        object: u64,
        key: u64,
    ) -> bool {
        let before = store.released.len();
        store.set(
            object,
            key,
            AssociatedValue::Text("first".to_string()),
            AssociationPolicy::Retain,
        );
        store.set(
            object,
            key,
            AssociatedValue::Text("second".to_string()),
            AssociationPolicy::Retain,
        );
        let released_once = store.released.len() == before + 1
            && store.released.last()
                == Some(&AssociatedValue::Text("first".to_string()));
        store.set(
            object,
            key + 1,
            AssociatedValue::Int(7),
            AssociationPolicy::Assign,
        );
        let mid = store.released.len();
        store.set(
            object,
            key + 1,
            AssociatedValue::Int(8),
            AssociationPolicy::Assign,
        );
        released_once && store.released.len() == mid
    }

    /// `remove_all` releases retained values in ascending
    /// key order and skips Assign values.
    pub fn remove_all_releases_in_key_order(
        store: &mut AssociatedObjects,
        object: u64,
    ) -> bool {
        store.set(object, 30, AssociatedValue::Text("c".into()), AssociationPolicy::Retain);
        store.set(object, 10, AssociatedValue::Text("a".into()), AssociationPolicy::Retain);
        store.set(object, 20, AssociatedValue::Int(1), AssociationPolicy::Assign);
        let before = store.released.len();
        let removed = store.remove_all(object);
        removed == 3
            && store.released.len() == before + 2
            && store.released[before] == AssociatedValue::Text("a".into())
            && store.released[before + 1] == AssociatedValue::Text("c".into())
            && store.count_for(object) == 0
    }
}

// ---------------------------------------------------------------
// Dealloc ordering with weak zeroing
// ---------------------------------------------------------------

/// One step of an object's teardown, in the order it ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeallocStep4 {
    /// Associations released (count of values released).
    AssociationsReleased(usize),
    /// Weak references to the object zeroed (count).
    WeakRefsZeroed(usize),
    /// The object deallocated.
    Deallocated,
}

/// Runs the teardown order the runtime promises for one
/// object: associations release, weak references zero, then
/// the object deallocates. Weak reads through the sequencer
/// answer the object address while it lives and `None`
/// after zeroing.
#[derive(Debug, Default)]
pub struct DeallocSequencer4 {
    weak_targets: HashMap<u64, Vec<u64>>,
    zeroed: Vec<u64>,
}

impl DeallocSequencer4 {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a weak reference (by watcher id) to an object.
    pub fn watch(&mut self, object: u64, watcher: u64) {
        self.weak_targets.entry(object).or_default().push(watcher);
    }

    /// Read a weak reference: the object address while the
    /// object is alive and not zeroed, else `None`.
    pub fn read_weak(&self, memory: &ObjCMemory, object: u64) -> Option<u64> {
        if self.zeroed.contains(&object) || !memory.is_alive(object) {
            None
        } else {
            Some(object)
        }
    }

    /// Release an object to zero through the full teardown
    /// order. Returns the steps in the order they ran.
    /// Releasing a dead or unknown object is an error and
    /// runs no steps.
    pub fn release_to_zero(
        &mut self,
        memory: &mut ObjCMemory,
        store: &mut AssociatedObjects,
        object: u64,
    ) -> Result<Vec<DeallocStep4>, ObjCError> {
        if !memory.is_alive(object) {
            return Err(ObjCError::UnknownObject(object));
        }
        let mut steps = Vec::new();
        // 1. Associations release first, while the object is
        //    still alive to be identified.
        let released_before = store.released.len();
        store.remove_all(object);
        steps.push(DeallocStep4::AssociationsReleased(
            store.released.len() - released_before,
        ));
        // 2. Weak references zero before dealloc runs, so a
        //    weak read during dealloc already answers nil.
        let watchers = self.weak_targets.remove(&object).unwrap_or_default();
        if !self.zeroed.contains(&object) {
            self.zeroed.push(object);
        }
        steps.push(DeallocStep4::WeakRefsZeroed(watchers.len()));
        // 3. Dealloc: release until the count reaches zero.
        loop {
            if memory.objc_release(object)? {
                break;
            }
        }
        steps.push(DeallocStep4::Deallocated);
        Ok(steps)
    }
}

// ---------------------------------------------------------------
// Conformance and method caches
// ---------------------------------------------------------------

/// Conformance answers cached behind a generation counter.
/// Mutations that can change an answer (adopting a protocol,
/// adding a category, registering a class) go through the
/// cache's wrappers and bump the generation; entries from
/// older generations recompute on next use.
#[derive(Debug, Default)]
pub struct ConformanceCache4 {
    generation: u64,
    entries: HashMap<(String, String), (u64, bool)>,
    hits: usize,
    misses: usize,
    recomputes: usize,
}

impl ConformanceCache4 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// (hits, misses, recomputes after invalidation).
    pub fn stats(&self) -> (usize, usize, usize) {
        (self.hits, self.misses, self.recomputes)
    }

    pub fn adopt(
        &mut self,
        runtime: &mut ObjCRuntime,
        class_name: &str,
        protocol_name: &str,
    ) -> Result<(), ObjCError> {
        runtime.adopt_protocol(class_name, protocol_name)?;
        self.generation += 1;
        Ok(())
    }

    pub fn add_category(
        &mut self,
        runtime: &mut ObjCRuntime,
        class_name: &str,
        methods: Vec<ObjCMethod>,
    ) -> Result<(), ObjCError> {
        runtime.add_category(class_name, methods)?;
        self.generation += 1;
        Ok(())
    }

    /// Answer a conformance question, from the cache when
    /// the entry is current.
    pub fn conforms(
        &mut self,
        runtime: &ObjCRuntime,
        class_name: &str,
        protocol_name: &str,
    ) -> bool {
        let key = (class_name.to_string(), protocol_name.to_string());
        if let Some((gen, answer)) = self.entries.get(&key) {
            if *gen == self.generation {
                self.hits += 1;
                return *answer;
            }
            self.recomputes += 1;
        } else {
            self.misses += 1;
        }
        let answer = runtime.conforms_to_protocol(class_name, protocol_name);
        self.entries.insert(key, (self.generation, answer));
        answer
    }
}

/// Method IMPs cached per (class, selector) behind a
/// per-class generation. Adding or exchanging a method
/// through the wrappers bumps that class's generation, so a
/// cached IMP from before a swizzle is never served after it.
#[derive(Debug, Default)]
pub struct MethodCache4 {
    generations: HashMap<String, u64>,
    entries: HashMap<(String, String), (u64, u64)>,
    hits: usize,
    stale_refreshes: usize,
}

impl MethodCache4 {
    pub fn new() -> Self {
        Self::default()
    }

    /// (hits, refreshes after a generation bump).
    pub fn stats(&self) -> (usize, usize) {
        (self.hits, self.stale_refreshes)
    }

    fn bump(&mut self, class_name: &str) {
        *self.generations.entry(class_name.to_string()).or_insert(0) += 1;
    }

    pub fn add_method(
        &mut self,
        runtime: &mut ObjCRuntime,
        class_name: &str,
        method: ObjCMethod,
    ) -> Result<(), ObjCError> {
        runtime.add_method(class_name, method)?;
        self.bump(class_name);
        Ok(())
    }

    pub fn exchange(
        &mut self,
        runtime: &mut ObjCRuntime,
        class_name: &str,
        selector_a: &str,
        selector_b: &str,
    ) -> Result<(), ObjCError> {
        runtime.exchange_implementations(class_name, selector_a, selector_b)?;
        self.bump(class_name);
        Ok(())
    }

    /// The IMP for a selector, from the cache when current.
    pub fn imp(
        &mut self,
        runtime: &ObjCRuntime,
        class_name: &str,
        selector: &str,
    ) -> Result<u64, ObjCError> {
        let generation = self.generations.get(class_name).copied().unwrap_or(0);
        let key = (class_name.to_string(), selector.to_string());
        if let Some((gen, imp)) = self.entries.get(&key) {
            if *gen == generation {
                self.hits += 1;
                return Ok(*imp);
            }
            self.stale_refreshes += 1;
        }
        let imp = imp_of(runtime, class_name, selector)?;
        self.entries.insert(key, (generation, imp));
        Ok(imp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn method(name: &str, imp: u64) -> ObjCMethod {
        ObjCMethod {
            name: name.to_string(),
            types: "v@:".to_string(),
            imp,
            sel_ptr: 0,
        }
    }

    fn runtime_with_widget() -> ObjCRuntime {
        let mut runtime = ObjCRuntime::new();
        runtime.register_class("Widget", None);
        runtime.add_method("Widget", method("draw", 0x1000)).unwrap();
        runtime.add_method("Widget", method("drawFast", 0x2000)).unwrap();
        runtime
    }

    #[test]
    fn swizzle_audit_reports_exchanged_then_restored() {
        let mut runtime = runtime_with_widget();
        let mut ledger = SwizzleLedger4::new();
        ledger.exchange(&mut runtime, "Widget", "draw", "drawFast").unwrap();
        let findings = ledger.audit(&runtime);
        assert!(findings.iter().all(|f| matches!(f, SwizzleFinding4::Exchanged { .. })));
        assert_eq!(imp_of(&runtime, "Widget", "draw").unwrap(), 0x2000);
        // Swapping again restores the originals; the audit
        // says so instead of reporting a live swizzle.
        ledger.exchange(&mut runtime, "Widget", "draw", "drawFast").unwrap();
        let findings = ledger.audit(&runtime);
        assert!(findings.iter().all(|f| matches!(f, SwizzleFinding4::Restored { .. })));
        assert_eq!(imp_of(&runtime, "Widget", "draw").unwrap(), 0x1000);
    }

    #[test]
    fn swizzle_audit_catches_drift() {
        let mut runtime = runtime_with_widget();
        let mut ledger = SwizzleLedger4::new();
        ledger.exchange(&mut runtime, "Widget", "draw", "drawFast").unwrap();
        // Someone replaces the IMP outside the ledger.
        runtime.add_method("Widget", method("draw", 0x9999)).unwrap();
        let findings = ledger.audit(&runtime);
        assert!(findings.iter().any(|f| matches!(
            f,
            SwizzleFinding4::Drifted { selector, expected: 0x2000, found: 0x9999, .. } if selector == "draw"
        )));
    }

    #[test]
    fn association_policies_hold() {
        let mut store = AssociatedObjects::new();
        assert!(AssociationPolicy4::copy_isolates_snapshot(&mut store, 0xA0, 1));
        assert!(AssociationPolicy4::replace_releases_once(&mut store, 0xA0, 2));
        assert!(AssociationPolicy4::remove_all_releases_in_key_order(&mut store, 0xB0));
    }

    #[test]
    fn dealloc_order_releases_then_zeroes_then_deallocs() {
        let runtime = runtime_with_widget();
        let mut memory = ObjCMemory::new();
        let mut store = AssociatedObjects::new();
        let mut sequencer = DeallocSequencer4::new();
        let object = memory.objc_alloc(&runtime, "Widget").unwrap();
        memory.objc_retain(object).unwrap();
        store.set(object, 5, AssociatedValue::Text("tag".into()), AssociationPolicy::Retain);
        store.set(object, 6, AssociatedValue::Int(3), AssociationPolicy::Assign);
        sequencer.watch(object, 41);
        sequencer.watch(object, 42);
        assert_eq!(sequencer.read_weak(&memory, object), Some(object));
        let steps = sequencer.release_to_zero(&mut memory, &mut store, object).unwrap();
        assert_eq!(
            steps,
            vec![
                DeallocStep4::AssociationsReleased(1),
                DeallocStep4::WeakRefsZeroed(2),
                DeallocStep4::Deallocated,
            ]
        );
        assert_eq!(sequencer.read_weak(&memory, object), None);
        assert!(!memory.is_alive(object));
        assert_eq!(memory.deallocations(), &[object]);
        // A second release is an error and runs no steps.
        assert!(sequencer.release_to_zero(&mut memory, &mut store, object).is_err());
    }

    #[test]
    fn conformance_cache_invalidates_on_adopt() {
        let mut runtime = runtime_with_widget();
        runtime.register_protocol("Drawable", &["draw"], &[]);
        let mut cache = ConformanceCache4::new();
        assert!(!cache.conforms(&runtime, "Widget", "Drawable"));
        assert!(!cache.conforms(&runtime, "Widget", "Drawable"));
        cache.adopt(&mut runtime, "Widget", "Drawable").unwrap();
        // The stale false is recomputed, not served.
        assert!(cache.conforms(&runtime, "Widget", "Drawable"));
        let (hits, misses, recomputes) = cache.stats();
        assert_eq!((hits, misses, recomputes), (1, 1, 1));
        assert_eq!(cache.generation(), 1);
    }

    #[test]
    fn method_cache_never_serves_pre_swizzle_imp() {
        let mut runtime = runtime_with_widget();
        let mut cache = MethodCache4::new();
        assert_eq!(cache.imp(&runtime, "Widget", "draw").unwrap(), 0x1000);
        assert_eq!(cache.imp(&runtime, "Widget", "draw").unwrap(), 0x1000);
        cache.exchange(&mut runtime, "Widget", "draw", "drawFast").unwrap();
        assert_eq!(cache.imp(&runtime, "Widget", "draw").unwrap(), 0x2000);
        let (hits, stale) = cache.stats();
        assert_eq!((hits, stale), (1, 1));
        // A replaced method also refreshes.
        cache.add_method(&mut runtime, "Widget", method("draw", 0x3000)).unwrap();
        assert_eq!(cache.imp(&runtime, "Widget", "draw").unwrap(), 0x3000);
    }
}
