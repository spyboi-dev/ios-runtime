//! ObjC round 7 (Milestone 90): the full forwarding chain
//! with `forwardingTargetForSelector:`, class-pair
//! realization with metaclass synchronization, page-based
//! autorelease pools, and property attribute parsing with
//! accessor synthesis.
//!
//! The forwarding order is the runtime's own: method lookup
//! up the superclass chain, `+resolveInstanceMethod:`,
//! `-forwardingTargetForSelector:` (a target that is the
//! receiver itself is ignored, as in the real runtime),
//! `-forwardInvocation:`, then `doesNotRecognizeSelector:`.
//! `MessageForwarding` covers resolution and invocation;
//! this round owns the whole pipeline so the target stage
//! sits in its real place and every stage is traced.
//!
//! Pool pages follow the real `AutoreleasePoolPage` shape:
//! fixed-size pages of pointer slots, a boundary marker per
//! pool, drain releasing in reverse order, and empty pages
//! freed except one hot page kept for reuse.

use std::collections::HashMap;

use crate::forwarding::{InvocationArg, InvocationValue, NSInvocation};
use crate::memory::ObjCMemory;
use crate::{ObjCError, ObjCMethod, ObjCRuntime};

// ---------------------------------------------------------------
// Forwarding chain
// ---------------------------------------------------------------

