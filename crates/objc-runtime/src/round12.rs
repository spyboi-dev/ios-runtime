//! Round 12: versioned-bucket IMP caching, generation-safe weak side
//! table, method-list uniquing into a dispatch table, retain-count
//! saturation with a side table.

use std::collections::HashMap;

use crate::round8::find_method8;
use crate::{ObjCError, ObjCMethod, ObjCRuntime};

// ---------- Versioned-bucket IMP cache ----------

#[derive(Debug, Clone)]
struct BucketWay12 {
    selector: String,
    imp: u64,
    found_in: String,
    negative: bool,
    selector_version: u64,
    class_version: u64,
    last_used: u64,
    hits: u32,
}

#[derive(Debug)]
struct ClassBuckets12 {
    buckets: Vec<[Option<BucketWay12>; 2]>,
    version: u64,
    entries: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BucketCacheStats12 {
    pub hits: u64,
    pub misses: u64,
    pub stale: u64,
    pub negative_hits: u64,
    pub fills: u64,
    pub evictions: u64,
    pub grows: u64,
}

fn selector_hash12(selector: &str) -> u64 {
    // FNV-1a; bucket placement only needs stability, not secrecy.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in selector.bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Two-way set-associative IMP cache keyed by (class, selector). Each way
/// stamps the selector version and class version at fill time. Changing
/// one selector bumps only that selector's version, so only its entries
/// go stale; every other bucket keeps hitting. Negative entries cache a
/// missing selector against the same versions and die when a method is
/// added. Resolution walks the superclass chain through `find_method8`.
#[derive(Debug)]
pub struct VersionedImpCache12 {
    classes: HashMap<String, ClassBuckets12>,
    selector_versions: HashMap<(String, String), u64>,
    tick: u64,
    pub stats: BucketCacheStats12,
}

impl Default for VersionedImpCache12 {
    fn default() -> Self {
        Self::new12()
    }
}

impl VersionedImpCache12 {
    pub fn new12() -> Self {
        Self {
            classes: HashMap::new(),
            selector_versions: HashMap::new(),
            tick: 0,
            stats: BucketCacheStats12::default(),
        }
    }

    fn selector_version12(&self, class: &str, selector: &str) -> u64 {
        self.selector_versions
            .get(&(class.to_string(), selector.to_string()))
            .copied()
            .unwrap_or(0)
    }

    fn class_buckets12(&mut self, class: &str) -> &mut ClassBuckets12 {
        self.classes.entry(class.to_string()).or_insert_with(|| ClassBuckets12 {
            buckets: vec![[None, None]; 16],
            version: 0,
            entries: 0,
        })
    }

    /// Versions stamped on the cached entry for (class, selector), when a
    /// way currently holds it.
    pub fn bucket_version12(&self, class: &str, selector: &str) -> Option<(u64, u64)> {
        let buckets = self.classes.get(class)?;
        let index = (selector_hash12(selector) as usize) & (buckets.buckets.len() - 1);
        for way in &buckets.buckets[index] {
            if let Some(entry) = way {
                if entry.selector == selector {
                    return Some((entry.selector_version, entry.class_version));
                }
            }
        }
        None
    }

    pub fn bucket_count12(&self, class: &str) -> usize {
        self.classes.get(class).map(|c| c.buckets.len()).unwrap_or(0)
    }

    /// Bump one selector's version for a class and every subclass, since
    /// subclass caches may hold the inherited IMP.
    pub fn note_method_change12(&mut self, runtime: &ObjCRuntime, class: &str, selector: &str) {
        let mut targets: Vec<String> = vec![class.to_string()];
        let mut frontier: Vec<String> = vec![class.to_string()];
        while let Some(parent) = frontier.pop() {
            for candidate in &runtime.classes {
                if candidate.superclass.as_deref() == Some(parent.as_str())
                    && !targets.contains(&candidate.name)
                {
                    targets.push(candidate.name.clone());
                    frontier.push(candidate.name.clone());
                }
            }
        }
        for target in targets {
            *self
                .selector_versions
                .entry((target, selector.to_string()))
                .or_insert(0) += 1;
        }
    }

    /// Bump a class's version: every entry for the class goes stale.
    pub fn note_class_change12(&mut self, class: &str) {
        self.class_buckets12(class).version += 1;
    }

    /// Add a method through the runtime and invalidate precisely the
    /// entries the change can affect.
    pub fn add_method12(
        &mut self,
        runtime: &mut ObjCRuntime,
        class: &str,
        method: ObjCMethod,
    ) -> Result<(), ObjCError> {
        let selector = method.name.clone();
        runtime.add_method(class, method)?;
        self.note_method_change12(runtime, class, &selector);
        Ok(())
    }

    /// Swizzle two methods and invalidate both selectors.
    pub fn exchange12(
        &mut self,
        runtime: &mut ObjCRuntime,
        class: &str,
        selector_a: &str,
        selector_b: &str,
    ) -> Result<(), ObjCError> {
        runtime.exchange_implementations(class, selector_a, selector_b)?;
        self.note_method_change12(runtime, class, selector_a);
        self.note_method_change12(runtime, class, selector_b);
        Ok(())
    }

    fn grow12(&mut self, class: &str) {
        let buckets = self.class_buckets12(class);
        let new_len = buckets.buckets.len() * 2;
        let mut next: Vec<[Option<BucketWay12>; 2]> = vec![[None, None]; new_len];
        for pair in buckets.buckets.drain(..) {
            for way in pair {
                if let Some(entry) = way {
                    let index = (selector_hash12(&entry.selector) as usize) & (new_len - 1);
                    if next[index][0].is_none() {
                        next[index][0] = Some(entry);
                    } else if next[index][1].is_none() {
                        next[index][1] = Some(entry);
                    }
                }
            }
        }
        buckets.buckets = next;
        self.stats.grows += 1;
    }

    /// Resolve (class, selector) to an IMP through the cache. Returns the
    /// IMP and the class that defines it, or None for a missing selector
    /// (including a negative-cache hit).
    pub fn resolve12(
        &mut self,
        runtime: &ObjCRuntime,
        class: &str,
        selector: &str,
    ) -> Option<(u64, String)> {
        self.tick += 1;
        let tick = self.tick;
        let selector_version = self.selector_version12(class, selector);
        let (class_version, bucket_len) = {
            let buckets = self.class_buckets12(class);
            (buckets.version, buckets.buckets.len())
        };
        let index = (selector_hash12(selector) as usize) & (bucket_len - 1);
        let mut hit: Option<Option<(u64, String)>> = None;
        let mut stale_here = 0u64;
        {
            let buckets = self.class_buckets12(class);
            for way in buckets.buckets[index].iter_mut() {
                if let Some(entry) = way {
                    if entry.selector != selector {
                        continue;
                    }
                    if entry.selector_version == selector_version
                        && entry.class_version == class_version
                    {
                        entry.last_used = tick;
                        entry.hits += 1;
                        hit = Some(if entry.negative {
                            None
                        } else {
                            Some((entry.imp, entry.found_in.clone()))
                        });
                        break;
                    }
                    stale_here += 1;
                }
            }
        }
        self.stats.stale += stale_here;
        if let Some(result) = hit {
            return match result {
                Some(found) => {
                    self.stats.hits += 1;
                    Some(found)
                }
                None => {
                    self.stats.negative_hits += 1;
                    None
                }
            };
        }
        self.stats.misses += 1;
        let found = find_method8(runtime, class, selector);
        let (imp, found_in, negative) = match &found {
            Some((method, owner)) => (method.imp, owner.clone(), false),
            None => (0, String::new(), true),
        };
        let entry = BucketWay12 {
            selector: selector.to_string(),
            imp,
            found_in: found_in.clone(),
            negative,
            selector_version,
            class_version,
            last_used: tick,
            hits: 0,
        };
        let mut evicted = false;
        let mut grew = false;
        {
            let buckets = self.class_buckets12(class);
            let pair = &mut buckets.buckets[index];
            let stale_way = pair.iter().position(|way| {
                way.as_ref().is_some_and(|e| {
                    e.selector_version != selector_version || e.class_version != class_version
                })
            });
            let empty_way = pair.iter().position(|way| way.is_none());
            let same_way = pair
                .iter()
                .position(|way| way.as_ref().is_some_and(|e| e.selector == selector));
            let target = same_way.or(stale_way).or(empty_way).unwrap_or_else(|| {
                evicted = true;
                let hot = |e: &BucketWay12| e.hits >= 4;
                match (&pair[0], &pair[1]) {
                    (Some(a), Some(b)) if hot(a) && !hot(b) => 1,
                    (Some(a), Some(b)) if hot(b) && !hot(a) => 0,
                    (Some(a), Some(b)) => usize::from(a.last_used > b.last_used),
                    _ => 0,
                }
            });
            if pair[target].is_none() {
                buckets.entries += 1;
            }
            pair[target] = Some(entry);
            if buckets.entries * 4 > buckets.buckets.len() * 2 * 3 {
                grew = true;
            }
        }
        if evicted {
            self.stats.evictions += 1;
        }
        self.stats.fills += 1;
        if grew {
            self.grow12(class);
        }
        found.map(|(method, owner)| (method.imp, owner))
    }
}

// ---------- Generation-safe weak side table ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeakObjectState12 {
    Alive,
    Deallocating,
    Dead,
}

#[derive(Debug, Clone)]
struct WeakObject12 {
    generation: u64,
    state: WeakObjectState12,
    weak_count: usize,
}

#[derive(Debug, Clone, Copy)]
struct WeakSlot12 {
    object: u64,
    generation: u64,
}

/// Weak side table with two-phase dealloc and address generations.
/// `begin_dealloc12` blocks weak retains at once (a retain during dealloc
/// must fail), while plain weak loads still see the object until
/// `finish_dealloc12` zeroes its slots. A recycled address registers with
/// a fresh generation, so slots from the previous life stay nil instead
/// of resurrecting onto the new object.
#[derive(Debug, Default)]
pub struct WeakSideTable12 {
    objects: HashMap<u64, WeakObject12>,
    slots: HashMap<u64, WeakSlot12>,
    next_generation: u64,
    pub retained_loads: u64,
    pub zeroed_slots: u64,
}

impl WeakSideTable12 {
    pub fn new12() -> Self {
        Self::default()
    }

