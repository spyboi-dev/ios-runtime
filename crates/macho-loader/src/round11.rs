//! Mach-O round 11: export-trie construction with edge
//! compression, trie-only symbol resolution, and a
//! code-signature superblob slot audit.
//!
//! Round 9 validates an export trie that already exists;
//! nothing in this crate could *build* one, and the
//! registry still lists "LC_DYLD_EXPORTS_TRIE without
//! LC_DYLD_INFO" as a stub: the trie region was recorded
//! but not walked for cross-image resolution. This round
//! closes both halves. `build_exports_trie11` emits a
//! dyld-format trie from a symbol list, compressing
//! shared prefixes into single edges the way ld64 does:
//! a symbol set like `_foo`, `_foobar`, `_foobaz` becomes
//! one `_foo` edge to a terminal node with `bar`/`baz`
//! children, not a chain of one-byte nodes. Node offsets
//! are assigned by a fixpoint layout pass, because a
//! child's ULEB offset width depends on where every
//! earlier node landed. `lookup_trie11` walks compressed
//! edges with bounds checks at every step, and
//! `resolve_trie_only11` answers symbol lookups from an
//! image that carries only `LC_DYLD_EXPORTS_TRIE` (the
//! modern linker default), falling back to the
//! `LC_DYLD_INFO` export range when that is all an older
//! image has.
//!
//! Terminals cover the full dyld set: regular,
//! thread-local, and absolute definitions, weak
//! definitions, reexports (library ordinal plus an
//! optional imported name), and stub-and-resolver pairs.
//!
//! The superblob half audits the slot inventory as a
//! whole. Round 5 parses the superblob and each
//! CodeDirectory; `audit_superblob11` cross-checks the
//! slots against each other: duplicate slot types, an
//! alternate CodeDirectory reusing the primary's hash
//! type (which defeats the point of an alternate), a
//! missing CMS signature on a non-adhoc signature,
//! entitlements and requirements slots whose blob magic
//! does not match their slot, and alternates with no
//! primary. Slot magics are read from the blobs
//! themselves, not trusted from the index.

use crate::round5::{
    parse_code_directory5, parse_superblob5, CodeDirectory5, SuperBlob5,
    CSMAGIC_EMBEDDED_DER_ENTITLEMENTS, CSMAGIC_EMBEDDED_ENTITLEMENTS, CSMAGIC_REQUIREMENTS,
    CSSLOT_ALTERNATE_CODEDIRECTORIES, CSSLOT_APPLICATION, CSSLOT_CODEDIRECTORY,
    CSSLOT_DER_ENTITLEMENTS, CSSLOT_ENTITLEMENTS, CSSLOT_INFOSLOT, CSSLOT_REQUIREMENTS,
    CSSLOT_RESOURCEDIR, CSSLOT_SIGNATURESLOT,
};
use crate::LoaderError;
use macho_parser::CodeSignature;

/// `LC_DYLD_INFO`.
pub const LC_DYLD_INFO11: u32 = 0x20;
/// `LC_DYLD_INFO_ONLY`.
pub const LC_DYLD_INFO_ONLY11: u32 = 0x22;
/// `LC_CODE_SIGNATURE`.
pub const LC_CODE_SIGNATURE11: u32 = 0x1d;
/// `LC_DYLD_EXPORTS_TRIE`.
pub const LC_DYLD_EXPORTS_TRIE11: u32 = 0x33;

/// Export kind bits (low two bits of the terminal flags).
pub const EXPORT_KIND_MASK11: u64 = 0x03;
pub const EXPORT_KIND_REGULAR11: u64 = 0x00;
pub const EXPORT_KIND_THREAD_LOCAL11: u64 = 0x01;
pub const EXPORT_KIND_ABSOLUTE11: u64 = 0x02;
/// Weak definition flag.
pub const EXPORT_WEAK_DEFINITION11: u64 = 0x04;
/// Reexport flag.
pub const EXPORT_REEXPORT11: u64 = 0x08;
/// Stub-and-resolver flag.
pub const EXPORT_STUB_AND_RESOLVER11: u64 = 0x10;

/// Hardened-runtime flag in a CodeDirectory.
pub const CS_RUNTIME11: u32 = 0x0001_0000;
/// Library-validation flag in a CodeDirectory.
pub const CS_REQUIRE_LV11: u32 = 0x0002_0000;

fn meta_err(msg: String) -> LoaderError {
    LoaderError::InvalidMetadata(msg)
}

// ---------------------------------------------------------------------
// ULEB128
// ---------------------------------------------------------------------

fn write_uleb11(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            break;
        }
    }
}

fn uleb_len11(mut value: u64) -> usize {
    let mut len = 1;
    while value >= 0x80 {
        value >>= 7;
        len += 1;
    }
    len
}

/// Read a ULEB128 at `pos`, returning the value and the
/// position just past it. Overlong encodings past ten
/// bytes and values that overflow u64 are refused.
fn read_uleb11(bytes: &[u8], pos: usize) -> Result<(u64, usize), LoaderError> {
    let mut value: u64 = 0;
    let mut shift = 0u32;
    let mut at = pos;
    loop {
        let byte = *bytes
            .get(at)
            .ok_or_else(|| meta_err(format!("ULEB128 at {pos} runs past trie end")))?;
        at += 1;
        let low = (byte & 0x7f) as u64;
        if shift == 63 && low > 1 {
            return Err(meta_err(format!("ULEB128 at {pos} overflows u64")));
        }
        value |= low << shift;
        if byte & 0x80 == 0 {
            return Ok((value, at));
        }
        shift += 7;
        if shift >= 70 {
            return Err(meta_err(format!("ULEB128 at {pos} is overlong")));
        }
    }
}

// ---------------------------------------------------------------------
// Export model
// ---------------------------------------------------------------------

/// The definition kind of an exported symbol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrieExportKind11 {
    Regular,
    ThreadLocal,
    Absolute,
}

impl TrieExportKind11 {
    fn bits11(self) -> u64 {
        match self {
            Self::Regular => EXPORT_KIND_REGULAR11,
            Self::ThreadLocal => EXPORT_KIND_THREAD_LOCAL11,
            Self::Absolute => EXPORT_KIND_ABSOLUTE11,
        }
    }

    fn from_bits11(bits: u64) -> Result<Self, LoaderError> {
        match bits & EXPORT_KIND_MASK11 {
            EXPORT_KIND_REGULAR11 => Ok(Self::Regular),
            EXPORT_KIND_THREAD_LOCAL11 => Ok(Self::ThreadLocal),
            EXPORT_KIND_ABSOLUTE11 => Ok(Self::Absolute),
            other => Err(meta_err(format!("unknown export kind {other}"))),
        }
    }
}

/// What a terminal points at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrieExportTarget11 {
    /// Defined here: image-relative address offset.
    Address(u64),
    /// Defined in another library: 1-based ordinal into
    /// the load-command library list, plus the name to
    /// look up there (empty means the same name).
    Reexport { ordinal: u64, imported_name: String },
    /// A stub whose real target a resolver computes.
    StubAndResolver { stub: u64, resolver: u64 },
}