/// One stage of a dispatch through the forwarding chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stage7 {
    /// Found by chain lookup on this class.
    Lookup { found_in: String },
    /// A resolver added the method; lookup then found it.
    Resolve { found_in: String },
    /// `forwardingTargetForSelector:` redirected here.
    Target { to_class: String, depth: usize },
    /// `forwardInvocation:` handled the message.
    Invocation,
    /// Nothing handled it: `doesNotRecognizeSelector:`.
    Unrecognized,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ChainOutcome7 {
    Method {
        method: ObjCMethod,
        on_class: String,
        on_handle: u64,
    },
    Forwarded(InvocationValue),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainTrace7 {
    pub stages: Vec<Stage7>,
    pub outcome: &'static str,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChainStats7 {
    pub lookups: u64,
    pub resolves: u64,
    pub target_redirects: u64,
    pub invocations: u64,
    pub unrecognized: u64,
    pub cycles_refused: u64,
}

/// Maximum `forwardingTargetForSelector:` hops before the
/// chain is treated as a cycle.
pub const MAX_TARGET_DEPTH7: usize = 8;

type Resolver7 = Box<dyn Fn(&mut ObjCRuntime, &str) -> bool>;
type TargetProvider7 = Box<dyn Fn(&str) -> Option<(String, u64)>>;
type InvocationHandler7 = Box<dyn Fn(&mut NSInvocation) -> InvocationValue>;

/// The three-stage forwarding pipeline with per-stage
/// registries and a trace for every dispatch.
pub struct ForwardChain7 {
    resolvers: HashMap<String, Resolver7>,
    target_providers: HashMap<String, TargetProvider7>,
    invocation_handlers: HashMap<String, InvocationHandler7>,
    stats: ChainStats7,
}

impl ForwardChain7 {
    pub fn new() -> Self {
        Self {
            resolvers: HashMap::new(),
            target_providers: HashMap::new(),
            invocation_handlers: HashMap::new(),
            stats: ChainStats7::default(),
        }
    }

    pub fn stats(&self) -> ChainStats7 {
        self.stats
    }

    pub fn register_resolver7(&mut self, class: &str, resolver: Resolver7) {
        self.resolvers.insert(class.to_string(), resolver);
    }

    pub fn register_target_provider7(&mut self, class: &str, provider: TargetProvider7) {
        self.target_providers.insert(class.to_string(), provider);
    }

    pub fn register_invocation_handler7(
        &mut self,
        class: &str,
        handler: InvocationHandler7,
    ) {
        self.invocation_handlers.insert(class.to_string(), handler);
    }

    fn chain_lookup7(
        runtime: &ObjCRuntime,
        class_name: &str,
        selector: &str,
    ) -> Option<(ObjCMethod, String)> {
        let mut current = runtime.class_id(class_name);
        while let Some(id) = current {
            if let Some(sel) = runtime.selector_id(selector) {
                if let Some(method) = runtime.lookup_method(id, sel) {
                    let found_in = runtime
                        .class(id)
                        .map(|c| c.name.clone())
                        .unwrap_or_default();
                    return Some((method.clone(), found_in));
                }
            }
            current = runtime
                .class(id)
                .and_then(|c| c.superclass.as_deref())
                .and_then(|name| runtime.class_id(name));
        }
        None
    }

    /// Dispatch through lookup, resolution, target
    /// redirection, and invocation, in that order. The
    /// trace records every stage attempted.
    pub fn dispatch7(
        &mut self,
        runtime: &mut ObjCRuntime,
        class_name: &str,
        target_handle: u64,
        selector: &str,
        args: Vec<InvocationArg>,
    ) -> Result<(ChainOutcome7, ChainTrace7), ObjCError> {
        let mut stages: Vec<Stage7> = Vec::new();

        // Stage 1: chain lookup.
        if let Some((method, found_in)) = Self::chain_lookup7(runtime, class_name, selector)
        {
            self.stats.lookups += 1;
            stages.push(Stage7::Lookup { found_in });
            return Ok((
                ChainOutcome7::Method {
                    method,
                    on_class: class_name.to_string(),
                    on_handle: target_handle,
                },
                ChainTrace7 {
                    stages,
                    outcome: "lookup",
                },
            ));
        }

        // Stage 2: +resolveInstanceMethod:.
        if let Some(resolver) = self.resolvers.remove(class_name) {
            let handled = resolver(runtime, selector);
            self.resolvers.insert(class_name.to_string(), resolver);
            if handled {
                if let Some((method, found_in)) =
                    Self::chain_lookup7(runtime, class_name, selector)
                {
                    self.stats.resolves += 1;
                    stages.push(Stage7::Resolve { found_in });
                    return Ok((
                        ChainOutcome7::Method {
                            method,
                            on_class: class_name.to_string(),
                            on_handle: target_handle,
                        },
                        ChainTrace7 {
                            stages,
                            outcome: "resolve",
                        },
                    ));
                }
            }
        }

        // Stage 3: -forwardingTargetForSelector:. A target
        // that is the receiver itself is ignored, matching
        // the real runtime. Cycles and chains past the
        // depth bound are refused and fall through to
        // invocation on the original receiver.
        let mut current_class = class_name.to_string();
        let mut current_handle = target_handle;
        let mut seen: Vec<(String, u64)> = vec![(current_class.clone(), current_handle)];
        let mut depth = 0usize;
        loop {
            let Some(provider) = self.target_providers.get(&current_class) else {
                break;
            };
            let Some((to_class, to_handle)) = provider(selector) else {
                break;
            };
            if to_class == current_class && to_handle == current_handle {
                break;
            }
            depth += 1;
            if depth > MAX_TARGET_DEPTH7 || seen.contains(&(to_class.clone(), to_handle)) {
                self.stats.cycles_refused += 1;
                break;
            }
            seen.push((to_class.clone(), to_handle));
            stages.push(Stage7::Target {
                to_class: to_class.clone(),
                depth,
            });
            self.stats.target_redirects += 1;
            if let Some((method, _)) = Self::chain_lookup7(runtime, &to_class, selector) {
                return Ok((
                    ChainOutcome7::Method {
                        method,
                        on_class: to_class,
                        on_handle: to_handle,
                    },
                    ChainTrace7 {
                        stages,
                        outcome: "target",
                    },
                ));
            }
            current_class = to_class;
            current_handle = to_handle;
        }

        // Stage 4: -forwardInvocation: on the original
        // receiver.
        if let Some(handler) = self.invocation_handlers.get_mut(class_name) {
            let mut invocation =
                NSInvocation::new(class_name, target_handle, selector, args);
            let value = handler(&mut invocation);
            self.stats.invocations += 1;
            stages.push(Stage7::Invocation);
            return Ok((
                ChainOutcome7::Forwarded(value),
                ChainTrace7 {
                    stages,
                    outcome: "invocation",
                },
            ));
        }

        // Stage 5: doesNotRecognizeSelector:.
        self.stats.unrecognized += 1;
        stages.push(Stage7::Unrecognized);
        Err(ObjCError::NoMethod {
            class: class_name.to_string(),
            selector: selector.to_string(),
        })
    }
}

impl Default for ForwardChain7 {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------
// Class-pair realization
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IvarSpec7 {
    pub name: String,
    pub type_encoding: String,
    pub offset: u64,
    pub size: u64,
    pub alignment: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairState7 {
    Building,
    Registered,
    Disposed,
}

/// A class pair under construction or registered: the class
/// and its metaclass, synchronized at registration the way
/// `objc_registerClassPair` does it (the metaclass's
/// superclass is the superclass's metaclass; a root class's
/// metaclass has the root class as its superclass and
/// itself as its isa).
pub struct PairRegistry7 {
    pairs: HashMap<String, Pair7>,
    metaclass_super: HashMap<String, String>,
    metaclass_isa: HashMap<String, String>,
}

struct Pair7 {
    name: String,
    superclass: Option<String>,
    superclass_size: u64,
    ivars: Vec<IvarSpec7>,
    methods: Vec<ObjCMethod>,
    protocols: Vec<String>,
    state: PairState7,
    instances: u64,
    subclasses: u64,
}

impl PairRegistry7 {
    pub fn new() -> Self {
        Self {
            pairs: HashMap::new(),
            metaclass_super: HashMap::new(),
            metaclass_isa: HashMap::new(),
        }
    }

    fn metaclass_name(class: &str) -> String {
        format!("{class} (metaclass)")
    }

    /// `objc_allocateClassPair`. The superclass must exist
    /// in the runtime or as a registered pair (its instance
    /// size becomes the ivar base); `None` makes a root
    /// class with an 8-byte isa base.
    pub fn allocate7(
        &mut self,
        runtime: &ObjCRuntime,
        name: &str,
        superclass: Option<&str>,
    ) -> Result<(), ObjCError> {
        if self.pairs.contains_key(name) || runtime.class_id(name).is_some() {
            return Err(ObjCError::InvalidClass { addr: 0 });
        }
        let superclass_size = match superclass {
            None => 8,
            Some(super_name) => {
                if let Some(pair) = self.pairs.get(super_name) {
                    if pair.state != PairState7::Registered {
                        return Err(ObjCError::UnknownClass(super_name.to_string()));
                    }
                    pair.instance_size()
                } else if runtime.class_id(super_name).is_some() {
                    8
                } else {
                    return Err(ObjCError::UnknownClass(super_name.to_string()));
                }
            }
        };
        self.pairs.insert(
            name.to_string(),
            Pair7 {
                name: name.to_string(),
                superclass: superclass.map(|s| s.to_string()),
                superclass_size,
                ivars: Vec::new(),
                methods: Vec::new(),
                protocols: Vec::new(),
                state: PairState7::Building,
                instances: 0,
                subclasses: 0,
            },
        );
        Ok(())
    }

    /// `class_addIvar`: building pairs only. The offset is
    /// the current instance size aligned up to the ivar's
    /// alignment (a power of two, at most 16 like the real
    /// runtime's log2 alignment cap of 4... alignments here
    /// are byte counts; non-powers of two are refused).
    pub fn add_ivar7(
        &mut self,
        class: &str,
        name: &str,
        type_encoding: &str,
        size: u64,
        alignment: u64,
    ) -> Result<u64, ObjCError> {
        if !alignment.is_power_of_two() || alignment > 16 || size == 0 {
            return Err(ObjCError::InvalidClass { addr: 0 });
        }
        let pair = self
            .pairs
            .get_mut(class)
            .ok_or_else(|| ObjCError::UnknownClass(class.to_string()))?;
        if pair.state != PairState7::Building {
            return Err(ObjCError::InvalidClass { addr: 0 });
        }
        if pair.ivars.iter().any(|i| i.name == name) {
            return Err(ObjCError::InvalidClass { addr: 0 });
        }
        let offset = pair.instance_size().div_ceil(alignment) * alignment;
        pair.ivars.push(IvarSpec7 {
            name: name.to_string(),
            type_encoding: type_encoding.to_string(),
            offset,
            size,
            alignment,
        });
        Ok(offset)
    }

    /// `class_addMethod`: allowed before and after
    /// registration; after registration it lands on the
    /// runtime class immediately.
    pub fn add_method7(
        &mut self,
        runtime: &mut ObjCRuntime,
        class: &str,
        method: ObjCMethod,
    ) -> Result<(), ObjCError> {
        let pair = self
            .pairs
            .get_mut(class)
            .ok_or_else(|| ObjCError::UnknownClass(class.to_string()))?;
        match pair.state {
            PairState7::Building => {
                if let Some(pos) = pair.methods.iter().position(|m| m.name == method.name) {
                    pair.methods[pos] = method;
                } else {
                    pair.methods.push(method);
                }
                Ok(())
            }
            PairState7::Registered => runtime.add_method(class, method),
            PairState7::Disposed => Err(ObjCError::InvalidClass { addr: 0 }),
        }
    }

    /// `class_addProtocol`: allowed before and after
    /// registration.
    pub fn add_protocol7(
        &mut self,
        runtime: &mut ObjCRuntime,
        class: &str,
        protocol: &str,
    ) -> Result<(), ObjCError> {
        let pair = self
            .pairs
            .get_mut(class)
            .ok_or_else(|| ObjCError::UnknownClass(class.to_string()))?;
        match pair.state {
            PairState7::Building => {
                if !pair.protocols.iter().any(|p| p == protocol) {
                    pair.protocols.push(protocol.to_string());
                }
                Ok(())
            }
            PairState7::Registered => runtime.adopt_protocol(class, protocol),
            PairState7::Disposed => Err(ObjCError::InvalidClass { addr: 0 }),
        }
    }

    /// `objc_registerClassPair`: the class lands in the
    /// runtime with its methods and protocols, and the
    /// metaclass links synchronize: the new metaclass's
    /// superclass is the superclass's metaclass (or, for a
    /// root class, the class itself), and its isa is the
    /// root metaclass of the hierarchy.
    pub fn register7(
        &mut self,
        runtime: &mut ObjCRuntime,
        class: &str,
    ) -> Result<(), ObjCError> {
        let (superclass, methods, protocols) = {
            let pair = self
                .pairs
                .get(class)
                .ok_or_else(|| ObjCError::UnknownClass(class.to_string()))?;
            if pair.state != PairState7::Building {
                return Err(ObjCError::InvalidClass { addr: 0 });
            }
            (
                pair.superclass.clone(),
                pair.methods.clone(),
                pair.protocols.clone(),
            )
        };
        runtime.register_class(class, superclass.as_deref());
        for method in methods {
            runtime.add_method(class, method)?;
        }
        for protocol in &protocols {
            runtime.adopt_protocol(class, protocol)?;
        }
        let meta = Self::metaclass_name(class);
        match &superclass {
            None => {
                self.metaclass_super.insert(meta.clone(), class.to_string());
                self.metaclass_isa.insert(meta.clone(), meta.clone());
            }
            Some(super_name) => {
                let super_meta = Self::metaclass_name(super_name);
                self.metaclass_super.insert(meta.clone(), super_meta.clone());
                let root_meta = self.root_metaclass(super_name);
                self.metaclass_isa.insert(meta, root_meta);
                if let Some(super_pair) = self.pairs.get_mut(super_name) {
                    super_pair.subclasses += 1;
                }
            }
        }
        if let Some(pair) = self.pairs.get_mut(class) {
            pair.state = PairState7::Registered;
        }
        Ok(())
    }

    fn root_metaclass(&self, class: &str) -> String {
        let mut current = class.to_string();
        loop {
            match self.pairs.get(&current).and_then(|p| p.superclass.clone()) {
                Some(super_name) => current = super_name,
                None => return Self::metaclass_name(&current),
            }
        }
    }

    pub fn metaclass_superclass7(&self, class: &str) -> Option<&str> {
        self.metaclass_super
            .get(&Self::metaclass_name(class))
            .map(|s| s.as_str())
    }

    pub fn metaclass_isa7(&self, class: &str) -> Option<&str> {
        self.metaclass_isa
            .get(&Self::metaclass_name(class))
            .map(|s| s.as_str())
    }

    pub fn pair_name7(&self, class: &str) -> Option<&str> {
        self.pairs.get(class).map(|p| p.name.as_str())
    }

    pub fn instance_size7(&self, class: &str) -> Option<u64> {
        self.pairs.get(class).map(|p| p.instance_size())
    }

    pub fn ivar_offset7(&self, class: &str, ivar: &str) -> Option<u64> {
        self.pairs
            .get(class)
            .and_then(|p| p.ivars.iter().find(|i| i.name == ivar).map(|i| i.offset))
    }

    pub fn state7(&self, class: &str) -> Option<PairState7> {
        self.pairs.get(class).map(|p| p.state)
    }

    /// Track a live instance so disposal can refuse while
    /// instances exist, as `objc_disposeClassPair` does.
    pub fn note_instance7(&mut self, class: &str) {
        if let Some(pair) = self.pairs.get_mut(class) {
            pair.instances += 1;
        }
    }

    pub fn note_dealloc7(&mut self, class: &str) {
        if let Some(pair) = self.pairs.get_mut(class) {
            pair.instances = pair.instances.saturating_sub(1);
        }
    }

    /// `objc_disposeClassPair`: refused while instances
    /// live or registered subclasses exist.
    pub fn dispose7(&mut self, class: &str) -> Result<(), ObjCError> {
        let pair = self
            .pairs
            .get_mut(class)
            .ok_or_else(|| ObjCError::UnknownClass(class.to_string()))?;
        if pair.instances > 0 || pair.subclasses > 0 {
            return Err(ObjCError::InvalidClass { addr: 0 });
        }
        pair.state = PairState7::Disposed;
        Ok(())
    }
}

impl Pair7 {
    fn instance_size(&self) -> u64 {
        self.ivars
            .iter()
            .map(|i| i.offset + i.size)
            .max()
            .unwrap_or(self.superclass_size)
    }
}

impl Default for PairRegistry7 {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------
// Page-based autorelease pools
// ---------------------------------------------------------------

/// Pointer slots per pool page (the real page is 4096
/// bytes; the slot count is the model's page capacity).
pub const POOL_SLOTS_PER_PAGE7: usize = 504;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PoolStats7 {
    pub pages_allocated: u64,
    pub pages_freed: u64,
    pub slots_released: u64,
    pub high_water_slots: usize,
    pub drains: u64,
}

struct PoolPage7 {
    slots: Vec<Option<u64>>,
}

/// Page-based autorelease pools over real `ObjCMemory`
/// retain counts. `push7` writes a boundary marker and
/// returns its token; `drain7` releases everything after
/// the boundary in reverse order and frees pages that
/// empty out, keeping one hot page for reuse.
pub struct PoolPages7 {
    pages: Vec<PoolPage7>,
    /// (page, slot) of the next write.
    cursor: (usize, usize),
    open: Vec<(usize, usize)>,
    stats: PoolStats7,
}

impl PoolPages7 {
    pub fn new() -> Self {
        Self {
            pages: Vec::new(),
            cursor: (0, 0),
            open: Vec::new(),
            stats: PoolStats7::default(),
        }
    }

    pub fn stats(&self) -> PoolStats7 {
        self.stats
    }

    pub fn page_count7(&self) -> usize {
        self.pages.len()
    }

    pub fn open_pools7(&self) -> usize {
        self.open.len()
    }

    fn slot_count(&self) -> usize {
        self.pages.iter().map(|p| p.slots.len()).sum()
    }

    fn write_slot(&mut self, value: Option<u64>) {
        let (page, slot) = self.cursor;
        if page >= self.pages.len() {
            self.pages.push(PoolPage7 { slots: Vec::new() });
            self.stats.pages_allocated += 1;
        }
        debug_assert_eq!(self.pages[page].slots.len(), slot);
        self.pages[page].slots.push(value);
        let next = slot + 1;
        self.cursor = if next >= POOL_SLOTS_PER_PAGE7 {
            (page + 1, 0)
        } else {
            (page, next)
        };
        self.stats.high_water_slots = self.stats.high_water_slots.max(self.slot_count());
    }

    /// `objc_autoreleasePoolPush`: write a boundary marker;
    /// the returned token identifies this pool.
    pub fn push7(&mut self) -> usize {
        let token = self.open.len();
        self.open.push(self.cursor);
        self.write_slot(None);
        token
    }

    /// `objc_autorelease`: append an object to the
    /// innermost pool. Without an open pool this is an
    /// error in the model (the real runtime leaks with a
    /// warning; refusing keeps the accounting honest).
    pub fn autorelease7(&mut self, handle: u64) -> Result<(), ObjCError> {
        if self.open.is_empty() {
            return Err(ObjCError::InvalidClass { addr: handle });
        }
        self.write_slot(Some(handle));
        Ok(())
    }

    /// `objc_autoreleasePoolPop`: release every object
    /// after the token's boundary in reverse order,
    /// including inner pools' objects. Pages past the
    /// boundary page that empty out are freed except one
    /// hot page. Returns the released handles in release
    /// order. A stale token is an error.
    pub fn drain7(
        &mut self,
        memory: &mut ObjCMemory,
        token: usize,
    ) -> Result<Vec<u64>, ObjCError> {
        let Some(&boundary) = self.open.get(token) else {
            return Err(ObjCError::InvalidClass { addr: token as u64 });
        };
        let mut released = Vec::new();
        // Walk from the cursor back to the boundary.
        let mut page = self.pages.len();
        while page > 0 {
            page -= 1;
            let floor = if page == boundary.0 { boundary.1 } else { 0 };
            while self.pages[page].slots.len() > floor {
                if let Some(Some(handle)) = self.pages[page].slots.pop() {
                    let _ = memory.objc_release(handle);
                    released.push(handle);
                    self.stats.slots_released += 1;
                }
            }
            if page == boundary.0 {
                break;
            }
        }
        self.cursor = boundary;
        self.open.truncate(token);
        self.stats.drains += 1;
        // Free emptied pages past the boundary page, keeping
        // one hot page.
        let mut kept_hot = false;
        let mut i = self.pages.len();
        while i > boundary.0 + 1 {
            i -= 1;
            if self.pages[i].slots.is_empty() {
                if kept_hot {
                    self.pages.remove(i);
                    self.stats.pages_freed += 1;
                } else {
                    kept_hot = true;
                }
            }
        }
        if self.cursor.0 >= self.pages.len() && !self.pages.is_empty() {
            self.cursor = (self.pages.len() - 1, self.pages[self.pages.len() - 1].slots.len());
        }
        Ok(released)
    }
}

impl Default for PoolPages7 {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------
// Property attributes and accessor synthesis
// ---------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryPolicy7 {
    Assign,
    Retain,
    Copy,
    Weak,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Property7 {
    pub type_encoding: String,
    pub readonly: bool,
    pub policy: MemoryPolicy7,
    pub nonatomic: bool,
    pub dynamic: bool,
    pub getter: Option<String>,
    pub setter: Option<String>,
    pub ivar: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PropertyError7 {
    MissingType,
    UnknownAttribute(char),
    DuplicatePolicy,
    EmptyAccessorName(char),
    Empty,
}

/// Split an attribute string on commas that sit at bracket
/// depth zero (type encodings carry commas inside `<>`,
/// `{}`, `()`, and `[]`).
fn split_attrs7(attrs: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut current = String::new();
    for ch in attrs.chars() {
        match ch {
            '<' | '{' | '(' | '[' => {
                depth += 1;
                current.push(ch);
            }
            '>' | '}' | ')' | ']' => {
                depth -= 1;
                current.push(ch);
            }
            ',' if depth == 0 => {
                parts.push(std::mem::take(&mut current));
            }
            _ => current.push(ch),
        }
    }
    if !current.is_empty() {
        parts.push(current);
    }
    parts
}

/// Parse a property attribute string (`T@"NSString",C,N,
/// V_name`): `T` type, `R` readonly, `C` copy, `&` retain,
/// `W` weak, `N` nonatomic, `D` dynamic, `G` getter, `S`
/// setter, `V` ivar. Two memory policies are a duplicate
/// error; unknown letters are refused by name.
pub fn parse_property7(attrs: &str) -> Result<Property7, PropertyError7> {
    if attrs.is_empty() {
        return Err(PropertyError7::Empty);
    }
    let mut prop = Property7 {
        type_encoding: String::new(),
        readonly: false,
        policy: MemoryPolicy7::Assign,
        nonatomic: false,
        dynamic: false,
        getter: None,
        setter: None,
        ivar: None,
    };
    let mut policy_seen = false;
    for part in split_attrs7(attrs) {
        let mut chars = part.chars();
        let Some(letter) = chars.next() else {
            continue;
        };
        let rest: String = chars.collect();
        match letter {
            'T' => prop.type_encoding = rest,
            'R' => prop.readonly = true,
            'C' | '&' | 'W' => {
                if policy_seen {
                    return Err(PropertyError7::DuplicatePolicy);
                }
                policy_seen = true;
                prop.policy = match letter {
                    'C' => MemoryPolicy7::Copy,
                    '&' => MemoryPolicy7::Retain,
                    _ => MemoryPolicy7::Weak,
                };
            }
            'N' => prop.nonatomic = true,
            'D' => prop.dynamic = true,
            'G' => {
                if rest.is_empty() {
                    return Err(PropertyError7::EmptyAccessorName('G'));
                }
                prop.getter = Some(rest);
            }
            'S' => {
                if rest.is_empty() {
                    return Err(PropertyError7::EmptyAccessorName('S'));
                }
                prop.setter = Some(rest);
            }
            'V' => {
                if rest.is_empty() {
                    return Err(PropertyError7::EmptyAccessorName('V'));
                }
                prop.ivar = Some(rest);
            }
            other => return Err(PropertyError7::UnknownAttribute(other)),
        }
    }
    if prop.type_encoding.is_empty() {
        return Err(PropertyError7::MissingType);
    }
    Ok(prop)
}

impl Property7 {
    pub fn getter_selector7(&self, name: &str) -> String {
        self.getter.clone().unwrap_or_else(|| name.to_string())
    }

    /// The setter selector: a custom setter always wins;
    /// readonly without one has no setter.
    pub fn setter_selector7(&self, name: &str) -> Option<String> {
        if let Some(setter) = &self.setter {
            return Some(setter.clone());
        }
        if self.readonly {
            return None;
        }
        let mut chars = name.chars();
        let first = chars.next().unwrap_or('x').to_ascii_uppercase();
        Some(format!("set{first}{}:", chars.as_str()))
    }

    pub fn getter_types7(&self) -> String {
        format!("{}@:", self.type_encoding)
    }

    pub fn setter_types7(&self) -> String {
        format!("v@:{}", self.type_encoding)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessorPlan7 {
    pub getter: String,
    pub setter: Option<String>,
    pub policy: MemoryPolicy7,
    pub ivar: Option<String>,
}

/// Synthesize a property's accessors onto a runtime class:
/// the getter (and the setter, when one exists) land as
/// real methods with encodings derived from the property
/// type. Returns the plan the memory semantics run under.
pub fn synthesize7(
    runtime: &mut ObjCRuntime,
    class: &str,
    name: &str,
    prop: &Property7,
    imp_base: u64,
) -> Result<AccessorPlan7, ObjCError> {
    let getter = prop.getter_selector7(name);
    runtime.add_method(
        class,
        ObjCMethod {
            name: getter.clone(),
            types: prop.getter_types7(),
            imp: imp_base,
            sel_ptr: 0,
        },
    )?;
    let setter = prop.setter_selector7(name);
    if let Some(setter_name) = &setter {
        runtime.add_method(
            class,
            ObjCMethod {
                name: setter_name.clone(),
                types: prop.setter_types7(),
                imp: imp_base + 1,
                sel_ptr: 0,
            },
        )?;
    }
    Ok(AccessorPlan7 {
        getter,
        setter,
        policy: prop.policy,
        ivar: prop.ivar.clone(),
    })
}

/// Run a synthesized setter's memory semantics over
/// `ObjCMemory`: retain retains the new value before
/// releasing the old; copy allocates a fresh instance of
/// the value's class (the model's `copyWithZone:`) and
/// releases the old; weak and assign store without
/// retaining. Returns the handle to store.
pub fn apply_set7(
    runtime: &ObjCRuntime,
    memory: &mut ObjCMemory,
    plan: &AccessorPlan7,
    old: Option<u64>,
    new: Option<u64>,
) -> Result<Option<u64>, ObjCError> {
    let stored = match (plan.policy, new) {
        (_, None) => None,
        (MemoryPolicy7::Retain, Some(handle)) => {
            memory.objc_retain(handle)?;
            Some(handle)
        }
        (MemoryPolicy7::Copy, Some(handle)) => {
            let class_id = memory.class_of(handle)?;
            let class_name = runtime
                .class(class_id)
                .map(|c| c.name.clone())
                .ok_or(ObjCError::UnknownObject(handle))?;
            Some(memory.objc_alloc(runtime, &class_name)?)
        }
        (MemoryPolicy7::Weak | MemoryPolicy7::Assign, Some(handle)) => Some(handle),
    };
    // Retain and Copy own the stored value, so the old
    // value releases after the new one is secured; for
    // Retain with the same value the retain-then-release
    // nets zero and never drops the object early.
    if let Some(old_handle) = old {
        if matches!(
            plan.policy,
            MemoryPolicy7::Retain | MemoryPolicy7::Copy
        ) {
            let _ = memory.objc_release(old_handle);
        }
    }
    Ok(stored)
}

/// Run a synthesized getter: weak storage zeroes once the
/// object deallocates; every other policy returns the
/// stored handle as-is.
pub fn apply_get7(
    memory: &ObjCMemory,
    plan: &AccessorPlan7,
    stored: Option<u64>,
) -> Option<u64> {
    match (plan.policy, stored) {
        (MemoryPolicy7::Weak, Some(handle)) => {
            if memory.is_alive(handle) {
                Some(handle)
            } else {
                None
            }
        }
        _ => stored,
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

    #[test]
    fn chain_lookup_finds_superclass_method_first() {
        let mut runtime = ObjCRuntime::new();
        runtime.register_class("Base", None);
        runtime.register_class("Sub", Some("Base"));
        runtime.add_method("Base", method("greet", 11)).unwrap();
        let mut chain = ForwardChain7::new();
        let (outcome, trace) = chain
            .dispatch7(&mut runtime, "Sub", 1, "greet", vec![])
            .unwrap();
        assert_eq!(trace.outcome, "lookup");
        assert_eq!(
            trace.stages,
            vec![Stage7::Lookup {
                found_in: "Base".to_string()
            }]
        );
        match outcome {
            ChainOutcome7::Method { method, .. } => assert_eq!(method.imp, 11),
            other => panic!("expected method, got {other:?}"),
        }
        assert_eq!(chain.stats().lookups, 1);
    }

    #[test]
    fn chain_resolver_adds_method_before_target_stage() {
        let mut runtime = ObjCRuntime::new();
        runtime.register_class("Dyn", None);
        let mut chain = ForwardChain7::new();
        chain.register_resolver7(
            "Dyn",
            Box::new(|runtime: &mut ObjCRuntime, sel: &str| {
                if sel == "late" {
                    runtime.add_method("Dyn", method("late", 22)).unwrap();
                    true
                } else {
                    false
                }
            }),
        );
        // A target provider exists but resolution runs first.
        chain.register_target_provider7(
            "Dyn",
            Box::new(|_| Some(("Elsewhere".to_string(), 9))),
        );
        let (outcome, trace) = chain
            .dispatch7(&mut runtime, "Dyn", 1, "late", vec![])
            .unwrap();
        assert_eq!(trace.outcome, "resolve");
        match outcome {
            ChainOutcome7::Method { method, .. } => assert_eq!(method.imp, 22),
            other => panic!("expected method, got {other:?}"),
        }
        assert_eq!(chain.stats().resolves, 1);
        assert_eq!(chain.stats().target_redirects, 0);
    }

    #[test]
    fn chain_target_redirects_and_self_target_is_ignored() {
        let mut runtime = ObjCRuntime::new();
        runtime.register_class("Proxy", None);
        runtime.register_class("Real", None);
        runtime.add_method("Real", method("work", 33)).unwrap();
        let mut chain = ForwardChain7::new();
        chain.register_target_provider7(
            "Proxy",
            Box::new(|sel: &str| {
                if sel == "work" {
                    Some(("Real".to_string(), 77))
                } else {
                    Some(("Proxy".to_string(), 5))
                }
            }),
        );
        chain.register_invocation_handler7(
            "Proxy",
            Box::new(|inv: &mut NSInvocation| {
                inv.set_return_value(InvocationValue::Int(7));
                InvocationValue::Int(7)
            }),
        );
        let (outcome, trace) = chain
            .dispatch7(&mut runtime, "Proxy", 5, "work", vec![])
            .unwrap();
        assert_eq!(trace.outcome, "target");
        match outcome {
            ChainOutcome7::Method {
                method,
                on_class,
                on_handle,
            } => {
                assert_eq!(method.imp, 33);
                assert_eq!(on_class, "Real");
                assert_eq!(on_handle, 77);
            }
            other => panic!("expected method, got {other:?}"),
        }
        // Self-target is ignored: falls to invocation.
        let (outcome, trace) = chain
            .dispatch7(&mut runtime, "Proxy", 5, "other", vec![])
            .unwrap();
        assert_eq!(trace.outcome, "invocation");
        assert_eq!(outcome, ChainOutcome7::Forwarded(InvocationValue::Int(7)));
    }

    #[test]
    fn chain_cycle_refused_and_unrecognized_errors() {
        let mut runtime = ObjCRuntime::new();
        runtime.register_class("A", None);
        runtime.register_class("B", None);
        let mut chain = ForwardChain7::new();
        chain.register_target_provider7("A", Box::new(|_| Some(("B".to_string(), 2))));
        chain.register_target_provider7("B", Box::new(|_| Some(("A".to_string(), 1))));
        let err = chain
            .dispatch7(&mut runtime, "A", 1, "missing", vec![])
            .unwrap_err();
        match err {
            ObjCError::NoMethod { class, selector } => {
                assert_eq!(class, "A");
                assert_eq!(selector, "missing");
            }
            other => panic!("expected NoMethod, got {other:?}"),
        }
        assert_eq!(chain.stats().cycles_refused, 1);
        assert_eq!(chain.stats().unrecognized, 1);
        assert_eq!(chain.stats().target_redirects, 1);
    }

    #[test]
    fn class_pair_ivars_offsets_and_registration() {
        let mut runtime = ObjCRuntime::new();
        runtime.register_class("NSObject", None);
        let mut pairs = PairRegistry7::new();
        pairs.allocate7(&runtime, "Widget", Some("NSObject")).unwrap();
        // NSObject is a runtime class: ivar base is the isa
        // word (8). A 4-byte int at align 4 lands at 8; an
        // 8-byte pointer at align 8 lands at 16.
        assert_eq!(pairs.add_ivar7("Widget", "_count", "i", 4, 4).unwrap(), 8);
        assert_eq!(pairs.add_ivar7("Widget", "_name", "@", 8, 8).unwrap(), 16);
        assert_eq!(pairs.instance_size7("Widget"), Some(24));
        assert!(pairs.add_ivar7("Widget", "_count", "i", 4, 4).is_err());
        assert!(pairs.add_ivar7("Widget", "_bad", "i", 4, 3).is_err());
        pairs
            .add_method7(&mut runtime, "Widget", method("draw", 44))
            .unwrap();
        pairs.register7(&mut runtime, "Widget").unwrap();
        assert_eq!(pairs.state7("Widget"), Some(PairState7::Registered));
        assert_eq!(pairs.ivar_offset7("Widget", "_name"), Some(16));
        // Ivars are frozen after registration; methods are not.
        assert!(pairs.add_ivar7("Widget", "_late", "i", 4, 4).is_err());
        pairs
            .add_method7(&mut runtime, "Widget", method("resize", 45))
            .unwrap();
        let sel = runtime.selector_id("resize").unwrap();
        let id = runtime.class_id("Widget").unwrap();
        assert_eq!(runtime.lookup_method(id, sel).unwrap().imp, 45);
        // Metaclass synchronization: Widget's metaclass
        // superclass is NSObject's metaclass; its isa is
        // NSObject's metaclass (the hierarchy root here is
        // NSObject, a runtime class with no pair).
        assert_eq!(
            pairs.metaclass_superclass7("Widget"),
            Some("NSObject (metaclass)")
        );
    }

    #[test]
    fn class_pair_root_metaclass_and_dispose_rules() {
        let mut runtime = ObjCRuntime::new();
        let mut pairs = PairRegistry7::new();
        pairs.allocate7(&runtime, "Root", None).unwrap();
        pairs.register7(&mut runtime, "Root").unwrap();
        // Root metaclass: superclass is the root class,
        // isa is itself.
        assert_eq!(pairs.metaclass_superclass7("Root"), Some("Root"));
        assert_eq!(pairs.metaclass_isa7("Root"), Some("Root (metaclass)"));
        pairs.allocate7(&runtime, "Child", Some("Root")).unwrap();
        pairs.register7(&mut runtime, "Child").unwrap();
        assert_eq!(
            pairs.metaclass_superclass7("Child"),
            Some("Root (metaclass)")
        );
        assert_eq!(pairs.metaclass_isa7("Child"), Some("Root (metaclass)"));
        // Dispose refuses with a live subclass, then with a
        // live instance, then succeeds.
        assert!(pairs.dispose7("Root").is_err());
        pairs.note_instance7("Child");
        assert!(pairs.dispose7("Child").is_err());
        pairs.note_dealloc7("Child");
        pairs.dispose7("Child").unwrap();
        assert_eq!(pairs.state7("Child"), Some(PairState7::Disposed));
        // Unknown superclass is refused at allocation.
        assert!(pairs.allocate7(&runtime, "Orphan", Some("Nope")).is_err());
    }

    #[test]
    fn pool_pages_drain_in_reverse_and_free_pages() {
        let mut runtime = ObjCRuntime::new();
        runtime.register_class("Thing", None);
        let mut memory = ObjCMemory::new();
        let mut pools = PoolPages7::new();
        let outer = pools.push7();
        let a = memory.objc_alloc(&runtime, "Thing").unwrap();
        let b = memory.objc_alloc(&runtime, "Thing").unwrap();
        memory.objc_retain(a).unwrap();
        pools.autorelease7(a).unwrap();
        let inner = pools.push7();
        pools.autorelease7(b).unwrap();
        pools.autorelease7(a).unwrap();
        // Drain the inner pool: releases b then a (reverse).
        let released = pools.drain7(&mut memory, inner).unwrap();
        assert_eq!(released, vec![a, b]);
        assert_eq!(memory.retain_count(a), Some(1));
        assert!(!memory.is_alive(b));
        // Drain the outer pool: releases a's last retain.
        let released = pools.drain7(&mut memory, outer).unwrap();
        assert_eq!(released, vec![a]);
        assert!(!memory.is_alive(a));
        assert_eq!(pools.open_pools7(), 0);
        // Stale token and pool-less autorelease are errors.
        assert!(pools.drain7(&mut memory, outer).is_err());
        assert!(pools.autorelease7(a).is_err());
        assert_eq!(pools.stats().slots_released, 3);
        assert_eq!(pools.stats().drains, 2);
    }

    #[test]
    fn pool_pages_span_pages_and_keep_one_hot() {
        let mut runtime = ObjCRuntime::new();
        runtime.register_class("Thing", None);
        let mut memory = ObjCMemory::new();
        let mut pools = PoolPages7::new();
        let token = pools.push7();
        // Boundary slot + 1200 objects spans three pages.
        let mut handles = Vec::new();
        for _ in 0..1200 {
            let h = memory.objc_alloc(&runtime, "Thing").unwrap();
            memory.objc_retain(h).unwrap();
            pools.autorelease7(h).unwrap();
            handles.push(h);
        }
        assert_eq!(pools.page_count7(), 3);
        assert_eq!(pools.stats().high_water_slots, 1201);
        let released = pools.drain7(&mut memory, token).unwrap();
        assert_eq!(released.len(), 1200);
        assert_eq!(released[0], handles[1199]);
        assert_eq!(released[1199], handles[0]);
        // Boundary page plus one hot page remain; one freed.
        assert_eq!(pools.page_count7(), 2);
        assert_eq!(pools.stats().pages_freed, 1);
        assert!(handles.iter().all(|h| memory.retain_count(*h) == Some(1)));
    }

    #[test]
    fn property_parse_full_attribute_string() {
        let prop = parse_property7("T@\"NSString<NSCopying>\",C,N,V_name").unwrap();
        assert_eq!(prop.type_encoding, "@\"NSString<NSCopying>\"");
        assert_eq!(prop.policy, MemoryPolicy7::Copy);
        assert!(prop.nonatomic);
        assert!(!prop.readonly);
        assert_eq!(prop.ivar.as_deref(), Some("_name"));
        assert_eq!(prop.getter_selector7("name"), "name");
        assert_eq!(prop.setter_selector7("name").as_deref(), Some("setName:"));
        assert_eq!(prop.getter_types7(), "@\"NSString<NSCopying>\"@:");
        assert_eq!(prop.setter_types7(), "v@:@\"NSString<NSCopying>\"");
        // Struct type with inner commas stays one attribute.
        let prop = parse_property7("T{CGRect={CGPoint=dd}{CGSize=dd}},N").unwrap();
        assert_eq!(prop.type_encoding, "{CGRect={CGPoint=dd}{CGSize=dd}}");
    }

    #[test]
    fn property_parse_custom_accessors_and_errors() {
        let prop = parse_property7("Ti,R,GisEnabled,SsetEnabled:,D").unwrap();
        assert!(prop.readonly);
        assert!(prop.dynamic);
        assert_eq!(prop.getter_selector7("enabled"), "isEnabled");
        // A custom setter exists even when readonly.
        assert_eq!(prop.setter_selector7("enabled").as_deref(), Some("setEnabled:"));
        let prop = parse_property7("Ti,R").unwrap();
        assert_eq!(prop.setter_selector7("count"), None);
        assert_eq!(parse_property7(""), Err(PropertyError7::Empty));
        assert_eq!(parse_property7("N"), Err(PropertyError7::MissingType));
        assert_eq!(
            parse_property7("Ti,C,&"),
            Err(PropertyError7::DuplicatePolicy)
        );
        assert_eq!(
            parse_property7("Ti,Z"),
            Err(PropertyError7::UnknownAttribute('Z'))
        );
        assert_eq!(
            parse_property7("Ti,G"),
            Err(PropertyError7::EmptyAccessorName('G'))
        );
    }

    #[test]
    fn property_synthesis_and_memory_semantics() {
        let mut runtime = ObjCRuntime::new();
        runtime.register_class("Holder", None);
        runtime.register_class("Value", None);
        let mut memory = ObjCMemory::new();
        // Retain property.
        let prop = parse_property7("T@\"Value\",&,N,V_value").unwrap();
        let plan = synthesize7(&mut runtime, "Holder", "value", &prop, 100).unwrap();
        assert_eq!(plan.getter, "value");
        assert_eq!(plan.setter.as_deref(), Some("setValue:"));
        let holder = runtime.class_id("Holder").unwrap();
        let getter_sel = runtime.selector_id("value").unwrap();
        assert_eq!(runtime.lookup_method(holder, getter_sel).unwrap().imp, 100);
        let v1 = memory.objc_alloc(&runtime, "Value").unwrap();
        let stored = apply_set7(&runtime, &mut memory, &plan, None, Some(v1)).unwrap();
        assert_eq!(stored, Some(v1));
        assert_eq!(memory.retain_count(v1), Some(2));
        // Setting the same value retains then releases: net 0.
        let stored = apply_set7(&runtime, &mut memory, &plan, stored, Some(v1)).unwrap();
        assert_eq!(memory.retain_count(v1), Some(2));
        assert_eq!(apply_get7(&memory, &plan, stored), Some(v1));
        // Copy property: stores a fresh instance.
        let prop = parse_property7("T@\"Value\",C,N").unwrap();
        let copy_plan = synthesize7(&mut runtime, "Holder", "copied", &prop, 200).unwrap();
        let stored = apply_set7(&runtime, &mut memory, &copy_plan, None, Some(v1)).unwrap();
        let copied = stored.unwrap();
        assert_ne!(copied, v1);
        assert_eq!(memory.retain_count(copied), Some(1));
        // Weak property: zeroes after dealloc.
        let prop = parse_property7("T@\"Value\",W,N").unwrap();
        let weak_plan = synthesize7(&mut runtime, "Holder", "weakRef", &prop, 300).unwrap();
        let v2 = memory.objc_alloc(&runtime, "Value").unwrap();
        let stored = apply_set7(&runtime, &mut memory, &weak_plan, None, Some(v2)).unwrap();
        assert_eq!(memory.retain_count(v2), Some(1));
        assert_eq!(apply_get7(&memory, &weak_plan, stored), Some(v2));
        memory.objc_release(v2).unwrap();
        assert_eq!(apply_get7(&memory, &weak_plan, stored), None);
    }
}