    /// Register a live object at `object`. Returns its generation; a
    /// re-registered (recycled) address gets a new one.
    pub fn register_object12(&mut self, object: u64) -> u64 {
        self.next_generation += 1;
        let generation = self.next_generation;
        self.objects.insert(
            object,
            WeakObject12 {
                generation,
                state: WeakObjectState12::Alive,
                weak_count: 0,
            },
        );
        generation
    }

    pub fn generation12(&self, object: u64) -> Option<u64> {
        self.objects.get(&object).map(|record| record.generation)
    }

    pub fn state12(&self, object: u64) -> Option<WeakObjectState12> {
        self.objects.get(&object).map(|record| record.state)
    }

    pub fn weak_count12(&self, object: u64) -> usize {
        self.objects.get(&object).map(|record| record.weak_count).unwrap_or(0)
    }

    fn detach_slot12(&mut self, slot: u64) {
        if let Some(old) = self.slots.remove(&slot) {
            if let Some(record) = self.objects.get_mut(&old.object) {
                if record.generation == old.generation && record.weak_count > 0 {
                    record.weak_count -= 1;
                }
            }
        }
    }

    /// Store `object` into weak slot `slot`. Storing a deallocating, dead
    /// or unknown object stores nil. Returns true when stored.
    pub fn store_weak12(&mut self, slot: u64, object: u64) -> bool {
        self.detach_slot12(slot);
        let Some(record) = self.objects.get_mut(&object) else {
            return false;
        };
        if record.state != WeakObjectState12::Alive {
            return false;
        }
        let generation = record.generation;
        record.weak_count += 1;
        self.slots.insert(slot, WeakSlot12 { object, generation });
        true
    }

