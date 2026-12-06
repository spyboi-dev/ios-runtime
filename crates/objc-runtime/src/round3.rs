//! ObjC round 6: runtime round 3, bridge round 3, blocks
//! round 3, introspection round 3.
//!
//! Milestone 67. These build on the registered runtime, the
//! msgSend bridge types, the Block ABI types, and the
//! introspection lists that already exist: an index over the
//! registered classes, a call trace and result planner for
//! bridge results, block signature parsing and a host-side
//! block model with copy/dispose refcounts, and class dumps
//! with protocol and ivar audits. All in-memory; no guest
//! code runs here.

use crate::blocks::{
    BLOCK_HAS_COPY_DISPOSE, BLOCK_HAS_CTOR, BLOCK_HAS_SIGNATURE, BLOCK_HAS_STRET,
    BLOCK_IS_GLOBAL,
};
use crate::bridge::{GateRecord, MsgSendArgs, MsgSendResult};
use crate::introspection::{ObjCIvar, ObjCProperty};
use crate::{ObjCError, ObjCMethod, ObjCRuntime};
use std::collections::HashMap;

// ------------------------------------------------------------
// Runtime round 3
// ------------------------------------------------------------

/// An index over the registered classes: superclass chains,
/// subclass lists, and method totals, captured from one
/// `ObjCRuntime`.
#[derive(Debug, Clone, Default)]
pub struct RuntimeIndex {
    /// Class name -> superclass name, when one is registered.
    supers: HashMap<String, Option<String>>,
    /// Class name -> own method names, in registration order.
    methods: HashMap<String, Vec<String>>,
}

impl RuntimeIndex {
    pub fn capture(runtime: &ObjCRuntime) -> Self {
        let mut supers = HashMap::new();
        let mut methods = HashMap::new();
        for class in &runtime.classes {
            supers.insert(class.name.clone(), class.superclass.clone());
            methods.insert(
                class.name.clone(),
                class.methods.iter().map(|m| m.name.clone()).collect(),
            );
        }
        Self { supers, methods }
    }

    pub fn class_count(&self) -> usize {
        self.supers.len()
    }

    /// Class names in sorted order.
    pub fn class_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.supers.keys().cloned().collect();
        names.sort();
        names
    }

    /// Depth in the superclass chain: a root class is 0, its
    /// subclass 1, and so on. Unknown classes return `None`;
    /// a superclass cycle stops at the repeated class instead
    /// of looping.
    pub fn depth_of(&self, name: &str) -> Option<usize> {
        if !self.supers.contains_key(name) {
            return None;
        }
        let mut depth = 0usize;
        let mut seen: Vec<String> = vec![name.to_string()];
        let mut current = name.to_string();
        while let Some(Some(super_name)) = self.supers.get(&current) {
            if seen.contains(super_name) || !self.supers.contains_key(super_name) {
                break;
            }
            seen.push(super_name.clone());
            depth += 1;
            current = super_name.clone();
        }
        Some(depth)
    }

    /// The superclass chain from `name` up to the root,
    /// starting with `name` itself.
    pub fn chain_of(&self, name: &str) -> Vec<String> {
        let mut chain = Vec::new();
        let mut current = Some(name.to_string());
        while let Some(class) = current {
            if chain.contains(&class) || !self.supers.contains_key(&class) {
                break;
            }
            chain.push(class.clone());
            current = self.supers.get(&class).cloned().flatten();
        }
        chain
    }

    /// Direct subclasses of `name`, sorted.
    pub fn subclasses_of(&self, name: &str) -> Vec<String> {
        let mut out: Vec<String> = self
            .supers
            .iter()
            .filter(|(_, sup)| sup.as_deref() == Some(name))
            .map(|(class, _)| class.clone())
            .collect();
        out.sort();
        out
    }

    /// Every class whose own method list contains `selector`,
    /// sorted.
    pub fn classes_with_method(&self, selector: &str) -> Vec<String> {
        let mut out: Vec<String> = self
            .methods
            .iter()
            .filter(|(_, list)| list.iter().any(|m| m == selector))
            .map(|(class, _)| class.clone())
            .collect();
        out.sort();
        out
    }

    pub fn total_methods(&self) -> usize {
        self.methods.values().map(Vec::len).sum()
    }

    pub fn method_count(&self, name: &str) -> usize {
        self.methods.get(name).map(Vec::len).unwrap_or(0)
    }
}

