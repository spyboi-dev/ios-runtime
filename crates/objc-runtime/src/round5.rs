//! ObjC round 5 (Milestone 82): category merge provenance,
//! the staged message-resolution chain, autorelease pool
//! pages, and forwarding-signature validation.
//!
//! The runtime already merges categories last-loaded-wins
//! and forwards unresolved messages; this round adds the
//! accounting real debugging needs. A category merge reports
//! which source supplied every winning IMP and which methods
//! were shadowed, then applies the merge to the real
//! runtime and verifies lookups return the winners. The
//! resolution chain runs the full staged flow (direct
//! lookup, forwarding target, dynamic resolution, signature
//! gate, forward invocation, does-not-recognize) recording
//! each stage, beside `MessageForwarding`'s two-stage flow.
//! Pool pages model the page structure under
//! `AutoreleasePools`: fixed-capacity pages, a watermark per
//! pool, trimming on drain with one hot page kept. Signature
//! validation parses full method type encodings with frame
//! offsets and computes the argument layout an invocation
//! needs.

use super::autorelease::{AutoreleaseError, AutoreleasePools};
use super::forwarding::{InvocationArg, InvocationValue, NSInvocation};
use super::{ObjCError, ObjCMethod, ObjCRuntime};
use std::collections::HashMap;
use std::fmt;

// ---------------------------------------------------------------
// Category merge with provenance
// ---------------------------------------------------------------

/// One category's contribution to a merge.
#[derive(Debug, Clone)]
pub struct Category5 {
    pub name: String,
    pub methods: Vec<ObjCMethod>,
}

/// A method that lost the merge: the selector, the source
/// whose IMP was shadowed, and the source that won.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shadowed5 {
    pub selector: String,
    pub shadowed_source: String,
    pub winning_source: String,
}

/// The result of merging a class's own methods with its
/// categories in load order.
#[derive(Debug, Clone)]
pub struct MergeReport5 {
    /// The merged method list: one entry per selector, in
    /// first-appearance order, carrying the winning IMP.
    pub merged: Vec<ObjCMethod>,
    /// Selector -> source that supplied the winning IMP
    /// (`"class"` for the class's own methods).
    pub provenance: Vec<(String, String)>,
    /// Every method replaced during the merge, in the order
    /// the replacements happened.
    pub shadowed: Vec<Shadowed5>,
}

/// Merge `base` with `categories` in load order. A later
/// method with the same selector replaces the earlier one,
/// as in the real runtime where the last-loaded category
/// wins.
pub fn merge_categories5(base: &[ObjCMethod], categories: &[Category5]) -> MergeReport5 {
    let mut merged: Vec<ObjCMethod> = Vec::new();
    let mut provenance: Vec<(String, String)> = Vec::new();
    let mut shadowed = Vec::new();
    let mut apply = |methods: &[ObjCMethod], source: &str| {
        for method in methods {
            if let Some(pos) = merged.iter().position(|m| m.name == method.name) {
                let old_source = provenance[pos].1.clone();
                shadowed.push(Shadowed5 {
                    selector: method.name.clone(),
                    shadowed_source: old_source,
                    winning_source: source.to_string(),
                });
                merged[pos] = method.clone();
                provenance[pos].1 = source.to_string();
            } else {
                merged.push(method.clone());
                provenance.push((method.name.clone(), source.to_string()));
            }
        }
    };
    apply(base, "class");
    for category in categories {
        apply(&category.methods, &category.name);
    }
    MergeReport5 {
        merged,
        provenance,
        shadowed,
    }
}

/// Apply a merge to the real runtime (categories in load
/// order through `add_category`) and verify every merged
/// selector resolves to the winning IMP. Returns the number
/// of selectors verified.
pub fn apply_merge5(
    runtime: &mut ObjCRuntime,
    class_name: &str,
    categories: &[Category5],
) -> Result<usize, ObjCError> {
    let class_id = runtime
        .class_id(class_name)
        .ok_or_else(|| ObjCError::UnknownClass(class_name.to_string()))?;
    let base: Vec<ObjCMethod> = runtime
        .class(class_id)
        .map(|c| c.methods.clone())
        .unwrap_or_default();
    let report = merge_categories5(&base, categories);
    for category in categories {
        runtime.add_category(class_name, category.methods.clone())?;
    }
    let mut verified = 0;
    for method in &report.merged {
        let sel = runtime
            .selector_id(&method.name)
            .ok_or_else(|| ObjCError::UnknownSelector(method.name.clone()))?;
        let found = runtime
            .lookup_method(class_id, sel)
            .ok_or_else(|| ObjCError::NoMethod {
                class: class_name.to_string(),
                selector: method.name.clone(),
            })?;
        if found.imp != method.imp {
            return Err(ObjCError::NoMethod {
                class: class_name.to_string(),
                selector: format!("{} (merged IMP {:#x}, found {:#x})", method.name, method.imp, found.imp),
            });
        }
        verified += 1;
    }
    Ok(verified)
}

