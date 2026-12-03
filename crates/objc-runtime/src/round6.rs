//! ObjC round 6 (Milestone 86): method-list flattening with
//! category precedence across the superclass chain, a
//! conformance cache invalidated by class-pair changes,
//! zeroing weak associations over the real object memory,
//! and a generation-stamped IMP cache.
//!
//! Flattening builds each class's effective method list
//! from its own methods plus its categories in load order
//! (last-loaded wins, per `merge_categories5`), then
//! resolves selectors subclass-first up the chain. The
//! flattened view is verified selector by selector against
//! the real runtime's `lookup_method` after the specs are
//! applied. The conformance cache stamps every answer with
//! the generation of each class in the resolved chain, so
//! a protocol adoption or a late-registered superclass
//! (a class-pair change) invalidates exactly the answers
//! that depended on it. Weak associations zero when their
//! value deallocates in `ObjCMemory`; retained associations
//! release in reverse insertion order when the host dies,
//! with a journal proving the counts. The IMP cache serves
//! a hit only while the class generation matches, so a
//! swizzle or category merge can never leave a stale IMP
//! behind.

use super::memory::ObjCMemory;
use super::round5::{merge_categories5, Category5};
use super::{ObjCError, ObjCMethod, ObjCRuntime};
use std::collections::HashMap;

// ---------------------------------------------------------------
// Method-list flattening with category precedence
// ---------------------------------------------------------------

/// One class as loaded: its own methods and its categories
/// in load order.
#[derive(Debug, Clone)]
pub struct ClassSpec6 {
    pub name: String,
    pub superclass: Option<String>,
    pub own: Vec<ObjCMethod>,
    pub categories: Vec<Category5>,
}

/// One flattened method: the winning IMP, the class that
/// defines it, and the source inside that class (`"class"`
/// or a category name).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlatMethod6 {
    pub selector: String,
    pub imp: u64,
    pub defining_class: String,
    pub source: String,
}

/// A superclass method shadowed by a subclass definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainShadow6 {
    pub selector: String,
    pub shadowed_class: String,
    pub winning_class: String,
}

/// The flattened view of one class chain.
#[derive(Debug, Clone)]
pub struct FlattenReport6 {
    /// Winning method per selector, in first-appearance
    /// order walking subclass-first.
    pub methods: Vec<FlatMethod6>,
    /// Superclass definitions hidden by subclass ones, in
    /// the order the shadowing was found.
    pub shadowed: Vec<ChainShadow6>,
    /// The resolved chain, subclass first.
    pub chain: Vec<String>,
}

fn merged_for_spec6(spec: &ClassSpec6) -> Vec<(ObjCMethod, String)> {
    let report = merge_categories5(&spec.own, &spec.categories);
    let provenance: HashMap<&str, &str> = report
        .provenance
        .iter()
        .map(|(sel, src)| (sel.as_str(), src.as_str()))
        .collect();
    report
        .merged
        .into_iter()
        .map(|method| {
            let source = provenance
                .get(method.name.as_str())
                .copied()
                .unwrap_or("class")
                .to_string();
            (method, source)
        })
        .collect()
}

/// Flatten the method lists for `class_name` from explicit
/// specs: each class's categories merge in load order, then
/// the chain resolves subclass-first. A superclass missing
/// from `specs` ends the chain. A cycle in the specs is an
/// error.
pub fn flatten_specs6(
    specs: &[ClassSpec6],
    class_name: &str,
) -> Result<FlattenReport6, ObjCError> {
    let by_name: HashMap<&str, &ClassSpec6> =
        specs.iter().map(|s| (s.name.as_str(), s)).collect();
    if !by_name.contains_key(class_name) {
        return Err(ObjCError::UnknownClass(class_name.to_string()));
    }
    let mut chain: Vec<String> = Vec::new();
    let mut current = Some(class_name.to_string());
    while let Some(name) = current {
        if chain.contains(&name) {
            return Err(ObjCError::UnknownClass(format!(
                "superclass cycle at {name}"
            )));
        }
        let Some(spec) = by_name.get(name.as_str()) else {
            break;
        };
        chain.push(name.clone());
        current = spec.superclass.clone();
    }

    let mut methods: Vec<FlatMethod6> = Vec::new();
    let mut shadowed: Vec<ChainShadow6> = Vec::new();
    let mut winners: HashMap<String, String> = HashMap::new();
    for class in &chain {
        let spec = by_name[class.as_str()];
        for (method, source) in merged_for_spec6(spec) {
            if let Some(winner) = winners.get(&method.name) {
                shadowed.push(ChainShadow6 {
                    selector: method.name.clone(),
                    shadowed_class: class.clone(),
                    winning_class: winner.clone(),
                });
            } else {
                winners.insert(method.name.clone(), class.clone());
                methods.push(FlatMethod6 {
                    selector: method.name.clone(),
                    imp: method.imp,
                    defining_class: class.clone(),
                    source,
                });
            }
        }
    }
    Ok(FlattenReport6 {
        methods,
        shadowed,
        chain,
    })
}