/// The difference between two method lists: names added,
/// names removed, and names whose implementation changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MethodListDiff {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub changed: Vec<String>,
}

pub fn diff_method_lists(before: &[ObjCMethod], after: &[ObjCMethod]) -> MethodListDiff {
    let mut diff = MethodListDiff::default();
    for method in after {
        match before.iter().find(|m| m.name == method.name) {
            None => diff.added.push(method.name.clone()),
            Some(old) if old.imp != method.imp => diff.changed.push(method.name.clone()),
            Some(_) => {}
        }
    }
    for method in before {
        if !after.iter().any(|m| m.name == method.name) {
            diff.removed.push(method.name.clone());
        }
    }
    diff
}

// ------------------------------------------------------------
// Bridge round 3
// ------------------------------------------------------------

/// One recorded bridge call: receiver class, selector, and
/// whether the receiver was a class object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeCall {
    pub class: String,
    pub selector: String,
    pub is_class_method: bool,
}

/// A trace of bridge calls with per-selector counts, the
/// host-side record of what crossed the gate.
#[derive(Debug, Default)]
pub struct BridgeCallLog {
    calls: Vec<BridgeCall>,
}

impl BridgeCallLog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, class: &str, selector: &str, is_class_method: bool) {
        self.calls.push(BridgeCall {
            class: class.to_string(),
            selector: selector.to_string(),
            is_class_method,
        });
    }

    /// Record a call from a gate record plus the resolved
    /// class and selector names.
    pub fn record_gate(&mut self, record: &GateRecord, class: &str, selector: &str) {
        self.record(class, selector, record.kind == 2);
    }

    pub fn total(&self) -> usize {
        self.calls.len()
    }

    pub fn count_for(&self, selector: &str) -> usize {
        self.calls.iter().filter(|c| c.selector == selector).count()
    }

    pub fn count_for_class(&self, class: &str) -> usize {
        self.calls.iter().filter(|c| c.class == class).count()
    }

    pub fn class_method_count(&self) -> usize {
        self.calls.iter().filter(|c| c.is_class_method).count()
    }

    pub fn last(&self) -> Option<&BridgeCall> {
        self.calls.last()
    }

    /// Selectors in first-seen order.
    pub fn selectors_seen(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for call in &self.calls {
            if !out.contains(&call.selector) {
                out.push(call.selector.clone());
            }
        }
        out
    }
}

/// How a dispatch result returns to the guest: which
/// registers carry it, and whether it needs the stret path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultPlan {
    pub registers: Vec<&'static str>,
    pub needs_stret: bool,
}

impl ResultPlan {
    pub fn for_result(result: &MsgSendResult) -> Self {
        match result {
            MsgSendResult::Value(_) | MsgSendResult::Object { .. } | MsgSendResult::Void => {
                Self {
                    registers: vec!["x0"],
                    needs_stret: false,
                }
            }
            MsgSendResult::Double(_) | MsgSendResult::Float(_) | MsgSendResult::Point(..) | MsgSendResult::Size(..) => {
                Self {
                    registers: vec!["v0", "v1"],
                    needs_stret: false,
                }
            }
            MsgSendResult::Pair(..) => Self {
                registers: vec!["x0", "x1"],
                needs_stret: false,
            },
            MsgSendResult::Rect(..) => Self {
                registers: vec!["v0", "v1", "v2", "v3"],
                needs_stret: false,
            },
            MsgSendResult::AffineTransform(..) | MsgSendResult::StructWritten => Self {
                registers: vec!["x8"],
                needs_stret: true,
            },
        }
    }
}

/// A one-line summary of one call's arguments: how many
/// integer registers are nonzero, the first double, and how
/// many stack arguments are nonzero.
#[derive(Debug, Clone, PartialEq)]
pub struct ArgsSummary {
    pub nonzero_ints: usize,
    pub first_double: f64,
    pub nonzero_stack: usize,
}