// ---------------------------------------------------------------
// Method signature parsing with frame layout
// ---------------------------------------------------------------

/// One argument's computed layout inside a message frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArgLayout5 {
    pub type_encoding: String,
    /// Offset from the frame base (the encoding's stated
    /// offset when present, else computed).
    pub offset: usize,
    pub size: usize,
    pub alignment: usize,
}

/// A parsed method signature: return type, argument layouts
/// (self and `_cmd` first), and the total frame size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature5 {
    pub return_type: String,
    pub return_size: usize,
    pub args: Vec<ArgLayout5>,
    pub frame_size: usize,
}

/// Why a signature failed validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignatureError5 {
    Empty,
    UnknownType(char),
    TruncatedStruct,
    TruncatedArray,
    /// Stated offsets must not decrease.
    OffsetRegression { arg: usize, offset: usize, previous: usize },
    /// Argument count must equal selector colons + 2.
    ArgCountMismatch { expected: usize, found: usize },
    /// Arguments 0 and 1 must be `@` (self) and `:` (_cmd).
    MissingSelfCmd,
    /// A stated offset leaves no room for the argument.
    OffsetOverlap { arg: usize },
}

impl fmt::Display for SignatureError5 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "empty method signature"),
            Self::UnknownType(c) => write!(f, "unknown type encoding '{c}'"),
            Self::TruncatedStruct => write!(f, "truncated struct encoding"),
            Self::TruncatedArray => write!(f, "truncated array encoding"),
            Self::OffsetRegression { arg, offset, previous } => {
                write!(f, "argument {arg} offset {offset} follows {previous}")
            }
            Self::ArgCountMismatch { expected, found } => {
                write!(f, "expected {expected} arguments, found {found}")
            }
            Self::MissingSelfCmd => write!(f, "signature lacks self/_cmd arguments"),
            Self::OffsetOverlap { arg } => write!(f, "argument {arg} overlaps the previous"),
        }
    }
}

impl std::error::Error for SignatureError5 {}

fn align_up(value: usize, alignment: usize) -> usize {
    if alignment <= 1 {
        value
    } else {
        value.div_ceil(alignment) * alignment
    }
}