/// One symbol to place in a built trie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrieExport11 {
    pub name: String,
    pub kind: TrieExportKind11,
    pub weak: bool,
    pub target: TrieExportTarget11,
}

impl TrieExport11 {
    /// A regular definition at `address`.
    pub fn new11(name: &str, address: u64) -> Self {
        Self {
            name: name.to_string(),
            kind: TrieExportKind11::Regular,
            weak: false,
            target: TrieExportTarget11::Address(address),
        }
    }

    /// A reexport from library `ordinal`.
    pub fn reexport11(name: &str, ordinal: u64, imported_name: &str) -> Self {
        Self {
            name: name.to_string(),
            kind: TrieExportKind11::Regular,
            weak: false,
            target: TrieExportTarget11::Reexport {
                ordinal,
                imported_name: imported_name.to_string(),
            },
        }
    }

    /// A stub-and-resolver pair.
    pub fn stub_and_resolver11(name: &str, stub: u64, resolver: u64) -> Self {
        Self {
            name: name.to_string(),
            kind: TrieExportKind11::Regular,
            weak: false,
            target: TrieExportTarget11::StubAndResolver { stub, resolver },
        }
    }

    /// Mark this export a weak definition.
    pub fn weak11(mut self) -> Self {
        self.weak = true;
        self
    }

    /// Set the definition kind.
    pub fn kind11(mut self, kind: TrieExportKind11) -> Self {
        self.kind = kind;
        self
    }

    fn flags11(&self) -> u64 {
        let mut flags = self.kind.bits11();
        if self.weak {
            flags |= EXPORT_WEAK_DEFINITION11;
        }
        match &self.target {
            TrieExportTarget11::Reexport { .. } => flags |= EXPORT_REEXPORT11,
            TrieExportTarget11::StubAndResolver { .. } => flags |= EXPORT_STUB_AND_RESOLVER11,
            TrieExportTarget11::Address(_) => {}
        }
        flags
    }

    fn encode_terminal11(&self) -> Vec<u8> {
        let mut out = Vec::new();
        write_uleb11(&mut out, self.flags11());
        match &self.target {
            TrieExportTarget11::Address(address) => write_uleb11(&mut out, *address),
            TrieExportTarget11::Reexport {
                ordinal,
                imported_name,
            } => {
                write_uleb11(&mut out, *ordinal);
                out.extend_from_slice(imported_name.as_bytes());
                out.push(0);
            }
            TrieExportTarget11::StubAndResolver { stub, resolver } => {
                write_uleb11(&mut out, *stub);
                write_uleb11(&mut out, *resolver);
            }
        }
        out
    }
}

/// A decoded terminal read back from a trie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrieTerminal11 {
    pub flags: u64,
    pub kind: TrieExportKind11,
    pub weak: bool,
    pub target: TrieExportTarget11,
    /// Trie offset of the node carrying this terminal.
    pub node_offset: usize,
}

impl TrieTerminal11 {
    /// The name to look up in a reexport's library: the
    /// imported name when one is recorded, else `name`.
    pub fn lookup_name11<'a>(&'a self, name: &'a str) -> &'a str {
        match &self.target {
            TrieExportTarget11::Reexport { imported_name, .. } if !imported_name.is_empty() => {
                imported_name
            }
            _ => name,
        }
    }
}

fn decode_terminal11(
    bytes: &[u8],
    node_offset: usize,
) -> Result<TrieTerminal11, LoaderError> {
    let (flags, mut pos) = read_uleb11(bytes, 0)?;
    let kind = TrieExportKind11::from_bits11(flags)?;
    let weak = flags & EXPORT_WEAK_DEFINITION11 != 0;
    let target = if flags & EXPORT_REEXPORT11 != 0 {
        let (ordinal, next) = read_uleb11(bytes, pos)?;
        pos = next;
        let rest = &bytes[pos..];
        let end = rest
            .iter()
            .position(|&b| b == 0)
            .ok_or_else(|| meta_err("reexport imported name is not NUL-terminated".into()))?;
        let imported_name = std::str::from_utf8(&rest[..end])
            .map_err(|_| meta_err("reexport imported name is not UTF-8".into()))?
            .to_string();
        pos += end + 1;
        TrieExportTarget11::Reexport {
            ordinal,
            imported_name,
        }
    } else if flags & EXPORT_STUB_AND_RESOLVER11 != 0 {
        let (stub, next) = read_uleb11(bytes, pos)?;
        let (resolver, next) = read_uleb11(bytes, next)?;
        pos = next;
        TrieExportTarget11::StubAndResolver { stub, resolver }
    } else {
        let (address, next) = read_uleb11(bytes, pos)?;
        pos = next;
        TrieExportTarget11::Address(address)
    };
    if pos != bytes.len() {
        return Err(meta_err(format!(
            "terminal at node {node_offset} has {} trailing bytes",
            bytes.len() - pos
        )));
    }
    Ok(TrieTerminal11 {
        flags,
        kind,
        weak,
        target,
        node_offset,
    })
}

// ---------------------------------------------------------------------
// Trie construction
// ---------------------------------------------------------------------

#[derive(Debug, Default)]
struct TrieNode11 {
    terminal: Option<Vec<u8>>,
    children: Vec<(Vec<u8>, TrieNode11)>,
}

fn common_prefix_len11(a: &[u8], b: &[u8]) -> usize {
    let mut n = 0;
    while n < a.len() && n < b.len() && a[n] == b[n] {
        n += 1;
    }
    n
}

/// Insert `name` (the unconsumed suffix) below `node`.
fn insert11(node: &mut TrieNode11, name: &[u8], terminal: Vec<u8>) -> Result<(), LoaderError> {
    if name.is_empty() {
        if node.terminal.is_some() {
            return Err(meta_err("duplicate export name".into()));
        }
        node.terminal = Some(terminal);
        return Ok(());
    }
    for (label, child) in node.children.iter_mut() {
        let shared = common_prefix_len11(label, name);
        if shared == 0 {
            continue;
        }
        if shared == label.len() {
            // The whole edge matches; descend with the rest.
            return insert11(child, &name[shared..], terminal);
        }
        // Split the edge at the divergence point: the
        // existing child keeps the tail of its label, and
        // a new intermediate node carries both branches.
        let tail = label[shared..].to_vec();
        let rest = name[shared..].to_vec();
        let existing = std::mem::take(child);
        let mut split = TrieNode11::default();
        split.children.push((tail, existing));
        split.children.push((
            rest.clone(),
            TrieNode11 {
                terminal: Some(terminal),
                children: Vec::new(),
            },
        ));
        *label = label[..shared].to_vec();
        *child = split;
        return Ok(());
    }
    node.children.push((
        name.to_vec(),
        TrieNode11 {
            terminal: Some(terminal),
            children: Vec::new(),
        },
    ));
    Ok(())
}

