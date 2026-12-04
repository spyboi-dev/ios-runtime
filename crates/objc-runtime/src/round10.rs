//! ObjC round 10 (Milestone 102): fast-enumeration
//! mutation detection, block copy/dispose helper
//! generation, protocol adoption checking, and class
//! realization ordering.
//!
//! `NSFastEnumeration` hands the caller a state struct
//! whose `mutationsPtr` points at the collection's
//! mutation counter. Each `countByEnumeratingWithState:`
//! call compares the counter it captured against the
//! collection's current counter; a mismatch is the
//! mutation-during-enumeration exception. This round
//! models the counter, batched delivery through a
//! caller-sized buffer, and the stop flag
//! `enumerateObjectsUsingBlock:` honors.
//!
//! A block's copy helper runs when the block is copied
//! to the heap: captured objects are retained, captured
//! blocks are copied, and `__block` byrefs migrate to
//! the heap behind a forwarding pointer so the stack
//! and heap copies share one variable. The dispose
//! helper undoes exactly those steps in reverse order.
//! `generate_helpers10` derives both operation lists
//! from a capture list, and `BlockHeap10` executes
//! them against refcounts.
//!
//! Protocol adoption is checked against required
//! methods: a class conforms when every required
//! instance and class method of the protocol and of
//! every protocol it inherits is implemented somewhere
//! on the class's superclass chain. Optional methods
//! never block conformance, and a superclass's
//! conformance is inherited.
//!
//! Class realization walks the superclass chain first:
//! a class is realized only after its superclass and
//! its metaclass, the root class's metaclass points
//! back at the root class, and a superclass cycle is
//! refused instead of recursing forever.

use std::collections::{HashMap, HashSet};

// ---------------------------------------------------------------
// Fast enumeration with mutation detection
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnumError10 {
    /// The collection mutated mid-enumeration; carries
    /// the counter the enumerator captured and the
    /// counter it found.
    Mutated { expected: u64, found: u64 },
}

/// A collection fast enumeration can run over: items
/// plus the mutation counter `mutationsPtr` exposes.
#[derive(Debug, Clone)]
pub struct FastCollection10<T> {
    items: Vec<T>,
    mutations: u64,
}

impl<T> FastCollection10<T> {
    pub fn new(items: Vec<T>) -> Self {
        Self {
            items,
            mutations: 0,
        }
    }

    pub fn count10(&self) -> usize {
        self.items.len()
    }

    pub fn mutations10(&self) -> u64 {
        self.mutations
    }

    pub fn add10(&mut self, item: T) {
        self.items.push(item);
        self.mutations += 1;
    }

    pub fn remove10(&mut self, index: usize) -> Option<T> {
        if index >= self.items.len() {
            return None;
        }
        self.mutations += 1;
        Some(self.items.remove(index))
    }

    pub fn set10(&mut self, index: usize, item: T) -> bool {
        if index >= self.items.len() {
            return false;
        }
        self.items[index] = item;
        self.mutations += 1;
        true
    }
}

/// Enumeration state: the next index and the mutation
/// counter captured on the first batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnumState10 {
    pub next_index: usize,
    pub mutations: Option<u64>,
}

impl EnumState10 {
    pub fn new() -> Self {
        Self {
            next_index: 0,
            mutations: None,
        }
    }
}

impl Default for EnumState10 {
    fn default() -> Self {
        Self::new()
    }
}

/// One `countByEnumeratingWithState:objects:count:`
/// call: fill at most `buffer_len` items starting at
/// the state's index. Returns the indexes delivered;
/// an empty vec ends the enumeration. The first call
/// captures the mutation counter; later calls compare.
pub fn count_by_enumerating10<T>(
    collection: &FastCollection10<T>,
    state: &mut EnumState10,
    buffer_len: usize,
) -> Result<Vec<usize>, EnumError10> {
    match state.mutations {
        None => state.mutations = Some(collection.mutations),
        Some(expected) if expected != collection.mutations => {
            return Err(EnumError10::Mutated {
                expected,
                found: collection.mutations,
            });
        }
        _ => {}
    }
    if buffer_len == 0 || state.next_index >= collection.items.len() {
        return Ok(Vec::new());
    }
    let end = (state.next_index + buffer_len).min(collection.items.len());
    let batch: Vec<usize> = (state.next_index..end).collect();
    state.next_index = end;
    Ok(batch)
}