/// Parse one type at `chars[pos..]`, returning its encoding
/// text, size, and alignment on LP64. Advances `pos`.
fn parse_type5(chars: &[char], pos: &mut usize) -> Result<(String, usize, usize), SignatureError5> {
    // Skip type qualifiers (const, in, out, inout, bycopy,
    // byref, oneway): r n o O R V.
    while *pos < chars.len() && "rnoORV".contains(chars[*pos]) {
        *pos += 1;
    }
    let c = *chars.get(*pos).ok_or(SignatureError5::Empty)?;
    *pos += 1;
    let simple = |size: usize, alignment: usize| Ok((c.to_string(), size, alignment));
    match c {
        'v' => simple(0, 1),
        'c' | 'C' | 'B' => simple(1, 1),
        's' | 'S' => simple(2, 2),
        'i' | 'I' | 'f' => simple(4, 4),
        'l' | 'L' | 'q' | 'Q' | 'd' | '@' | ':' | '#' | '*' => {
            // @"ClassName" and @? (block) are still one word.
            if c == '@' {
                if chars.get(*pos) == Some(&'"') {
                    *pos += 1;
                    let mut name = String::from("@\"");
                    while *pos < chars.len() && chars[*pos] != '"' {
                        name.push(chars[*pos]);
                        *pos += 1;
                    }
                    if *pos >= chars.len() {
                        return Err(SignatureError5::TruncatedStruct);
                    }
                    name.push('"');
                    *pos += 1;
                    return Ok((name, 8, 8));
                }
                if chars.get(*pos) == Some(&'?') {
                    *pos += 1;
                    return Ok(("@?".to_string(), 8, 8));
                }
            }
            simple(8, 8)
        }
        '^' => {
            // Pointer: one word; the pointee encoding is
            // consumed for the text form.
            let (inner, _, _) = parse_type5(chars, pos)?;
            Ok((format!("^{inner}"), 8, 8))
        }
        '?' => simple(8, 8),
        'b' => {
            // Bitfield: b<width>. Occupies an int-sized
            // container in this layout model.
            let mut width = String::new();
            while *pos < chars.len() && chars[*pos].is_ascii_digit() {
                width.push(chars[*pos]);
                *pos += 1;
            }
            if width.is_empty() {
                return Err(SignatureError5::UnknownType('b'));
            }
            Ok((format!("b{width}"), 4, 4))
        }
        '{' | '(' => {
            let close = if c == '{' { '}' } else { ')' };
            let start = *pos - 1;
            // Skip the name up to '=' (or the close for an
            // opaque struct).
            while *pos < chars.len() && chars[*pos] != '=' && chars[*pos] != close {
                *pos += 1;
            }
            let mut size = 0usize;
            let mut alignment = 1usize;
            if *pos < chars.len() && chars[*pos] == '=' {
                *pos += 1;
                while *pos < chars.len() && chars[*pos] != close {
                    // Field names may appear in quotes.
                    if chars[*pos] == '"' {
                        *pos += 1;
                        while *pos < chars.len() && chars[*pos] != '"' {
                            *pos += 1;
                        }
                        if *pos >= chars.len() {
                            return Err(SignatureError5::TruncatedStruct);
                        }
                        *pos += 1;
                    }
                    let (_, fsize, falign) = parse_type5(chars, pos)?;
                    size = align_up(size, falign) + fsize;
                    alignment = alignment.max(falign);
                }
            }
            if *pos >= chars.len() || chars[*pos] != close {
                return Err(SignatureError5::TruncatedStruct);
            }
            *pos += 1;
            let text: String = chars[start..*pos].iter().collect();
            Ok((text, align_up(size, alignment), alignment))
        }
        '[' => {
            let mut count = String::new();
            while *pos < chars.len() && chars[*pos].is_ascii_digit() {
                count.push(chars[*pos]);
                *pos += 1;
            }
            if count.is_empty() {
                return Err(SignatureError5::TruncatedArray);
            }
            let n: usize = count.parse().map_err(|_| SignatureError5::TruncatedArray)?;
            let (inner, esize, ealign) = parse_type5(chars, pos)?;
            if *pos >= chars.len() || chars[*pos] != ']' {
                return Err(SignatureError5::TruncatedArray);
            }
            *pos += 1;
            Ok((format!("[{n}{inner}]"), n * esize, ealign))
        }
        other => Err(SignatureError5::UnknownType(other)),
    }
}

fn parse_offset5(chars: &[char], pos: &mut usize) -> Option<usize> {
    let start = *pos;
    while *pos < chars.len() && chars[*pos].is_ascii_digit() {
        *pos += 1;
    }
    if *pos == start {
        return None;
    }
    chars[start..*pos].iter().collect::<String>().parse().ok()
}

/// Parse a method type encoding (`"v24@0:8q16"` form, frame
/// offsets optional) into a validated layout. Stated
/// offsets must not regress or overlap; computed offsets
/// pack arguments at their alignments. The argument count
/// must match the selector's colons plus self and `_cmd`.
pub fn parse_signature5(raw: &str, selector: &str) -> Result<Signature5, SignatureError5> {
    let chars: Vec<char> = raw.chars().collect();
    if chars.is_empty() {
        return Err(SignatureError5::Empty);
    }
    let mut pos = 0usize;
    let (return_type, return_size, _) = parse_type5(&chars, &mut pos)?;
    let _frame = parse_offset5(&chars, &mut pos);
    let mut args: Vec<ArgLayout5> = Vec::new();
    let mut cursor = 0usize;
    while pos < chars.len() {
        let (ty, size, alignment) = parse_type5(&chars, &mut pos)?;
        let stated = parse_offset5(&chars, &mut pos);
        let offset = match stated {
            Some(o) => {
                if let Some(prev) = args.last() {
                    if o < prev.offset {
                        return Err(SignatureError5::OffsetRegression {
                            arg: args.len(),
                            offset: o,
                            previous: prev.offset,
                        });
                    }
                    if o < prev.offset + prev.size {
                        return Err(SignatureError5::OffsetOverlap { arg: args.len() });
                    }
                }
                o
            }
            None => align_up(cursor, alignment),
        };
        cursor = offset + size;
        args.push(ArgLayout5 {
            type_encoding: ty,
            offset,
            size,
            alignment,
        });
    }
    if args.len() < 2 || args[0].type_encoding != "@" || args[1].type_encoding != ":" {
        return Err(SignatureError5::MissingSelfCmd);
    }
    let expected = selector.matches(':').count() + 2;
    if args.len() != expected {
        return Err(SignatureError5::ArgCountMismatch {
            expected,
            found: args.len(),
        });
    }
    let frame_size = args
        .iter()
        .map(|a| a.offset + a.size)
        .max()
        .unwrap_or(0);
    Ok(Signature5 {
        return_type,
        return_size,
        args,
        frame_size,
    })
}