    /// Plain weak load: the object while alive or deallocating, nil once
    /// its slots are zeroed or its address was recycled.
    pub fn load_weak12(&self, slot: u64) -> Option<u64> {
        let slot = self.slots.get(&slot)?;
        let record = self.objects.get(&slot.object)?;
        if record.generation != slot.generation || record.state == WeakObjectState12::Dead {
            return None;
        }
        Some(slot.object)
    }

    /// Weak load with retain: succeeds only while the object is alive.
    pub fn load_weak_retained12(&mut self, slot: u64) -> Option<u64> {
        let object = self.load_weak12(slot)?;
        if self.state12(object) != Some(WeakObjectState12::Alive) {
            return None;
        }
        self.retained_loads += 1;
        Some(object)
    }

    pub fn begin_dealloc12(&mut self, object: u64) -> bool {
        match self.objects.get_mut(&object) {
            Some(record) if record.state == WeakObjectState12::Alive => {
                record.state = WeakObjectState12::Deallocating;
                true
            }
            _ => false,
        }
    }

    /// Zero every slot naming `object`'s current generation. Returns how
    /// many slots were zeroed.
    pub fn finish_dealloc12(&mut self, object: u64) -> usize {
        let Some(record) = self.objects.get_mut(&object) else {
            return 0;
        };
        if record.state == WeakObjectState12::Dead {
            return 0;
        }
        let generation = record.generation;
        record.state = WeakObjectState12::Dead;
        record.weak_count = 0;
        let before = self.slots.len();
        self.slots
            .retain(|_, slot| !(slot.object == object && slot.generation == generation));
        let zeroed = before - self.slots.len();
        self.zeroed_slots += zeroed as u64;
        zeroed
    }

    pub fn unregister_slot12(&mut self, slot: u64) {
        self.detach_slot12(slot);
    }
}

// ---------- Method-list uniquing ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MethodDef12 {
    pub selector: String,
    pub types: String,
    pub imp: u64,
}

