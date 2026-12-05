//! Round 14: category method overriding order across the class
//! hierarchy, dynamic method resolution with reentrancy and
//! negative caching, the message forwarding path from fast
//! forwarding to forwardInvocation, class cluster factories
//! with placeholder allocation.

use std::collections::{HashMap, HashSet};

// ---------- Category overriding order ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MethodSource14 {
    ClassOwn,
    Category(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedMethod14 {
    pub imp: u64,
    pub source: MethodSource14,
    pub defining_class: String,
    /// Definitions that lost, in search order.
    pub shadowed: Vec<(String, MethodSource14, u64)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CategoryError14 {
    UnknownClass(String),
    DuplicateCategory { class: String, category: String },
    DuplicateSelectorInCategory { category: String, selector: String },
}

#[derive(Debug, Clone)]
struct Category14 {
    name: String,
    instance_methods: Vec<(String, u64)>,
    class_methods: Vec<(String, u64)>,
    load_seq: u64,
}

#[derive(Debug, Clone)]
struct Class14 {
    superclass: Option<String>,
    own_instance: Vec<(String, u64)>,
    own_class: Vec<(String, u64)>,
    categories: Vec<Category14>,
}

/// Category overriding order. Lookup walks from the receiver's
/// class upward; at each class, categories are searched before
/// the class's own method list, and among categories the most
/// recently loaded wins, matching how the runtime prepends
/// category method lists. A subclass's own method therefore
/// beats a superclass category, while a category on the
/// subclass beats the subclass's own method. Class methods
/// follow the same order over the metaclass side. Categories
/// loaded for a class that does not exist yet stay pending
/// and attach in load order when the class registers. Every
/// attach bumps a generation so cached resolutions can tell
/// they are stale.
#[derive(Debug, Default)]
pub struct CategoryOrder14 {
    classes: HashMap<String, Class14>,
    pending: Vec<(String, Category14)>,
    next_seq: u64,
    pub generation: u64,
}

impl CategoryOrder14 {
    pub fn new14() -> Self {
        Self::default()
    }

    pub fn add_class14(
        &mut self,
        name: &str,
        superclass: Option<&str>,
        own_instance: Vec<(String, u64)>,
        own_class: Vec<(String, u64)>,
    ) {
        self.classes.insert(
            name.to_string(),
            Class14 {
                superclass: superclass.map(|s| s.to_string()),
                own_instance,
                own_class,
                categories: Vec::new(),
            },
        );
        // Attach pending categories for this class in load
        // order.
        let mut still_pending = Vec::new();
        let mut attached = Vec::new();
        for (class, category) in std::mem::take(&mut self.pending) {
            if class == name {
                attached.push(category);
            } else {
                still_pending.push((class, category));
            }
        }
        self.pending = still_pending;
        if !attached.is_empty() {
            let class = self.classes.get_mut(name).expect("just inserted");
            class.categories.extend(attached);
            self.generation += 1;
        }
    }

    pub fn add_category14(
        &mut self,
        class: &str,
        category: &str,
        instance_methods: Vec<(String, u64)>,
        class_methods: Vec<(String, u64)>,
    ) -> Result<(), CategoryError14> {
        for methods in [&instance_methods, &class_methods] {
            let mut seen = HashSet::new();
            for (selector, _) in methods {
                if !seen.insert(selector.clone()) {
                    return Err(CategoryError14::DuplicateSelectorInCategory {
                        category: category.to_string(),
                        selector: selector.clone(),
                    });
                }
            }
        }
        self.next_seq += 1;
        let entry = Category14 {
            name: category.to_string(),
            instance_methods,
            class_methods,
            load_seq: self.next_seq,
        };
        match self.classes.get_mut(class) {
            Some(existing) => {
                if existing.categories.iter().any(|c| c.name == category) {
                    return Err(CategoryError14::DuplicateCategory {
                        class: class.to_string(),
                        category: category.to_string(),
                    });
                }
                existing.categories.push(entry);
                self.generation += 1;
                Ok(())
            }
            None => {
                if self
                    .pending
                    .iter()
                    .any(|(c, cat)| c == class && cat.name == category)
                {
                    return Err(CategoryError14::DuplicateCategory {
                        class: class.to_string(),
                        category: category.to_string(),
                    });
                }
                self.pending.push((class.to_string(), entry));
                Ok(())
            }
        }
    }

    pub fn pending_count14(&self) -> usize {
        self.pending.len()
    }

    fn chain14(&self, class: &str) -> Result<Vec<String>, CategoryError14> {
        let mut chain = Vec::new();
        let mut current = Some(class.to_string());
        let mut seen = HashSet::new();
        while let Some(name) = current {
            if !seen.insert(name.clone()) {
                break;
            }
            let entry = self
                .classes
                .get(&name)
                .ok_or_else(|| CategoryError14::UnknownClass(name.clone()))?;
            chain.push(name.clone());
            current = entry.superclass.clone();
        }
        Ok(chain)
    }

    /// Resolve a selector for a receiver of `class`. The
    /// winner is the first definition in search order; every
    /// later definition is reported as shadowed.
    pub fn resolve14(
        &self,
        class: &str,
        selector: &str,
        class_method: bool,
    ) -> Result<Option<ResolvedMethod14>, CategoryError14> {
        let chain = self.chain14(class)?;
        let mut found: Vec<(String, MethodSource14, u64)> = Vec::new();
        for class_name in &chain {
            let entry = &self.classes[class_name];
            // Categories first, most recently loaded first.
            let mut categories: Vec<&Category14> = entry.categories.iter().collect();
            categories.sort_by_key(|c| std::cmp::Reverse(c.load_seq));
            for category in categories {
                let methods = if class_method {
                    &category.class_methods
                } else {
                    &category.instance_methods
                };
                if let Some((_, imp)) = methods.iter().find(|(s, _)| s == selector) {
                    found.push((
                        class_name.clone(),
                        MethodSource14::Category(category.name.clone()),
                        *imp,
                    ));
                }
            }
            let own = if class_method {
                &entry.own_class
            } else {
                &entry.own_instance
            };
            if let Some((_, imp)) = own.iter().find(|(s, _)| s == selector) {
                found.push((class_name.clone(), MethodSource14::ClassOwn, *imp));
            }
        }
        if found.is_empty() {
            return Ok(None);
        }
        let (defining_class, source, imp) = found.remove(0);
        Ok(Some(ResolvedMethod14 {
            imp,
            source,
            defining_class,
            shadowed: found,
        }))
    }

    /// Classes whose resolutions a category attach on `class`
    /// can change: the class and its subclasses.
    pub fn affected_classes14(&self, class: &str) -> Vec<String> {
        let mut affected: Vec<String> = self
            .classes
            .keys()
            .filter(|name| {
                self.chain14(name)
                    .map(|chain| chain.iter().any(|c| c == class))
                    .unwrap_or(false)
            })
            .cloned()
            .collect();
        affected.sort();
        affected
    }
}

// ---------- Dynamic method resolution ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolveAction14 {
    /// The resolver added the method to the receiver's class.
    AddedToClass,
    /// The resolver added the method to a superclass, which
    /// also changes sibling classes.
    AddedToSuperclass,
    /// The resolver claims success but added nothing; the
    /// retry still misses and forwarding takes over.
    ClaimedButMissing,
    /// The resolver declined; forwarding takes over.
    Declined,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchOutcome14 {
    Direct { imp: u64, defining_class: String },
    ResolvedDynamically { imp: u64, defining_class: String },
    Forwarding,
    DoesNotRecognize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolverStats14 {
    pub resolver_calls: u64,
    pub dynamic_adds: u64,
    pub superclass_adds: u64,
    pub claimed_but_missing: u64,
    pub declined: u64,
    pub reentrant_refusals: u64,
    pub negative_cache_hits: u64,
}

/// Dynamic method resolution over the category-order table.
/// A lookup that misses the whole hierarchy calls the class's
/// resolver once for that selector; the resolver may add the
/// method to the class or a superclass, after which the
/// lookup retries. A resolver that re-enters resolution for
/// the same class and selector is refused. A failed
/// resolution is negatively cached until a method add or
/// category load bumps the generation, so repeated misses do
/// not re-run the resolver. `responds_to14` consults dynamic
/// resolution but not forwarding, matching
/// `respondsToSelector:`.
#[derive(Debug)]
pub struct DynamicResolver14 {
    table: CategoryOrder14,
    resolvers: HashMap<String, ResolveAction14>,
    added_imps: HashMap<(String, String, bool), u64>,
    negative_cache: HashMap<(String, String, bool), u64>,
    in_resolution: HashSet<(String, String, bool)>,
    next_imp: u64,
    pub stats: ResolverStats14,
}

impl DynamicResolver14 {
    pub fn new14(table: CategoryOrder14) -> Self {
        Self {
            table,
            resolvers: HashMap::new(),
            added_imps: HashMap::new(),
            negative_cache: HashMap::new(),
            in_resolution: HashSet::new(),
            next_imp: 0xD000,
            stats: ResolverStats14::default(),
        }
    }

    pub fn table14(&self) -> &CategoryOrder14 {
        &self.table
    }

    pub fn set_resolver14(&mut self, class: &str, action: ResolveAction14) {
        self.resolvers.insert(class.to_string(), action);
    }

    fn fresh_imp14(&mut self) -> u64 {
        self.next_imp += 1;
        self.next_imp
    }

    fn lookup_with_adds14(
        &self,
        class: &str,
        selector: &str,
        class_method: bool,
    ) -> Option<(u64, String)> {
        // Dynamically added methods sit on the class they
        // were added to. Search order matches the table: the
        // first defining level in the chain wins, and at the
        // same level a category or own method from the table
        // wins over a dynamic add, since class_addMethod
        // cannot replace an existing method.
        let chain = self.table.chain14(class).ok()?;
        let table_hit = self
            .table
            .resolve14(class, selector, class_method)
            .ok()
            .flatten()
            .map(|resolved| (resolved.imp, resolved.defining_class));
        let mut added_hit: Option<(usize, u64, String)> = None;
        for (index, class_name) in chain.iter().enumerate() {
            if let Some(imp) = self.added_imps.get(&(
                class_name.clone(),
                selector.to_string(),
                class_method,
            )) {
                added_hit = Some((index, *imp, class_name.clone()));
                break;
            }
        }
        match (table_hit, added_hit) {
            (Some((imp, defining)), Some((added_index, added_imp, added_class))) => {
                let table_index = chain.iter().position(|c| c == &defining).unwrap_or(usize::MAX);
                if added_index < table_index {
                    Some((added_imp, added_class))
                } else {
                    Some((imp, defining))
                }
            }
            (Some(hit), None) => Some(hit),
            (None, Some((_, imp, class))) => Some((imp, class)),
            (None, None) => None,
        }
    }

    /// Dispatch a message. `resolver_hook` runs inside the
    /// resolver call so re-entrant dispatch is observable.
    pub fn dispatch14(
        &mut self,
        class: &str,
        selector: &str,
        class_method: bool,
        resolver_hook: &mut dyn FnMut(&mut DynamicResolver14),
    ) -> DispatchOutcome14 {
        if let Some((imp, defining)) = self.lookup_with_adds14(class, selector, class_method) {
            return DispatchOutcome14::Direct {
                imp,
                defining_class: defining,
            };
        }
        let key = (class.to_string(), selector.to_string(), class_method);
        if let Some(&generation) = self.negative_cache.get(&key) {
            if generation == self.table.generation {
                self.stats.negative_cache_hits += 1;
                return DispatchOutcome14::Forwarding;
            }
        }
        if self.in_resolution.contains(&key) {
            self.stats.reentrant_refusals += 1;
            return DispatchOutcome14::Forwarding;
        }
        let Some(action) = self.resolvers.get(class).copied() else {
            self.negative_cache.insert(key, self.table.generation);
            return DispatchOutcome14::Forwarding;
        };
        self.stats.resolver_calls += 1;
        self.in_resolution.insert(key.clone());
        resolver_hook(self);
        self.in_resolution.remove(&key);
        match action {
            ResolveAction14::AddedToClass => {
                let imp = self.fresh_imp14();
                self.added_imps.insert(
                    (class.to_string(), selector.to_string(), class_method),
                    imp,
                );
                self.stats.dynamic_adds += 1;
                self.table.generation += 1;
                DispatchOutcome14::ResolvedDynamically {
                    imp,
                    defining_class: class.to_string(),
                }
            }
            ResolveAction14::AddedToSuperclass => {
                let chain = self.table.chain14(class).unwrap_or_default();
                let target = chain
                    .get(1)
                    .cloned()
                    .unwrap_or_else(|| class.to_string());
                let imp = self.fresh_imp14();
                self.added_imps.insert(
                    (target.clone(), selector.to_string(), class_method),
                    imp,
                );
                self.stats.dynamic_adds += 1;
                self.stats.superclass_adds += 1;
                self.table.generation += 1;
                DispatchOutcome14::ResolvedDynamically {
                    imp,
                    defining_class: target,
                }
            }
            ResolveAction14::ClaimedButMissing => {
                self.stats.claimed_but_missing += 1;
                self.negative_cache.insert(key, self.table.generation);
                DispatchOutcome14::Forwarding
            }
            ResolveAction14::Declined => {
                self.stats.declined += 1;
                self.negative_cache.insert(key, self.table.generation);
                DispatchOutcome14::Forwarding
            }
        }
    }

    /// `respondsToSelector:`: direct methods and dynamic
    /// resolution count; forwarding does not.
    pub fn responds_to14(&mut self, class: &str, selector: &str, class_method: bool) -> bool {
        let mut hook = |_: &mut DynamicResolver14| {};
        matches!(
            self.dispatch14(class, selector, class_method, &mut hook),
            DispatchOutcome14::Direct { .. } | DispatchOutcome14::ResolvedDynamically { .. }
        )
    }

    /// Add a category through the resolver so negative-cache
    /// entries from before the load stop applying.
    pub fn add_category14(
        &mut self,
        class: &str,
        category: &str,
        instance_methods: Vec<(String, u64)>,
        class_methods: Vec<(String, u64)>,
    ) -> Result<(), CategoryError14> {
        self.table
            .add_category14(class, category, instance_methods, class_methods)
    }
}

// ---------- Message forwarding paths ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature14 {
    pub arg_count: usize,
    pub return_kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation14 {
    pub selector: String,
    pub args: Vec<u64>,
    pub target: u32,
    pub return_value: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForwardOutcome14 {
    /// Fast forwarding delivered the message to a target that
    /// implements it.
    FastForwarded { target: u32, imp: u64, path: Vec<u32> },
    /// Full forwarding built an invocation and the handler
    /// produced a return value.
    Invoked { return_value: u64, path: Vec<u32> },
    /// No signature was available, so no invocation could be
    /// built: `doesNotRecognizeSelector:`.
    DoesNotRecognize { path: Vec<u32> },
    /// The forwarding chain loops.
    Cycle { path: Vec<u32> },
    /// The invocation's argument count disagrees with the
    /// signature.
    SignatureMismatch { expected: usize, got: usize },
}

#[derive(Debug, Clone)]
struct Forwarder14 {
    methods: HashMap<String, u64>,
    forwarding_target: Option<u32>,
    signatures: HashMap<String, Signature14>,
    /// selector -> return value the full-forwarding handler
    /// produces; absent means the handler declines.
    invocation_returns: HashMap<String, u64>,
}

/// The forwarding path a message takes when no method is
/// found: `forwardingTargetForSelector:` first (fast
/// forwarding, possibly chaining through several objects),
/// then `methodSignatureForSelector:` plus
/// `forwardInvocation:` (full forwarding), and finally
/// `doesNotRecognizeSelector:` when no signature exists.
/// Cycles in the target chain are refused with the path
/// named. Full forwarding validates the argument count
/// against the signature before the handler runs, and the
/// handler may retarget the invocation and substitute the
/// return value.
#[derive(Debug, Default)]
pub struct Forwarding14 {
    objects: HashMap<u32, Forwarder14>,
    pub invocations: Vec<Invocation14>,
}

impl Forwarding14 {
    pub fn new14() -> Self {
        Self::default()
    }

    pub fn add_object14(&mut self, id: u32) {
        self.objects.insert(
            id,
            Forwarder14 {
                methods: HashMap::new(),
                forwarding_target: None,
                signatures: HashMap::new(),
                invocation_returns: HashMap::new(),
            },
        );
    }

    pub fn add_method14(&mut self, id: u32, selector: &str, imp: u64) {
        if let Some(object) = self.objects.get_mut(&id) {
            object.methods.insert(selector.to_string(), imp);
        }
    }

    pub fn set_target14(&mut self, id: u32, target: Option<u32>) {
        if let Some(object) = self.objects.get_mut(&id) {
            object.forwarding_target = target;
        }
    }

    pub fn set_signature14(&mut self, id: u32, selector: &str, signature: Signature14) {
        if let Some(object) = self.objects.get_mut(&id) {
            object.signatures.insert(selector.to_string(), signature);
        }
    }

    pub fn set_invocation_return14(&mut self, id: u32, selector: &str, value: u64) {
        if let Some(object) = self.objects.get_mut(&id) {
            object.invocation_returns.insert(selector.to_string(), value);
        }
    }

    /// Send a message that the receiver does not implement
    /// directly. Direct implementation is checked first so
    /// the same entry point covers the whole path.
    pub fn send14(&mut self, receiver: u32, selector: &str, args: &[u64]) -> ForwardOutcome14 {
        let mut path = vec![receiver];
        let mut current = receiver;
        loop {
            let Some(object) = self.objects.get(&current) else {
                return ForwardOutcome14::DoesNotRecognize { path };
            };
            if let Some(imp) = object.methods.get(selector) {
                return ForwardOutcome14::FastForwarded {
                    target: current,
                    imp: *imp,
                    path,
                };
            }
            match object.forwarding_target {
                Some(target) => {
                    if path.contains(&target) {
                        path.push(target);
                        return ForwardOutcome14::Cycle { path };
                    }
                    path.push(target);
                    current = target;
                }
                None => break,
            }
        }
        // Full forwarding runs on the last object in the
        // chain: the message was delivered there and its
        // signature and invocation handler decide.
        let Some(object) = self.objects.get(&current) else {
            return ForwardOutcome14::DoesNotRecognize { path };
        };
        let Some(signature) = object.signatures.get(selector).cloned() else {
            return ForwardOutcome14::DoesNotRecognize { path };
        };
        if signature.arg_count != args.len() {
            return ForwardOutcome14::SignatureMismatch {
                expected: signature.arg_count,
                got: args.len(),
            };
        }
        let return_value = object.invocation_returns.get(selector).copied();
        let mut invocation = Invocation14 {
            selector: selector.to_string(),
            args: args.to_vec(),
            target: current,
            return_value: None,
        };
        match return_value {
            Some(value) => {
                invocation.return_value = Some(value);
                self.invocations.push(invocation);
                ForwardOutcome14::Invoked {
                    return_value: value,
                    path,
                }
            }
            None => {
                self.invocations.push(invocation);
                ForwardOutcome14::DoesNotRecognize { path }
            }
        }
    }

    /// Whether the receiver answers the selector through any
    /// forwarding stage (the proxy `respondsToSelector:`
    /// override shape).
    pub fn forwards_to14(&self, receiver: u32, selector: &str) -> bool {
        let mut current = receiver;
        let mut seen = HashSet::new();
        loop {
            if !seen.insert(current) {
                return false;
            }
            let Some(object) = self.objects.get(&current) else {
                return false;
            };
            if object.methods.contains_key(selector)
                || object.signatures.contains_key(selector)
            {
                return true;
            }
            match object.forwarding_target {
                Some(target) => current = target,
                None => return false,
            }
        }
    }
}

// ---------- Class cluster factories ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClusterInput14 {
    Empty,
    ShortAscii,
    LongText,
    Mutable,
    FileBacked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConcreteClass14 {
    pub name: String,
    pub handles: Vec<ClusterInput14>,
    pub primitive_methods: Vec<String>,
    pub mutable: bool,
    pub singleton: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClusterError14 {
    MissingPrimitives { class: String, missing: Vec<String> },
    NoConcreteFor(ClusterInput14),
    PlaceholderUsedAfterInit,
    NotAPlaceholder,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClusterInstance14 {
    pub concrete_class: String,
    pub content: String,
    pub identity: u64,
}

/// A class cluster: an abstract public class whose factory
/// returns instances of private concrete subclasses chosen
/// by the input. `alloc` on the cluster returns a
/// placeholder; initializing the placeholder replaces it with
/// a concrete instance, and using the placeholder afterwards
/// is an error. Concrete subclasses must implement the
/// cluster's primitive methods to register. Equality and
/// hashing are by content across concrete subclasses;
/// copying a mutable instance yields an immutable concrete,
/// copying an immutable one returns the same instance.
#[derive(Debug)]
pub struct ClassCluster14 {
    pub cluster_name: String,
    primitives: Vec<String>,
    concretes: Vec<ConcreteClass14>,
    next_identity: u64,
    singleton_identity: Option<u64>,
}

impl ClassCluster14 {
    pub fn new14(cluster_name: &str, primitives: Vec<String>) -> Self {
        Self {
            cluster_name: cluster_name.to_string(),
            primitives,
            concretes: Vec::new(),
            next_identity: 0,
            singleton_identity: None,
        }
    }

    pub fn register_concrete14(
        &mut self,
        concrete: ConcreteClass14,
    ) -> Result<(), ClusterError14> {
        let missing: Vec<String> = self
            .primitives
            .iter()
            .filter(|p| !concrete.primitive_methods.contains(p))
            .cloned()
            .collect();
        if !missing.is_empty() {
            return Err(ClusterError14::MissingPrimitives {
                class: concrete.name.clone(),
                missing,
            });
        }
        self.concretes.push(concrete);
        Ok(())
    }

    fn concrete_for14(&self, input: ClusterInput14) -> Option<&ConcreteClass14> {
        self.concretes
            .iter()
            .find(|c| c.handles.contains(&input))
    }

    /// `alloc` on the cluster class: a placeholder that must
    /// be initialized before use.
    pub fn alloc_placeholder14(&mut self) -> ClusterInstance14 {
        self.next_identity += 1;
        ClusterInstance14 {
            concrete_class: format!("{}Placeholder", self.cluster_name),
            content: String::new(),
            identity: self.next_identity,
        }
    }

    pub fn is_placeholder14(&self, instance: &ClusterInstance14) -> bool {
        instance.concrete_class == format!("{}Placeholder", self.cluster_name)
    }

    /// Initialize a placeholder with content: the placeholder
    /// is replaced by an instance of the concrete subclass
    /// for the input kind. Empty input returns the shared
    /// singleton when one is registered.
    pub fn init_placeholder14(
        &mut self,
        placeholder: &ClusterInstance14,
        input: ClusterInput14,
        content: &str,
    ) -> Result<ClusterInstance14, ClusterError14> {
        if !self.is_placeholder14(placeholder) {
            return Err(ClusterError14::NotAPlaceholder);
        }
        let concrete = self
            .concrete_for14(input)
            .ok_or(ClusterError14::NoConcreteFor(input))?
            .clone();
        if concrete.singleton {
            if let Some(identity) = self.singleton_identity {
                return Ok(ClusterInstance14 {
                    concrete_class: concrete.name,
                    content: content.to_string(),
                    identity,
                });
            }
        }
        self.next_identity += 1;
        let identity = self.next_identity;
        if concrete.singleton {
            self.singleton_identity = Some(identity);
        }
        Ok(ClusterInstance14 {
            concrete_class: concrete.name,
            content: content.to_string(),
            identity,
        })
    }

    /// Factory convenience: alloc plus init in one step.
    pub fn make14(
        &mut self,
        input: ClusterInput14,
        content: &str,
    ) -> Result<ClusterInstance14, ClusterError14> {
        let placeholder = self.alloc_placeholder14();
        self.init_placeholder14(&placeholder, input, content)
    }

    pub fn use_instance14<'a>(
        &self,
        instance: &'a ClusterInstance14,
    ) -> Result<&'a str, ClusterError14> {
        if self.is_placeholder14(instance) {
            return Err(ClusterError14::PlaceholderUsedAfterInit);
        }
        Ok(&instance.content)
    }

    /// Cluster equality: content equality across concrete
    /// subclasses.
    pub fn equal14(&self, a: &ClusterInstance14, b: &ClusterInstance14) -> bool {
        a.content == b.content
    }

    pub fn hash14(&self, instance: &ClusterInstance14) -> u64 {
        // FNV-1a over the content, matching equality.
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in instance.content.bytes() {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash
    }

    /// Copy: mutable instances copy to the immutable concrete
    /// for their content; immutable instances copy to
    /// themselves.
    pub fn copy14(
        &mut self,
        instance: &ClusterInstance14,
    ) -> Result<ClusterInstance14, ClusterError14> {
        let concrete = self
            .concretes
            .iter()
            .find(|c| c.name == instance.concrete_class)
            .ok_or(ClusterError14::NoConcreteFor(ClusterInput14::LongText))?
            .clone();
        if !concrete.mutable {
            return Ok(instance.clone());
        }
        let input = if instance.content.is_empty() {
            ClusterInput14::Empty
        } else if instance.content.len() <= 9 && instance.content.is_ascii() {
            ClusterInput14::ShortAscii
        } else {
            ClusterInput14::LongText
        };
        self.make14(input, &instance.content.clone())
    }

    pub fn is_kind_of_cluster14(&self, instance: &ClusterInstance14) -> bool {
        self.concretes.iter().any(|c| c.name == instance.concrete_class)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn methods14(pairs: &[(&str, u64)]) -> Vec<(String, u64)> {
        pairs.iter().map(|(s, imp)| (s.to_string(), *imp)).collect()
    }

    fn table14() -> CategoryOrder14 {
        let mut table = CategoryOrder14::new14();
        table.add_class14("Base", None, methods14(&[("draw", 100), ("name", 101)]), methods14(&[("make", 200)]));
        table.add_class14("Sub", Some("Base"), methods14(&[("draw", 110)]), vec![]);
        table
    }

    #[test]
    fn category_beats_own_method_on_same_class() {
        let mut table = table14();
        table
            .add_category14("Base", "Extras", methods14(&[("draw", 150)]), vec![])
            .unwrap();
        let resolved = table.resolve14("Base", "draw", false).unwrap().unwrap();
        assert_eq!(resolved.imp, 150);
        assert_eq!(resolved.source, MethodSource14::Category("Extras".into()));
        assert_eq!(resolved.shadowed.len(), 1);
        assert_eq!(resolved.shadowed[0].2, 100);
    }

    #[test]
    fn last_loaded_category_wins() {
        let mut table = table14();
        table.add_category14("Base", "First", methods14(&[("draw", 150)]), vec![]).unwrap();
        table.add_category14("Base", "Second", methods14(&[("draw", 160)]), vec![]).unwrap();
        let resolved = table.resolve14("Base", "draw", false).unwrap().unwrap();
        assert_eq!(resolved.imp, 160);
        assert_eq!(resolved.shadowed.len(), 2);
        assert_eq!(resolved.shadowed[0].1, MethodSource14::Category("First".into()));
        assert_eq!(resolved.shadowed[1].1, MethodSource14::ClassOwn);
    }

    #[test]
    fn subclass_own_beats_superclass_category() {
        let mut table = table14();
        table.add_category14("Base", "Extras", methods14(&[("draw", 150)]), vec![]).unwrap();
        let resolved = table.resolve14("Sub", "draw", false).unwrap().unwrap();
        assert_eq!(resolved.imp, 110);
        assert_eq!(resolved.defining_class, "Sub");
        // A selector only the superclass category defines is
        // found through the chain.
        table.add_category14("Base", "More", methods14(&[("glow", 170)]), vec![]).unwrap();
        let glow = table.resolve14("Sub", "glow", false).unwrap().unwrap();
        assert_eq!(glow.imp, 170);
        assert_eq!(glow.defining_class, "Base");
    }

    #[test]
    fn subclass_category_beats_subclass_own() {
        let mut table = table14();
        table.add_category14("Sub", "SubExtras", methods14(&[("draw", 190)]), vec![]).unwrap();
        let resolved = table.resolve14("Sub", "draw", false).unwrap().unwrap();
        assert_eq!(resolved.imp, 190);
        assert_eq!(resolved.shadowed[0].2, 110);
    }

    #[test]
    fn class_methods_follow_same_order() {
        let mut table = table14();
        table.add_category14("Base", "Factory", vec![], methods14(&[("make", 250)])).unwrap();
        let resolved = table.resolve14("Sub", "make", true).unwrap().unwrap();
        assert_eq!(resolved.imp, 250);
        assert_eq!(resolved.defining_class, "Base");
        // Instance lookup does not see class methods.
        assert!(table.resolve14("Base", "make", false).unwrap().is_none());
    }

    #[test]
    fn pending_category_attaches_when_class_registers() {
        let mut table = CategoryOrder14::new14();
        table.add_category14("Later", "Early", methods14(&[("draw", 300)]), vec![]).unwrap();
        assert_eq!(table.pending_count14(), 1);
        table.add_class14("Later", None, methods14(&[("draw", 100)]), vec![]);
        assert_eq!(table.pending_count14(), 0);
        let resolved = table.resolve14("Later", "draw", false).unwrap().unwrap();
        assert_eq!(resolved.imp, 300);
    }

    #[test]
    fn category_errors_and_generation() {
        let mut table = table14();
        let before = table.generation;
        table.add_category14("Base", "Extras", methods14(&[("draw", 150)]), vec![]).unwrap();
        assert_eq!(table.generation, before + 1);
        assert!(matches!(
            table.add_category14("Base", "Extras", vec![], vec![]),
            Err(CategoryError14::DuplicateCategory { .. })
        ));
        assert!(matches!(
            table.add_category14("Base", "Dup", methods14(&[("a", 1), ("a", 2)]), vec![]),
            Err(CategoryError14::DuplicateSelectorInCategory { .. })
        ));
        assert!(matches!(
            table.resolve14("Nope", "draw", false),
            Err(CategoryError14::UnknownClass(_))
        ));
        assert_eq!(table.affected_classes14("Base"), vec!["Base".to_string(), "Sub".to_string()]);
    }

    #[test]
    fn dynamic_resolution_adds_and_retries() {
        let mut resolver = DynamicResolver14::new14(table14());
        resolver.set_resolver14("Sub", ResolveAction14::AddedToClass);
        let mut hook = |_: &mut DynamicResolver14| {};
        let outcome = resolver.dispatch14("Sub", "sparkle", false, &mut hook);
        assert!(matches!(outcome, DispatchOutcome14::ResolvedDynamically { .. }));
        assert_eq!(resolver.stats.resolver_calls, 1);
        // Second dispatch is direct and does not re-resolve.
        let outcome = resolver.dispatch14("Sub", "sparkle", false, &mut hook);
        assert!(matches!(outcome, DispatchOutcome14::Direct { .. }));
        assert_eq!(resolver.stats.resolver_calls, 1);
        assert!(resolver.responds_to14("Sub", "sparkle", false));
    }

    #[test]
    fn superclass_add_affects_siblings() {
        let mut table = table14();
        table.add_class14("Sibling", Some("Base"), vec![], vec![]);
        let mut resolver = DynamicResolver14::new14(table);
        resolver.set_resolver14("Sub", ResolveAction14::AddedToSuperclass);
        let mut hook = |_: &mut DynamicResolver14| {};
        let outcome = resolver.dispatch14("Sub", "glow", false, &mut hook);
        match outcome {
            DispatchOutcome14::ResolvedDynamically { defining_class, .. } => {
                assert_eq!(defining_class, "Base");
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(resolver.responds_to14("Sibling", "glow", false));
        assert_eq!(resolver.stats.superclass_adds, 1);
    }

    #[test]
    fn declined_resolution_is_negatively_cached() {
        let mut resolver = DynamicResolver14::new14(table14());
        resolver.set_resolver14("Sub", ResolveAction14::Declined);
        let mut hook = |_: &mut DynamicResolver14| {};
        assert_eq!(resolver.dispatch14("Sub", "nope", false, &mut hook), DispatchOutcome14::Forwarding);
        assert_eq!(resolver.dispatch14("Sub", "nope", false, &mut hook), DispatchOutcome14::Forwarding);
        assert_eq!(resolver.stats.resolver_calls, 1);
        assert_eq!(resolver.stats.negative_cache_hits, 1);
        // A category load bumps the generation and the next
        // dispatch resolves directly.
        resolver
            .add_category14("Sub", "Fix", methods14(&[("nope", 777)]), vec![])
            .unwrap();
        assert!(matches!(
            resolver.dispatch14("Sub", "nope", false, &mut hook),
            DispatchOutcome14::Direct { imp: 777, .. }
        ));
    }

    #[test]
    fn claimed_but_missing_falls_to_forwarding() {
        let mut resolver = DynamicResolver14::new14(table14());
        resolver.set_resolver14("Sub", ResolveAction14::ClaimedButMissing);
        let mut hook = |_: &mut DynamicResolver14| {};
        assert_eq!(
            resolver.dispatch14("Sub", "ghost", false, &mut hook),
            DispatchOutcome14::Forwarding
        );
        assert_eq!(resolver.stats.claimed_but_missing, 1);
        assert!(!resolver.responds_to14("Sub", "ghost", false));
    }

    #[test]
    fn reentrant_resolution_is_refused() {
        let mut resolver = DynamicResolver14::new14(table14());
        resolver.set_resolver14("Sub", ResolveAction14::AddedToClass);
        let mut inner_outcome = None;
        let mut hook = |r: &mut DynamicResolver14| {
            let mut inner_hook = |_: &mut DynamicResolver14| {};
            inner_outcome = Some(r.dispatch14("Sub", "loop", false, &mut inner_hook));
        };
        let outcome = resolver.dispatch14("Sub", "loop", false, &mut hook);
        assert!(matches!(outcome, DispatchOutcome14::ResolvedDynamically { .. }));
        assert_eq!(inner_outcome, Some(DispatchOutcome14::Forwarding));
        assert_eq!(resolver.stats.reentrant_refusals, 1);
    }

    #[test]
    fn direct_method_skips_resolver() {
        let mut resolver = DynamicResolver14::new14(table14());
        resolver.set_resolver14("Sub", ResolveAction14::AddedToClass);
        let mut hook = |_: &mut DynamicResolver14| {};
        assert!(matches!(
            resolver.dispatch14("Sub", "draw", false, &mut hook),
            DispatchOutcome14::Direct { imp: 110, .. }
        ));
        assert_eq!(resolver.stats.resolver_calls, 0);
    }

    #[test]
    fn fast_forwarding_chain_delivers() {
        let mut forwarding = Forwarding14::new14();
        forwarding.add_object14(1);
        forwarding.add_object14(2);
        forwarding.add_object14(3);
        forwarding.set_target14(1, Some(2));
        forwarding.set_target14(2, Some(3));
        forwarding.add_method14(3, "greet", 42);
        assert_eq!(
            forwarding.send14(1, "greet", &[]),
            ForwardOutcome14::FastForwarded {
                target: 3,
                imp: 42,
                path: vec![1, 2, 3]
            }
        );
        assert!(forwarding.forwards_to14(1, "greet"));
    }

    #[test]
    fn forwarding_cycle_is_named() {
        let mut forwarding = Forwarding14::new14();
        forwarding.add_object14(1);
        forwarding.add_object14(2);
        forwarding.set_target14(1, Some(2));
        forwarding.set_target14(2, Some(1));
        assert_eq!(
            forwarding.send14(1, "spin", &[]),
            ForwardOutcome14::Cycle { path: vec![1, 2, 1] }
        );
        assert!(!forwarding.forwards_to14(1, "spin"));
    }

    #[test]
    fn full_forwarding_builds_invocation() {
        let mut forwarding = Forwarding14::new14();
        forwarding.add_object14(1);
        forwarding.set_signature14(
            1,
            "add:to:",
            Signature14 {
                arg_count: 2,
                return_kind: "int".into(),
            },
        );
        forwarding.set_invocation_return14(1, "add:to:", 9);
        assert_eq!(
            forwarding.send14(1, "add:to:", &[4, 5]),
            ForwardOutcome14::Invoked {
                return_value: 9,
                path: vec![1]
            }
        );
        assert_eq!(forwarding.invocations.len(), 1);
        assert_eq!(forwarding.invocations[0].args, vec![4, 5]);
        assert_eq!(forwarding.invocations[0].return_value, Some(9));
    }

    #[test]
    fn signature_mismatch_and_missing_signature() {
        let mut forwarding = Forwarding14::new14();
        forwarding.add_object14(1);
        forwarding.set_signature14(
            1,
            "add:to:",
            Signature14 {
                arg_count: 2,
                return_kind: "int".into(),
            },
        );
        assert_eq!(
            forwarding.send14(1, "add:to:", &[4]),
            ForwardOutcome14::SignatureMismatch {
                expected: 2,
                got: 1
            }
        );
        assert_eq!(
            forwarding.send14(1, "unknown", &[]),
            ForwardOutcome14::DoesNotRecognize { path: vec![1] }
        );
        // A signature without a handler return still records
        // the invocation, then does not recognize.
        assert_eq!(
            forwarding.send14(1, "add:to:", &[4, 5]),
            ForwardOutcome14::DoesNotRecognize { path: vec![1] }
        );
        assert_eq!(forwarding.invocations.len(), 1);
    }

    fn cluster14() -> ClassCluster14 {
        let mut cluster = ClassCluster14::new14(
            "Text",
            vec!["length".into(), "characterAtIndex:".into()],
        );
        let primitives = vec!["length".to_string(), "characterAtIndex:".to_string()];
        cluster
            .register_concrete14(ConcreteClass14 {
                name: "EmptyText".into(),
                handles: vec![ClusterInput14::Empty],
                primitive_methods: primitives.clone(),
                mutable: false,
                singleton: true,
            })
            .unwrap();
        cluster
            .register_concrete14(ConcreteClass14 {
                name: "SmallText".into(),
                handles: vec![ClusterInput14::ShortAscii],
                primitive_methods: primitives.clone(),
                mutable: false,
                singleton: false,
            })
            .unwrap();
        cluster
            .register_concrete14(ConcreteClass14 {
                name: "HeapText".into(),
                handles: vec![ClusterInput14::LongText, ClusterInput14::FileBacked],
                primitive_methods: primitives.clone(),
                mutable: false,
                singleton: false,
            })
            .unwrap();
        cluster
            .register_concrete14(ConcreteClass14 {
                name: "MutableText".into(),
                handles: vec![ClusterInput14::Mutable],
                primitive_methods: primitives,
                mutable: true,
                singleton: false,
            })
            .unwrap();
        cluster
    }

    #[test]
    fn cluster_factory_picks_concrete_by_input() {
        let mut cluster = cluster14();
        let small = cluster.make14(ClusterInput14::ShortAscii, "hi").unwrap();
        assert_eq!(small.concrete_class, "SmallText");
        let long = cluster.make14(ClusterInput14::LongText, "a longer piece of text").unwrap();
        assert_eq!(long.concrete_class, "HeapText");
        assert!(cluster.is_kind_of_cluster14(&small));
        assert_eq!(cluster.use_instance14(&small).unwrap(), "hi");
    }

    #[test]
    fn placeholder_must_be_initialized() {
        let mut cluster = cluster14();
        let placeholder = cluster.alloc_placeholder14();
        assert!(cluster.is_placeholder14(&placeholder));
        assert_eq!(
            cluster.use_instance14(&placeholder),
            Err(ClusterError14::PlaceholderUsedAfterInit)
        );
        let instance = cluster
            .init_placeholder14(&placeholder, ClusterInput14::ShortAscii, "hi")
            .unwrap();
        assert_eq!(instance.concrete_class, "SmallText");
        assert_eq!(
            cluster.init_placeholder14(&instance, ClusterInput14::ShortAscii, "hi"),
            Err(ClusterError14::NotAPlaceholder)
        );
    }

    #[test]
    fn empty_input_returns_singleton() {
        let mut cluster = cluster14();
        let a = cluster.make14(ClusterInput14::Empty, "").unwrap();
        let b = cluster.make14(ClusterInput14::Empty, "").unwrap();
        assert_eq!(a.identity, b.identity);
        assert_eq!(a.concrete_class, "EmptyText");
    }

    #[test]
    fn concrete_missing_primitives_is_refused() {
        let mut cluster = ClassCluster14::new14("Text", vec!["length".into(), "characterAtIndex:".into()]);
        let error = cluster.register_concrete14(ConcreteClass14 {
            name: "BrokenText".into(),
            handles: vec![ClusterInput14::LongText],
            primitive_methods: vec!["length".into()],
            mutable: false,
            singleton: false,
        });
        assert_eq!(
            error,
            Err(ClusterError14::MissingPrimitives {
                class: "BrokenText".into(),
                missing: vec!["characterAtIndex:".into()]
            })
        );
    }

    #[test]
    fn cluster_equality_and_copy_semantics() {
        let mut cluster = cluster14();
        let small = cluster.make14(ClusterInput14::ShortAscii, "hi").unwrap();
        let mutable = cluster.make14(ClusterInput14::Mutable, "hi").unwrap();
        assert!(cluster.equal14(&small, &mutable));
        assert_eq!(cluster.hash14(&small), cluster.hash14(&mutable));
        // Copying an immutable instance returns itself.
        let small_copy = cluster.copy14(&small).unwrap();
        assert_eq!(small_copy.identity, small.identity);
        // Copying a mutable instance yields an immutable
        // concrete with a fresh identity.
        let mutable_copy = cluster.copy14(&mutable).unwrap();
        assert_eq!(mutable_copy.concrete_class, "SmallText");
        assert_ne!(mutable_copy.identity, mutable.identity);
        assert!(cluster.equal14(&mutable, &mutable_copy));
    }
}