/// Apply specs to the real runtime (classes, methods, then
/// categories in load order) and verify every flattened
/// selector resolves through `lookup_method` to the
/// flattened IMP. Returns the number of selectors verified
/// across all specs.
pub fn apply_specs6(
    runtime: &mut ObjCRuntime,
    specs: &[ClassSpec6],
) -> Result<usize, ObjCError> {
    // Register superclasses before subclasses so chains
    // resolve by name.
    let mut pending: Vec<&ClassSpec6> = specs.iter().collect();
    let mut registered: Vec<String> = Vec::new();
    while !pending.is_empty() {
        let before = pending.len();
        pending.retain(|spec| {
            let ready = match &spec.superclass {
                None => true,
                Some(super_name) => {
                    registered.contains(super_name) || runtime.class_id(super_name).is_some()
                }
            };
            if ready {
                runtime.register_class(&spec.name, spec.superclass.as_deref());
                registered.push(spec.name.clone());
            }
            !ready
        });
        if pending.len() == before {
            // Cycle or missing superclass: register the rest
            // anyway; flatten_specs6 reports cycles.
            for spec in pending.drain(..) {
                runtime.register_class(&spec.name, spec.superclass.as_deref());
            }
        }
    }
    for spec in specs {
        for method in &spec.own {
            runtime.add_method(&spec.name, method.clone())?;
        }
        for category in &spec.categories {
            runtime.add_category(&spec.name, category.methods.clone())?;
        }
    }
    let mut verified = 0;
    for spec in specs {
        let report = flatten_specs6(specs, &spec.name)?;
        let class_id = runtime
            .class_id(&spec.name)
            .ok_or_else(|| ObjCError::UnknownClass(spec.name.clone()))?;
        for flat in &report.methods {
            let sel = runtime
                .selector_id(&flat.selector)
                .ok_or_else(|| ObjCError::UnknownSelector(flat.selector.clone()))?;
            // lookup_method is own-class only; walk the chain
            // the way dispatch does.
            let mut current = Some(class_id);
            let mut found = None;
            while let Some(id) = current {
                if let Some(method) = runtime.lookup_method(id, sel) {
                    found = Some(method);
                    break;
                }
                current = runtime
                    .class(id)
                    .and_then(|c| c.superclass.as_deref())
                    .and_then(|name| runtime.class_id(name));
            }
            let found = found.ok_or_else(|| ObjCError::NoMethod {
                class: spec.name.clone(),
                selector: flat.selector.clone(),
            })?;
            if found.imp != flat.imp {
                return Err(ObjCError::NoMethod {
                    class: spec.name.clone(),
                    selector: format!(
                        "{} (flattened IMP {:#x} from {}, runtime IMP {:#x})",
                        flat.selector, flat.imp, flat.defining_class, found.imp
                    ),
                });
            }
            verified += 1;
        }
    }
    Ok(verified)
}

// ---------------------------------------------------------------
// Conformance cache with class-pair invalidation
// ---------------------------------------------------------------

#[derive(Debug, Clone)]
struct ConformanceEntry6 {
    answer: bool,
    /// (class name, generation) for every class in the
    /// chain as resolved when the answer was computed.
    chain_stamp: Vec<(String, u64)>,
}

