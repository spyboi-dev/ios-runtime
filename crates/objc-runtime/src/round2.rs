//! ObjC runtime round 2.
//!
//! Milestone 57. Second pass over the runtime surface: a
//! selector table, type-encoding and property-attribute
//! parsers, an ivar layout, a runtime snapshot, an
//! autorelease page, a weak side table, an association
//! manager, an exception-handler stack, a msgSend cache, and
//! a block descriptor with captures. All in-memory; the
//! exception stack and cache are host-side models of the
//! guest machinery, never a jump into guest code.

use crate::introspection::{ObjCIvar, ObjCProperty};
use crate::{ObjCRuntime, SelectorId};
use std::collections::HashMap;

// ------------------------------------------------------------ Selector table

/// A selector table: names interned to ids, with equality by
/// id. Separate from `ObjCRuntime` so a bridge can intern
/// selectors without registering classes.
#[derive(Debug, Default)]
pub struct SelectorTable {
    names: HashMap<String, SelectorId>,
    ids: HashMap<SelectorId, String>,
    next: u32,
}

impl SelectorTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// Intern a name; the same name always returns the same id.
    pub fn register(&mut self, name: &str) -> SelectorId {
        if let Some(id) = self.names.get(name) {
            return *id;
        }
        let id = SelectorId(self.next);
        self.next += 1;
        self.names.insert(name.to_string(), id);
        self.ids.insert(id, name.to_string());
        id
    }

    pub fn name(&self, id: SelectorId) -> Option<&str> {
        self.ids.get(&id).map(|s| s.as_str())
    }

    pub fn id(&self, name: &str) -> Option<SelectorId> {
        self.names.get(name).copied()
    }

    pub fn is_equal(&self, a: SelectorId, b: SelectorId) -> bool {
        a == b
    }

    pub fn count(&self) -> usize {
        self.names.len()
    }
}

// ------------------------------------------------------------ Type encodings

/// A parsed ObjC method type encoding: return type, then one
/// type per argument (`@` self, `:` selector, then the real
/// arguments). Unknown letters are kept verbatim and the
/// encoding is marked invalid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MethodTypeEncoding {
    pub raw: String,
    pub return_type: String,
    pub arg_types: Vec<String>,
    pub valid: bool,
}

const KNOWN_TYPES: &str = "v@:#cCiIsSlLqQfdbB^?";

impl MethodTypeEncoding {
    pub fn parse(raw: &str) -> Self {
        let mut chars = raw.chars();
        let return_type = chars.next().map(|c| c.to_string()).unwrap_or_default();
        let arg_types: Vec<String> = chars.map(|c| c.to_string()).collect();
        let valid = !return_type.is_empty()
            && return_type.chars().all(|c| KNOWN_TYPES.contains(c))
            && arg_types
                .iter()
                .all(|t| t.chars().all(|c| KNOWN_TYPES.contains(c)));
        Self {
            raw: raw.to_string(),
            return_type,
            arg_types,
            valid,
        }
    }

    /// Number of real arguments after `self` and `_cmd`.
    pub fn real_arg_count(&self) -> usize {
        self.arg_types.len().saturating_sub(2)
    }

    pub fn is_void_return(&self) -> bool {
        self.return_type == "v"
    }
}

/// Parsed property attributes, per the `T@,C,N,V_name` wire
/// format: type, ownership, atomicity, and backing ivar.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PropertyAttributes {
    pub type_encoding: String,
    pub is_copy: bool,
    pub is_strong: bool,
    pub is_weak: bool,
    pub is_readonly: bool,
    pub is_nonatomic: bool,
    pub is_dynamic: bool,
    pub ivar_name: Option<String>,
}

impl PropertyAttributes {
    pub fn parse(attributes: &str) -> Self {
        let mut out = Self::default();
        for part in attributes.split(',') {
            if let Some(t) = part.strip_prefix('T') {
                out.type_encoding = t.to_string();
            } else if let Some(v) = part.strip_prefix('V') {
                out.ivar_name = Some(v.to_string());
            } else {
                match part {
                    "C" => out.is_copy = true,
                    "&" => out.is_strong = true,
                    "W" => out.is_weak = true,
                    "R" => out.is_readonly = true,
                    "N" => out.is_nonatomic = true,
                    "D" => out.is_dynamic = true,
                    _ => {}
                }
            }
        }
        out
    }

