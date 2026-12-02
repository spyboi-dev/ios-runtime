//! Swift round 6 (Milestone 82): existential storage,
//! protocol witness caching, string interpolation
//! segments, and task-local inheritance over the task tree.
//!
//! Existential containers here follow the real storage
//! rule: a value lives inline in the three-word buffer
//! when its value witness table says it fits (size at most
//! 24 bytes, alignment at most 8, no non-inline flag), and
//! is boxed otherwise. Copies of a boxed existential share
//! the box until a mutation forces copy-on-write, with
//! allocation accounting. The witness cache answers
//! protocol lookups from a generation-stamped table:
//! registering a conformance invalidates the entry, so a
//! stale witness is never served. Interpolation builds a
//! string from literal and value segments with
//! printf-style format specifiers. Task-local inheritance
//! binds a `TaskLocalScope4` snapshot to every `TaskTree4`
//! node at spawn time: children inherit the parent's
//! bindings as they stood at the spawn, later parent
//! writes do not leak in, and child writes do not leak
//! out. A detached root starts from defaults.

use super::round4::{TaskLocalScope4, TaskTree4, TreeTaskHandle4};
use super::task_local::{TaskLocal, TaskLocalValue};
use super::{SwiftError, ValueWitnessTable, WitnessTable};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;

// ---------------------------------------------------------------
// Existential storage
// ---------------------------------------------------------------

/// Value-witness flag: the value is never stored inline
/// (the model's non-inline bit).
pub const VWT_NONINLINE6: u32 = 1 << 17;
/// Bytes in an existential container's inline buffer.
pub const EXISTENTIAL_INLINE_BYTES6: usize = 24;

/// True when a value with this witness table fits the
/// inline buffer.
pub fn fits_inline6(vwt: &ValueWitnessTable) -> bool {
    vwt.size as usize <= EXISTENTIAL_INLINE_BYTES6
        && vwt.alignment <= 8
        && vwt.flags & VWT_NONINLINE6 == 0
}

/// Allocation accounting for boxed existentials.
#[derive(Debug, Default)]
pub struct BoxLedger6 {
    pub allocs: u64,
    pub frees: u64,
    pub copies: u64,
}

#[derive(Debug, Clone)]
enum Storage6 {
    Inline { bytes: [u8; EXISTENTIAL_INLINE_BYTES6], len: usize },
    Boxed(Rc<RefCell<Vec<u8>>>),
}

/// An existential container with real storage semantics:
/// inline or boxed per the value witness table, witness
/// dispatch by protocol and method index, copy-on-write
/// for shared boxes.
#[derive(Debug, Clone)]
pub struct Existential6 {
    pub type_name: String,
    vwt: ValueWitnessTable,
    witnesses: Vec<WitnessTable>,
    storage: Storage6,
    ledger: Rc<RefCell<BoxLedger6>>,
}

impl Existential6 {
    /// Initialize a container from value bytes. The byte
    /// count must equal the witness table's size.
    pub fn new(
        type_name: &str,
        vwt: ValueWitnessTable,
        witnesses: Vec<WitnessTable>,
        value: &[u8],
        ledger: Rc<RefCell<BoxLedger6>>,
    ) -> Result<Self, SwiftError> {
        if value.len() as u64 != vwt.size {
            return Err(SwiftError::InvalidArgument {
                call: "existential value size",
                value: value.len() as u64,
            });
        }
        let storage = if fits_inline6(&vwt) {
            let mut bytes = [0u8; EXISTENTIAL_INLINE_BYTES6];
            bytes[..value.len()].copy_from_slice(value);
            Storage6::Inline {
                bytes,
                len: value.len(),
            }
        } else {
            ledger.borrow_mut().allocs += 1;
            Storage6::Boxed(Rc::new(RefCell::new(value.to_vec())))
        };
        Ok(Self {
            type_name: type_name.to_string(),
            vwt,
            witnesses,
            storage,
            ledger,
        })
    }