/// Protocol-conformance answers cached against the real
/// runtime. Every mutation goes through a wrapper that
/// bumps the mutated class's generation; a cached answer
/// is served only while every class in its chain stamp
/// still carries the stamped generation and the chain
/// itself resolves to the same classes. A superclass that
/// registers late (a class-pair change) lengthens the
/// chain and invalidates dependents.
#[derive(Debug, Default)]
pub struct ConformanceIndex6 {
    generations: HashMap<String, u64>,
    cache: HashMap<(String, String), ConformanceEntry6>,
    pub hits: usize,
    pub misses: usize,
    pub invalidations: usize,
}

impl ConformanceIndex6 {
    pub fn new() -> Self {
        Self::default()
    }

    fn generation(&self, class: &str) -> u64 {
        self.generations.get(class).copied().unwrap_or(0)
    }

    fn bump(&mut self, class: &str) {
        *self.generations.entry(class.to_string()).or_insert(0) += 1;
    }

    fn chain_of(&self, runtime: &ObjCRuntime, class: &str) -> Vec<String> {
        let mut chain = Vec::new();
        let mut current = runtime.class_id(class).map(|_| class.to_string());
        while let Some(name) = current {
            if chain.contains(&name) {
                break;
            }
            chain.push(name.clone());
            current = runtime
                .class_id(&name)
                .and_then(|id| runtime.class(id))
                .and_then(|c| c.superclass.clone())
                .filter(|super_name| runtime.class_id(super_name).is_some());
        }
        chain
    }

    /// Adopt a protocol through the real runtime and bump
    /// the class generation.
    pub fn adopt6(
        &mut self,
        runtime: &mut ObjCRuntime,
        class: &str,
        protocol: &str,
    ) -> Result<(), ObjCError> {
        runtime.adopt_protocol(class, protocol)?;
        self.bump(class);
        Ok(())
    }

    /// Register a class through the real runtime. Registering
    /// a superclass that subclasses already name is a
    /// class-pair change: the new class starts at generation
    /// 1 so chains that resolve through it stamp differently
    /// than chains that ended early.
    pub fn register_class6(
        &mut self,
        runtime: &mut ObjCRuntime,
        name: &str,
        superclass: Option<&str>,
    ) {
        let existed = runtime.class_id(name).is_some();
        runtime.register_class(name, superclass);
        if !existed {
            self.bump(name);
        }
    }

    /// Cached conformance query. The answer always agrees
    /// with `runtime.conforms_to_protocol` at query time.
    pub fn conforms6(
        &mut self,
        runtime: &ObjCRuntime,
        class: &str,
        protocol: &str,
    ) -> bool {
        let chain = self.chain_of(runtime, class);
        let stamp: Vec<(String, u64)> = chain
            .iter()
            .map(|name| (name.clone(), self.generation(name)))
            .collect();
        let key = (class.to_string(), protocol.to_string());
        if let Some(entry) = self.cache.get(&key) {
            if entry.chain_stamp == stamp {
                self.hits += 1;
                return entry.answer;
            }
            self.invalidations += 1;
        }
        self.misses += 1;
        let answer = runtime.conforms_to_protocol(class, protocol);
        self.cache.insert(
            key,
            ConformanceEntry6 {
                answer,
                chain_stamp: stamp,
            },
        );
        answer
    }
}

// ---------------------------------------------------------------
// Weak associations over ObjCMemory
// ---------------------------------------------------------------

/// Association policy for [`WeakAssoc6`]. `Weak` is the
/// zeroing policy the stock association API lacks: the
/// association reads nil once the value deallocates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssocPolicy6 {
    Assign,
    Retain,
    Copy,
    Weak,
}

#[derive(Debug, Clone)]
struct AssocEntry6 {
    key: u64,
    value: u64,
    policy: AssocPolicy6,
}

/// One release performed by [`WeakAssoc6`]: the key, the
/// value released, and whether that release deallocated it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AssocRelease6 {
    pub key: u64,
    pub value: u64,
    pub deallocated: bool,
}

/// Associated objects whose retain behavior runs through
/// the real [`ObjCMemory`]: Retain and Copy retain the
/// value, replacement releases the old retained value,
/// Weak reads nil after the value deallocates, and host
/// deallocation releases retained associations in reverse
/// insertion order.
#[derive(Debug, Default)]
pub struct WeakAssoc6 {
    entries: HashMap<u64, Vec<AssocEntry6>>,
    pub zeroed: usize,
    pub releases: Vec<AssocRelease6>,
}