/// `enumerateObjectsUsingBlock:` over indexes: the
/// visitor returns `true` to stop. Mutation during
/// the walk is the same error fast enumeration raises.
/// Returns how many items were visited.
pub fn enumerate_with_stop10<T, F>(
    collection: &FastCollection10<T>,
    mut visit: F,
) -> Result<usize, EnumError10>
where
    F: FnMut(usize, &T) -> bool,
{
    let mut state = EnumState10::new();
    let mut visited = 0usize;
    loop {
        let batch = count_by_enumerating10(collection, &mut state, 16)?;
        if batch.is_empty() {
            return Ok(visited);
        }
        for index in batch {
            visited += 1;
            if visit(index, &collection.items[index]) {
                return Ok(visited);
            }
        }
    }
}

// ---------------------------------------------------------------
// Block copy/dispose helpers
// ---------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureKind10 {
    /// A retained object capture (`__strong`).
    Object,
    /// A nested block capture.
    Block,
    /// A `__block` byref capture.
    Byref,
    /// A weak capture: copied as a weak slot, never
    /// retained.
    Weak,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capture10 {
    pub name: String,
    pub kind: CaptureKind10,
    /// Object or block id, or byref id for `Byref`.
    pub target: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelperOp10 {
    RetainObject { name: String, target: u64 },
    CopyBlock { name: String, target: u64 },
    MigrateByref { name: String, target: u64 },
    StoreWeak { name: String, target: u64 },
    ReleaseObject { name: String, target: u64 },
    DisposeBlock { name: String, target: u64 },
    ReleaseByref { name: String, target: u64 },
    ClearWeak { name: String, target: u64 },
}

/// The copy and dispose operation lists a compiler
/// emits for one block layout. Dispose runs the copy
/// steps in reverse capture order.
pub fn generate_helpers10(captures: &[Capture10]) -> (Vec<HelperOp10>, Vec<HelperOp10>) {
    let copy: Vec<HelperOp10> = captures
        .iter()
        .map(|c| match c.kind {
            CaptureKind10::Object => HelperOp10::RetainObject {
                name: c.name.clone(),
                target: c.target,
            },
            CaptureKind10::Block => HelperOp10::CopyBlock {
                name: c.name.clone(),
                target: c.target,
            },
            CaptureKind10::Byref => HelperOp10::MigrateByref {
                name: c.name.clone(),
                target: c.target,
            },
            CaptureKind10::Weak => HelperOp10::StoreWeak {
                name: c.name.clone(),
                target: c.target,
            },
        })
        .collect();
    let dispose: Vec<HelperOp10> = captures
        .iter()
        .rev()
        .map(|c| match c.kind {
            CaptureKind10::Object => HelperOp10::ReleaseObject {
                name: c.name.clone(),
                target: c.target,
            },
            CaptureKind10::Block => HelperOp10::DisposeBlock {
                name: c.name.clone(),
                target: c.target,
            },
            CaptureKind10::Byref => HelperOp10::ReleaseByref {
                name: c.name.clone(),
                target: c.target,
            },
            CaptureKind10::Weak => HelperOp10::ClearWeak {
                name: c.name.clone(),
                target: c.target,
            },
        })
        .collect();
    (copy, dispose)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BlockStats10 {
    pub copies: usize,
    pub disposes: usize,
    pub byref_migrations: usize,
    /// Writes that followed a forwarding pointer to
    /// the heap byref instead of the stack original.
    pub forwarded_writes: usize,
}

/// Heap state the helpers act on: object and block
/// refcounts, and byrefs with forwarding pointers.
#[derive(Debug, Default)]
pub struct BlockHeap10 {
    objects: HashMap<u64, i64>,
    blocks: HashMap<u64, i64>,
    /// byref id -> (value, heap refcount, migrated)
    byrefs: HashMap<u64, (i64, i64, bool)>,
    stats: BlockStats10,
}

impl BlockHeap10 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stats(&self) -> BlockStats10 {
        self.stats
    }

    pub fn seed_object10(&mut self, id: u64, refcount: i64) {
        self.objects.insert(id, refcount);
    }

    pub fn seed_block10(&mut self, id: u64) {
        self.blocks.insert(id, 1);
    }

    pub fn seed_byref10(&mut self, id: u64, value: i64) {
        self.byrefs.insert(id, (value, 0, false));
    }

    pub fn object_refcount10(&self, id: u64) -> i64 {
        self.objects.get(&id).copied().unwrap_or(0)
    }

    pub fn block_refcount10(&self, id: u64) -> i64 {
        self.blocks.get(&id).copied().unwrap_or(0)
    }

    /// Read a byref through its forwarding pointer:
    /// after migration the heap copy is authoritative.
    pub fn read_byref10(&self, id: u64) -> Option<i64> {
        self.byrefs.get(&id).map(|(value, _, _)| *value)
    }

    pub fn byref_migrated10(&self, id: u64) -> bool {
        self.byrefs.get(&id).is_some_and(|(_, _, m)| *m)
    }

    /// Write a byref; a migrated byref's write lands
    /// on the heap copy and is counted as forwarded.
    pub fn write_byref10(&mut self, id: u64, value: i64) -> bool {
        match self.byrefs.get_mut(&id) {
            Some(entry) => {
                entry.0 = value;
                if entry.2 {
                    self.stats.forwarded_writes += 1;
                }
                true
            }
            None => false,
        }
    }

    pub fn run_copy10(&mut self, ops: &[HelperOp10]) {
        for op in ops {
            match op {
                HelperOp10::RetainObject { target, .. } => {
                    *self.objects.entry(*target).or_insert(0) += 1;
                }
                HelperOp10::CopyBlock { target, .. } => {
                    *self.blocks.entry(*target).or_insert(0) += 1;
                }
                HelperOp10::MigrateByref { target, .. } => {
                    let entry = self.byrefs.entry(*target).or_insert((0, 0, false));
                    if !entry.2 {
                        entry.2 = true;
                        self.stats.byref_migrations += 1;
                    }
                    entry.1 += 1;
                }
                HelperOp10::StoreWeak { .. } => {}
                _ => {}
            }
        }
        self.stats.copies += 1;
    }

    /// Dispose returns the ids whose refcount reached
    /// zero (objects to dealloc, blocks to free, byrefs
    /// to release) in dispose order.
    pub fn run_dispose10(&mut self, ops: &[HelperOp10]) -> Vec<u64> {
        let mut freed = Vec::new();
        for op in ops {
            match op {
                HelperOp10::ReleaseObject { target, .. } => {
                    let count = self.objects.entry(*target).or_insert(0);
                    *count -= 1;
                    if *count == 0 {
                        freed.push(*target);
                    }
                }
                HelperOp10::DisposeBlock { target, .. } => {
                    let count = self.blocks.entry(*target).or_insert(0);
                    *count -= 1;
                    if *count == 0 {
                        freed.push(*target);
                    }
                }
                HelperOp10::ReleaseByref { target, .. } => {
                    if let Some(entry) = self.byrefs.get_mut(target) {
                        entry.1 -= 1;
                        if entry.1 == 0 {
                            freed.push(*target);
                        }
                    }
                }
                HelperOp10::ClearWeak { .. } => {}
                _ => {}
            }
        }
        self.stats.disposes += 1;
        freed
    }
}

// ---------------------------------------------------------------
// Protocol adoption checking
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Protocol10 {
    pub name: String,
    /// Protocols this one inherits; their required
    /// methods are required here too.
    pub inherits: Vec<String>,
    pub required_instance: Vec<String>,
    pub required_class: Vec<String>,
    pub optional_instance: Vec<String>,
}

impl Protocol10 {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.into(),
            inherits: Vec::new(),
            required_instance: Vec::new(),
            required_class: Vec::new(),
            optional_instance: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassShape10 {
    pub name: String,
    pub superclass: Option<String>,
    pub instance_methods: Vec<String>,
    pub class_methods: Vec<String>,
    /// Protocols the class declares it adopts.
    pub adopts: Vec<String>,
}

impl ClassShape10 {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.into(),
            superclass: None,
            instance_methods: Vec::new(),
            class_methods: Vec::new(),
            adopts: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdoptionReport10 {
    pub conforms: bool,
    pub missing_instance: Vec<String>,
    pub missing_class: Vec<String>,
    /// Protocols reached through inheritance, sorted.
    pub protocols_checked: Vec<String>,
}

/// Every protocol reachable from `name` through
/// inheritance, including `name`. Unknown names are
/// skipped; cycles terminate through the visited set.
pub fn protocol_closure10(
    protocols: &HashMap<String, Protocol10>,
    name: &str,
) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut stack = vec![name.to_string()];
    while let Some(current) = stack.pop() {
        if !seen.insert(current.clone()) {
            continue;
        }
        if let Some(proto) = protocols.get(&current) {
            for parent in &proto.inherits {
                stack.push(parent.clone());
            }
        }
    }
    let mut out: Vec<String> = seen.into_iter().collect();
    out.sort();
    out
}

fn chain_methods10<'a>(
    classes: &'a HashMap<String, ClassShape10>,
    class: &'a str,
    class_side: bool,
) -> HashSet<&'a str> {
    let mut methods = HashSet::new();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut current = Some(class);
    while let Some(name) = current {
        if !seen.insert(name) {
            break;
        }
        let Some(shape) = classes.get(name) else {
            break;
        };
        let list = if class_side {
            &shape.class_methods
        } else {
            &shape.instance_methods
        };
        for method in list {
            methods.insert(method.as_str());
        }
        current = shape.superclass.as_deref();
    }
    methods
}