#[derive(Debug, Clone)]
pub struct MethodList12 {
    pub source: String,
    /// Higher wins across lists; ties go to the later list.
    pub priority: i32,
    pub methods: Vec<MethodDef12>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UniqueEntry12 {
    pub def: MethodDef12,
    pub source: String,
    pub shadowed: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeConflict12 {
    pub selector: String,
    pub winner_source: String,
    pub winner_types: String,
    pub shadowed_source: String,
    pub shadowed_types: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UniqueError12 {
    DuplicateInList { source: String, selector: String },
    NullImp { source: String, selector: String },
}

/// A uniqued, selector-sorted dispatch table with binary-search lookup.
#[derive(Debug, Clone)]
pub struct UniqueMethodTable12 {
    entries: Vec<UniqueEntry12>,
    pub conflicts: Vec<TypeConflict12>,
}

impl UniqueMethodTable12 {
    pub fn len12(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty12(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn selectors12(&self) -> Vec<&str> {
        self.entries.iter().map(|entry| entry.def.selector.as_str()).collect()
    }

    /// Binary-search lookup; also returns the probe count so callers can
    /// see the logarithmic cost.
    pub fn lookup_probes12(&self, selector: &str) -> (Option<&UniqueEntry12>, usize) {
        let mut probes = 0usize;
        let mut lo = 0usize;
        let mut hi = self.entries.len();
        while lo < hi {
            let mid = (lo + hi) / 2;
            probes += 1;
            match self.entries[mid].def.selector.as_str().cmp(selector) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => return (Some(&self.entries[mid]), probes),
            }
        }
        (None, probes)
    }

    pub fn lookup12(&self, selector: &str) -> Option<&UniqueEntry12> {
        self.lookup_probes12(selector).0
    }
}

/// Merge method lists into one dispatch table. A duplicate selector
/// inside a single list is an error (the runtime cannot guess which
/// definition the list meant); across lists the highest-priority
/// definition wins and a type-encoding disagreement with a shadowed
/// definition is reported as a conflict while the winner still stands.
pub fn uniquify_methods12(lists: &[MethodList12]) -> Result<UniqueMethodTable12, UniqueError12> {
    let mut winners: HashMap<String, (i32, usize, UniqueEntry12)> = HashMap::new();
    let mut conflicts = Vec::new();
    for (list_index, list) in lists.iter().enumerate() {
        let mut seen: Vec<&str> = Vec::new();
        for def in &list.methods {
            if def.imp == 0 {
                return Err(UniqueError12::NullImp {
                    source: list.source.clone(),
                    selector: def.selector.clone(),
                });
            }
            if seen.contains(&def.selector.as_str()) {
                return Err(UniqueError12::DuplicateInList {
                    source: list.source.clone(),
                    selector: def.selector.clone(),
                });
            }
            seen.push(&def.selector);
        }
        for def in &list.methods {
            match winners.get_mut(&def.selector) {
                None => {
                    winners.insert(
                        def.selector.clone(),
                        (
                            list.priority,
                            list_index,
                            UniqueEntry12 {
                                def: def.clone(),
                                source: list.source.clone(),
                                shadowed: 0,
                            },
                        ),
                    );
                }
                Some((priority, winner_index, entry)) => {
                    let challenger_wins = list.priority > *priority
                        || (list.priority == *priority && list_index > *winner_index);
                    if challenger_wins {
                        if entry.def.types != def.types {
                            conflicts.push(TypeConflict12 {
                                selector: def.selector.clone(),
                                winner_source: list.source.clone(),
                                winner_types: def.types.clone(),
                                shadowed_source: entry.source.clone(),
                                shadowed_types: entry.def.types.clone(),
                            });
                        }
                        let shadowed = entry.shadowed + 1;
                        *priority = list.priority;
                        *winner_index = list_index;
                        *entry = UniqueEntry12 {
                            def: def.clone(),
                            source: list.source.clone(),
                            shadowed,
                        };
                    } else {
                        if entry.def.types != def.types {
                            conflicts.push(TypeConflict12 {
                                selector: def.selector.clone(),
                                winner_source: entry.source.clone(),
                                winner_types: entry.def.types.clone(),
                                shadowed_source: list.source.clone(),
                                shadowed_types: def.types.clone(),
                            });
                        }
                        entry.shadowed += 1;
                    }
                }
            }
        }
    }
    let mut entries: Vec<UniqueEntry12> =
        winners.into_values().map(|(_, _, entry)| entry).collect();
    entries.sort_by(|a, b| a.def.selector.cmp(&b.def.selector));
    Ok(UniqueMethodTable12 { entries, conflicts })
}

/// Merge an inherited table under new lists: the new lists win, inherited
/// entries survive where nothing overrides them.
pub fn merge_inherited12(
    inherited: &UniqueMethodTable12,
    lists: &[MethodList12],
) -> Result<UniqueMethodTable12, UniqueError12> {
    let mut all: Vec<MethodList12> = vec![MethodList12 {
        source: "inherited".to_string(),
        priority: i32::MIN,
        methods: inherited.entries.iter().map(|entry| entry.def.clone()).collect(),
    }];
    all.extend(lists.iter().cloned());
    let mut table = uniquify_methods12(&all)?;
    for entry in table.entries.iter_mut() {
        if entry.source == "inherited" {
            if let Some(original) = inherited.lookup12(&entry.def.selector) {
                entry.source = original.source.clone();
            }
        }
    }
    Ok(table)
}

// ---------- Retain-count saturation ----------

#[derive(Debug, Clone)]
struct RefObject12 {
    inline: u32,
    side: u64,
    immortal: bool,
    deallocating: bool,
    deallocated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefError12 {
    UnknownObject(u64),
    Deallocated(u64),
    OverRelease(u64),
    ResurrectionRefused(u64),
    NotDeallocating(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseOutcome12 {
    Released,
    DeallocStarted,
    ImmortalNoop,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RefStats12 {
    pub retains: u64,
    pub releases: u64,
    pub spills: u64,
    pub deallocs: u64,
    pub over_releases: u64,
    pub resurrections_refused: u64,
    pub weak_retains: u64,
    pub weak_retain_failures: u64,
}

/// Retain counts with a saturating inline counter: past `max_inline` the
/// overflow spills to a side table, releases drain the side table first,
/// and dealloc fires exactly once when the total reaches zero. Retaining
/// a deallocating object is refused (no resurrection); immortal objects
/// ignore retain and release entirely.
#[derive(Debug)]
pub struct RefcountTable12 {
    max_inline: u32,
    objects: HashMap<u64, RefObject12>,
    pub stats: RefStats12,
}

impl RefcountTable12 {
    pub fn new12(max_inline: u32) -> Self {
        Self {
            max_inline: max_inline.max(1),
            objects: HashMap::new(),
            stats: RefStats12::default(),
        }
    }

    pub fn register12(&mut self, object: u64, immortal: bool) {
        self.objects.insert(
            object,
            RefObject12 {
                inline: 1,
                side: 0,
                immortal,
                deallocating: false,
                deallocated: false,
            },
        );
    }

    /// Total count, or None for immortal objects.
    pub fn count12(&self, object: u64) -> Option<u64> {
        let record = self.objects.get(&object)?;
        if record.immortal {
            return None;
        }
        Some(record.inline as u64 + record.side)
    }

    pub fn is_saturated12(&self, object: u64) -> bool {
        self.objects
            .get(&object)
            .is_some_and(|record| record.side > 0)
    }

    pub fn retain12(&mut self, object: u64) -> Result<(), RefError12> {
        let Some(record) = self.objects.get_mut(&object) else {
            return Err(RefError12::UnknownObject(object));
        };
        if record.deallocated {
            return Err(RefError12::Deallocated(object));
        }
        if record.deallocating {
            self.stats.resurrections_refused += 1;
            return Err(RefError12::ResurrectionRefused(object));
        }
        self.stats.retains += 1;
        if record.immortal {
            return Ok(());
        }
        if record.inline < self.max_inline {
            record.inline += 1;
        } else {
            record.side += 1;
            self.stats.spills += 1;
        }
        Ok(())
    }

    /// Weak retain: succeeds only while the object is alive, including
    /// through the side table when the inline count is saturated.
    pub fn weak_retain12(&mut self, object: u64) -> bool {
        match self.retain12(object) {
            Ok(()) => {
                self.stats.weak_retains += 1;
                true
            }
            Err(_) => {
                self.stats.weak_retain_failures += 1;
                false
            }
        }
    }

    pub fn release12(&mut self, object: u64) -> Result<ReleaseOutcome12, RefError12> {
        let Some(record) = self.objects.get_mut(&object) else {
            return Err(RefError12::UnknownObject(object));
        };
        if record.deallocated {
            return Err(RefError12::Deallocated(object));
        }
        if record.immortal {
            return Ok(ReleaseOutcome12::ImmortalNoop);
        }
        if record.inline == 0 && record.side == 0 {
            self.stats.over_releases += 1;
            return Err(RefError12::OverRelease(object));
        }
        self.stats.releases += 1;
        if record.side > 0 {
            record.side -= 1;
        } else {
            record.inline -= 1;
        }
        if record.inline == 0 && record.side == 0 {
            record.deallocating = true;
            self.stats.deallocs += 1;
            return Ok(ReleaseOutcome12::DeallocStarted);
        }
        Ok(ReleaseOutcome12::Released)
    }

    pub fn finish_dealloc12(&mut self, object: u64) -> Result<(), RefError12> {
        let Some(record) = self.objects.get_mut(&object) else {
            return Err(RefError12::UnknownObject(object));
        };
        if !record.deallocating || record.deallocated {
            return Err(RefError12::NotDeallocating(object));
        }
        record.deallocated = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn method12(name: &str, imp: u64) -> ObjCMethod {
        ObjCMethod {
            name: name.to_string(),
            types: "v@:".to_string(),
            imp,
            sel_ptr: 0,
        }
    }

    fn runtime12() -> ObjCRuntime {
        let mut runtime = ObjCRuntime::default();
        runtime.register_class("Base", None);
        runtime.register_class("Child", Some("Base"));
        runtime.add_method("Base", method12("greet", 0x1000)).unwrap();
        runtime.add_method("Child", method12("play", 0x2000)).unwrap();
        runtime
    }

    #[test]
    fn bucket_cache_hits_after_fill12() {
        let runtime = runtime12();
        let mut cache = VersionedImpCache12::new12();
        assert_eq!(cache.resolve12(&runtime, "Child", "greet"), Some((0x1000, "Base".to_string())));
        assert_eq!(cache.resolve12(&runtime, "Child", "greet"), Some((0x1000, "Base".to_string())));
        assert_eq!(cache.stats.misses, 1);
        assert_eq!(cache.stats.hits, 1);
        assert_eq!(cache.bucket_version12("Child", "greet"), Some((0, 0)));
    }

    #[test]
    fn bucket_selector_change_stales_only_that_selector12() {
        let mut runtime = runtime12();
        let mut cache = VersionedImpCache12::new12();
        cache.resolve12(&runtime, "Child", "greet");
        cache.resolve12(&runtime, "Child", "play");
        cache.add_method12(&mut runtime, "Base", method12("greet", 0x3000)).unwrap();
        let hits_before = cache.stats.hits;
        assert_eq!(cache.resolve12(&runtime, "Child", "play"), Some((0x2000, "Child".to_string())));
        assert_eq!(cache.stats.hits, hits_before + 1);
        assert_eq!(cache.resolve12(&runtime, "Child", "greet"), Some((0x3000, "Base".to_string())));
        assert_eq!(cache.stats.stale, 1);
        assert_eq!(cache.bucket_version12("Child", "greet"), Some((1, 0)));
        assert_eq!(cache.bucket_version12("Child", "play"), Some((0, 0)));
    }

    #[test]
    fn bucket_class_change_stales_everything12() {
        let runtime = runtime12();
        let mut cache = VersionedImpCache12::new12();
        cache.resolve12(&runtime, "Child", "greet");
        cache.note_class_change12("Child");
        cache.resolve12(&runtime, "Child", "greet");
        assert_eq!(cache.stats.stale, 1);
        assert_eq!(cache.bucket_version12("Child", "greet"), Some((0, 1)));
    }

    #[test]
    fn bucket_negative_entry_dies_on_add12() {
        let mut runtime = runtime12();
        let mut cache = VersionedImpCache12::new12();
        assert_eq!(cache.resolve12(&runtime, "Child", "missing"), None);
        assert_eq!(cache.resolve12(&runtime, "Child", "missing"), None);
        assert_eq!(cache.stats.negative_hits, 1);
        cache.add_method12(&mut runtime, "Child", method12("missing", 0x4000)).unwrap();
        assert_eq!(cache.resolve12(&runtime, "Child", "missing"), Some((0x4000, "Child".to_string())));
    }

    #[test]
    fn bucket_swizzle_invalidates_both_selectors12() {
        let mut runtime = runtime12();
        runtime.add_method("Child", method12("work", 0x5000)).unwrap();
        let mut cache = VersionedImpCache12::new12();
        cache.resolve12(&runtime, "Child", "play");
        cache.resolve12(&runtime, "Child", "work");
        cache.exchange12(&mut runtime, "Child", "play", "work").unwrap();
        assert_eq!(cache.resolve12(&runtime, "Child", "play"), Some((0x5000, "Child".to_string())));
        assert_eq!(cache.resolve12(&runtime, "Child", "work"), Some((0x2000, "Child".to_string())));
        assert_eq!(cache.stats.stale, 2);
    }

    #[test]
    fn bucket_growth_preserves_entries12() {
        let mut runtime = runtime12();
        for i in 0..60 {
            runtime
                .add_method("Child", method12(&format!("sel{i}"), 0x6000 + i))
                .unwrap();
        }
        let mut cache = VersionedImpCache12::new12();
        for i in 0..60 {
            let selector = format!("sel{i}");
            assert_eq!(
                cache.resolve12(&runtime, "Child", &selector),
                Some((0x6000 + i, "Child".to_string()))
            );
        }
        assert!(cache.stats.grows >= 1);
        assert!(cache.bucket_count12("Child") >= 32);
        let hits_before = cache.stats.hits;
        for i in 0..60 {
            cache.resolve12(&runtime, "Child", &format!("sel{i}"));
        }
        assert!(cache.stats.hits > hits_before);
    }

    #[test]
    fn weak_table_two_phase_dealloc12() {
        let mut table = WeakSideTable12::new12();
        table.register_object12(0x100);
        assert!(table.store_weak12(1, 0x100));
        assert!(table.store_weak12(2, 0x100));
        assert_eq!(table.weak_count12(0x100), 2);
        assert_eq!(table.load_weak_retained12(1), Some(0x100));
        assert!(table.begin_dealloc12(0x100));
        assert_eq!(table.load_weak12(1), Some(0x100));
        assert_eq!(table.load_weak_retained12(1), None);
        assert!(!table.store_weak12(3, 0x100));
        assert_eq!(table.finish_dealloc12(0x100), 2);
        assert_eq!(table.load_weak12(1), None);
        assert_eq!(table.zeroed_slots, 2);
    }

    #[test]
    fn weak_table_recycled_address_stays_nil12() {
        let mut table = WeakSideTable12::new12();
        let first = table.register_object12(0x200);
        assert!(table.store_weak12(7, 0x200));
        table.begin_dealloc12(0x200);
        table.finish_dealloc12(0x200);
        let second = table.register_object12(0x200);
        assert_ne!(first, second);
        assert_eq!(table.load_weak12(7), None);
        assert!(table.store_weak12(7, 0x200));
        assert_eq!(table.load_weak12(7), Some(0x200));
        assert_eq!(table.generation12(0x200), Some(second));
    }

    #[test]
    fn weak_table_overwrite_and_unregister_adjust_counts12() {
        let mut table = WeakSideTable12::new12();
        table.register_object12(0x300);
        table.register_object12(0x400);
        table.store_weak12(1, 0x300);
        table.store_weak12(1, 0x400);
        assert_eq!(table.weak_count12(0x300), 0);
        assert_eq!(table.weak_count12(0x400), 1);
        table.unregister_slot12(1);
        assert_eq!(table.weak_count12(0x400), 0);
        assert_eq!(table.load_weak12(1), None);
        assert!(!table.store_weak12(2, 0x999));
    }

    fn def12(selector: &str, types: &str, imp: u64) -> MethodDef12 {
        MethodDef12 {
            selector: selector.to_string(),
            types: types.to_string(),
            imp,
        }
    }

    #[test]
    fn uniquify_priority_and_tie_rules12() {
        let lists = vec![
            MethodList12 {
                source: "class".to_string(),
                priority: 1,
                methods: vec![def12("run", "v@:", 0x10), def12("stop", "v@:", 0x11)],
            },
            MethodList12 {
                source: "category".to_string(),
                priority: 2,
                methods: vec![def12("run", "v@:", 0x20)],
            },
            MethodList12 {
                source: "late".to_string(),
                priority: 2,
                methods: vec![def12("run", "v@:", 0x30)],
            },
        ];
        let table = uniquify_methods12(&lists).unwrap();
        assert_eq!(table.len12(), 2);
        let run = table.lookup12("run").unwrap();
        assert_eq!(run.def.imp, 0x30);
        assert_eq!(run.source, "late");
        assert_eq!(run.shadowed, 2);
        assert_eq!(table.selectors12(), vec!["run", "stop"]);
    }

    #[test]
    fn uniquify_rejects_duplicate_and_null_imp12() {
        let duplicate = vec![MethodList12 {
            source: "class".to_string(),
            priority: 1,
            methods: vec![def12("run", "v@:", 1), def12("run", "v@:", 2)],
        }];
        assert_eq!(
            uniquify_methods12(&duplicate).unwrap_err(),
            UniqueError12::DuplicateInList {
                source: "class".to_string(),
                selector: "run".to_string(),
            }
        );
        let null_imp = vec![MethodList12 {
            source: "class".to_string(),
            priority: 1,
            methods: vec![def12("run", "v@:", 0)],
        }];
        assert_eq!(
            uniquify_methods12(&null_imp).unwrap_err(),
            UniqueError12::NullImp {
                source: "class".to_string(),
                selector: "run".to_string(),
            }
        );
    }

    #[test]
    fn uniquify_reports_type_conflicts12() {
        let lists = vec![
            MethodList12 {
                source: "class".to_string(),
                priority: 1,
                methods: vec![def12("run", "v@:", 0x10)],
            },
            MethodList12 {
                source: "category".to_string(),
                priority: 2,
                methods: vec![def12("run", "i@:", 0x20)],
            },
        ];
        let table = uniquify_methods12(&lists).unwrap();
        assert_eq!(table.conflicts.len(), 1);
        assert_eq!(table.conflicts[0].winner_source, "category");
        assert_eq!(table.conflicts[0].shadowed_types, "v@:");
        assert_eq!(table.lookup12("run").unwrap().def.imp, 0x20);
    }

    #[test]
    fn uniquify_binary_search_probes12() {
        let methods: Vec<MethodDef12> = (0..64)
            .map(|i| def12(&format!("sel{i:02}"), "v@:", 0x100 + i))
            .collect();
        let table = uniquify_methods12(&[MethodList12 {
            source: "class".to_string(),
            priority: 1,
            methods,
        }])
        .unwrap();
        let (found, probes) = table.lookup_probes12("sel37");
        assert_eq!(found.unwrap().def.imp, 0x100 + 37);
        assert!(probes <= 7);
        let (missing, probes) = table.lookup_probes12("sel99");
        assert!(missing.is_none());
        assert!(probes <= 7);
    }

    #[test]
    fn uniquify_merge_inherited12() {
        let base = uniquify_methods12(&[MethodList12 {
            source: "Base".to_string(),
            priority: 1,
            methods: vec![def12("run", "v@:", 0x10), def12("stop", "v@:", 0x11)],
        }])
        .unwrap();
        let merged = merge_inherited12(
            &base,
            &[MethodList12 {
                source: "Child".to_string(),
                priority: 1,
                methods: vec![def12("run", "v@:", 0x20)],
            }],
        )
        .unwrap();
        assert_eq!(merged.lookup12("run").unwrap().def.imp, 0x20);
        let stop = merged.lookup12("stop").unwrap();
        assert_eq!(stop.def.imp, 0x11);
        assert_eq!(stop.source, "Base");
    }

    #[test]
    fn refcount_saturation_spills_and_drains_side_first12() {
        let mut table = RefcountTable12::new12(3);
        table.register12(0x100, false);
        for _ in 0..5 {
            table.retain12(0x100).unwrap();
        }
        assert_eq!(table.count12(0x100), Some(6));
        assert!(table.is_saturated12(0x100));
        assert_eq!(table.stats.spills, 3);
        for _ in 0..3 {
            assert_eq!(table.release12(0x100), Ok(ReleaseOutcome12::Released));
        }
        assert!(!table.is_saturated12(0x100));
        assert_eq!(table.count12(0x100), Some(3));
    }

    #[test]
    fn refcount_dealloc_once_and_no_resurrection12() {
        let mut table = RefcountTable12::new12(2);
        table.register12(0x100, false);
        assert_eq!(table.release12(0x100), Ok(ReleaseOutcome12::DeallocStarted));
        assert_eq!(table.retain12(0x100), Err(RefError12::ResurrectionRefused(0x100)));
        assert!(!table.weak_retain12(0x100));
        table.finish_dealloc12(0x100).unwrap();
        assert_eq!(table.release12(0x100), Err(RefError12::Deallocated(0x100)));
        assert_eq!(table.stats.deallocs, 1);
        assert_eq!(table.finish_dealloc12(0x100), Err(RefError12::NotDeallocating(0x100)));
    }

    #[test]
    fn refcount_immortal_and_over_release12() {
        let mut table = RefcountTable12::new12(2);
        table.register12(0x100, true);
        table.retain12(0x100).unwrap();
        assert_eq!(table.release12(0x100), Ok(ReleaseOutcome12::ImmortalNoop));
        assert_eq!(table.count12(0x100), None);
        assert!(table.weak_retain12(0x100));
        table.register12(0x200, false);
        table.release12(0x200).unwrap();
        table.finish_dealloc12(0x200).unwrap();
        assert_eq!(table.retain12(0x300), Err(RefError12::UnknownObject(0x300)));
    }

    #[test]
    fn refcount_weak_retain_through_side_table12() {
        let mut table = RefcountTable12::new12(1);
        table.register12(0x100, false);
        assert!(table.weak_retain12(0x100));
        assert_eq!(table.count12(0x100), Some(2));
        assert_eq!(table.stats.spills, 1);
        assert_eq!(table.stats.weak_retains, 1);
    }
}