impl WeakAssoc6 {
    pub fn new() -> Self {
        Self::default()
    }

    fn release_value(
        &mut self,
        memory: &mut ObjCMemory,
        key: u64,
        value: u64,
        policy: AssocPolicy6,
    ) {
        if matches!(policy, AssocPolicy6::Retain | AssocPolicy6::Copy) {
            if let Ok(deallocated) = memory.objc_release(value) {
                self.releases.push(AssocRelease6 {
                    key,
                    value,
                    deallocated,
                });
            }
        }
    }

    /// Set an association. Retain/Copy retain the new value
    /// before releasing any replaced retained value, so
    /// setting a value onto itself never deallocates it.
    pub fn set6(
        &mut self,
        memory: &mut ObjCMemory,
        host: u64,
        key: u64,
        value: u64,
        policy: AssocPolicy6,
    ) -> Result<(), ObjCError> {
        if matches!(policy, AssocPolicy6::Retain | AssocPolicy6::Copy) {
            memory.objc_retain(value)?;
        }
        let list = self.entries.entry(host).or_default();
        if let Some(pos) = list.iter().position(|e| e.key == key) {
            let old = list.remove(pos);
            self.release_value(memory, key, old.value, old.policy);
        }
        self.entries.entry(host).or_default().push(AssocEntry6 {
            key,
            value,
            policy,
        });
        Ok(())
    }

    /// Read an association. A Weak association whose value
    /// has deallocated reads nil and is dropped (zeroed).
    pub fn get6(&mut self, memory: &ObjCMemory, host: u64, key: u64) -> Option<u64> {
        let list = self.entries.get_mut(&host)?;
        let pos = list.iter().position(|e| e.key == key)?;
        let entry = &list[pos];
        if entry.policy == AssocPolicy6::Weak && !memory.is_alive(entry.value) {
            list.remove(pos);
            self.zeroed += 1;
            return None;
        }
        Some(entry.value)
    }

    /// Remove one association, releasing a retained value.
    pub fn remove6(&mut self, memory: &mut ObjCMemory, host: u64, key: u64) -> bool {
        let Some(list) = self.entries.get_mut(&host) else {
            return false;
        };
        let Some(pos) = list.iter().position(|e| e.key == key) else {
            return false;
        };
        let old = list.remove(pos);
        self.release_value(memory, key, old.value, old.policy);
        true
    }

    /// The host deallocated: release its retained
    /// associations in reverse insertion order. Returns the
    /// releases performed.
    pub fn host_dealloc6(
        &mut self,
        memory: &mut ObjCMemory,
        host: u64,
    ) -> Vec<AssocRelease6> {
        let before = self.releases.len();
        if let Some(list) = self.entries.remove(&host) {
            for entry in list.iter().rev() {
                self.release_value(memory, entry.key, entry.value, entry.policy);
            }
        }
        self.releases[before..].to_vec()
    }

    pub fn count_for(&self, host: u64) -> usize {
        self.entries.get(&host).map_or(0, |l| l.len())
    }
}

// ---------------------------------------------------------------
// Generation-stamped IMP cache
// ---------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct ImpEntry6 {
    imp: u64,
    generation: u64,
}

/// An IMP cache keyed by (class, selector). A hit is served
/// only while the class generation matches the entry's
/// stamp; mutations performed through the wrappers (or
/// reported with [`ImpCache6::note_mutation6`]) bump the
/// generation and force re-resolution through the real
/// runtime.
#[derive(Debug, Default)]
pub struct ImpCache6 {
    generations: HashMap<String, u64>,
    entries: HashMap<(String, String), ImpEntry6>,
    pub hits: usize,
    pub misses: usize,
    pub stale: usize,
}

impl ImpCache6 {
    pub fn new() -> Self {
        Self::default()
    }

    fn generation(&self, class: &str) -> u64 {
        self.generations.get(class).copied().unwrap_or(0)
    }

    /// Record that a class's method list changed outside
    /// the wrappers (a category load, a swizzle, a dynamic
    /// resolution).
    pub fn note_mutation6(&mut self, class: &str) {
        *self.generations.entry(class.to_string()).or_insert(0) += 1;
    }