    /// Re-emit the attribute string in canonical order.
    pub fn to_attribute_string(&self) -> String {
        let mut parts = vec![format!("T{}", self.type_encoding)];
        if self.is_copy {
            parts.push("C".to_string());
        }
        if self.is_strong {
            parts.push("&".to_string());
        }
        if self.is_weak {
            parts.push("W".to_string());
        }
        if self.is_readonly {
            parts.push("R".to_string());
        }
        if self.is_nonatomic {
            parts.push("N".to_string());
        }
        if self.is_dynamic {
            parts.push("D".to_string());
        }
        if let Some(ivar) = &self.ivar_name {
            parts.push(format!("V{ivar}"));
        }
        parts.join(",")
    }
}

/// One parsed property, with its attributes decoded.
#[derive(Debug, Clone)]
pub struct ParsedProperty {
    pub name: String,
    pub attributes: PropertyAttributes,
}

impl ParsedProperty {
    pub fn from_objc_property(property: &ObjCProperty) -> Self {
        Self {
            name: property.name.clone(),
            attributes: PropertyAttributes::parse(&property.attributes),
        }
    }
}

// ------------------------------------------------------------ Ivar layout

/// An ivar layout: ivars packed in registration order with
/// alignment, reporting each ivar's offset and the class's
/// total instance size.
#[derive(Debug, Default)]
pub struct IvarLayout {
    ivars: Vec<ObjCIvar>,
    next_offset: u64,
}

impl IvarLayout {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add an ivar, aligned up to `alignment`. Returns its
    /// offset.
    pub fn add_ivar(&mut self, name: &str, type_encoding: &str, size: u64, alignment: u64) -> u64 {
        let align = alignment.max(1);
        let offset = self.next_offset.div_ceil(align) * align;
        self.ivars
            .push(ObjCIvar::new(name, type_encoding, offset, size));
        self.next_offset = offset + size;
        offset
    }

    pub fn offset(&self, name: &str) -> Option<u64> {
        self.ivars.iter().find(|i| i.name == name).map(|i| i.offset)
    }

    pub fn ivar_count(&self) -> usize {
        self.ivars.len()
    }

    /// Total instance size, rounded up to 8-byte alignment.
    pub fn total_size(&self) -> u64 {
        self.next_offset.div_ceil(8) * 8
    }

    pub fn ivars(&self) -> &[ObjCIvar] {
        &self.ivars
    }
}

// ------------------------------------------------------------ Runtime snapshot

/// A point-in-time summary of a runtime: class names, method
/// counts, and protocol names.
#[derive(Debug, Clone)]
pub struct RuntimeSnapshot {
    pub class_names: Vec<String>,
    pub method_counts: HashMap<String, usize>,
    pub protocol_names: Vec<String>,
}

impl RuntimeSnapshot {
    pub fn capture(runtime: &ObjCRuntime) -> Self {
        let mut class_names: Vec<String> =
            runtime.classes.iter().map(|c| c.name.clone()).collect();
        class_names.sort();
        let mut method_counts = HashMap::new();
        for class in &runtime.classes {
            method_counts.insert(class.name.clone(), class.methods.len());
        }
        let mut protocol_names: Vec<String> =
            runtime.protocols.iter().map(|p| p.name.clone()).collect();
        protocol_names.sort();
        Self {
            class_names,
            method_counts,
            protocol_names,
        }
    }

    pub fn class_count(&self) -> usize {
        self.class_names.len()
    }

    pub fn method_count(&self, class: &str) -> usize {
        self.method_counts.get(class).copied().unwrap_or(0)
    }

    pub fn total_methods(&self) -> usize {
        self.method_counts.values().sum()
    }
}

// ------------------------------------------------------------ Autorelease page