pub fn summarize_args(args: &MsgSendArgs) -> ArgsSummary {
    ArgsSummary {
        nonzero_ints: args.ints.iter().filter(|v| **v != 0).count(),
        first_double: args.double(0),
        nonzero_stack: args.stack.iter().filter(|v| **v != 0).count(),
    }
}

// ------------------------------------------------------------
// Blocks round 3
// ------------------------------------------------------------

/// Decoded block flags from a block literal's flag word.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BlockFlags {
    pub is_global: bool,
    pub has_copy_dispose: bool,
    pub has_signature: bool,
    pub has_stret: bool,
    pub has_ctor: bool,
}

pub fn decode_block_flags(flags: u32) -> BlockFlags {
    BlockFlags {
        is_global: flags & BLOCK_IS_GLOBAL != 0,
        has_copy_dispose: flags & BLOCK_HAS_COPY_DISPOSE != 0,
        has_signature: flags & BLOCK_HAS_SIGNATURE != 0,
        has_stret: flags & BLOCK_HAS_STRET != 0,
        has_ctor: flags & BLOCK_HAS_CTOR != 0,
    }
}

/// A parsed block signature: return type, then one type per
/// argument after the block's own `@?` slot. The wire form is
/// like `i@?ii`: return `i`, block `@?`, arguments `i`, `i`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockSignature {
    pub raw: String,
    pub return_type: String,
    pub arg_types: Vec<String>,
    pub valid: bool,
}

impl BlockSignature {
    pub fn parse(raw: &str) -> Self {
        let chars: Vec<char> = raw.chars().collect();
        let return_type = chars.first().map(|c| c.to_string()).unwrap_or_default();
        // Skip the block slot `@?` when present.
        let rest: &[char] = if chars.len() >= 3 && chars[1] == '@' && chars[2] == '?' {
            &chars[3..]
        } else if chars.len() >= 2 {
            &chars[1..]
        } else {
            &[]
        };
        let arg_types: Vec<String> = rest.iter().map(|c| c.to_string()).collect();
        let valid = !return_type.is_empty()
            && chars.len() >= 3
            && chars[1] == '@'
            && chars[2] == '?';
        Self {
            raw: raw.to_string(),
            return_type,
            arg_types,
            valid,
        }
    }

    pub fn arg_count(&self) -> usize {
        self.arg_types.len()
    }

    pub fn is_void_return(&self) -> bool {
        self.return_type == "v"
    }
}

/// A host-side block: a closure over integer arguments with
/// captured values and a copy/dispose refcount. Copying a
/// stack block moves it to the heap and raises the count;
/// disposing drops it, and the block dies at zero.
pub struct HostBlock {
    captures: Vec<i64>,
    heap: bool,
    refcount: u32,
    invocations: u64,
    body: Box<dyn Fn(&[i64], &[i64]) -> i64>,
}

impl HostBlock {
    pub fn new<F>(captures: Vec<i64>, body: F) -> Self
    where
        F: Fn(&[i64], &[i64]) -> i64 + 'static,
    {
        Self {
            captures,
            heap: false,
            refcount: 1,
            invocations: 0,
            body: Box::new(body),
        }
    }

    /// `Block_copy`: a stack block moves to the heap; copying
    /// a heap block just raises the refcount.
    pub fn copy(&mut self) -> u32 {
        self.heap = true;
        self.refcount += 1;
        self.refcount
    }

    /// `Block_release`: returns the refcount after the
    /// release. The block is dead at zero.
    pub fn release(&mut self) -> u32 {
        self.refcount = self.refcount.saturating_sub(1);
        self.refcount
    }

    pub fn is_heap(&self) -> bool {
        self.heap
    }

    pub fn is_alive(&self) -> bool {
        self.refcount > 0
    }

    pub fn refcount(&self) -> u32 {
        self.refcount
    }

    /// Invoke the block. A dead block returns `None` instead
    /// of running.
    pub fn invoke(&mut self, args: &[i64]) -> Option<i64> {
        if !self.is_alive() {
            return None;
        }
        self.invocations += 1;
        Some((self.body)(&self.captures, args))
    }

    pub fn invocation_count(&self) -> u64 {
        self.invocations
    }