    /// Resolve a selector to its IMP through the cache.
    /// Returns None when the runtime has no such method.
    pub fn resolve6(
        &mut self,
        runtime: &ObjCRuntime,
        class: &str,
        selector: &str,
    ) -> Option<u64> {
        let generation = self.generation(class);
        let key = (class.to_string(), selector.to_string());
        if let Some(entry) = self.entries.get(&key) {
            if entry.generation == generation {
                self.hits += 1;
                return Some(entry.imp);
            }
            self.stale += 1;
        }
        self.misses += 1;
        let sel = runtime.selector_id(selector)?;
        // Walk the superclass chain the way dispatch does;
        // lookup_method alone is own-class only.
        let mut current = runtime.class_id(class);
        let mut imp = None;
        while let Some(id) = current {
            if let Some(method) = runtime.lookup_method(id, sel) {
                imp = Some(method.imp);
                break;
            }
            current = runtime
                .class(id)
                .and_then(|c| c.superclass.as_deref())
                .and_then(|name| runtime.class_id(name));
        }
        let imp = imp?;
        self.entries.insert(
            key,
            ImpEntry6 {
                imp,
                generation,
            },
        );
        Some(imp)
    }

    /// Exchange two implementations through the real runtime
    /// and bump the class generation.
    pub fn swizzle6(
        &mut self,
        runtime: &mut ObjCRuntime,
        class: &str,
        first: &str,
        second: &str,
    ) -> Result<(), ObjCError> {
        runtime.exchange_implementations(class, first, second)?;
        self.note_mutation6(class);
        Ok(())
    }

    /// Add a category through the real runtime and bump the
    /// class generation.
    pub fn add_category6(
        &mut self,
        runtime: &mut ObjCRuntime,
        class: &str,
        methods: Vec<ObjCMethod>,
    ) -> Result<(), ObjCError> {
        runtime.add_category(class, methods)?;
        self.note_mutation6(class);
        Ok(())
    }