/// Check whether `class` satisfies every required
/// method of `protocol` and its inherited protocols,
/// searching the whole superclass chain. A superclass
/// that declares the adoption makes the subclass
/// conform even before methods are checked, matching
/// `conformsToProtocol:` inheritance; method checking
/// still runs so missing requirements are named.
pub fn check_adoption10(
    protocols: &HashMap<String, Protocol10>,
    classes: &HashMap<String, ClassShape10>,
    class: &str,
    protocol: &str,
) -> AdoptionReport10 {
    let closure = protocol_closure10(protocols, protocol);
    let instance = chain_methods10(classes, class, false);
    let class_side = chain_methods10(classes, class, true);
    let mut missing_instance: Vec<String> = Vec::new();
    let mut missing_class: Vec<String> = Vec::new();
    for name in &closure {
        let Some(proto) = protocols.get(name) else {
            continue;
        };
        for method in &proto.required_instance {
            if !instance.contains(method.as_str()) && !missing_instance.contains(method) {
                missing_instance.push(method.clone());
            }
        }
        for method in &proto.required_class {
            if !class_side.contains(method.as_str()) && !missing_class.contains(method) {
                missing_class.push(method.clone());
            }
        }
    }
    missing_instance.sort();
    missing_class.sort();
    AdoptionReport10 {
        conforms: missing_instance.is_empty() && missing_class.is_empty(),
        missing_instance,
        missing_class,
        protocols_checked: closure,
    }
}