/// One autorelease pool page: objects pushed in order, drained
/// in reverse order (LIFO), with a running drained total.
#[derive(Debug, Default)]
pub struct AutoreleasePoolPage {
    objects: Vec<u64>,
    drained_total: usize,
    depth: usize,
}

impl AutoreleasePoolPage {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_pool(&mut self) {
        self.depth += 1;
    }

    /// Autorelease an object into the current pool. Returns
    /// false when no pool is open.
    pub fn autorelease(&mut self, object: u64) -> bool {
        if self.depth == 0 {
            return false;
        }
        self.objects.push(object);
        true
    }

    /// Drain the innermost pool: releases its objects in
    /// reverse order and returns them.
    pub fn drain(&mut self) -> Vec<u64> {
        if self.depth == 0 {
            return Vec::new();
        }
        self.depth -= 1;
        let mut out = std::mem::take(&mut self.objects);
        out.reverse();
        self.drained_total += out.len();
        out
    }

    pub fn depth(&self) -> usize {
        self.depth
    }

    pub fn pending_count(&self) -> usize {
        self.objects.len()
    }

    pub fn drained_total(&self) -> usize {
        self.drained_total
    }
}

// ------------------------------------------------------------ Weak side table

/// A weak side table: weak references keyed by id, zeroed
/// together when their target deallocates.
#[derive(Debug, Default)]
pub struct WeakTable {
    targets: HashMap<u64, i64>,
    weak_refs: HashMap<u64, u64>,
    next_target: u64,
    next_weak: u64,
}

impl WeakTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn alloc(&mut self, value: i64) -> u64 {
        let id = self.next_target;
        self.next_target += 1;
        self.targets.insert(id, value);
        id
    }

    /// Create a weak reference to a live target. Returns `None`
    /// when the target is already dead.
    pub fn store_weak(&mut self, target: u64) -> Option<u64> {
        if !self.targets.contains_key(&target) {
            return None;
        }
        let id = self.next_weak;
        self.next_weak += 1;
        self.weak_refs.insert(id, target);
        Some(id)
    }

    /// Read through a weak reference: `None` when it was zeroed.
    pub fn load_weak(&self, weak: u64) -> Option<i64> {
        let target = self.weak_refs.get(&weak)?;
        self.targets.get(target).copied()
    }

    /// Deallocate a target: every weak reference to it reads
    /// `None` afterwards.
    pub fn dealloc(&mut self, target: u64) {
        self.targets.remove(&target);
        self.weak_refs.retain(|_, t| *t != target);
    }

    pub fn is_alive(&self, target: u64) -> bool {
        self.targets.contains_key(&target)
    }

    pub fn weak_count(&self) -> usize {
        self.weak_refs.len()
    }
}

// ------------------------------------------------------------ Associations

/// Association policies, mirroring `objc_AssociationPolicy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssociationPolicy2 {
    Assign,
    RetainNonatomic,
    CopyNonatomic,
    Retain,
    Copy,
}

/// An association manager: keyed values on objects, with
/// retain counts for the retaining policies.
#[derive(Debug, Default)]
pub struct AssociationManager {
    entries: HashMap<(u64, u64), (i64, AssociationPolicy2, u32)>,
}

impl AssociationManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&mut self, object: u64, key: u64, value: i64, policy: AssociationPolicy2) {
        let count = match policy {
            AssociationPolicy2::Assign => 0,
            _ => 1,
        };
        self.entries.insert((object, key), (value, policy, count));
    }

    pub fn get(&self, object: u64, key: u64) -> Option<i64> {
        self.entries.get(&(object, key)).map(|(v, _, _)| *v)
    }

    pub fn retain_count(&self, object: u64, key: u64) -> Option<u32> {
        self.entries.get(&(object, key)).map(|(_, _, c)| *c)
    }

    pub fn remove(&mut self, object: u64, key: u64) -> bool {
        self.entries.remove(&(object, key)).is_some()
    }

    /// Remove every association on an object, returning how
    /// many were removed.
    pub fn remove_all(&mut self, object: u64) -> usize {
        let keys: Vec<(u64, u64)> = self
            .entries
            .keys()
            .filter(|(o, _)| *o == object)
            .copied()
            .collect();
        let n = keys.len();
        for k in keys {
            self.entries.remove(&k);
        }
        n
    }

    pub fn count_for(&self, object: u64) -> usize {
        self.entries.keys().filter(|(o, _)| *o == object).count()
    }
}