    pub fn entry_count(&self) -> usize {
        self.entries.len()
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

    fn specs() -> Vec<ClassSpec6> {
        vec![
            ClassSpec6 {
                name: "Root".to_string(),
                superclass: None,
                own: vec![method("describe", 0x100), method("rootOnly", 0x101)],
                categories: vec![Category5 {
                    name: "RootExtras".to_string(),
                    methods: vec![method("describe", 0x102)],
                }],
            },
            ClassSpec6 {
                name: "Mid".to_string(),
                superclass: Some("Root".to_string()),
                own: vec![method("describe", 0x200), method("midOnly", 0x201)],
                categories: vec![
                    Category5 {
                        name: "MidFirst".to_string(),
                        methods: vec![method("tune", 0x202)],
                    },
                    Category5 {
                        name: "MidSecond".to_string(),
                        methods: vec![method("tune", 0x203)],
                    },
                ],
            },
            ClassSpec6 {
                name: "Leaf".to_string(),
                superclass: Some("Mid".to_string()),
                own: vec![method("leafOnly", 0x300)],
                categories: vec![Category5 {
                    name: "LeafExtras".to_string(),
                    methods: vec![method("describe", 0x301)],
                }],
            },
        ]
    }

    #[test]
    fn flattening_applies_category_and_chain_precedence() {
        let specs = specs();
        let report = flatten_specs6(&specs, "Leaf").unwrap();
        assert_eq!(report.chain, vec!["Leaf", "Mid", "Root"]);
        let by_sel: HashMap<&str, &FlatMethod6> = report
            .methods
            .iter()
            .map(|m| (m.selector.as_str(), m))
            .collect();
        // Leaf's category beats Mid's own method and Root's
        // category for describe.
        assert_eq!(by_sel["describe"].imp, 0x301);
        assert_eq!(by_sel["describe"].defining_class, "Leaf");
        assert_eq!(by_sel["describe"].source, "LeafExtras");
        // MidSecond loaded after MidFirst, so its tune wins.
        assert_eq!(by_sel["tune"].imp, 0x203);
        assert_eq!(by_sel["tune"].source, "MidSecond");
        assert_eq!(by_sel["rootOnly"].defining_class, "Root");
        assert_eq!(by_sel["midOnly"].defining_class, "Mid");
        assert_eq!(by_sel["leafOnly"].imp, 0x300);
        // describe shadowed at Mid and Root.
        assert_eq!(report.shadowed.len(), 2);
        assert!(report
            .shadowed
            .iter()
            .all(|s| s.selector == "describe" && s.winning_class == "Leaf"));
        // Root alone: its category wins over its own method.
        let root = flatten_specs6(&specs, "Root").unwrap();
        let describe = root
            .methods
            .iter()
            .find(|m| m.selector == "describe")
            .unwrap();
        assert_eq!(describe.imp, 0x102);
        assert_eq!(describe.source, "RootExtras");
        assert!(flatten_specs6(&specs, "Nope").is_err());
    }

    #[test]
    fn applied_specs_verify_against_runtime_dispatch() {
        let specs = specs();
        let mut runtime = ObjCRuntime::new();
        let verified = apply_specs6(&mut runtime, &specs).unwrap();
        // Root: describe, rootOnly. Mid: describe, midOnly,
        // tune, rootOnly. Leaf: leafOnly, describe, midOnly,
        // tune, rootOnly. 2 + 4 + 5 = 11.
        assert_eq!(verified, 11);
        let leaf = runtime.class_id("Leaf").unwrap();
        let sel = runtime.selector_id("describe").unwrap();
        assert_eq!(runtime.lookup_method(leaf, sel).unwrap().imp, 0x301);
        // tune is defined on Mid; resolve it through the
        // chain with the IMP cache.
        let mut cache = ImpCache6::new();
        assert_eq!(cache.resolve6(&runtime, "Leaf", "tune"), Some(0x203));
        assert_eq!(cache.resolve6(&runtime, "Leaf", "rootOnly"), Some(0x101));
    }

    #[test]
    fn conformance_cache_invalidates_on_adoption_and_pair_change() {
        let mut runtime = ObjCRuntime::new();
        let mut index = ConformanceIndex6::new();
        runtime.register_protocol("Drawable", &["draw"], &[]);
        // Child registered before its superclass exists.
        index.register_class6(&mut runtime, "Child", Some("Base"));
        assert!(!index.conforms6(&runtime, "Child", "Drawable"));
        assert_eq!(index.misses, 1);
        assert!(!index.conforms6(&runtime, "Child", "Drawable"));
        assert_eq!(index.hits, 1);
        // The superclass registers late (class-pair change)
        // and adopts: Child's cached answer must not survive.
        index.register_class6(&mut runtime, "Base", None);
        index.adopt6(&mut runtime, "Base", "Drawable").unwrap();
        assert!(index.conforms6(&runtime, "Child", "Drawable"));
        assert_eq!(index.invalidations, 1);
        assert!(index.conforms6(&runtime, "Child", "Drawable"));
        assert_eq!(index.hits, 2);
        // An unrelated class's adoption does not invalidate.
        index.register_class6(&mut runtime, "Other", None);
        runtime.register_protocol("Sized", &[], &[]);
        index.adopt6(&mut runtime, "Other", "Sized").unwrap();
        assert!(index.conforms6(&runtime, "Child", "Drawable"));
        assert_eq!(index.hits, 3);
        assert_eq!(index.invalidations, 1);
        // Direct adoption on Child invalidates and re-answers.
        index.adopt6(&mut runtime, "Child", "Sized").unwrap();
        assert!(index.conforms6(&runtime, "Child", "Sized"));
        assert_eq!(index.invalidations, 1); // new key: a miss, not an invalidation
    }

    #[test]
    fn weak_associations_zero_and_retained_release_in_reverse() {
        let mut runtime = ObjCRuntime::new();
        runtime.register_class("Thing", None);
        let mut memory = ObjCMemory::new();
        let host = memory.objc_alloc(&runtime, "Thing").unwrap();
        let a = memory.objc_alloc(&runtime, "Thing").unwrap();
        let b = memory.objc_alloc(&runtime, "Thing").unwrap();
        let c = memory.objc_alloc(&runtime, "Thing").unwrap();
        let mut assoc = WeakAssoc6::new();
        assoc
            .set6(&mut memory, host, 1, a, AssocPolicy6::Retain)
            .unwrap();
        assoc
            .set6(&mut memory, host, 2, b, AssocPolicy6::Weak)
            .unwrap();
        assoc
            .set6(&mut memory, host, 3, c, AssocPolicy6::Copy)
            .unwrap();
        assert_eq!(memory.retain_count(a), Some(2));
        assert_eq!(memory.retain_count(b), Some(1));
        assert_eq!(memory.retain_count(c), Some(2));
        assert_eq!(assoc.get6(&memory, host, 2), Some(b));
        // b deallocates: the weak association zeroes.
        assert!(memory.objc_release(b).unwrap());
        assert_eq!(assoc.get6(&memory, host, 2), None);
        assert_eq!(assoc.zeroed, 1);
        assert_eq!(assoc.count_for(host), 2);
        // Replacing a retained value releases the old one.
        let d = memory.objc_alloc(&runtime, "Thing").unwrap();
        assoc
            .set6(&mut memory, host, 1, d, AssocPolicy6::Retain)
            .unwrap();
        assert_eq!(memory.retain_count(a), Some(1));
        assert_eq!(memory.retain_count(d), Some(2));
        // Host death releases in reverse insertion order.
        // The key-1 replacement re-inserted d last, so d
        // releases before c.
        let releases = assoc.host_dealloc6(&mut memory, host);
        assert_eq!(releases.len(), 2);
        assert_eq!(releases[0].key, 1);
        assert_eq!(releases[0].value, d);
        assert_eq!(releases[1].key, 3);
        assert_eq!(releases[1].value, c);
        assert_eq!(memory.retain_count(c), Some(1));
        assert_eq!(memory.retain_count(d), Some(1));
        // Setting a retained value onto itself is safe.
        assoc
            .set6(&mut memory, host, 9, a, AssocPolicy6::Retain)
            .unwrap();
        assoc
            .set6(&mut memory, host, 9, a, AssocPolicy6::Retain)
            .unwrap();
        assert_eq!(memory.retain_count(a), Some(2));
        assert!(assoc.remove6(&mut memory, host, 9));
        assert_eq!(memory.retain_count(a), Some(1));
        assert!(!assoc.remove6(&mut memory, host, 9));
    }

    #[test]
    fn imp_cache_never_serves_stale_after_swizzle_or_category() {
        let mut runtime = ObjCRuntime::new();
        runtime.register_class("Greeter", None);
        runtime
            .add_method("Greeter", method("hello", 0x10))
            .unwrap();
        runtime
            .add_method("Greeter", method("goodbye", 0x20))
            .unwrap();
        let mut cache = ImpCache6::new();
        assert_eq!(cache.resolve6(&runtime, "Greeter", "hello"), Some(0x10));
        assert_eq!(cache.resolve6(&runtime, "Greeter", "hello"), Some(0x10));
        assert_eq!(cache.hits, 1);
        assert_eq!(cache.misses, 1);
        // Swizzle through the wrapper: the next resolve sees
        // the exchanged IMP.
        cache
            .swizzle6(&mut runtime, "Greeter", "hello", "goodbye")
            .unwrap();
        assert_eq!(cache.resolve6(&runtime, "Greeter", "hello"), Some(0x20));
        assert_eq!(cache.stale, 1);
        assert_eq!(cache.resolve6(&runtime, "Greeter", "goodbye"), Some(0x10));
        // A category replacing hello is visible immediately.
        cache
            .add_category6(&mut runtime, "Greeter", vec![method("hello", 0x30)])
            .unwrap();
        assert_eq!(cache.resolve6(&runtime, "Greeter", "hello"), Some(0x30));
        // Unknown selector and class resolve to None.
        assert_eq!(cache.resolve6(&runtime, "Greeter", "nope"), None);
        assert_eq!(cache.resolve6(&runtime, "Nope", "hello"), None);
        // A mutation reported manually also invalidates.
        runtime
            .add_method("Greeter", method("hello", 0x40))
            .unwrap();
        cache.note_mutation6("Greeter");
        assert_eq!(cache.resolve6(&runtime, "Greeter", "hello"), Some(0x40));
    }
}