// ---------------------------------------------------------------
// Staged resolution chain
// ---------------------------------------------------------------

/// One stage of the resolution chain and how it ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stage5 {
    /// Direct lookup up the superclass chain.
    DirectLookup { found: bool },
    /// `forwardingTargetForSelector:` redirected the
    /// message to another class.
    ForwardingTarget { target: String, found: bool },
    /// `+resolveInstanceMethod:` ran; `added` says whether
    /// a method exists afterwards.
    DynamicResolution { ran: bool, added: bool },
    /// The signature gate before `forwardInvocation:`.
    SignatureGate { ok: bool },
    /// `forwardInvocation:` handled the message.
    ForwardInvocation,
    /// Nothing handled the selector.
    DoesNotRecognize,
}

/// The chain's verdict.
#[derive(Debug, Clone, PartialEq)]
pub enum ResolutionOutcome5 {
    Method(ObjCMethod),
    ForwardedToTarget { target: String, method: ObjCMethod },
    Forwarded(InvocationValue),
    Refused(SignatureError5),
    DoesNotRecognize,
}

/// The full staged resolution chain over the real runtime,
/// recording every stage it passes through.
pub struct ResolutionChain5 {
    resolvers: HashMap<String, Box<dyn Fn(&mut ObjCRuntime, &str) -> bool>>,
    targets: HashMap<String, String>,
    handlers: HashMap<String, Box<dyn Fn(&mut NSInvocation) -> InvocationValue>>,
    signatures: HashMap<(String, String), String>,
}

impl Default for ResolutionChain5 {
    fn default() -> Self {
        Self::new()
    }
}

impl ResolutionChain5 {
    pub fn new() -> Self {
        Self {
            resolvers: HashMap::new(),
            targets: HashMap::new(),
            handlers: HashMap::new(),
            signatures: HashMap::new(),
        }
    }

    pub fn register_resolver(
        &mut self,
        class: &str,
        resolver: Box<dyn Fn(&mut ObjCRuntime, &str) -> bool>,
    ) {
        self.resolvers.insert(class.to_string(), resolver);
    }

    pub fn register_forwarding_target(&mut self, class: &str, target: &str) {
        self.targets.insert(class.to_string(), target.to_string());
    }

    pub fn register_forward_handler(
        &mut self,
        class: &str,
        handler: Box<dyn Fn(&mut NSInvocation) -> InvocationValue>,
    ) {
        self.handlers.insert(class.to_string(), handler);
    }

    /// Record the `methodSignatureForSelector:` answer used
    /// by the signature gate.
    pub fn register_signature(&mut self, class: &str, selector: &str, encoding: &str) {
        self.signatures
            .insert((class.to_string(), selector.to_string()), encoding.to_string());
    }

    fn lookup_chain(runtime: &ObjCRuntime, class_name: &str, selector: &str) -> Option<ObjCMethod> {
        let mut current = runtime.class_id(class_name);
        while let Some(id) = current {
            if let Some(sel) = runtime.selector_id(selector) {
                if let Some(method) = runtime.lookup_method(id, sel) {
                    return Some(method.clone());
                }
            }
            current = runtime
                .class(id)
                .and_then(|c| c.superclass.as_deref())
                .and_then(|name| runtime.class_id(name));
        }
        None
    }