/// Flatten the radix tree into a node list in DFS order;
/// returns each node's index. Children keep insertion
/// order, which is sorted order because exports are
/// inserted sorted.
fn flatten11<'a>(node: &'a TrieNode11, out: &mut Vec<&'a TrieNode11>) -> usize {
    let index = out.len();
    out.push(node);
    for (_, child) in &node.children {
        flatten11(child, out);
    }
    index
}

fn node_size11(node: &TrieNode11, offsets: &[usize], child_index: &[usize]) -> usize {
    let terminal_len = node.terminal.as_ref().map_or(0, |t| t.len());
    let mut size = uleb_len11(terminal_len as u64) + terminal_len + 1;
    for (i, (label, _)) in node.children.iter().enumerate() {
        size += label.len() + 1 + uleb_len11(offsets[child_index[i]] as u64);
    }
    size
}

/// Build a dyld-format export trie from `exports`.
///
/// Names must be non-empty, NUL-free, and unique; a
/// duplicate name is refused rather than silently
/// overwritten. Shared prefixes compress into single
/// edges. The empty export set builds the canonical
/// one-node trie (no terminal, no children).
pub fn build_exports_trie11(exports: &[TrieExport11]) -> Result<Vec<u8>, LoaderError> {
    let mut sorted: Vec<&TrieExport11> = exports.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    for export in &sorted {
        if export.name.is_empty() {
            return Err(meta_err("export name is empty".into()));
        }
        if export.name.as_bytes().contains(&0) {
            return Err(meta_err(format!(
                "export name {:?} contains a NUL byte",
                export.name
            )));
        }
        if let TrieExportTarget11::Reexport { imported_name, .. } = &export.target {
            if imported_name.as_bytes().contains(&0) {
                return Err(meta_err(format!(
                    "imported name for {:?} contains a NUL byte",
                    export.name
                )));
            }
        }
    }
    for pair in sorted.windows(2) {
        if pair[0].name == pair[1].name {
            return Err(meta_err(format!(
                "duplicate export name {:?}",
                pair[0].name
            )));
        }
    }

    let mut root = TrieNode11::default();
    for export in &sorted {
        insert11(
            &mut root,
            export.name.as_bytes(),
            export.encode_terminal11(),
        )?;
    }

    // Flatten, recording each node's child indexes.
    let mut nodes: Vec<&TrieNode11> = Vec::new();
    flatten11(&root, &mut nodes);
    let mut child_indexes: Vec<Vec<usize>> = Vec::with_capacity(nodes.len());
    {
        // Re-walk to map children to flat indexes: DFS
        // order means a node's children follow it in the
        // order flatten11 pushed them; recompute by
        // pointer identity.
        let mut by_ptr: std::collections::HashMap<*const TrieNode11, usize> =
            std::collections::HashMap::new();
        for (i, node) in nodes.iter().enumerate() {
            by_ptr.insert(*node as *const TrieNode11, i);
        }
        for node in &nodes {
            let mut indexes = Vec::with_capacity(node.children.len());
            for (_, child) in &node.children {
                indexes.push(by_ptr[&(child as *const TrieNode11)]);
            }
            child_indexes.push(indexes);
        }
    }
    for node in &nodes {
        if node.children.len() > u8::MAX as usize {
            return Err(meta_err(format!(
                "trie node has {} children, over the 255 the format holds",
                node.children.len()
            )));
        }
    }

    // Fixpoint layout: offsets in flat order, recomputed
    // until the ULEB widths stop moving them.
    let mut offsets = vec![0usize; nodes.len()];
    for _ in 0..32 {
        let mut cursor = 0usize;
        let mut next = vec![0usize; nodes.len()];
        for (i, node) in nodes.iter().enumerate() {
            next[i] = cursor;
            cursor += node_size11(node, &offsets, &child_indexes[i]);
        }
        if next == offsets {
            break;
        }
        offsets = next;
    }
    let total: usize = nodes
        .iter()
        .enumerate()
        .map(|(i, node)| node_size11(node, &offsets, &child_indexes[i]))
        .sum();
    let mut out = vec![0u8; total];
    for (i, node) in nodes.iter().enumerate() {
        let mut buf = Vec::new();
        let terminal = node.terminal.as_deref().unwrap_or(&[]);
        write_uleb11(&mut buf, terminal.len() as u64);
        buf.extend_from_slice(terminal);
        buf.push(node.children.len() as u8);
        for (j, (label, _)) in node.children.iter().enumerate() {
            buf.extend_from_slice(label);
            buf.push(0);
            write_uleb11(&mut buf, offsets[child_indexes[i][j]] as u64);
        }
        let start = offsets[i];
        out[start..start + buf.len()].copy_from_slice(&buf);
    }
    Ok(out)
}

// ---------------------------------------------------------------------
// Trie walking
// ---------------------------------------------------------------------

struct NodeHead11 {
    terminal: Option<TrieTerminal11>,
    children: Vec<(Vec<u8>, usize)>,
}

/// Parse the node at `offset`: its terminal (decoded)
/// and its child edges.
fn parse_node11(trie: &[u8], offset: usize) -> Result<NodeHead11, LoaderError> {
    if offset >= trie.len() {
        return Err(meta_err(format!(
            "trie node offset {offset} is past the {}-byte trie",
            trie.len()
        )));
    }
    let (terminal_size, mut pos) = read_uleb11(trie, offset)?;
    let terminal_size = terminal_size as usize;
    let terminal_end = pos
        .checked_add(terminal_size)
        .filter(|end| *end <= trie.len())
        .ok_or_else(|| {
            meta_err(format!(
                "terminal at node {offset} runs past the trie end"
            ))
        })?;
    let terminal = if terminal_size == 0 {
        None
    } else {
        Some(decode_terminal11(&trie[pos..terminal_end], offset)?)
    };
    pos = terminal_end;
    let child_count = *trie
        .get(pos)
        .ok_or_else(|| meta_err(format!("node {offset} has no child-count byte")))?;
    pos += 1;
    let mut children = Vec::with_capacity(child_count as usize);
    for _ in 0..child_count {
        let label_start = pos;
        while pos < trie.len() && trie[pos] != 0 {
            pos += 1;
        }
        if pos >= trie.len() {
            return Err(meta_err(format!(
                "edge label at node {offset} is not NUL-terminated"
            )));
        }
        let label = trie[label_start..pos].to_vec();
        if label.is_empty() {
            return Err(meta_err(format!("node {offset} has an empty edge label")));
        }
        pos += 1;
        let (child_offset, next) = read_uleb11(trie, pos)?;
        pos = next;
        children.push((label, child_offset as usize));
    }
    Ok(NodeHead11 { terminal, children })
}