    pub fn capture(&self, index: usize) -> Option<i64> {
        self.captures.get(index).copied()
    }
}

// ------------------------------------------------------------
// Introspection round 3
// ------------------------------------------------------------

/// A text dump of one registered class: header, methods,
/// ivars, and properties, one per line.
pub fn dump_class(runtime: &ObjCRuntime, name: &str) -> Result<String, ObjCError> {
    let id = runtime
        .class_id(name)
        .ok_or_else(|| ObjCError::UnknownClass(name.to_string()))?;
    let class = runtime.class(id).expect("class id just resolved");
    let mut out = String::new();
    match &class.superclass {
        Some(sup) => out.push_str(&format!("@interface {name} : {sup}\n")),
        None => out.push_str(&format!("@interface {name}\n")),
    }
    for method in &class.methods {
        out.push_str(&format!("- ({}) {}\n", method.types, method.name));
    }
    for ivar in &class.ivars {
        out.push_str(&format!("  {} {};\n", ivar.type_encoding, ivar.name));
    }
    for property in &class.properties {
        out.push_str(&format!("@property {};\n", property.name));
    }
    out.push_str("@end\n");
    Ok(out)
}

/// The result of checking one class against one protocol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtocolAudit {
    pub protocol: String,
    pub missing_required: Vec<String>,
    pub present_optional: Vec<String>,
}

impl ProtocolAudit {
    pub fn conforms(&self) -> bool {
        self.missing_required.is_empty()
    }
}

/// Check which of a protocol's required methods a class (or
/// its superclasses) implements, and which optional ones it
/// has. Unknown class or protocol is an error.
pub fn audit_protocol(
    runtime: &ObjCRuntime,
    class_name: &str,
    protocol_name: &str,
) -> Result<ProtocolAudit, ObjCError> {
    if runtime.class_id(class_name).is_none() {
        return Err(ObjCError::UnknownClass(class_name.to_string()));
    }
    let protocol = runtime
        .protocols
        .iter()
        .find(|p| p.name == protocol_name)
        .ok_or_else(|| ObjCError::UnknownProtocol(protocol_name.to_string()))?;
    let implements = |selector: &str| {
        runtime
            .class_get_instance_method(class_name, selector)
            .is_ok()
    };
    let missing_required: Vec<String> = protocol
        .required
        .iter()
        .filter(|sel| !implements(sel))
        .cloned()
        .collect();
    let present_optional: Vec<String> = protocol
        .optional
        .iter()
        .filter(|sel| implements(sel))
        .cloned()
        .collect();
    Ok(ProtocolAudit {
        protocol: protocol_name.to_string(),
        missing_required,
        present_optional,
    })
}

/// Pairs of ivars whose byte ranges overlap. A well-formed
/// class has none.
pub fn overlapping_ivars(ivars: &[ObjCIvar]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (i, a) in ivars.iter().enumerate() {
        for b in ivars.iter().skip(i + 1) {
            let a_end = a.offset + a.size;
            let b_end = b.offset + b.size;
            if a.offset < b_end && b.offset < a_end {
                out.push((a.name.clone(), b.name.clone()));
            }
        }
    }
    out
}

/// The instance size implied by an ivar list: the end of the
/// last ivar, rounded up to 8-byte alignment.
pub fn instance_size(ivars: &[ObjCIvar]) -> u64 {
    let end = ivars.iter().map(|i| i.offset + i.size).max().unwrap_or(0);
    end.div_ceil(8) * 8
}