/// `conformsToProtocol:`: true when the class or any
/// superclass declares adoption of the protocol or of
/// a protocol inheriting it, and the required methods
/// check out.
pub fn conforms_to10(
    protocols: &HashMap<String, Protocol10>,
    classes: &HashMap<String, ClassShape10>,
    class: &str,
    protocol: &str,
) -> bool {
    let mut declared = false;
    let mut seen: HashSet<&str> = HashSet::new();
    let mut current = Some(class);
    while let Some(name) = current {
        if !seen.insert(name) {
            break;
        }
        let Some(shape) = classes.get(name) else {
            break;
        };
        for adopted in &shape.adopts {
            if protocol_closure10(protocols, adopted)
                .iter()
                .any(|p| p == protocol)
            {
                declared = true;
            }
        }
        current = shape.superclass.as_deref();
    }
    declared && check_adoption10(protocols, classes, class, protocol).conforms
}

// ---------------------------------------------------------------
// Class realization ordering
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassNode10 {
    pub name: String,
    pub superclass: Option<String>,
    pub is_metaclass: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RealizeError10 {
    UnknownClass(String),
    /// The superclass chain loops; carries the cycle.
    Cycle(Vec<String>),
}

/// Realization state over a class graph. Realizing a
/// class realizes its superclass first, then its
/// metaclass (whose superclass is the superclass's
/// metaclass, except the root metaclass, whose
/// superclass is the root class).
#[derive(Debug, Default)]
pub struct Realizer10 {
    nodes: HashMap<String, ClassNode10>,
    realized: Vec<String>,
    realized_set: HashSet<String>,
}

impl Realizer10 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_class10(&mut self, name: &str, superclass: Option<&str>) {
        self.nodes.insert(
            name.to_string(),
            ClassNode10 {
                name: name.to_string(),
                superclass: superclass.map(str::to_string),
                is_metaclass: false,
            },
        );
        let meta_name = format!("{name}Meta");
        let meta_super = superclass.map(|s| format!("{s}Meta"));
        self.nodes.insert(
            meta_name.clone(),
            ClassNode10 {
                name: meta_name,
                superclass: meta_super,
                is_metaclass: true,
            },
        );
    }

    /// Point the root metaclass at the root class, the
    /// one cycle the runtime allows.
    pub fn set_root10(&mut self, root: &str) {
        let meta = format!("{root}Meta");
        if let Some(node) = self.nodes.get_mut(&meta) {
            node.superclass = Some(root.to_string());
        }
    }

    pub fn is_realized10(&self, name: &str) -> bool {
        self.realized_set.contains(name)
    }

    pub fn order10(&self) -> &[String] {
        &self.realized
    }

    pub fn realize10(&mut self, name: &str) -> Result<Vec<String>, RealizeError10> {
        let mut newly = Vec::new();
        let mut visiting: Vec<String> = Vec::new();
        self.realize_inner10(name, &mut visiting, &mut newly)?;
        Ok(newly)
    }

    fn realize_inner10(
        &mut self,
        name: &str,
        visiting: &mut Vec<String>,
        newly: &mut Vec<String>,
    ) -> Result<(), RealizeError10> {
        if self.realized_set.contains(name) {
            return Ok(());
        }
        if let Some(pos) = visiting.iter().position(|v| v == name) {
            let mut cycle = visiting[pos..].to_vec();
            cycle.push(name.to_string());
            return Err(RealizeError10::Cycle(cycle));
        }
        let node = self
            .nodes
            .get(name)
            .cloned()
            .ok_or_else(|| RealizeError10::UnknownClass(name.to_string()))?;
        visiting.push(name.to_string());
        if let Some(superclass) = &node.superclass {
            // The root metaclass's superclass is the
            // root class, which is being realized right
            // now; that one edge does not recurse. Any
            // other superclass already being visited is
            // a cycle, caught by the entry check.
            let root_meta_edge =
                node.is_metaclass && node.name == format!("{superclass}Meta");
            if !(root_meta_edge && visiting.contains(superclass)) {
                self.realize_inner10(superclass, visiting, newly)?;
            }
        }
        if !node.is_metaclass {
            let meta = format!("{name}Meta");
            if self.nodes.contains_key(&meta) && !visiting.contains(&meta) {
                self.realize_inner10(&meta, visiting, newly)?;
            }
        }
        visiting.pop();
        self.realized_set.insert(name.to_string());
        self.realized.push(name.to_string());
        newly.push(name.to_string());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batches_deliver_in_order_and_end_empty() {
        let collection = FastCollection10::new(vec![10, 20, 30, 40, 50]);
        let mut state = EnumState10::new();
        assert_eq!(
            count_by_enumerating10(&collection, &mut state, 2).unwrap(),
            vec![0, 1]
        );
        assert_eq!(
            count_by_enumerating10(&collection, &mut state, 2).unwrap(),
            vec![2, 3]
        );
        assert_eq!(
            count_by_enumerating10(&collection, &mut state, 2).unwrap(),
            vec![4]
        );
        assert!(count_by_enumerating10(&collection, &mut state, 2)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn mutation_mid_enumeration_is_detected() {
        let mut collection = FastCollection10::new(vec![1, 2, 3, 4]);
        let mut state = EnumState10::new();
        count_by_enumerating10(&collection, &mut state, 2).unwrap();
        collection.add10(5);
        let err = count_by_enumerating10(&collection, &mut state, 2).unwrap_err();
        assert_eq!(
            err,
            EnumError10::Mutated {
                expected: 0,
                found: 1
            }
        );
    }

    #[test]
    fn set_and_remove_also_count_as_mutations() {
        let mut collection = FastCollection10::new(vec![1, 2, 3]);
        assert!(collection.set10(0, 9));
        assert!(!collection.set10(9, 9));
        assert_eq!(collection.remove10(0), Some(9));
        assert_eq!(collection.remove10(9), None);
        assert_eq!(collection.mutations10(), 2);
    }

    #[test]
    fn enumerate_with_stop_halts_early() {
        let collection = FastCollection10::new((0..100).collect::<Vec<i32>>());
        let mut seen = Vec::new();
        let visited = enumerate_with_stop10(&collection, |index, _| {
            seen.push(index);
            index == 2
        })
        .unwrap();
        assert_eq!(visited, 3);
        assert_eq!(seen, vec![0, 1, 2]);
    }

    fn captures() -> Vec<Capture10> {
        vec![
            Capture10 {
                name: "obj".into(),
                kind: CaptureKind10::Object,
                target: 1,
            },
            Capture10 {
                name: "counter".into(),
                kind: CaptureKind10::Byref,
                target: 2,
            },
            Capture10 {
                name: "inner".into(),
                kind: CaptureKind10::Block,
                target: 3,
            },
            Capture10 {
                name: "weakSelf".into(),
                kind: CaptureKind10::Weak,
                target: 1,
            },
        ]
    }

    #[test]
    fn helpers_mirror_in_reverse_order() {
        let (copy, dispose) = generate_helpers10(&captures());
        assert_eq!(copy.len(), 4);
        assert!(matches!(copy[0], HelperOp10::RetainObject { .. }));
        assert!(matches!(copy[1], HelperOp10::MigrateByref { .. }));
        assert!(matches!(dispose[0], HelperOp10::ClearWeak { .. }));
        assert!(matches!(dispose[1], HelperOp10::DisposeBlock { .. }));
        assert!(matches!(dispose[3], HelperOp10::ReleaseObject { .. }));
    }

    #[test]
    fn copy_retains_and_migrates_dispose_frees() {
        let mut heap = BlockHeap10::new();
        heap.seed_object10(1, 1);
        heap.seed_block10(3);
        heap.seed_byref10(2, 41);
        let (copy, dispose) = generate_helpers10(&captures());
        heap.run_copy10(&copy);
        assert_eq!(heap.object_refcount10(1), 2);
        assert_eq!(heap.block_refcount10(3), 2);
        assert!(heap.byref_migrated10(2));
        assert_eq!(heap.stats().byref_migrations, 1);
        // A second copy shares the migrated byref.
        heap.run_copy10(&copy);
        assert_eq!(heap.stats().byref_migrations, 1);
        assert!(heap.write_byref10(2, 42));
        assert_eq!(heap.read_byref10(2), Some(42));
        assert_eq!(heap.stats().forwarded_writes, 1);
        let freed = heap.run_dispose10(&dispose);
        assert!(freed.is_empty());
        // The second dispose balances both copies: the
        // byref's heap refcount reaches zero and frees,
        // while the object and block return to the
        // refcount their original owner held.
        let freed = heap.run_dispose10(&dispose);
        assert_eq!(freed, vec![2]);
        assert_eq!(heap.object_refcount10(1), 1);
        assert_eq!(heap.block_refcount10(3), 1);
    }

    fn protocols() -> HashMap<String, Protocol10> {
        let mut base = Protocol10::new("Base");
        base.required_instance = vec!["baseMethod".into()];
        let mut child = Protocol10::new("Child");
        child.inherits = vec!["Base".into()];
        child.required_instance = vec!["childMethod".into()];
        child.required_class = vec!["makeChild".into()];
        child.optional_instance = vec!["maybe".into()];
        HashMap::from([("Base".into(), base), ("Child".into(), child)])
    }

    fn classes() -> HashMap<String, ClassShape10> {
        let mut root = ClassShape10::new("Root");
        root.instance_methods = vec!["baseMethod".into()];
        let mut mid = ClassShape10::new("Mid");
        mid.superclass = Some("Root".into());
        mid.instance_methods = vec!["childMethod".into()];
        mid.class_methods = vec!["makeChild".into()];
        mid.adopts = vec!["Child".into()];
        let mut leaf = ClassShape10::new("Leaf");
        leaf.superclass = Some("Mid".into());
        HashMap::from([
            ("Root".into(), root),
            ("Mid".into(), mid),
            ("Leaf".into(), leaf),
        ])
    }

    #[test]
    fn adoption_checks_the_whole_chain() {
        let report = check_adoption10(&protocols(), &classes(), "Leaf", "Child");
        assert!(report.conforms);
        assert_eq!(report.protocols_checked, vec!["Base", "Child"]);
        assert!(conforms_to10(&protocols(), &classes(), "Leaf", "Base"));
        assert!(conforms_to10(&protocols(), &classes(), "Leaf", "Child"));
    }

    #[test]
    fn missing_required_methods_are_named_optional_ignored() {
        let mut classes = classes();
        classes.get_mut("Mid").unwrap().class_methods.clear();
        classes.get_mut("Mid").unwrap().instance_methods.clear();
        let report = check_adoption10(&protocols(), &classes, "Leaf", "Child");
        assert!(!report.conforms);
        assert_eq!(report.missing_instance, vec!["childMethod"]);
        assert_eq!(report.missing_class, vec!["makeChild"]);
        assert!(!conforms_to10(&protocols(), &classes, "Leaf", "Child"));
    }

    #[test]
    fn undeclared_conformance_is_not_conformance() {
        let mut classes = classes();
        classes.get_mut("Mid").unwrap().adopts.clear();
        // Methods all present, but nothing declares the
        // adoption, so conformsToProtocol: is false.
        assert!(check_adoption10(&protocols(), &classes, "Leaf", "Child").conforms);
        assert!(!conforms_to10(&protocols(), &classes, "Leaf", "Child"));
    }

    #[test]
    fn protocol_closure_terminates_on_cycles() {
        let mut a = Protocol10::new("A");
        a.inherits = vec!["B".into()];
        let mut b = Protocol10::new("B");
        b.inherits = vec!["A".into()];
        let map = HashMap::from([("A".into(), a), ("B".into(), b)]);
        assert_eq!(protocol_closure10(&map, "A"), vec!["A", "B"]);
    }

    #[test]
    fn realization_orders_superclass_and_metaclass_first() {
        let mut r = Realizer10::new();
        r.add_class10("Root", None);
        r.set_root10("Root");
        r.add_class10("Mid", Some("Root"));
        r.add_class10("Leaf", Some("Mid"));
        let newly = r.realize10("Leaf").unwrap();
        let pos = |name: &str| newly.iter().position(|n| n == name).unwrap();
        assert!(pos("Root") < pos("Mid"));
        assert!(pos("Mid") < pos("Leaf"));
        assert!(pos("RootMeta") < pos("MidMeta"));
        assert!(pos("MidMeta") < pos("LeafMeta"));
        assert!(pos("LeafMeta") < pos("Leaf"));
        assert!(r.is_realized10("Leaf"));
        // Realizing again is a no-op.
        assert!(r.realize10("Leaf").unwrap().is_empty());
    }

    #[test]
    fn realization_refuses_cycles_and_unknown_classes() {
        let mut r = Realizer10::new();
        r.add_class10("A", Some("B"));
        r.add_class10("B", Some("A"));
        match r.realize10("A") {
            Err(RealizeError10::Cycle(cycle)) => {
                assert_eq!(cycle.first().map(String::as_str), Some("A"));
                assert_eq!(cycle.last().map(String::as_str), Some("A"));
            }
            other => panic!("expected cycle, got {other:?}"),
        }
        assert_eq!(
            r.realize10("Nope"),
            Err(RealizeError10::UnknownClass("Nope".into()))
        );
    }
}