/// Look `symbol` up in a dyld export trie. Returns the
/// terminal when the symbol is exported, `None` when it
/// is not, and an error when the trie bytes are
/// malformed (offsets out of bounds, unterminated
/// labels, undecodable terminals, cycles).
pub fn lookup_trie11(
    trie: &[u8],
    symbol: &str,
) -> Result<Option<TrieTerminal11>, LoaderError> {
    if trie.is_empty() {
        return Err(meta_err("export trie is empty".into()));
    }
    let wanted = symbol.as_bytes();
    let mut offset = 0usize;
    let mut consumed = 0usize;
    let mut visited: Vec<usize> = Vec::new();
    loop {
        if visited.contains(&offset) {
            return Err(meta_err(format!(
                "export trie cycles back to node {offset}"
            )));
        }
        visited.push(offset);
        let node = parse_node11(trie, offset)?;
        if consumed == wanted.len() {
            return Ok(node.terminal);
        }
        let rest = &wanted[consumed..];
        let mut descended = false;
        for (label, child_offset) in &node.children {
            if rest.starts_with(label) {
                consumed += label.len();
                offset = *child_offset;
                descended = true;
                break;
            }
        }
        if !descended {
            return Ok(None);
        }
    }
}

/// Enumerate every export in the trie, in name order.
pub fn enumerate_trie11(
    trie: &[u8],
) -> Result<Vec<(String, TrieTerminal11)>, LoaderError> {
    if trie.is_empty() {
        return Err(meta_err("export trie is empty".into()));
    }
    fn walk11(
        trie: &[u8],
        offset: usize,
        prefix: &mut Vec<u8>,
        visited: &mut Vec<usize>,
        out: &mut Vec<(String, TrieTerminal11)>,
    ) -> Result<(), LoaderError> {
        if visited.contains(&offset) {
            return Err(meta_err(format!(
                "export trie cycles back to node {offset}"
            )));
        }
        visited.push(offset);
        let node = parse_node11(trie, offset)?;
        if let Some(terminal) = node.terminal {
            let name = std::str::from_utf8(prefix)
                .map_err(|_| meta_err("export name in trie is not UTF-8".into()))?
                .to_string();
            out.push((name, terminal));
        }
        for (label, child_offset) in &node.children {
            let saved = prefix.len();
            prefix.extend_from_slice(label);
            walk11(trie, *child_offset, prefix, visited, out)?;
            prefix.truncate(saved);
        }
        visited.pop();
        Ok(())
    }
    let mut out = Vec::new();
    walk11(trie, 0, &mut Vec::new(), &mut Vec::new(), &mut out)?;
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// Shape statistics for a trie.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrieStats11 {
    pub nodes: usize,
    pub edges: usize,
    pub terminals: usize,
    /// Longest compressed edge label, in bytes.
    pub max_edge_len: usize,
    /// Total edge-label bytes across the trie.
    pub label_bytes: usize,
    /// Bytes the trie occupies.
    pub trie_bytes: usize,
}

/// Count nodes, edges, and terminals, and measure how
/// much edge compression is present.
pub fn trie_stats11(trie: &[u8]) -> Result<TrieStats11, LoaderError> {
    if trie.is_empty() {
        return Err(meta_err("export trie is empty".into()));
    }
    fn walk11(
        trie: &[u8],
        offset: usize,
        visited: &mut Vec<usize>,
        stats: &mut TrieStats11,
    ) -> Result<(), LoaderError> {
        if visited.contains(&offset) {
            return Err(meta_err(format!(
                "export trie cycles back to node {offset}"
            )));
        }
        visited.push(offset);
        let node = parse_node11(trie, offset)?;
        stats.nodes += 1;
        if node.terminal.is_some() {
            stats.terminals += 1;
        }
        for (label, child_offset) in &node.children {
            stats.edges += 1;
            stats.label_bytes += label.len();
            stats.max_edge_len = stats.max_edge_len.max(label.len());
            walk11(trie, *child_offset, visited, stats)?;
        }
        visited.pop();
        Ok(())
    }
    let mut stats = TrieStats11 {
        nodes: 0,
        edges: 0,
        terminals: 0,
        max_edge_len: 0,
        label_bytes: 0,
        trie_bytes: trie.len(),
    };
    walk11(trie, 0, &mut Vec::new(), &mut stats)?;
    Ok(stats)
}

// ---------------------------------------------------------------------
// Trie-only image resolution
// ---------------------------------------------------------------------

/// Where the export trie bytes came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrieSource11 {
    /// `LC_DYLD_EXPORTS_TRIE`.
    ExportsTrieCommand,
    /// The export range inside `LC_DYLD_INFO(_ONLY)`.
    DyldInfoExportRange,
}

/// The result of resolving symbols against an image's
/// export trie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrieResolution11 {
    /// `None` when the image carries no export trie at
    /// all (every symbol is then missing).
    pub source: Option<TrieSource11>,
    pub resolved: Vec<(String, TrieTerminal11)>,
    pub missing: Vec<String>,
}

fn read_u32_le11(data: &[u8], offset: usize) -> Result<u32, LoaderError> {
    let bytes = data
        .get(offset..offset + 4)
        .ok_or_else(|| meta_err(format!("Mach-O field at {offset} is truncated")))?;
    Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
}

/// Find the export-trie region in a 64-bit Mach-O image.
/// `LC_DYLD_EXPORTS_TRIE` wins over the dyld-info export
/// range when both carry bytes, matching dyld.
pub fn image_trie_region11(
    data: &[u8],
) -> Result<Option<(TrieSource11, usize, usize)>, LoaderError> {
    if data.len() < 32 {
        return Err(meta_err("Mach-O header is truncated".into()));
    }
    let ncmds = read_u32_le11(data, 16)? as usize;
    let mut trie_region: Option<(usize, usize)> = None;
    let mut info_region: Option<(usize, usize)> = None;
    let mut pos = 32usize;
    for _ in 0..ncmds {
        let cmd = read_u32_le11(data, pos)?;
        let cmdsize = read_u32_le11(data, pos + 4)? as usize;
        if cmdsize < 8 {
            return Err(meta_err(format!(
                "load command at {pos} has cmdsize {cmdsize}"
            )));
        }
        match cmd {
            LC_DYLD_EXPORTS_TRIE11 => {
                if cmdsize < 16 {
                    return Err(meta_err(
                        "LC_DYLD_EXPORTS_TRIE is too short to hold its region".into(),
                    ));
                }
                let off = read_u32_le11(data, pos + 8)? as usize;
                let size = read_u32_le11(data, pos + 12)? as usize;
                if size > 0 {
                    trie_region = Some((off, size));
                }
            }
            LC_DYLD_INFO11 | LC_DYLD_INFO_ONLY11 => {
                if cmdsize < 48 {
                    return Err(meta_err(
                        "LC_DYLD_INFO is too short to hold its export range".into(),
                    ));
                }
                let off = read_u32_le11(data, pos + 40)? as usize;
                let size = read_u32_le11(data, pos + 44)? as usize;
                if size > 0 {
                    info_region = Some((off, size));
                }
            }
            _ => {}
        }
        pos += cmdsize;
    }
    let (source, region) = match (trie_region, info_region) {
        (Some(region), _) => (TrieSource11::ExportsTrieCommand, region),
        (None, Some(region)) => (TrieSource11::DyldInfoExportRange, region),
        (None, None) => return Ok(None),
    };
    let (off, size) = region;
    if off.checked_add(size).map_or(true, |end| end > data.len()) {
        return Err(meta_err(format!(
            "export trie region {off}+{size} runs past the {}-byte image",
            data.len()
        )));
    }
    Ok(Some((source, off, size)))
}