// ------------------------------------------------------------ Exception stack

/// One caught exception: name, reason, and the handler that
/// caught it.
#[derive(Debug, Clone)]
pub struct CaughtException {
    pub name: String,
    pub reason: String,
    pub handler: String,
}

/// An exception-handler stack: handlers are pushed in order,
/// and a raise is caught by the innermost handler whose name
/// filter matches. Uncaught raises are recorded, never lost.
pub struct ExceptionStack {
    handlers: Vec<(String, Option<String>)>,
    caught: Vec<CaughtException>,
    uncaught: Vec<(String, String)>,
}

impl ExceptionStack {
    pub fn new() -> Self {
        Self {
            handlers: Vec::new(),
            caught: Vec::new(),
            uncaught: Vec::new(),
        }
    }

    /// Push a handler. `name_filter` of `None` catches every
    /// exception; `Some(name)` catches only that name.
    pub fn push_handler(&mut self, handler: &str, name_filter: Option<&str>) {
        self.handlers
            .push((handler.to_string(), name_filter.map(|s| s.to_string())));
    }

    pub fn pop_handler(&mut self) -> Option<String> {
        self.handlers.pop().map(|(h, _)| h)
    }

    /// Raise an exception. Returns the handler that caught it,
    /// or `None` when nothing caught it.
    pub fn raise(&mut self, name: &str, reason: &str) -> Option<String> {
        for (handler, filter) in self.handlers.iter().rev() {
            if filter.as_deref().map(|f| f == name).unwrap_or(true) {
                self.caught.push(CaughtException {
                    name: name.to_string(),
                    reason: reason.to_string(),
                    handler: handler.clone(),
                });
                return Some(handler.clone());
            }
        }
        self.uncaught.push((name.to_string(), reason.to_string()));
        None
    }

    pub fn caught_count(&self) -> usize {
        self.caught.len()
    }

    pub fn uncaught_count(&self) -> usize {
        self.uncaught.len()
    }

    pub fn handler_depth(&self) -> usize {
        self.handlers.len()
    }
}

impl Default for ExceptionStack {
    fn default() -> Self {
        Self::new()
    }
}

// ------------------------------------------------------------ MsgSend cache

/// A method cache for `objc_msgSend`: class+selector to
/// implementation address, with hit/miss counts. A cache flush
/// for one class drops only that class's entries.
#[derive(Debug, Default)]
pub struct MsgSendCache {
    entries: HashMap<(u32, u32), u64>,
    hits: u64,
    misses: u64,
}

impl MsgSendCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, class: u32, selector: u32, imp: u64) {
        self.entries.insert((class, selector), imp);
    }

    pub fn lookup(&mut self, class: u32, selector: u32) -> Option<u64> {
        match self.entries.get(&(class, selector)) {
            Some(imp) => {
                self.hits += 1;
                Some(*imp)
            }
            None => {
                self.misses += 1;
                None
            }
        }
    }

    pub fn flush_class(&mut self, class: u32) {
        self.entries.retain(|(c, _), _| *c != class);
    }

    pub fn flush_all(&mut self) {
        self.entries.clear();
    }

    pub fn hit_count(&self) -> u64 {
        self.hits
    }

    pub fn miss_count(&self) -> u64 {
        self.misses
    }

    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }
}

// ------------------------------------------------------------ Block descriptor

/// A block descriptor with captured variables: invoking the
/// block adds its captures to its arguments.
#[derive(Debug, Clone)]
pub struct BlockDescriptor2 {
    captures: Vec<i64>,
    invocations: u64,
}

impl BlockDescriptor2 {
    pub fn new(captures: Vec<i64>) -> Self {
        Self {
            captures,
            invocations: 0,
        }
    }