    pub fn is_inline(&self) -> bool {
        matches!(self.storage, Storage6::Inline { .. })
    }

    pub fn is_boxed(&self) -> bool {
        matches!(self.storage, Storage6::Boxed(_))
    }

    /// The value bytes.
    pub fn value(&self) -> Vec<u8> {
        match &self.storage {
            Storage6::Inline { bytes, len } => bytes[..*len].to_vec(),
            Storage6::Boxed(cell) => cell.borrow().clone(),
        }
    }

    /// Dispatch a protocol method through the witness
    /// tables: protocol index, then method index.
    pub fn dispatch(&self, protocol: usize, method: usize) -> Result<u64, SwiftError> {
        let table = self
            .witnesses
            .get(protocol)
            .ok_or(SwiftError::WitnessOutOfBounds {
                index: protocol,
                count: self.witnesses.len(),
            })?;
        table.lookup(method)
    }

    /// Copy the container. Inline values copy their bytes;
    /// boxed values share the box until mutated.
    pub fn copy(&self) -> Self {
        self.ledger.borrow_mut().copies += 1;
        Self {
            type_name: self.type_name.clone(),
            vwt: self.vwt,
            witnesses: self.witnesses.clone(),
            storage: self.storage.clone(),
            ledger: Rc::clone(&self.ledger),
        }
    }

    /// True while another container shares this one's box.
    pub fn shares_box(&self) -> bool {
        match &self.storage {
            Storage6::Boxed(cell) => Rc::strong_count(cell) > 1,
            Storage6::Inline { .. } => false,
        }
    }

    /// Write one byte of the value. A shared box is copied
    /// first (copy-on-write), so the other container keeps
    /// its bytes.
    pub fn set_byte(&mut self, offset: usize, byte: u8) -> Result<(), SwiftError> {
        match &mut self.storage {
            Storage6::Inline { bytes, len } => {
                if offset >= *len {
                    return Err(SwiftError::InvalidArgument {
                        call: "existential byte offset",
                        value: offset as u64,
                    });
                }
                bytes[offset] = byte;
                Ok(())
            }
            Storage6::Boxed(cell) => {
                if Rc::strong_count(cell) > 1 {
                    let fresh = Rc::new(RefCell::new(cell.borrow().clone()));
                    self.ledger.borrow_mut().allocs += 1;
                    *cell = fresh;
                }
                let mut bytes = cell.borrow_mut();
                if offset >= bytes.len() {
                    return Err(SwiftError::InvalidArgument {
                        call: "existential byte offset",
                        value: offset as u64,
                    });
                }
                bytes[offset] = byte;
                Ok(())
            }
        }
    }

    /// Destroy the container, freeing its box when this is
    /// the last owner. Returns true when a box was freed.
    pub fn deinit(self) -> bool {
        match self.storage {
            Storage6::Boxed(cell) => {
                if Rc::strong_count(&cell) == 1 {
                    self.ledger.borrow_mut().frees += 1;
                    true
                } else {
                    false
                }
            }
            Storage6::Inline { .. } => false,
        }
    }
}

// ---------------------------------------------------------------
// Protocol witness cache
// ---------------------------------------------------------------

#[derive(Debug, Clone)]
struct CacheEntry6 {
    generation: u64,
    table: WitnessTable,
    last_used: u64,
}

/// A protocol witness cache keyed by (type, protocol).
/// Registering a conformance bumps that pair's generation
/// and drops the cached entry, so the next lookup
/// recomputes instead of serving a stale witness. The
/// cache is LRU-capped.
#[derive(Debug)]
pub struct WitnessCache6 {
    entries: HashMap<(String, String), CacheEntry6>,
    generations: HashMap<(String, String), u64>,
    capacity: usize,
    tick: u64,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub recomputes: u64,
}