/// Resolve `symbols` against the export trie of the
/// Mach-O image in `data`. An image with only
/// `LC_DYLD_EXPORTS_TRIE` (no `LC_DYLD_INFO`) resolves
/// normally; an image with no trie reports every symbol
/// missing with `source: None`.
pub fn resolve_trie_only11(
    data: &[u8],
    symbols: &[&str],
) -> Result<TrieResolution11, LoaderError> {
    let Some((source, off, size)) = image_trie_region11(data)? else {
        return Ok(TrieResolution11 {
            source: None,
            resolved: Vec::new(),
            missing: symbols.iter().map(|s| s.to_string()).collect(),
        });
    };
    let trie = &data[off..off + size];
    let mut resolved = Vec::new();
    let mut missing = Vec::new();
    for symbol in symbols {
        match lookup_trie11(trie, symbol)? {
            Some(terminal) => resolved.push((symbol.to_string(), terminal)),
            None => missing.push(symbol.to_string()),
        }
    }
    Ok(TrieResolution11 {
        source: Some(source),
        resolved,
        missing,
    })
}

// ---------------------------------------------------------------------
// Superblob slot audit
// ---------------------------------------------------------------------

/// What a superblob slot holds, by slot type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotKind11 {
    CodeDirectory,
    AlternateCodeDirectory,
    InfoPlist,
    Requirements,
    ResourceDir,
    Application,
    Entitlements,
    DerEntitlements,
    CmsSignature,
    Unknown,
}

fn slot_kind11(slot_type: u32) -> SlotKind11 {
    match slot_type {
        CSSLOT_CODEDIRECTORY => SlotKind11::CodeDirectory,
        CSSLOT_INFOSLOT => SlotKind11::InfoPlist,
        CSSLOT_REQUIREMENTS => SlotKind11::Requirements,
        CSSLOT_RESOURCEDIR => SlotKind11::ResourceDir,
        CSSLOT_APPLICATION => SlotKind11::Application,
        CSSLOT_ENTITLEMENTS => SlotKind11::Entitlements,
        CSSLOT_DER_ENTITLEMENTS => SlotKind11::DerEntitlements,
        CSSLOT_SIGNATURESLOT => SlotKind11::CmsSignature,
        t if (CSSLOT_ALTERNATE_CODEDIRECTORIES..CSSLOT_SIGNATURESLOT).contains(&t) => {
            SlotKind11::AlternateCodeDirectory
        }
        _ => SlotKind11::Unknown,
    }
}

/// One slot in the audit inventory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotSummary11 {
    pub slot_type: u32,
    pub kind: SlotKind11,
    /// The blob's own magic, read from the blob.
    pub magic: u32,
    pub length: u32,
}

/// The CodeDirectory facts the audit reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CdSummary11 {
    pub slot_type: u32,
    pub ident: String,
    pub hash_type: u8,
    pub hash_size: u8,
    pub page_size: u32,
    pub n_code_slots: u32,
    pub adhoc: bool,
    pub hardened_runtime: bool,
    pub library_validation: bool,
    pub team_id: Option<String>,
}

impl CdSummary11 {
    fn from_cd11(slot_type: u32, cd: &CodeDirectory5) -> Self {
        Self {
            slot_type,
            ident: cd.ident.clone(),
            hash_type: cd.hash_type,
            hash_size: cd.hash_size,
            page_size: cd.page_size,
            n_code_slots: cd.n_code_slots,
            adhoc: cd.is_adhoc(),
            hardened_runtime: cd.flags & CS_RUNTIME11 != 0,
            library_validation: cd.flags & CS_REQUIRE_LV11 != 0,
            team_id: cd.team_id.clone(),
        }
    }
}

/// One cross-slot problem found by the audit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SuperblobIssue11 {
    /// The same slot type appears twice in the index.
    DuplicateSlot { slot_type: u32 },
    /// Alternate CodeDirectories exist but no primary.
    AlternateWithoutPrimary,
    /// An alternate reuses the primary's hash type, so
    /// it adds no algorithm agility.
    AlternateSameHashType { slot_type: u32, hash_type: u8 },
    /// A non-adhoc signature with no CMS signature slot.
    MissingCmsSignature,
    /// The entitlements slot's blob magic is not the
    /// entitlements magic.
    EntitlementsMagicMismatch { slot_type: u32, magic: u32 },
    /// The requirements slot's blob magic is not the
    /// requirements magic.
    RequirementsMagicMismatch { magic: u32 },
    /// A CodeDirectory slot whose blob does not parse.
    CodeDirectoryUnparsable { slot_type: u32 },
    /// A slot type the audit does not recognize.
    UnknownSlot { slot_type: u32 },
}

/// The full slot audit of one signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuperblobAudit11 {
    pub slots: Vec<SlotSummary11>,
    pub primary: Option<CdSummary11>,
    pub alternates: Vec<CdSummary11>,
    pub has_cms_signature: bool,
    /// True when the primary CodeDirectory is adhoc
    /// (no CMS signature is expected then).
    pub adhoc: bool,
    pub issues: Vec<SuperblobIssue11>,
}

impl SuperblobAudit11 {
    /// True when the audit found nothing to flag.
    pub fn is_clean11(&self) -> bool {
        self.issues.is_empty()
    }
}