    /// Run the chain. Returns the stage record and the
    /// outcome. The signature gate runs only when
    /// forwarding is reached: a missing or invalid
    /// signature refuses the forward, as
    /// `methodSignatureForSelector:` returning nil does.
    pub fn dispatch5(
        &mut self,
        runtime: &mut ObjCRuntime,
        class_name: &str,
        target_handle: u64,
        selector: &str,
        args: Vec<InvocationArg>,
    ) -> (Vec<Stage5>, ResolutionOutcome5) {
        let mut stages = Vec::new();
        if let Some(method) = Self::lookup_chain(runtime, class_name, selector) {
            stages.push(Stage5::DirectLookup { found: true });
            return (stages, ResolutionOutcome5::Method(method));
        }
        stages.push(Stage5::DirectLookup { found: false });
        if let Some(target) = self.targets.get(class_name).cloned() {
            let found = Self::lookup_chain(runtime, &target, selector);
            stages.push(Stage5::ForwardingTarget {
                target: target.clone(),
                found: found.is_some(),
            });
            if let Some(method) = found {
                return (
                    stages,
                    ResolutionOutcome5::ForwardedToTarget { target, method },
                );
            }
        }
        let mut ran = false;
        if let Some(resolver) = self.resolvers.remove(class_name) {
            ran = true;
            let _ = resolver(runtime, selector);
            self.resolvers.insert(class_name.to_string(), resolver);
        }
        let added = Self::lookup_chain(runtime, class_name, selector);
        stages.push(Stage5::DynamicResolution {
            ran,
            added: added.is_some(),
        });
        if let Some(method) = added {
            return (stages, ResolutionOutcome5::Method(method));
        }
        if self.handlers.contains_key(class_name) {
            let signature = self
                .signatures
                .get(&(class_name.to_string(), selector.to_string()))
                .cloned();
            let gate = match &signature {
                Some(raw) => parse_signature5(raw, selector),
                None => Err(SignatureError5::Empty),
            };
            match gate {
                Ok(_) => {
                    stages.push(Stage5::SignatureGate { ok: true });
                    let handler = self.handlers.get_mut(class_name).unwrap();
                    let mut invocation =
                        NSInvocation::new(class_name, target_handle, selector, args);
                    let value = handler(&mut invocation);
                    stages.push(Stage5::ForwardInvocation);
                    return (stages, ResolutionOutcome5::Forwarded(value));
                }
                Err(error) => {
                    stages.push(Stage5::SignatureGate { ok: false });
                    return (stages, ResolutionOutcome5::Refused(error));
                }
            }
        }
        stages.push(Stage5::DoesNotRecognize);
        (stages, ResolutionOutcome5::DoesNotRecognize)
    }
}

// ---------------------------------------------------------------
// Autorelease pool pages
// ---------------------------------------------------------------

/// Page accounting over `AutoreleasePools`: autoreleases
/// fill fixed-capacity pages; a pool remembers its
/// watermark (page, slot); draining trims pages above the
/// watermark, keeping one hot page for reuse.
#[derive(Debug)]
pub struct PoolPages5 {
    pools: AutoreleasePools,
    capacity: usize,
    /// Slots used per live page.
    pages: Vec<usize>,
    /// Watermark (total slots) at each open pool.
    marks: Vec<usize>,
    pages_allocated: u64,
    pages_freed: u64,
    pages_reused: u64,
    high_watermark: usize,
}

impl PoolPages5 {
    pub fn new(capacity: usize) -> Self {
        Self {
            pools: AutoreleasePools::new(),
            capacity: capacity.max(1),
            pages: Vec::new(),
            marks: Vec::new(),
            pages_allocated: 0,
            pages_freed: 0,
            pages_reused: 0,
            high_watermark: 0,
        }
    }

    fn total_slots(&self) -> usize {
        self.pages.iter().sum()
    }

    pub fn retain(&mut self, handle: u64) -> u32 {
        self.pools.retain(handle)
    }

    pub fn release(&mut self, handle: u64) -> bool {
        self.pools.release(handle)
    }

    pub fn retain_count(&self, handle: u64) -> u32 {
        self.pools.retain_count(handle)
    }

    /// Open a pool at the current watermark.
    pub fn push_pool(&mut self) -> usize {
        let id = self.pools.push_pool();
        self.marks.push(self.total_slots());
        id
    }