impl WitnessCache6 {
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: HashMap::new(),
            generations: HashMap::new(),
            capacity: capacity.max(1),
            tick: 0,
            hits: 0,
            misses: 0,
            evictions: 0,
            recomputes: 0,
        }
    }

    fn generation(&self, key: &(String, String)) -> u64 {
        self.generations.get(key).copied().unwrap_or(0)
    }

    /// Register (or replace) a conformance: the pair's
    /// generation advances and any cached witness is
    /// invalidated.
    pub fn register_conformance(&mut self, type_name: &str, protocol: &str) {
        let key = (type_name.to_string(), protocol.to_string());
        *self.generations.entry(key.clone()).or_insert(0) += 1;
        self.entries.remove(&key);
    }

    /// Look up a witness table, computing it through
    /// `resolve` on a miss or a stale generation.
    pub fn lookup<F>(
        &mut self,
        type_name: &str,
        protocol: &str,
        resolve: F,
    ) -> Result<WitnessTable, SwiftError>
    where
        F: FnOnce() -> Result<WitnessTable, SwiftError>,
    {
        let key = (type_name.to_string(), protocol.to_string());
        self.tick += 1;
        let generation = self.generation(&key);
        if let Some(entry) = self.entries.get_mut(&key) {
            if entry.generation == generation {
                entry.last_used = self.tick;
                self.hits += 1;
                return Ok(entry.table.clone());
            }
        }
        self.misses += 1;
        self.recomputes += 1;
        let table = resolve()?;
        if self.entries.len() >= self.capacity && !self.entries.contains_key(&key) {
            if let Some(victim) = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.last_used)
                .map(|(k, _)| k.clone())
            {
                self.entries.remove(&victim);
                self.evictions += 1;
            }
        }
        self.entries.insert(
            key,
            CacheEntry6 {
                generation,
                table: table.clone(),
                last_used: self.tick,
            },
        );
        Ok(table)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

// ---------------------------------------------------------------
// String interpolation segments
// ---------------------------------------------------------------

/// A value an interpolation segment can render.
#[derive(Debug, Clone, PartialEq)]
pub enum InterpValue6 {
    Int(i64),
    Float(f64),
    Text(String),
    Bool(bool),
}

/// Printf-style format specifiers for one segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format6 {
    pub width: usize,
    pub precision: Option<usize>,
    pub radix: u32,
    pub zero_pad: bool,
    pub align_left: bool,
    pub uppercase: bool,
}

impl Default for Format6 {
    fn default() -> Self {
        Self {
            width: 0,
            precision: None,
            radix: 10,
            zero_pad: false,
            align_left: false,
            uppercase: false,
        }
    }
}

/// One interpolation segment.
#[derive(Debug, Clone, PartialEq)]
pub enum Segment6 {
    Literal(String),
    Value { value: InterpValue6, format: Format6 },
}

fn render_int6(value: i64, format: &Format6) -> Result<String, SwiftError> {
    if ![2, 8, 10, 16].contains(&format.radix) {
        return Err(SwiftError::InvalidInterpolation(format!(
            "radix {} is not 2, 8, 10, or 16",
            format.radix
        )));
    }
    let negative = value < 0;
    let magnitude = value.unsigned_abs();
    let digits = match format.radix {
        2 => format!("{magnitude:b}"),
        8 => format!("{magnitude:o}"),
        16 => {
            if format.uppercase {
                format!("{magnitude:X}")
            } else {
                format!("{magnitude:x}")
            }
        }
        _ => format!("{magnitude}"),
    };
    let digits = match format.precision {
        Some(p) if digits.len() < p => format!("{}{}", "0".repeat(p - digits.len()), digits),
        _ => digits,
    };
    Ok(if negative {
        format!("-{digits}")
    } else {
        digits
    })
}