fn audit_superblob_parsed11(region: &[u8], parsed: &SuperBlob5) -> SuperblobAudit11 {
    let mut issues = Vec::new();
    let mut slots = Vec::with_capacity(parsed.index.len());
    let mut seen: Vec<u32> = Vec::new();
    for entry in &parsed.index {
        if seen.contains(&entry.slot_type) {
            issues.push(SuperblobIssue11::DuplicateSlot {
                slot_type: entry.slot_type,
            });
        }
        seen.push(entry.slot_type);
        let kind = slot_kind11(entry.slot_type);
        if kind == SlotKind11::Unknown {
            issues.push(SuperblobIssue11::UnknownSlot {
                slot_type: entry.slot_type,
            });
        }
        slots.push(SlotSummary11 {
            slot_type: entry.slot_type,
            kind,
            magic: entry.magic,
            length: entry.length,
        });
        match kind {
            SlotKind11::Entitlements if entry.magic != CSMAGIC_EMBEDDED_ENTITLEMENTS => {
                issues.push(SuperblobIssue11::EntitlementsMagicMismatch {
                    slot_type: entry.slot_type,
                    magic: entry.magic,
                });
            }
            SlotKind11::DerEntitlements if entry.magic != CSMAGIC_EMBEDDED_DER_ENTITLEMENTS => {
                issues.push(SuperblobIssue11::EntitlementsMagicMismatch {
                    slot_type: entry.slot_type,
                    magic: entry.magic,
                });
            }
            SlotKind11::Requirements if entry.magic != CSMAGIC_REQUIREMENTS => {
                issues.push(SuperblobIssue11::RequirementsMagicMismatch {
                    magic: entry.magic,
                });
            }
            _ => {}
        }
    }

    let mut primary: Option<CdSummary11> = None;
    let mut alternates: Vec<CdSummary11> = Vec::new();
    for entry in parsed.code_directories() {
        let summary = parsed
            .blob(region, entry.slot_type)
            .and_then(|blob| parse_code_directory5(blob).ok())
            .map(|cd| CdSummary11::from_cd11(entry.slot_type, &cd));
        match summary {
            Some(summary) => {
                if entry.slot_type == CSSLOT_CODEDIRECTORY {
                    primary = Some(summary);
                } else {
                    alternates.push(summary);
                }
            }
            None => issues.push(SuperblobIssue11::CodeDirectoryUnparsable {
                slot_type: entry.slot_type,
            }),
        }
    }
    if primary.is_none() && !alternates.is_empty() {
        issues.push(SuperblobIssue11::AlternateWithoutPrimary);
    }
    if let Some(primary) = &primary {
        for alternate in &alternates {
            if alternate.hash_type == primary.hash_type {
                issues.push(SuperblobIssue11::AlternateSameHashType {
                    slot_type: alternate.slot_type,
                    hash_type: alternate.hash_type,
                });
            }
        }
    }
    let has_cms_signature = slots.iter().any(|s| s.kind == SlotKind11::CmsSignature);
    let adhoc = primary.as_ref().map_or(false, |p| p.adhoc);
    if !has_cms_signature && !adhoc && primary.is_some() {
        issues.push(SuperblobIssue11::MissingCmsSignature);
    }
    SuperblobAudit11 {
        slots,
        primary,
        alternates,
        has_cms_signature,
        adhoc,
        issues,
    }
}