    /// Invoke with arguments; the result is the sum of the
    /// captures and the arguments.
    pub fn invoke(&mut self, args: &[i64]) -> i64 {
        self.invocations += 1;
        self.captures.iter().sum::<i64>() + args.iter().sum::<i64>()
    }

    pub fn capture_count(&self) -> usize {
        self.captures.len()
    }

    pub fn invocation_count(&self) -> u64 {
        self.invocations
    }

    pub fn capture(&self, index: usize) -> Option<i64> {
        self.captures.get(index).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selector_table_interns_names() {
        let mut table = SelectorTable::new();
        let a = table.register("alloc");
        let b = table.register("init");
        assert_eq!(table.register("alloc"), a);
        assert_ne!(a, b);
        assert_eq!(table.name(a), Some("alloc"));
        assert_eq!(table.id("init"), Some(b));
        assert!(table.is_equal(a, a));
        assert!(!table.is_equal(a, b));
        assert_eq!(table.count(), 2);
    }

    #[test]
    fn method_type_encoding_parses() {
        let enc = MethodTypeEncoding::parse("v@:");
        assert_eq!(enc.return_type, "v");
        assert_eq!(enc.arg_types, vec!["@".to_string(), ":".to_string()]);
        assert_eq!(enc.real_arg_count(), 0);
        assert!(enc.is_void_return());
        assert!(enc.valid);
        let enc2 = MethodTypeEncoding::parse("q@:q");
        assert_eq!(enc2.return_type, "q");
        assert_eq!(enc2.real_arg_count(), 1);
        assert!(!enc2.is_void_return());
        let bad = MethodTypeEncoding::parse("Z@:");
        assert!(!bad.valid);
        let empty = MethodTypeEncoding::parse("");
        assert!(!empty.valid);
    }

    #[test]
    fn property_attributes_parse_and_reemit() {
        let attrs = PropertyAttributes::parse("T@\"NSString\",C,N,V_name");
        assert_eq!(attrs.type_encoding, "@\"NSString\"");
        assert!(attrs.is_copy);
        assert!(attrs.is_nonatomic);
        assert_eq!(attrs.ivar_name.as_deref(), Some("_name"));
        assert!(!attrs.is_readonly);
        assert_eq!(attrs.to_attribute_string(), "T@\"NSString\",C,N,V_name");
        let weak = PropertyAttributes::parse("T@,W,N,V_delegate");
        assert!(weak.is_weak);
        let prop = ObjCProperty::new("title", "T@,C,N,V_title", Some("title"));
        let parsed = ParsedProperty::from_objc_property(&prop);
        assert_eq!(parsed.name, "title");
        assert!(parsed.attributes.is_copy);
    }

    #[test]
    fn ivar_layout_aligns_and_sizes() {
        let mut layout = IvarLayout::new();
        assert_eq!(layout.add_ivar("a", "c", 1, 1), 0);
        assert_eq!(layout.add_ivar("b", "q", 8, 8), 8);
        assert_eq!(layout.add_ivar("c", "c", 1, 1), 16);
        assert_eq!(layout.offset("b"), Some(8));
        assert_eq!(layout.offset("missing"), None);
        assert_eq!(layout.ivar_count(), 3);
        assert_eq!(layout.total_size(), 24);
    }

    #[test]
    fn runtime_snapshot_counts_methods() {
        let mut runtime = ObjCRuntime::new();
        runtime.register_class("UIView", None);
        runtime
            .add_method(
                "UIView",
                crate::ObjCMethod {
                    name: "init".to_string(),
                    types: "v@:".to_string(),
                    imp: 0x1000,
                    sel_ptr: 0,
                },
            )
            .unwrap();
        runtime
            .add_method(
                "UIView",
                crate::ObjCMethod {
                    name: "layout".to_string(),
                    types: "v@:".to_string(),
                    imp: 0x1008,
                    sel_ptr: 0,
                },
            )
            .unwrap();
        runtime.register_class("UILabel", Some("UIView"));
        let snap = RuntimeSnapshot::capture(&runtime);
        assert_eq!(snap.class_count(), 2);
        assert_eq!(snap.method_count("UIView"), 2);
        assert_eq!(snap.method_count("UILabel"), 0);
        assert_eq!(snap.total_methods(), 2);
        assert_eq!(snap.class_names, vec!["UILabel".to_string(), "UIView".to_string()]);
    }

    #[test]
    fn autorelease_page_drains_lifo() {
        let mut page = AutoreleasePoolPage::new();
        assert!(!page.autorelease(1));
        page.push_pool();
        assert!(page.autorelease(1));
        assert!(page.autorelease(2));
        assert!(page.autorelease(3));
        assert_eq!(page.pending_count(), 3);
        assert_eq!(page.drain(), vec![3, 2, 1]);
        assert_eq!(page.drained_total(), 3);
        assert_eq!(page.depth(), 0);
        assert!(page.drain().is_empty());
    }

    #[test]
    fn weak_table_zeroes_together() {
        let mut table = WeakTable::new();
        let target = table.alloc(42);
        let w1 = table.store_weak(target).unwrap();
        let w2 = table.store_weak(target).unwrap();
        assert_eq!(table.load_weak(w1), Some(42));
        assert_eq!(table.load_weak(w2), Some(42));
        assert!(table.is_alive(target));
        table.dealloc(target);
        assert_eq!(table.load_weak(w1), None);
        assert_eq!(table.load_weak(w2), None);
        assert!(!table.is_alive(target));
        assert_eq!(table.weak_count(), 0);
        assert_eq!(table.store_weak(target), None);
    }

    #[test]
    fn association_manager_policies_and_remove_all() {
        let mut manager = AssociationManager::new();
        manager.set(0x100, 1, 21, AssociationPolicy2::Retain);
        manager.set(0x100, 2, 22, AssociationPolicy2::Assign);
        assert_eq!(manager.get(0x100, 1), Some(21));
        assert_eq!(manager.retain_count(0x100, 1), Some(1));
        assert_eq!(manager.retain_count(0x100, 2), Some(0));
        assert_eq!(manager.count_for(0x100), 2);
        assert_eq!(manager.remove_all(0x100), 2);
        assert_eq!(manager.get(0x100, 1), None);
        assert!(!manager.remove(0x100, 1));
    }

    #[test]
    fn exception_stack_innermost_matching_catches() {
        let mut stack = ExceptionStack::new();
        stack.push_handler("outer", None);
        stack.push_handler("inner", Some("NSRangeException"));
        assert_eq!(
            stack.raise("NSRangeException", "out of bounds"),
            Some("inner".to_string())
        );
        assert_eq!(
            stack.raise("NSGenericException", "other"),
            Some("outer".to_string())
        );
        assert_eq!(stack.caught_count(), 2);
        assert_eq!(stack.pop_handler(), Some("inner".to_string()));
        assert_eq!(stack.handler_depth(), 1);
        let mut empty = ExceptionStack::new();
        assert_eq!(empty.raise("X", "y"), None);
        assert_eq!(empty.uncaught_count(), 1);
    }

    #[test]
    fn msgsend_cache_hits_misses_and_flush() {
        let mut cache = MsgSendCache::new();
        cache.insert(1, 2, 0x1000);
        cache.insert(1, 3, 0x1008);
        cache.insert(2, 2, 0x2000);
        assert_eq!(cache.lookup(1, 2), Some(0x1000));
        assert_eq!(cache.lookup(1, 9), None);
        assert_eq!((cache.hit_count(), cache.miss_count()), (1, 1));
        cache.flush_class(1);
        assert_eq!(cache.entry_count(), 1);
        assert_eq!(cache.lookup(2, 2), Some(0x2000));
        cache.flush_all();
        assert_eq!(cache.entry_count(), 0);
    }

    #[test]
    fn block_descriptor_sums_captures_and_args() {
        let mut block = BlockDescriptor2::new(vec![21, 21]);
        assert_eq!(block.invoke(&[]), 42);
        assert_eq!(block.invoke(&[1, 2]), 45);
        assert_eq!(block.invocation_count(), 2);
        assert_eq!(block.capture_count(), 2);
        assert_eq!(block.capture(0), Some(21));
        assert_eq!(block.capture(9), None);
    }
}