fn pad6(rendered: String, format: &Format6) -> String {
    if rendered.len() >= format.width {
        return rendered;
    }
    let pad = format.width - rendered.len();
    if format.align_left {
        format!("{}{}", rendered, " ".repeat(pad))
    } else if format.zero_pad {
        // Zero padding goes after a leading minus sign.
        if let Some(rest) = rendered.strip_prefix('-') {
            format!("-{}{}", "0".repeat(pad), rest)
        } else {
            format!("{}{}", "0".repeat(pad), rendered)
        }
    } else {
        format!("{}{}", " ".repeat(pad), rendered)
    }
}

/// Render one value segment.
pub fn render_value6(value: &InterpValue6, format: &Format6) -> Result<String, SwiftError> {
    let rendered = match value {
        InterpValue6::Int(v) => render_int6(*v, format)?,
        InterpValue6::Float(v) => match format.precision {
            Some(p) => format!("{v:.p$}"),
            None => format!("{v}"),
        },
        InterpValue6::Text(text) => match format.precision {
            Some(p) => text.chars().take(p).collect(),
            None => text.clone(),
        },
        InterpValue6::Bool(b) => {
            if *b {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
    };
    Ok(pad6(rendered, format))
}

/// A string built from interpolation segments.
#[derive(Debug, Clone, Default)]
pub struct Interpolation6 {
    segments: Vec<Segment6>,
}

impl Interpolation6 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn literal(&mut self, text: &str) -> &mut Self {
        self.segments.push(Segment6::Literal(text.to_string()));
        self
    }

    pub fn value(&mut self, value: InterpValue6, format: Format6) -> &mut Self {
        self.segments.push(Segment6::Value { value, format });
        self
    }

    pub fn segment_count(&self) -> usize {
        self.segments.len()
    }

    /// Render the whole string. A bad format specifier
    /// fails the render with the segment's error.
    pub fn render(&self) -> Result<String, SwiftError> {
        let mut out = String::new();
        for segment in &self.segments {
            match segment {
                Segment6::Literal(text) => out.push_str(text),
                Segment6::Value { value, format } => {
                    out.push_str(&render_value6(value, format)?)
                }
            }
        }
        Ok(out)
    }

    /// The rendered length of each segment, in order.
    pub fn segment_lengths(&self) -> Result<Vec<usize>, SwiftError> {
        let mut lengths = Vec::new();
        for segment in &self.segments {
            lengths.push(match segment {
                Segment6::Literal(text) => text.len(),
                Segment6::Value { value, format } => render_value6(value, format)?.len(),
            });
        }
        Ok(lengths)
    }
}

// ---------------------------------------------------------------
// Task-local inheritance over the task tree
// ---------------------------------------------------------------

/// Task-local inheritance bound to a `TaskTree4`: every
/// node carries the scope snapshot it inherited at spawn.
/// `set` on a node changes what later-spawned children
/// inherit; existing children keep their snapshot. Bodies
/// run with their node's scope installed, so
/// `TaskLocal::current` reads the inherited values.
pub struct LocalTree6 {
    tree: TaskTree4,
    scopes: HashMap<usize, TaskLocalScope4>,
}

impl Default for LocalTree6 {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalTree6 {
    pub fn new() -> Self {
        Self {
            tree: TaskTree4::new(),
            scopes: HashMap::new(),
        }
    }

    /// Spawn a detached root: bindings start from the
    /// given scope (empty for defaults).
    pub fn spawn_root_with<F>(&mut self, scope: TaskLocalScope4, body: F) -> usize
    where
        F: FnOnce(&TreeTaskHandle4) -> Result<u64, SwiftError> + Send + 'static,
    {
        let run_scope = scope.clone();
        let id = self.tree.spawn_root(move |handle| run_scope.run(|| body(handle)));
        self.scopes.insert(id, scope);
        id
    }

    /// Spawn a child inheriting `parent`'s current scope
    /// snapshot.
    pub fn spawn_child<F>(&mut self, parent: usize, body: F) -> Result<usize, SwiftError>
    where
        F: FnOnce(&TreeTaskHandle4) -> Result<u64, SwiftError> + Send + 'static,
    {
        let scope = self
            .scopes
            .get(&parent)
            .map(TaskLocalScope4::inherit)
            .unwrap_or_default();
        let run_scope = scope.clone();
        let id = self
            .tree
            .spawn_child(parent, move |handle| run_scope.run(|| body(handle)))?;
        self.scopes.insert(id, scope);
        Ok(id)
    }

    /// Bind a value on a node: children spawned afterwards
    /// inherit it; existing children do not see it.
    pub fn set(&mut self, node: usize, name: &str, value: TaskLocalValue) {
        self.scopes
            .entry(node)
            .or_default()
            .set(name, value);
    }

    /// A node's effective value for `name`.
    pub fn get(&self, node: usize, name: &str, default: &TaskLocalValue) -> TaskLocalValue {
        match self.scopes.get(&node) {
            Some(scope) => scope.get(name, default),
            None => default.clone(),
        }
    }

    pub fn scope_len(&self, node: usize) -> usize {
        self.scopes.get(&node).map(|s| s.len()).unwrap_or(0)
    }

    pub fn wait(&mut self, node: usize) -> Result<u64, SwiftError> {
        self.tree.wait(node)
    }

    pub fn wait_subtree(&mut self, node: usize) -> Result<Vec<(usize, u64)>, SwiftError> {
        self.tree.wait_subtree(node)
    }

    pub fn node_count(&self) -> usize {
        self.tree.node_count()
    }
}

/// Read a task local inside a task body, through the
/// installed scope.
pub fn current_local6(name: &str, default: &TaskLocalValue) -> TaskLocalValue {
    TaskLocal::new(name).current(default)
}

impl fmt::Debug for LocalTree6 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalTree6")
            .field("nodes", &self.tree.node_count())
            .field("scopes", &self.scopes.len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vwt(size: u64, alignment: u32, flags: u32) -> ValueWitnessTable {
        ValueWitnessTable {
            size,
            stride: size,
            alignment,
            flags,
            extra_inhabitant_count: 0,
        }
    }

    fn witness(entries: &[u64]) -> WitnessTable {
        WitnessTable {
            entries: entries.to_vec(),
        }
    }

    #[test]
    fn existential_inline_boxed_and_dispatch() {
        let ledger = Rc::new(RefCell::new(BoxLedger6::default()));
        // 8-byte value: inline.
        let small = Existential6::new(
            "Int",
            vwt(8, 8, 0),
            vec![witness(&[0x100, 0x200])],
            &42u64.to_le_bytes(),
            Rc::clone(&ledger),
        )
        .unwrap();
        assert!(small.is_inline());
        assert_eq!(small.dispatch(0, 1).unwrap(), 0x200);
        assert!(small.dispatch(0, 2).is_err());
        assert!(small.dispatch(1, 0).is_err());
        // 32-byte value: boxed, one allocation.
        let big = Existential6::new(
            "Big",
            vwt(32, 8, 0),
            vec![witness(&[0x300])],
            &[7u8; 32],
            Rc::clone(&ledger),
        )
        .unwrap();
        assert!(big.is_boxed());
        assert_eq!(ledger.borrow().allocs, 1);
        // Non-inline flag forces boxing even at 8 bytes.
        let flagged = Existential6::new(
            "Flagged",
            vwt(8, 8, VWT_NONINLINE6),
            vec![],
            &[1u8; 8],
            Rc::clone(&ledger),
        )
        .unwrap();
        assert!(flagged.is_boxed());
        // Over-aligned values box too.
        let aligned = Existential6::new(
            "Aligned",
            vwt(16, 16, 0),
            vec![],
            &[2u8; 16],
            Rc::clone(&ledger),
        )
        .unwrap();
        assert!(aligned.is_boxed());
        // Size mismatch is refused.
        assert!(Existential6::new("Bad", vwt(8, 8, 0), vec![], &[1u8; 4], Rc::clone(&ledger)).is_err());
        // Deinit frees only the last owner's box.
        assert!(!small.deinit());
        assert!(big.deinit());
        assert_eq!(ledger.borrow().frees, 1);
    }

    #[test]
    fn existential_boxed_copy_on_write() {
        let ledger = Rc::new(RefCell::new(BoxLedger6::default()));
        let mut a = Existential6::new(
            "Big",
            vwt(32, 8, 0),
            vec![],
            &[5u8; 32],
            Rc::clone(&ledger),
        )
        .unwrap();
        let b = a.copy();
        assert!(a.shares_box());
        assert_eq!(ledger.borrow().copies, 1);
        // Mutating a copies the box; b keeps its bytes.
        a.set_byte(0, 9).unwrap();
        assert!(!a.shares_box());
        assert_eq!(a.value()[0], 9);
        assert_eq!(b.value()[0], 5);
        assert_eq!(ledger.borrow().allocs, 2);
        // Out-of-range writes are refused.
        assert!(a.set_byte(32, 1).is_err());
        // Inline copies are independent from the start.
        let mut c = Existential6::new("Int", vwt(8, 8, 0), vec![], &[3u8; 8], Rc::clone(&ledger))
            .unwrap();
        let d = c.copy();
        c.set_byte(0, 8).unwrap();
        assert_eq!(d.value()[0], 3);
    }

    #[test]
    fn witness_cache_invalidates_and_evicts() {
        let mut cache = WitnessCache6::new(2);
        let table = cache
            .lookup("Int", "Equatable", || Ok(witness(&[1])))
            .unwrap();
        assert_eq!(table.entries, vec![1]);
        assert_eq!(cache.misses, 1);
        // Second lookup hits.
        let table = cache
            .lookup("Int", "Equatable", || Ok(witness(&[99])))
            .unwrap();
        assert_eq!(table.entries, vec![1]);
        assert_eq!(cache.hits, 1);
        // Re-registering invalidates: recompute serves the
        // new witness.
        cache.register_conformance("Int", "Equatable");
        let table = cache
            .lookup("Int", "Equatable", || Ok(witness(&[2])))
            .unwrap();
        assert_eq!(table.entries, vec![2]);
        assert_eq!(cache.recomputes, 2);
        // Capacity 2: a third pair evicts the LRU entry.
        cache
            .lookup("String", "Equatable", || Ok(witness(&[3])))
            .unwrap();
        cache
            .lookup("Bool", "Equatable", || Ok(witness(&[4])))
            .unwrap();
        assert_eq!(cache.evictions, 1);
        assert_eq!(cache.len(), 2);
        // The evicted pair recomputes on next lookup.
        let misses = cache.misses;
        cache
            .lookup("Int", "Equatable", || Ok(witness(&[2])))
            .unwrap();
        assert_eq!(cache.misses, misses + 1);
    }

    #[test]
    fn interpolation_renders_formats() {
        let mut text = Interpolation6::new();
        text.literal("n=")
            .value(InterpValue6::Int(255), Format6 { radix: 16, width: 4, zero_pad: true, ..Format6::default() })
            .literal(" pi=")
            .value(InterpValue6::Float(3.14159), Format6 { precision: Some(2), ..Format6::default() })
            .literal(" ")
            .value(InterpValue6::Text("hello".to_string()), Format6 { width: 8, align_left: true, ..Format6::default() })
            .value(InterpValue6::Bool(true), Format6::default());
        assert_eq!(text.render().unwrap(), "n=00ff pi=3.14 hello   true");
        assert_eq!(text.segment_count(), 7);
        // Negative zero-padded hex keeps the sign first.
        let rendered = render_value6(
            &InterpValue6::Int(-255),
            &Format6 { radix: 16, width: 6, zero_pad: true, uppercase: true, ..Format6::default() },
        )
        .unwrap();
        assert_eq!(rendered, "-000FF");
        // Precision pads integer digits; text truncates.
        assert_eq!(
            render_value6(&InterpValue6::Int(7), &Format6 { precision: Some(3), ..Format6::default() }).unwrap(),
            "007"
        );
        assert_eq!(
            render_value6(&InterpValue6::Text("abcdef".to_string()), &Format6 { precision: Some(3), ..Format6::default() }).unwrap(),
            "abc"
        );
        // Bad radix is refused.
        assert!(render_value6(&InterpValue6::Int(1), &Format6 { radix: 3, ..Format6::default() }).is_err());
        let lengths = text.segment_lengths().unwrap();
        assert_eq!(lengths, vec![2, 4, 4, 4, 1, 8, 4]);
    }

    #[test]
    fn task_local_inheritance_snapshots_at_spawn() {
        let mut locals = LocalTree6::new();
        let mut root_scope = TaskLocalScope4::new();
        root_scope.set("trace", TaskLocalValue::Int(1));
        let root = locals.spawn_root_with(root_scope, |_| Ok(0));
        // Child inherits trace=1.
        let child = locals.spawn_child(root, |_| Ok(0)).unwrap();
        assert_eq!(locals.get(child, "trace", &TaskLocalValue::Int(0)), TaskLocalValue::Int(1));
        // Parent writes after the spawn: child keeps 1, a
        // later child sees 2.
        locals.set(root, "trace", TaskLocalValue::Int(2));
        assert_eq!(locals.get(child, "trace", &TaskLocalValue::Int(0)), TaskLocalValue::Int(1));
        let later = locals.spawn_child(root, |_| Ok(0)).unwrap();
        assert_eq!(locals.get(later, "trace", &TaskLocalValue::Int(0)), TaskLocalValue::Int(2));
        // Child writes shadow for its own subtree only.
        locals.set(child, "trace", TaskLocalValue::Int(9));
        let grandchild = locals.spawn_child(child, |_| Ok(0)).unwrap();
        assert_eq!(locals.get(grandchild, "trace", &TaskLocalValue::Int(0)), TaskLocalValue::Int(9));
        assert_eq!(locals.get(root, "trace", &TaskLocalValue::Int(0)), TaskLocalValue::Int(2));
        // A detached root starts from defaults.
        let detached = locals.spawn_root_with(TaskLocalScope4::new(), |_| Ok(0));
        assert_eq!(locals.get(detached, "trace", &TaskLocalValue::Int(7)), TaskLocalValue::Int(7));
        assert_eq!(locals.scope_len(detached), 0);
        locals.wait_subtree(root).unwrap();
        locals.wait(detached).unwrap();
    }

    #[test]
    fn task_bodies_read_inherited_locals() {
        let mut locals = LocalTree6::new();
        let mut root_scope = TaskLocalScope4::new();
        root_scope.set("depth", TaskLocalValue::Int(10));
        let root = locals.spawn_root_with(root_scope, |_| Ok(0));
        // The child body reads the inherited value through
        // the installed scope and returns it.
        let child = locals
            .spawn_child(root, |_| match current_local6("depth", &TaskLocalValue::Int(0)) {
                TaskLocalValue::Int(v) => Ok(v),
                _ => Ok(0),
            })
            .unwrap();
        assert_eq!(locals.wait(child).unwrap(), 10);
        // A shadowing binding inside the body restores after.
        let child2 = locals
            .spawn_child(root, |_| {
                let local = TaskLocal::new("depth");
                let inner = local.with_value(TaskLocalValue::Int(99), || {
                    current_local6("depth", &TaskLocalValue::Int(0))
                });
                let outer = current_local6("depth", &TaskLocalValue::Int(0));
                match (inner, outer) {
                    (TaskLocalValue::Int(a), TaskLocalValue::Int(b)) => Ok(a * 1000 + b),
                    _ => Ok(0),
                }
            })
            .unwrap();
        assert_eq!(locals.wait(child2).unwrap(), 99010);
        locals.wait(root).unwrap();
    }
}