/// Audit the code-signature superblob of the Mach-O
/// image in `data`. Returns `None` when the image has
/// no `LC_CODE_SIGNATURE`.
pub fn audit_superblob11(data: &[u8]) -> Result<Option<SuperblobAudit11>, LoaderError> {
    if data.len() < 32 {
        return Err(meta_err("Mach-O header is truncated".into()));
    }
    let ncmds = read_u32_le11(data, 16)? as usize;
    let mut pos = 32usize;
    let mut signature: Option<CodeSignature> = None;
    for _ in 0..ncmds {
        let cmd = read_u32_le11(data, pos)?;
        let cmdsize = read_u32_le11(data, pos + 4)? as usize;
        if cmdsize < 8 {
            return Err(meta_err(format!(
                "load command at {pos} has cmdsize {cmdsize}"
            )));
        }
        if cmd == LC_CODE_SIGNATURE11 {
            if cmdsize < 16 {
                return Err(meta_err(
                    "LC_CODE_SIGNATURE is too short to hold its region".into(),
                ));
            }
            signature = Some(CodeSignature {
                dataoff: read_u32_le11(data, pos + 8)?,
                datasize: read_u32_le11(data, pos + 12)?,
            });
            break;
        }
        pos += cmdsize;
    }
    let Some(sig) = signature else {
        return Ok(None);
    };
    let parsed = parse_superblob5(data, sig)?;
    let region = data
        .get(sig.dataoff as usize..(sig.dataoff + sig.datasize) as usize)
        .ok_or_else(|| meta_err("code signature region is past the image end".into()))?;
    Ok(Some(audit_superblob_parsed11(region, &parsed)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::round5::CS_ADHOC;

    fn image_with_commands11(commands: &[(u32, Vec<u8>)], tail: &[u8]) -> Vec<u8> {
        let sizeofcmds: usize = commands.iter().map(|(_, body)| 8 + body.len()).sum();
        let mut out = Vec::new();
        let put = |out: &mut Vec<u8>, v: u32| out.extend_from_slice(&v.to_le_bytes());
        put(&mut out, 0xfeed_facf); // MH_MAGIC_64
        put(&mut out, 0x0100_000c); // CPU_TYPE_ARM64
        put(&mut out, 0);
        put(&mut out, 6); // MH_DYLIB
        put(&mut out, commands.len() as u32);
        put(&mut out, sizeofcmds as u32);
        put(&mut out, 0);
        put(&mut out, 0);
        for (cmd, body) in commands {
            put(&mut out, *cmd);
            put(&mut out, (8 + body.len()) as u32);
            out.extend_from_slice(body);
        }
        out.extend_from_slice(tail);
        out
    }

    fn linkedit_body11(off: u32, size: u32) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&off.to_le_bytes());
        body.extend_from_slice(&size.to_le_bytes());
        body
    }

    #[test]
    fn trie_round_trip_regular_and_weak() {
        let trie = build_exports_trie11(&[
            TrieExport11::new11("_alpha", 0x100),
            TrieExport11::new11("_beta", 0x200).weak11(),
            TrieExport11::new11("_gamma", 0x300),
        ])
        .unwrap();
        let alpha = lookup_trie11(&trie, "_alpha").unwrap().unwrap();
        assert_eq!(alpha.target, TrieExportTarget11::Address(0x100));
        assert!(!alpha.weak);
        assert_eq!(alpha.kind, TrieExportKind11::Regular);
        let beta = lookup_trie11(&trie, "_beta").unwrap().unwrap();
        assert_eq!(beta.target, TrieExportTarget11::Address(0x200));
        assert!(beta.weak);
        assert_eq!(beta.flags & EXPORT_WEAK_DEFINITION11, EXPORT_WEAK_DEFINITION11);
        assert!(lookup_trie11(&trie, "_delta").unwrap().is_none());
    }

    #[test]
    fn trie_edge_compression_shared_prefixes() {
        let exports: Vec<TrieExport11> = [
            "_foo", "_foobar", "_foobaz", "_foobarbaz", "_qux", "_quux",
        ]
        .iter()
        .enumerate()
        .map(|(i, name)| TrieExport11::new11(name, 0x1000 + i as u64 * 0x10))
        .collect();
        let trie = build_exports_trie11(&exports).unwrap();
        let stats = trie_stats11(&trie).unwrap();
        assert_eq!(stats.terminals, 6);
        // Edges: "_", "foo", "qu", "ba", "r", "z",
        // "baz" (under r), "ux", "x" — far fewer than one
        // node per character of every name.
        assert_eq!(stats.edges, 9);
        assert_eq!(stats.max_edge_len, 3);
        // Every name still resolves to its own address.
        for (i, export) in exports.iter().enumerate() {
            let found = lookup_trie11(&trie, &export.name).unwrap().unwrap();
            assert_eq!(
                found.target,
                TrieExportTarget11::Address(0x1000 + i as u64 * 0x10),
                "{}",
                export.name
            );
        }
        // A shared prefix that is itself exported resolves;
        // a non-exported prefix does not.
        assert!(lookup_trie11(&trie, "_foo").unwrap().is_some());
        assert!(lookup_trie11(&trie, "_fo").unwrap().is_none());
        assert!(lookup_trie11(&trie, "_qu").unwrap().is_none());
    }

    #[test]
    fn trie_reexport_and_stub_resolver_round_trip() {
        let trie = build_exports_trie11(&[
            TrieExport11::reexport11("_malloc", 2, ""),
            TrieExport11::reexport11("_free", 2, "_free_impl"),
            TrieExport11::stub_and_resolver11("_memcpy", 0x500, 0x600),
        ])
        .unwrap();
        let malloc = lookup_trie11(&trie, "_malloc").unwrap().unwrap();
        assert_eq!(
            malloc.target,
            TrieExportTarget11::Reexport {
                ordinal: 2,
                imported_name: String::new()
            }
        );
        assert_eq!(malloc.lookup_name11("_malloc"), "_malloc");
        let free = lookup_trie11(&trie, "_free").unwrap().unwrap();
        assert_eq!(free.lookup_name11("_free"), "_free_impl");
        let memcpy = lookup_trie11(&trie, "_memcpy").unwrap().unwrap();
        assert_eq!(
            memcpy.target,
            TrieExportTarget11::StubAndResolver {
                stub: 0x500,
                resolver: 0x600
            }
        );
        assert_eq!(
            memcpy.flags & EXPORT_STUB_AND_RESOLVER11,
            EXPORT_STUB_AND_RESOLVER11
        );
    }

    #[test]
    fn trie_thread_local_and_absolute_kinds() {
        let trie = build_exports_trie11(&[
            TrieExport11::new11("_tls_var", 0x40).kind11(TrieExportKind11::ThreadLocal),
            TrieExport11::new11("_abs_sym", 0xdead).kind11(TrieExportKind11::Absolute),
        ])
        .unwrap();
        let tls = lookup_trie11(&trie, "_tls_var").unwrap().unwrap();
        assert_eq!(tls.kind, TrieExportKind11::ThreadLocal);
        assert_eq!(tls.target, TrieExportTarget11::Address(0x40));
        let abs = lookup_trie11(&trie, "_abs_sym").unwrap().unwrap();
        assert_eq!(abs.kind, TrieExportKind11::Absolute);
        assert_eq!(abs.target, TrieExportTarget11::Address(0xdead));
    }

    #[test]
    fn trie_enumerate_returns_every_export_sorted() {
        let trie = build_exports_trie11(&[
            TrieExport11::new11("_zeta", 3),
            TrieExport11::new11("_alpha", 1),
            TrieExport11::new11("_mid", 2),
        ])
        .unwrap();
        let all = enumerate_trie11(&trie).unwrap();
        let names: Vec<&str> = all.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["_alpha", "_mid", "_zeta"]);
        assert_eq!(all[0].1.target, TrieExportTarget11::Address(1));
        assert_eq!(all[2].1.target, TrieExportTarget11::Address(3));
    }

    #[test]
    fn trie_build_refuses_duplicates_empty_and_nul() {
        assert!(build_exports_trie11(&[
            TrieExport11::new11("_dup", 1),
            TrieExport11::new11("_dup", 2),
        ])
        .is_err());
        assert!(build_exports_trie11(&[TrieExport11::new11("", 1)]).is_err());
        assert!(build_exports_trie11(&[TrieExport11::new11("_bad\0name", 1)]).is_err());
        assert!(
            build_exports_trie11(&[TrieExport11::reexport11("_x", 1, "bad\0name")]).is_err()
        );
        // The empty set is legal: one node, no exports.
        let empty = build_exports_trie11(&[]).unwrap();
        assert!(lookup_trie11(&empty, "_anything").unwrap().is_none());
        assert_eq!(trie_stats11(&empty).unwrap().terminals, 0);
    }

    #[test]
    fn trie_malformed_bytes_error() {
        // Node claiming a 40-byte terminal in a 3-byte trie.
        assert!(lookup_trie11(&[40, 1, 2], "_x").is_err());
        // Child offset past the end.
        let mut trie = build_exports_trie11(&[TrieExport11::new11("_a", 1)]).unwrap();
        let last = trie.len() - 1;
        trie[last] = 0x7f; // child offset ULEB now points far away
        assert!(lookup_trie11(&trie, "_a").is_err());
        // Empty trie bytes are an error, not a miss.
        assert!(lookup_trie11(&[], "_a").is_err());
    }

    #[test]
    fn trie_only_image_resolves_without_dyld_info() {
        let trie = build_exports_trie11(&[
            TrieExport11::new11("_only_here", 0x42),
            TrieExport11::new11("_also_here", 0x43),
        ])
        .unwrap();
        let header_len = 32 + 16;
        let image = image_with_commands11(
            &[(
                LC_DYLD_EXPORTS_TRIE11,
                linkedit_body11(header_len, trie.len() as u32),
            )],
            &trie,
        );
        let resolution =
            resolve_trie_only11(&image, &["_only_here", "_missing", "_also_here"]).unwrap();
        assert_eq!(resolution.source, Some(TrieSource11::ExportsTrieCommand));
        assert_eq!(resolution.resolved.len(), 2);
        assert_eq!(resolution.missing, ["_missing"]);
        assert_eq!(
            resolution.resolved[0].1.target,
            TrieExportTarget11::Address(0x42)
        );
    }

    #[test]
    fn dyld_info_export_range_is_the_fallback() {
        let trie = build_exports_trie11(&[TrieExport11::new11("_legacy", 0x77)]).unwrap();
        let header_len = 32 + 48;
        // export_off/export_size sit at command offsets
        // 40/44, i.e. body offsets 32/36.
        let mut body = vec![0u8; 32];
        body.extend_from_slice(&linkedit_body11(header_len, trie.len() as u32));
        let image = image_with_commands11(&[(LC_DYLD_INFO_ONLY11, body)], &trie);
        let resolution = resolve_trie_only11(&image, &["_legacy"]).unwrap();
        assert_eq!(resolution.source, Some(TrieSource11::DyldInfoExportRange));
        assert_eq!(resolution.resolved.len(), 1);
    }

    #[test]
    fn image_without_trie_reports_all_missing() {
        let image = image_with_commands11(&[], &[]);
        let resolution = resolve_trie_only11(&image, &["_a", "_b"]).unwrap();
        assert_eq!(resolution.source, None);
        assert_eq!(resolution.missing, ["_a", "_b"]);
        assert!(resolution.resolved.is_empty());
    }

    // -- superblob fixtures -------------------------------------------

    fn be32b11(v: u32) -> [u8; 4] {
        v.to_be_bytes()
    }

    fn build_cd11(flags: u32, hash_type: u8, hash_size: u8) -> Vec<u8> {
        let ident = "com.example.app";
        let n_special = 5u32;
        let n_code = 1u32;
        let header_len = 88usize;
        let ident_off = header_len;
        let team_off = ident_off + ident.len() + 1;
        let hash_off = team_off + 5 + n_special as usize * hash_size as usize;
        let total = hash_off + n_code as usize * hash_size as usize;
        let mut blob = vec![0u8; total];
        let put = |blob: &mut Vec<u8>, off: usize, v: u32| {
            blob[off..off + 4].copy_from_slice(&be32b11(v));
        };
        put(&mut blob, 0, crate::round5::CSMAGIC_CODEDIRECTORY);
        put(&mut blob, 4, total as u32);
        put(&mut blob, 8, 0x20400);
        put(&mut blob, 12, flags);
        put(&mut blob, 16, hash_off as u32);
        put(&mut blob, 20, ident_off as u32);
        put(&mut blob, 24, n_special);
        put(&mut blob, 28, n_code);
        put(&mut blob, 32, 4096);
        blob[36] = hash_size;
        blob[37] = hash_type;
        blob[39] = 12; // 4096-byte pages
        put(&mut blob, 48, team_off as u32);
        blob[ident_off..ident_off + ident.len()].copy_from_slice(ident.as_bytes());
        blob[team_off..team_off + 4].copy_from_slice(b"TEAM");
        blob
    }

    fn blob11(magic: u32, payload: &[u8]) -> Vec<u8> {
        let mut blob = Vec::new();
        blob.extend_from_slice(&be32b11(magic));
        blob.extend_from_slice(&be32b11((8 + payload.len()) as u32));
        blob.extend_from_slice(payload);
        blob
    }

    fn build_superblob11(entries: &[(u32, Vec<u8>)]) -> Vec<u8> {
        let index_len = 12 + entries.len() * 8;
        let mut offsets = Vec::new();
        let mut cursor = index_len;
        for (_, blob) in entries {
            offsets.push(cursor);
            cursor += blob.len();
        }
        let mut out = vec![0u8; cursor];
        out[0..4].copy_from_slice(&be32b11(crate::round5::CSMAGIC_EMBEDDED_SIGNATURE));
        out[4..8].copy_from_slice(&be32b11(cursor as u32));
        out[8..12].copy_from_slice(&be32b11(entries.len() as u32));
        for (i, ((slot, blob), off)) in entries.iter().zip(&offsets).enumerate() {
            out[12 + i * 8..16 + i * 8].copy_from_slice(&be32b11(*slot));
            out[16 + i * 8..20 + i * 8].copy_from_slice(&be32b11(*off as u32));
            out[*off..*off + blob.len()].copy_from_slice(blob);
        }
        out
    }

    fn signed_image11(superblob: &[u8]) -> Vec<u8> {
        let header_len = 32 + 16;
        image_with_commands11(
            &[(
                LC_CODE_SIGNATURE11,
                linkedit_body11(header_len, superblob.len() as u32),
            )],
            superblob,
        )
    }

    #[test]
    fn superblob_audit_clean_adhoc() {
        let superblob = build_superblob11(&[
            (
                CSSLOT_CODEDIRECTORY,
                build_cd11(CS_ADHOC | CS_RUNTIME11, 2, 32),
            ),
            (
                CSSLOT_ENTITLEMENTS,
                blob11(CSMAGIC_EMBEDDED_ENTITLEMENTS, b"<plist/>"),
            ),
            (
                CSSLOT_ALTERNATE_CODEDIRECTORIES,
                build_cd11(CS_ADHOC | CS_RUNTIME11, 4, 48),
            ),
        ]);
        let audit = audit_superblob11(&signed_image11(&superblob))
            .unwrap()
            .unwrap();
        assert!(audit.is_clean11(), "{:?}", audit.issues);
        assert!(audit.adhoc);
        assert!(!audit.has_cms_signature);
        let primary = audit.primary.unwrap();
        assert_eq!(primary.ident, "com.example.app");
        assert_eq!(primary.hash_type, 2);
        assert!(primary.hardened_runtime);
        assert_eq!(primary.team_id.as_deref(), Some("TEAM"));
        assert_eq!(audit.alternates.len(), 1);
        assert_eq!(audit.alternates[0].hash_type, 4);
        assert_eq!(audit.slots.len(), 3);
    }

    #[test]
    fn superblob_audit_flags_missing_cms_and_same_hash_alternate() {
        let superblob = build_superblob11(&[
            (CSSLOT_CODEDIRECTORY, build_cd11(CS_RUNTIME11, 2, 32)),
            (
                CSSLOT_ALTERNATE_CODEDIRECTORIES,
                build_cd11(CS_RUNTIME11, 2, 32),
            ),
        ]);
        let audit = audit_superblob11(&signed_image11(&superblob))
            .unwrap()
            .unwrap();
        assert!(audit
            .issues
            .contains(&SuperblobIssue11::MissingCmsSignature));
        assert!(audit.issues.contains(&SuperblobIssue11::AlternateSameHashType {
            slot_type: CSSLOT_ALTERNATE_CODEDIRECTORIES,
            hash_type: 2,
        }));
        // Adding a CMS signature slot clears the CMS issue.
        let signed = build_superblob11(&[
            (CSSLOT_CODEDIRECTORY, build_cd11(CS_RUNTIME11, 2, 32)),
            (CSSLOT_SIGNATURESLOT, blob11(0xfade_0b01, b"cms-bytes")),
        ]);
        let audit = audit_superblob11(&signed_image11(&signed))
            .unwrap()
            .unwrap();
        assert!(audit.has_cms_signature);
        assert!(audit.is_clean11(), "{:?}", audit.issues);
    }

    #[test]
    fn superblob_audit_flags_duplicates_and_magic_mismatch() {
        let superblob = build_superblob11(&[
            (CSSLOT_CODEDIRECTORY, build_cd11(CS_ADHOC, 2, 32)),
            (
                CSSLOT_ENTITLEMENTS,
                blob11(0xdead_beef, b"not-entitlements"),
            ),
            (
                CSSLOT_ENTITLEMENTS,
                blob11(CSMAGIC_EMBEDDED_ENTITLEMENTS, b"<plist/>"),
            ),
            (CSSLOT_REQUIREMENTS, blob11(0x1234_5678, b"reqs")),
            (99, blob11(0xfade_0000, b"mystery")),
        ]);
        let audit = audit_superblob11(&signed_image11(&superblob))
            .unwrap()
            .unwrap();
        assert!(audit.issues.contains(&SuperblobIssue11::DuplicateSlot {
            slot_type: CSSLOT_ENTITLEMENTS,
        }));
        assert!(audit
            .issues
            .contains(&SuperblobIssue11::EntitlementsMagicMismatch {
                slot_type: CSSLOT_ENTITLEMENTS,
                magic: 0xdead_beef,
            }));
        assert!(audit
            .issues
            .contains(&SuperblobIssue11::RequirementsMagicMismatch {
                magic: 0x1234_5678,
            }));
        assert!(audit
            .issues
            .contains(&SuperblobIssue11::UnknownSlot { slot_type: 99 }));
    }

    #[test]
    fn superblob_audit_none_without_signature() {
        let image = image_with_commands11(&[], &[]);
        assert!(audit_superblob11(&image).unwrap().is_none());
    }
}