    /// Autorelease into the top pool, filling pages. A slot
    /// landing in a kept hot page counts as reuse.
    pub fn autorelease(&mut self, handle: u64) -> Result<(), AutoreleaseError> {
        self.pools.autorelease(handle)?;
        match self.pages.last_mut() {
            Some(used) if *used < self.capacity => {
                if *used == 0 {
                    self.pages_reused += 1;
                }
                *used += 1;
            }
            _ => {
                self.pages.push(1);
                self.pages_allocated += 1;
            }
        }
        self.high_watermark = self.high_watermark.max(self.total_slots());
        Ok(())
    }

    /// Drain the top pool: releases run through
    /// `AutoreleasePools`, then pages above the pool's
    /// watermark are freed except one hot page.
    pub fn drain(&mut self, pool: usize) -> Result<Vec<u64>, AutoreleaseError> {
        let deallocated = self.pools.drain(pool)?;
        let mark = self.marks.pop().unwrap_or(0);
        // Trim slots back to the watermark.
        let mut excess = self.total_slots().saturating_sub(mark);
        while excess > 0 {
            let last = self.pages.last_mut().unwrap();
            let take = (*last).min(excess);
            *last -= take;
            excess -= take;
            if *last == 0 {
                self.pages.pop();
                self.pages_freed += 1;
            }
        }
        // Keep one hot page: if the top page is full (or
        // there is no page), leave a spare empty page when
        // pages were freed, so the next autorelease reuses
        // it instead of allocating.
        if self.pages_freed > 0 && self.pages.last().is_none_or(|used| *used == self.capacity) {
            self.pages.push(0);
        }
        Ok(deallocated)
    }

    pub fn live_pages(&self) -> usize {
        self.pages.len()
    }

    pub fn pages_allocated(&self) -> u64 {
        self.pages_allocated
    }

    pub fn pages_freed(&self) -> u64 {
        self.pages_freed
    }

    pub fn pages_reused(&self) -> u64 {
        self.pages_reused
    }

    pub fn high_watermark(&self) -> usize {
        self.high_watermark
    }