/// Properties whose backing ivar is missing from the ivar
/// list. A property with no ivar name is dynamic and is not
/// reported.
pub fn properties_missing_ivars(
    properties: &[ObjCProperty],
    ivars: &[ObjCIvar],
) -> Vec<String> {
    properties
        .iter()
        .filter(|p| match &p.ivar_name {
            Some(ivar) => !ivars.iter().any(|i| &i.name == ivar),
            None => false,
        })
        .map(|p| p.name.clone())
        .collect()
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

    fn sample_runtime() -> ObjCRuntime {
        let mut runtime = ObjCRuntime::new();
        runtime.register_class("NSObject", None);
        runtime.register_class("UIView", Some("NSObject"));
        runtime.register_class("UILabel", Some("UIView"));
        runtime.register_class("UIButton", Some("UIView"));
        runtime
            .add_method("NSObject", method("description", 0x1000))
            .unwrap();
        runtime
            .add_method("UIView", method("drawRect:", 0x2000))
            .unwrap();
        runtime
            .add_method("UILabel", method("setText:", 0x3000))
            .unwrap();
        runtime
            .add_method("UILabel", method("drawRect:", 0x3100))
            .unwrap();
        runtime
    }

    #[test]
    fn runtime_index_depth_and_chain() {
        let index = RuntimeIndex::capture(&sample_runtime());
        assert_eq!(index.class_count(), 4);
        assert_eq!(index.depth_of("NSObject"), Some(0));
        assert_eq!(index.depth_of("UILabel"), Some(2));
        assert_eq!(index.depth_of("Missing"), None);
        assert_eq!(
            index.chain_of("UILabel"),
            vec!["UILabel", "UIView", "NSObject"]
        );
        assert_eq!(index.subclasses_of("UIView"), vec!["UIButton", "UILabel"]);
        assert_eq!(
            index.classes_with_method("drawRect:"),
            vec!["UILabel", "UIView"]
        );
        assert_eq!(index.total_methods(), 4);
        assert_eq!(index.method_count("UILabel"), 2);
    }

    #[test]
    fn method_list_diff_reports_add_remove_change() {
        let before = vec![method("a", 1), method("b", 2), method("c", 3)];
        let after = vec![method("a", 1), method("b", 9), method("d", 4)];
        let diff = diff_method_lists(&before, &after);
        assert_eq!(diff.added, vec!["d"]);
        assert_eq!(diff.removed, vec!["c"]);
        assert_eq!(diff.changed, vec!["b"]);
    }

    #[test]
    fn bridge_call_log_counts() {
        let mut log = BridgeCallLog::new();
        log.record("UILabel", "setText:", false);
        log.record("UILabel", "setText:", false);
        log.record("UILabel", "alloc", true);
        log.record("UIView", "drawRect:", false);
        assert_eq!(log.total(), 4);
        assert_eq!(log.count_for("setText:"), 2);
        assert_eq!(log.count_for_class("UILabel"), 3);
        assert_eq!(log.class_method_count(), 1);
        assert_eq!(log.last().unwrap().selector, "drawRect:");
        assert_eq!(
            log.selectors_seen(),
            vec!["setText:", "alloc", "drawRect:"]
        );
    }

    #[test]
    fn result_plan_registers() {
        assert_eq!(
            ResultPlan::for_result(&MsgSendResult::Value(7)).registers,
            vec!["x0"]
        );
        assert_eq!(
            ResultPlan::for_result(&MsgSendResult::Pair(1, 2)).registers,
            vec!["x0", "x1"]
        );
        assert_eq!(
            ResultPlan::for_result(&MsgSendResult::Rect(0.0, 0.0, 1.0, 1.0)).registers,
            vec!["v0", "v1", "v2", "v3"]
        );
        let affine = ResultPlan::for_result(&MsgSendResult::AffineTransform(
            1.0, 0.0, 0.0, 1.0, 0.0, 0.0,
        ));
        assert!(affine.needs_stret);
        assert_eq!(affine.registers, vec!["x8"]);
    }

    #[test]
    fn args_summary_counts_nonzero() {
        let mut args = MsgSendArgs {
            ints: [0; 6],
            floats: [0; 8],
            stack: [0; 8],
        };
        args.ints[0] = 5;
        args.ints[2] = 9;
        args.floats[0] = 2.5f64.to_bits() as u128;
        args.stack[1] = 3;
        let summary = summarize_args(&args);
        assert_eq!(summary.nonzero_ints, 2);
        assert_eq!(summary.first_double, 2.5);
        assert_eq!(summary.nonzero_stack, 1);
    }

    #[test]
    fn block_flags_decode() {
        let flags = decode_block_flags(BLOCK_IS_GLOBAL | BLOCK_HAS_SIGNATURE);
        assert!(flags.is_global);
        assert!(flags.has_signature);
        assert!(!flags.has_copy_dispose);
        assert!(!flags.has_stret);
        assert!(!flags.has_ctor);
        let none = decode_block_flags(0);
        assert_eq!(none, BlockFlags::default());
    }

    #[test]
    fn block_signature_parse() {
        let sig = BlockSignature::parse("i@?ii");
        assert!(sig.valid);
        assert_eq!(sig.return_type, "i");
        assert_eq!(sig.arg_types, vec!["i", "i"]);
        assert_eq!(sig.arg_count(), 2);
        assert!(!sig.is_void_return());
        let void_sig = BlockSignature::parse("v@?");
        assert!(void_sig.valid);
        assert!(void_sig.is_void_return());
        assert_eq!(void_sig.arg_count(), 0);
        assert!(!BlockSignature::parse("ii").valid);
    }

    #[test]
    fn host_block_copy_release_invoke() {
        let mut block = HostBlock::new(vec![10], |captures, args| {
            captures[0] + args.iter().sum::<i64>()
        });
        assert!(!block.is_heap());
        assert_eq!(block.invoke(&[1, 2]), Some(13));
        assert_eq!(block.copy(), 2);
        assert!(block.is_heap());
        assert_eq!(block.release(), 1);
        assert!(block.is_alive());
        assert_eq!(block.release(), 0);
        assert!(!block.is_alive());
        assert_eq!(block.invoke(&[1]), None);
        assert_eq!(block.invocation_count(), 1);
        assert_eq!(block.capture(0), Some(10));
    }

    #[test]
    fn dump_class_lists_members() {
        let mut runtime = sample_runtime();
        runtime
            .add_ivar("UILabel", ObjCIvar::new("_text", "@", 8, 8))
            .unwrap();
        runtime
            .add_property(
                "UILabel",
                ObjCProperty::new("text", "T@\"NSString\",&,N,V_text", Some("_text")),
            )
            .unwrap();
        let dump = dump_class(&runtime, "UILabel").unwrap();
        assert!(dump.starts_with("@interface UILabel : UIView\n"));
        assert!(dump.contains("setText:"));
        assert!(dump.contains("@ _text;"));
        assert!(dump.contains("@property text;"));
        assert!(dump.ends_with("@end\n"));
        assert!(dump_class(&runtime, "Missing").is_err());
    }

    #[test]
    fn protocol_audit_finds_missing() {
        let mut runtime = sample_runtime();
        runtime.register_protocol(
            "Drawable",
            &["drawRect:", "setNeedsDisplay"],
            &["description"],
        );
        let audit = audit_protocol(&runtime, "UILabel", "Drawable").unwrap();
        assert!(!audit.conforms());
        assert_eq!(audit.missing_required, vec!["setNeedsDisplay"]);
        // description comes from NSObject through the chain.
        assert_eq!(audit.present_optional, vec!["description"]);
        assert!(audit_protocol(&runtime, "UILabel", "Missing").is_err());
        assert!(audit_protocol(&runtime, "Missing", "Drawable").is_err());
    }

    #[test]
    fn ivar_audits() {
        let ivars = vec![
            ObjCIvar::new("_a", "q", 8, 8),
            ObjCIvar::new("_b", "i", 16, 4),
            ObjCIvar::new("_c", "q", 20, 8),
        ];
        // _b ends at 20, _c starts at 20: no overlap.
        assert!(overlapping_ivars(&ivars).is_empty());
        assert_eq!(instance_size(&ivars), 32);
        let bad = vec![
            ObjCIvar::new("_a", "q", 8, 8),
            ObjCIvar::new("_b", "q", 12, 8),
        ];
        assert_eq!(
            overlapping_ivars(&bad),
            vec![("_a".to_string(), "_b".to_string())]
        );
        let properties = vec![
            ObjCProperty::new("a", "Tq,V_a", Some("_a")),
            ObjCProperty::new("ghost", "Tq,V_ghost", Some("_ghost")),
            ObjCProperty::new("dyn", "Tq,D", None),
        ];
        assert_eq!(
            properties_missing_ivars(&properties, &ivars),
            vec!["ghost"]
        );
    }
}