    pub fn released(&self) -> &[u64] {
        &self.pools.released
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
    fn category_merge_reports_provenance_and_shadowed() {
        let base = vec![method("draw", 0x100), method("layout", 0x200)];
        let cats = vec![
            Category5 {
                name: "Extras".to_string(),
                methods: vec![method("draw", 0x300), method("extra", 0x400)],
            },
            Category5 {
                name: "Overrides".to_string(),
                methods: vec![method("draw", 0x500)],
            },
        ];
        let report = merge_categories5(&base, &cats);
        assert_eq!(report.merged.len(), 3);
        let draw = report.merged.iter().find(|m| m.name == "draw").unwrap();
        assert_eq!(draw.imp, 0x500);
        assert_eq!(
            report.provenance,
            vec![
                ("draw".to_string(), "Overrides".to_string()),
                ("layout".to_string(), "class".to_string()),
                ("extra".to_string(), "Extras".to_string()),
            ]
        );
        assert_eq!(report.shadowed.len(), 2);
        assert_eq!(report.shadowed[0].shadowed_source, "class");
        assert_eq!(report.shadowed[0].winning_source, "Extras");
        assert_eq!(report.shadowed[1].shadowed_source, "Extras");
        assert_eq!(report.shadowed[1].winning_source, "Overrides");
    }

    #[test]
    fn apply_merge_verifies_against_the_runtime() {
        let mut runtime = ObjCRuntime::new();
        runtime.register_class("Widget", None);
        runtime.add_method("Widget", method("draw", 0x100)).unwrap();
        let cats = vec![Category5 {
            name: "Extras".to_string(),
            methods: vec![method("draw", 0x300), method("extra", 0x400)],
        }];
        let verified = apply_merge5(&mut runtime, "Widget", &cats).unwrap();
        assert_eq!(verified, 2);
        let class = runtime.class_id("Widget").unwrap();
        let sel = runtime.selector_id("draw").unwrap();
        assert_eq!(runtime.lookup_method(class, sel).unwrap().imp, 0x300);
    }

    #[test]
    fn signature_layout_with_offsets_and_structs() {
        // void m:(long long) with stated offsets.
        let sig = parse_signature5("v24@0:8q16", "m:").unwrap();
        assert_eq!(sig.return_type, "v");
        assert_eq!(sig.args.len(), 3);
        assert_eq!(sig.args[2].offset, 16);
        assert_eq!(sig.args[2].size, 8);
        assert_eq!(sig.frame_size, 24);
        // Computed offsets: double after self/_cmd packs at 16.
        let sig = parse_signature5("d@:@d", "f:and:").unwrap();
        assert_eq!(sig.args[2].offset, 16);
        assert_eq!(sig.args[3].offset, 24);
        assert_eq!(sig.frame_size, 32);
        // CGRect {CGPoint=dd}{CGSize=dd}: 32 bytes, align 8.
        let sig = parse_signature5("{CGRect={CGPoint=dd}{CGSize=dd}}@:d", "rectFor:").unwrap();
        assert_eq!(sig.return_size, 32);
        // Array + pointer + block args.
        let sig = parse_signature5("v@:[4i]^v@?", "take:ptr:block:").unwrap();
        assert_eq!(sig.args[2].size, 16);
        assert_eq!(sig.args[2].alignment, 4);
        assert_eq!(sig.args[4].type_encoding, "@?");
    }

    #[test]
    fn signature_validation_refuses_bad_encodings() {
        // Colon count mismatch.
        assert_eq!(
            parse_signature5("v@:", "m:"),
            Err(SignatureError5::ArgCountMismatch { expected: 3, found: 2 })
        );
        // Missing self/_cmd.
        assert_eq!(
            parse_signature5("vq", "m"),
            Err(SignatureError5::MissingSelfCmd)
        );
        // Unknown type letter.
        assert_eq!(
            parse_signature5("v@:Z", "m:"),
            Err(SignatureError5::UnknownType('Z'))
        );
        // Offset regression.
        assert!(matches!(
            parse_signature5("v32@0:8q24d16", "m:and:"),
            Err(SignatureError5::OffsetRegression { .. })
        ));
        // Overlap: q at 16 needs 8 bytes; d at 20 overlaps.
        assert!(matches!(
            parse_signature5("v32@0:8q16d20", "m:and:"),
            Err(SignatureError5::OffsetOverlap { .. })
        ));
        // Truncated struct.
        assert_eq!(
            parse_signature5("{CGRect=dd@:d", "r:"),
            Err(SignatureError5::TruncatedStruct)
        );
    }

    fn runtime() -> ObjCRuntime {
        let mut runtime = ObjCRuntime::new();
        runtime.register_class("NSObject", None);
        runtime.register_class("Proxy", Some("NSObject"));
        runtime.register_class("Real", Some("NSObject"));
        runtime.add_method("Real", method("work:", 0x900)).unwrap();
        runtime
    }

    #[test]
    fn resolution_chain_direct_and_target_stages() {
        let mut runtime = runtime();
        let mut chain = ResolutionChain5::new();
        chain.register_forwarding_target("Proxy", "Real");
        // Direct: Real has work:.
        let (stages, outcome) =
            chain.dispatch5(&mut runtime, "Real", 1, "work:", vec![InvocationArg::Int(3)]);
        assert_eq!(stages, vec![Stage5::DirectLookup { found: true }]);
        assert!(matches!(outcome, ResolutionOutcome5::Method(_)));
        // Proxy forwards to Real.
        let (stages, outcome) =
            chain.dispatch5(&mut runtime, "Proxy", 1, "work:", vec![InvocationArg::Int(3)]);
        assert_eq!(stages.len(), 2);
        assert!(matches!(
            outcome,
            ResolutionOutcome5::ForwardedToTarget { ref target, .. } if target == "Real"
        ));
    }

    #[test]
    fn resolution_chain_resolver_and_forward_stages() {
        let mut runtime = runtime();
        let mut chain = ResolutionChain5::new();
        chain.register_resolver(
            "Proxy",
            Box::new(|rt, sel| {
                if sel == "late" {
                    rt.add_method("Proxy", method("late", 0xa00)).is_ok()
                } else {
                    false
                }
            }),
        );
        let (stages, outcome) = chain.dispatch5(&mut runtime, "Proxy", 1, "late", vec![]);
        assert!(stages.contains(&Stage5::DynamicResolution { ran: true, added: true }));
        assert!(matches!(outcome, ResolutionOutcome5::Method(_)));
        // Forwarding with a valid signature.
        chain.register_forward_handler(
            "Proxy",
            Box::new(|inv| {
                inv.set_return_value(InvocationValue::Int(42));
                InvocationValue::Int(42)
            }),
        );
        chain.register_signature("Proxy", "answer:", "q@:q");
        let (stages, outcome) =
            chain.dispatch5(&mut runtime, "Proxy", 1, "answer:", vec![InvocationArg::Int(1)]);
        assert!(stages.contains(&Stage5::SignatureGate { ok: true }));
        assert!(stages.contains(&Stage5::ForwardInvocation));
        assert_eq!(outcome, ResolutionOutcome5::Forwarded(InvocationValue::Int(42)));
    }

    #[test]
    fn resolution_chain_signature_gate_and_does_not_recognize() {
        let mut runtime = runtime();
        let mut chain = ResolutionChain5::new();
        chain.register_forward_handler("Proxy", Box::new(|_| InvocationValue::Void));
        // Bad signature: arg count mismatch refuses the forward.
        chain.register_signature("Proxy", "answer:", "q@:");
        let (stages, outcome) =
            chain.dispatch5(&mut runtime, "Proxy", 1, "answer:", vec![InvocationArg::Int(1)]);
        assert!(stages.contains(&Stage5::SignatureGate { ok: false }));
        assert!(matches!(outcome, ResolutionOutcome5::Refused(_)));
        // No handler anywhere: does not recognize.
        let (stages, outcome) = chain.dispatch5(&mut runtime, "Real", 1, "missing", vec![]);
        assert_eq!(stages.last(), Some(&Stage5::DoesNotRecognize));
        assert_eq!(outcome, ResolutionOutcome5::DoesNotRecognize);
        // Handler without a signature also refuses.
        let (_, outcome) =
            chain.dispatch5(&mut runtime, "Proxy", 1, "other:", vec![InvocationArg::Int(1)]);
        assert_eq!(outcome, ResolutionOutcome5::Refused(SignatureError5::Empty));
    }

    #[test]
    fn pool_pages_allocate_trim_and_reuse_hot_page() {
        let mut pools = PoolPages5::new(4);
        for h in 1..=10u64 {
            pools.retain(h);
        }
        let pool = pools.push_pool();
        for h in 1..=10u64 {
            pools.autorelease(h).unwrap();
        }
        // 10 slots over capacity-4 pages: 3 pages, watermark 10.
        assert_eq!(pools.live_pages(), 3);
        assert_eq!(pools.pages_allocated(), 3);
        assert_eq!(pools.high_watermark(), 10);
        let deallocated = pools.drain(pool).unwrap();
        // Reverse autorelease order.
        assert_eq!(deallocated, vec![10, 9, 8, 7, 6, 5, 4, 3, 2, 1]);
        // Pages trimmed; one hot page kept.
        assert_eq!(pools.live_pages(), 1);
        assert_eq!(pools.pages_freed(), 3);
        // Next pool reuses the hot page before allocating.
        pools.retain(11);
        pools.retain(12);
        let pool = pools.push_pool();
        pools.autorelease(11).unwrap();
        pools.autorelease(12).unwrap();
        assert_eq!(pools.pages_reused(), 1);
        assert_eq!(pools.pages_allocated(), 3);
        let deallocated = pools.drain(pool).unwrap();
        assert_eq!(deallocated, vec![12, 11]);
        assert_eq!(pools.released().len(), 12);
    }

    #[test]
    fn pool_pages_nested_watermarks() {
        let mut pools = PoolPages5::new(4);
        for h in 1..=6u64 {
            pools.retain(h);
            pools.retain(h); // count 2: drain will not deallocate
        }
        let outer = pools.push_pool();
        pools.autorelease(1).unwrap();
        pools.autorelease(2).unwrap();
        let inner = pools.push_pool();
        for h in 3..=6u64 {
            pools.autorelease(h).unwrap();
        }
        assert_eq!(pools.live_pages(), 2);
        // Inner drain trims back to the outer watermark (2
        // slots on page 1) and frees page 2.
        let deallocated = pools.drain(inner).unwrap();
        assert!(deallocated.is_empty());
        assert_eq!(pools.live_pages(), 1);
        assert_eq!(pools.pages_freed(), 1);
        // Outer drain releases the first two; counts drop to 1.
        let deallocated = pools.drain(outer).unwrap();
        assert!(deallocated.is_empty());
        assert_eq!(pools.retain_count(1), 1);
        assert_eq!(pools.retain_count(3), 1);
        // Draining with no pool open is an error.
        assert!(pools.drain(0).is_err());
    }
}
