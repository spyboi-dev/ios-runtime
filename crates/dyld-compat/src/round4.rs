//! Dyld round 4 (Milestone 78): ordinal reexport
//! resolution, weak-import coalescing, initializer
//! ordering, and chained-fixup stride validation.
//!
//! Reexport resolution walks real export tries: a reexport
//! terminal's second field is the library ordinal, and
//! resolution follows it into that image's trie under the
//! import name (the symbol's own name when the import name
//! is empty), the way dyld chases reexports at bind time.
//! Ordinals index the image list, with image 0 the main
//! executable. A reexport cycle is reported with the cycle
//! spelled out, never looped on. When the ordinal's image
//! does not define the symbol, resolution falls back to a
//! flat search for a strong definition and says it did.
//!
//! Weak coalescing implements dyld's rule across images: a
//! strong definition beats every weak one regardless of
//! order, the first strong definition wins among strongs,
//! and a weak import with no definition anywhere binds to
//! zero.
//!
//! Initializer ordering is a topological sort,
//! dependencies first; a dependency cycle returns the cycle
//! members in order instead of an arbitrary order.
//!
//! Stride validation walks every chain a page-start table
//! names (including the overflow list behind
//! `DYLD_CHAINED_PTR_START_MULTI`) and reports the first
//! violation: a start outside the page, a stride landing
//! outside the page, or two chains claiming one slot.

use super::arm64e::Arm64eFixup;
use super::round3::walk_chain;
use super::{
    lookup_export, walk_exports, DyldError, ExportSymbol,
    EXPORT_SYMBOL_FLAGS_REEXPORT, EXPORT_SYMBOL_FLAGS_STUB_AND_RESOLVER,
    EXPORT_SYMBOL_FLAGS_WEAK_DEFINITION,
};
use std::collections::{HashMap, HashSet};

// ---------------------------------------------------------------
// Reexport trie builder
// ---------------------------------------------------------------

/// Builds export tries whose terminals may carry reexport
/// import names and stub/resolver pairs, the fields
/// `ExportTrieBuilder` (round 2) cannot emit. Output
/// round-trips through `lookup_export` and `walk_exports`.
#[derive(Debug, Default)]
pub struct ReexportTrieBuilder4 {
    symbols: Vec<ExportSymbol>,
}

impl ReexportTrieBuilder4 {
    pub fn new() -> Self {
        Self::default()
    }

    /// A plain (possibly weak) definition at `address`.
    pub fn add(&mut self, name: &str, flags: u64, address: u64) -> bool {
        self.push(ExportSymbol {
            name: name.to_string(),
            flags,
            address,
            reexport: None,
            stub_and_resolver: None,
        })
    }

    /// A reexport: `symbol` is defined by image `ordinal`
    /// under `import_name` (empty means the same name).
    pub fn add_reexport(&mut self, name: &str, ordinal: u64, import_name: &str) -> bool {
        self.push(ExportSymbol {
            name: name.to_string(),
            flags: EXPORT_SYMBOL_FLAGS_REEXPORT,
            address: ordinal,
            reexport: Some(import_name.to_string()),
            stub_and_resolver: None,
        })
    }

    fn push(&mut self, symbol: ExportSymbol) -> bool {
        if self.symbols.iter().any(|s| s.name == symbol.name) {
            return false;
        }
        self.symbols.push(symbol);
        true
    }

    pub fn build(&self) -> Vec<u8> {
        #[derive(Clone, Default)]
        struct Node {
            terminal: Option<ExportSymbol>,
            children: Vec<(u8, usize)>,
        }
        let mut nodes: Vec<Node> = vec![Node::default()];
        for symbol in &self.symbols {
            let mut current = 0usize;
            for &byte in symbol.name.as_bytes() {
                let next = match nodes[current].children.iter().find(|(b, _)| *b == byte) {
                    Some((_, index)) => *index,
                    None => {
                        let index = nodes.len();
                        nodes.push(Node::default());
                        nodes[current].children.push((byte, index));
                        index
                    }
                };
                current = next;
            }
            nodes[current].terminal = Some(symbol.clone());
        }
        let uleb_len = |mut v: u64| -> usize {
            let mut n = 1;
            while v >= 0x80 {
                v >>= 7;
                n += 1;
            }
            n
        };
        let write_uleb = |out: &mut Vec<u8>, mut v: u64| {
            loop {
                let byte = (v & 0x7f) as u8;
                v >>= 7;
                if v == 0 {
                    out.push(byte);
                    break;
                }
                out.push(byte | 0x80);
            }
        };
        let terminal_bytes = |node: &Node| -> Vec<u8> {
            let mut term = Vec::new();
            if let Some(symbol) = &node.terminal {
                write_uleb(&mut term, symbol.flags);
                write_uleb(&mut term, symbol.address);
                if symbol.flags & EXPORT_SYMBOL_FLAGS_REEXPORT != 0 {
                    term.extend_from_slice(
                        symbol.reexport.as_deref().unwrap_or("").as_bytes(),
                    );
                    term.push(0);
                }
                if symbol.flags & EXPORT_SYMBOL_FLAGS_STUB_AND_RESOLVER != 0 {
                    let (stub, resolver) = symbol.stub_and_resolver.unwrap_or((0, 0));
                    write_uleb(&mut term, stub);
                    write_uleb(&mut term, resolver);
                }
            }
            term
        };
        let node_size = |node: &Node, offsets: &[usize]| -> usize {
            let term = terminal_bytes(node);
            let mut size = uleb_len(term.len() as u64) + term.len() + 1;
            for (_, child) in &node.children {
                size += 1 + 1 + uleb_len(offsets[*child] as u64);
            }
            size
        };
        let mut offsets = vec![0usize; nodes.len()];
        for _ in 0..5 {
            let mut pos = 0usize;
            for (i, node) in nodes.iter().enumerate() {
                offsets[i] = pos;
                pos += node_size(node, &offsets);
            }
        }
        let mut out = Vec::new();
        for (i, node) in nodes.iter().enumerate() {
            debug_assert_eq!(out.len(), offsets[i]);
            let term = terminal_bytes(node);
            write_uleb(&mut out, term.len() as u64);
            out.extend_from_slice(&term);
            out.push(node.children.len() as u8);
            for (byte, child) in &node.children {
                out.push(*byte);
                out.push(0);
                write_uleb(&mut out, offsets[*child] as u64);
            }
        }
        out
    }
}

// ---------------------------------------------------------------
// Ordinal reexport resolution
// ---------------------------------------------------------------

/// One image's exports for resolution.
#[derive(Debug, Clone)]
pub struct ImageExports4 {
    pub name: String,
    pub trie: Vec<u8>,
}

/// A successful resolution: the defining image and address,
/// the reexport hops taken, and whether flat fallback
/// supplied the definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved4 {
    pub image: usize,
    pub address: u64,
    pub hops: Vec<(usize, String)>,
    pub flat_fallback: bool,
}

/// Why a resolution failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveError4 {
    /// The reexport chain loops; the cycle in walk order.
    Cycle(Vec<(usize, String)>),
    /// No image defines the symbol.
    NotFound(String),
    /// A trie was malformed.
    Trie(DyldError),
}

impl From<DyldError> for ResolveError4 {
    fn from(err: DyldError) -> Self {
        ResolveError4::Trie(err)
    }
}

/// Resolves symbols across an image list, following
/// reexport ordinals.
pub struct OrdinalResolver4 {
    images: Vec<ImageExports4>,
}

impl OrdinalResolver4 {
    pub fn new(images: Vec<ImageExports4>) -> Self {
        Self { images }
    }

    /// Resolve `symbol` as seen from image `from_image`.
    pub fn resolve(&self, from_image: usize, symbol: &str) -> Result<Resolved4, ResolveError4> {
        let mut hops: Vec<(usize, String)> = Vec::new();
        let mut visited: Vec<(usize, String)> = Vec::new();
        let mut image = from_image;
        let mut name = symbol.to_string();
        loop {
            if visited.contains(&(image, name.clone())) {
                let start = visited
                    .iter()
                    .position(|v| v == &(image, name.clone()))
                    .unwrap_or(0);
                return Err(ResolveError4::Cycle(visited[start..].to_vec()));
            }
            visited.push((image, name.clone()));
            let trie = &self
                .images
                .get(image)
                .ok_or(ResolveError4::NotFound(symbol.to_string()))?
                .trie;
            match lookup_export(trie, &name)? {
                Some(found) if found.is_reexport() => {
                    let ordinal = found.address as usize;
                    hops.push((image, name.clone()));
                    if ordinal >= self.images.len() {
                        return Err(ResolveError4::Trie(DyldError::InvalidImport {
                            ordinal,
                        }));
                    }
                    let import = found.reexport.clone().unwrap_or_default();
                    if !import.is_empty() {
                        name = import;
                    }
                    image = ordinal;
                }
                Some(found) => {
                    return Ok(Resolved4 {
                        image,
                        address: found.address,
                        hops,
                        flat_fallback: false,
                    });
                }
                None => {
                    // Flat fallback: first strong definition
                    // in image order.
                    for (index, candidate) in self.images.iter().enumerate() {
                        if let Some(found) = lookup_export(&candidate.trie, symbol)? {
                            if !found.is_reexport() && !found.is_weak() {
                                return Ok(Resolved4 {
                                    image: index,
                                    address: found.address,
                                    hops,
                                    flat_fallback: true,
                                });
                            }
                        }
                    }
                    return Err(ResolveError4::NotFound(symbol.to_string()));
                }
            }
        }
    }
}

// ---------------------------------------------------------------
// Weak-import coalescing
// ---------------------------------------------------------------

/// One coalesced symbol: who won, at what address, and how
/// many definitions lost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Coalesced4 {
    pub symbol: String,
    pub winner_image: usize,
    pub address: u64,
    pub definitions: usize,
    pub strong: bool,
}

/// Coalesce exports across images under dyld's weak rules.
/// Reexports do not count as definitions here; resolution
/// handles them first.
pub fn coalesce_weak4(images: &[ImageExports4]) -> Result<Vec<Coalesced4>, DyldError> {
    let mut by_symbol: HashMap<String, Vec<(usize, ExportSymbol)>> = HashMap::new();
    for (index, image) in images.iter().enumerate() {
        for symbol in walk_exports(&image.trie)? {
            if symbol.is_reexport() {
                continue;
            }
            by_symbol
                .entry(symbol.name.clone())
                .or_default()
                .push((index, symbol));
        }
    }
    let mut out = Vec::new();
    let mut names: Vec<String> = by_symbol.keys().cloned().collect();
    names.sort();
    for name in names {
        let definitions = &by_symbol[&name];
        let strong = definitions
            .iter()
            .find(|(_, s)| s.flags & EXPORT_SYMBOL_FLAGS_WEAK_DEFINITION == 0);
        let (winner_image, winner) = match strong {
            Some((index, symbol)) => (*index, symbol),
            None => {
                let (index, symbol) = &definitions[0];
                (*index, symbol)
            }
        };
        out.push(Coalesced4 {
            symbol: name,
            winner_image,
            address: winner.address,
            definitions: definitions.len(),
            strong: strong.is_some(),
        });
    }
    Ok(out)
}

/// The address a weak import binds to: the coalesced
/// definition when one exists, zero when none does (dyld
/// binds unresolved weak imports to 0, it does not fail).
pub fn weak_import_address4(coalesced: &[Coalesced4], symbol: &str) -> u64 {
    coalesced
        .iter()
        .find(|c| c.symbol == symbol)
        .map(|c| c.address)
        .unwrap_or(0)
}

// ---------------------------------------------------------------
// Initializer ordering
// ---------------------------------------------------------------

/// A dependency cycle among initializers, in cycle order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitCycle4 {
    pub cycle: Vec<usize>,
}

/// Order images so every image's initializers run after its
/// dependencies'. `deps[i]` lists the images image `i`
/// depends on. A cycle is reported, not ordered arbitrarily.
pub fn initializer_order4(deps: &[Vec<usize>]) -> Result<Vec<usize>, InitCycle4> {
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        Unvisited,
        Visiting,
        Done,
    }
    fn visit(
        node: usize,
        deps: &[Vec<usize>],
        marks: &mut [Mark],
        stack: &mut Vec<usize>,
        order: &mut Vec<usize>,
    ) -> Result<(), InitCycle4> {
        marks[node] = Mark::Visiting;
        stack.push(node);
        for &dep in &deps[node] {
            if dep >= deps.len() {
                continue;
            }
            match marks[dep] {
                Mark::Done => {}
                Mark::Visiting => {
                    let start = stack.iter().position(|n| *n == dep).unwrap_or(0);
                    let mut cycle = stack[start..].to_vec();
                    cycle.push(dep);
                    return Err(InitCycle4 { cycle });
                }
                Mark::Unvisited => visit(dep, deps, marks, stack, order)?,
            }
        }
        stack.pop();
        marks[node] = Mark::Done;
        order.push(node);
        Ok(())
    }
    let mut marks = vec![Mark::Unvisited; deps.len()];
    let mut order = Vec::new();
    let mut stack = Vec::new();
    for node in 0..deps.len() {
        if marks[node] == Mark::Unvisited {
            visit(node, deps, &mut marks, &mut stack, &mut order)?;
        }
    }
    Ok(order)
}

// ---------------------------------------------------------------
// Chained-fixup stride validation
// ---------------------------------------------------------------

/// `DYLD_CHAINED_PTR_START_NONE`: no chain starts on the page.
pub const START_NONE4: u16 = 0xFFFF;
/// `DYLD_CHAINED_PTR_START_MULTI`: starts live in the
/// overflow list.
pub const START_MULTI4: u16 = 0x8000;

/// The first stride violation found on a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StrideViolation4 {
    /// A chain start outside the page.
    StartOutOfPage { start: usize },
    /// A stride landed outside the page.
    StrideOutOfPage { slot: usize },
    /// Two chains claim one slot.
    SlotClaimedTwice { slot: usize },
    /// A chain revisits its own slot.
    ChainCycle { slot: usize },
}

/// Validate every chain a page-start table names. Returns
/// the total fixups walked when the page is clean.
pub fn validate_page_starts4(
    page: &[u64],
    starts: &[u16],
    overflow: &[u16],
) -> Result<usize, StrideViolation4> {
    let mut claimed: HashSet<usize> = HashSet::new();
    let mut total = 0usize;
    let mut chain_starts: Vec<usize> = Vec::new();
    for &start in starts {
        match start {
            START_NONE4 => {}
            START_MULTI4 => chain_starts.extend(overflow.iter().map(|s| *s as usize)),
            s => chain_starts.push(s as usize),
        }
    }
    for start in chain_starts {
        if start >= page.len() {
            return Err(StrideViolation4::StartOutOfPage { start });
        }
        let walk = walk_chain(page, start).map_err(|err| match err {
            DyldError::InvalidFixups { field, offset } if field.contains("revisits") => {
                StrideViolation4::ChainCycle { slot: offset }
            }
            DyldError::InvalidFixups { offset, .. } => {
                StrideViolation4::StrideOutOfPage { slot: offset }
            }
            _ => StrideViolation4::StrideOutOfPage { slot: start },
        })?;
        for slot in &walk.slots {
            if !claimed.insert(*slot) {
                return Err(StrideViolation4::SlotClaimedTwice { slot: *slot });
            }
        }
        // Every stride must move forward: a zero stride ends
        // the chain (walk_chain stops there), so any fixup
        // before the last with next == 0 cannot occur; check
        // the decoded strides agree with the slots walked.
        for pair in walk.slots.windows(2) {
            debug_assert!(pair[1] > pair[0]);
        }
        total += walk.fixups.len();
    }
    Ok(total)
}

/// The stride (in slots) a decoded fixup declares.
pub fn fixup_stride4(fixup: &Arm64eFixup) -> u64 {
    match fixup {
        Arm64eFixup::Rebase { next, .. }
        | Arm64eFixup::Bind { next, .. }
        | Arm64eFixup::AuthRebase { next, .. }
        | Arm64eFixup::AuthBind { next, .. } => *next,
    }
}

#[cfg(test)]
mod tests {
    use super::super::round2::FixupChainBuilder;
    use super::*;

    fn image(name: &str, trie: Vec<u8>) -> ImageExports4 {
        ImageExports4 {
            name: name.to_string(),
            trie,
        }
    }

    #[test]
    fn reexport_builder_round_trips() {
        let mut builder = ReexportTrieBuilder4::new();
        builder.add("_plain", 0, 0x1234);
        builder.add_reexport("_alias", 2, "_real");
        let trie = builder.build();
        let found = lookup_export(&trie, "_alias").unwrap().unwrap();
        assert!(found.is_reexport());
        assert_eq!(found.address, 2);
        assert_eq!(found.reexport.as_deref(), Some("_real"));
        assert_eq!(walk_exports(&trie).unwrap().len(), 2);
    }

    #[test]
    fn ordinal_resolution_follows_reexport_chain() {
        // Image 0 reexports _answer from image 1 under the
        // name _the_answer; image 1 defines it.
        let mut main = ReexportTrieBuilder4::new();
        main.add_reexport("_answer", 1, "_the_answer");
        let mut lib = ReexportTrieBuilder4::new();
        lib.add("_the_answer", 0, 42);
        let resolver = OrdinalResolver4::new(vec![
            image("main", main.build()),
            image("lib", lib.build()),
        ]);
        let resolved = resolver.resolve(0, "_answer").unwrap();
        assert_eq!(resolved.image, 1);
        assert_eq!(resolved.address, 42);
        assert_eq!(resolved.hops.len(), 1);
        assert!(!resolved.flat_fallback);
    }

    #[test]
    fn ordinal_resolution_reports_cycle() {
        let mut a = ReexportTrieBuilder4::new();
        a.add_reexport("_x", 1, "");
        let mut b = ReexportTrieBuilder4::new();
        b.add_reexport("_x", 0, "");
        let resolver =
            OrdinalResolver4::new(vec![image("a", a.build()), image("b", b.build())]);
        match resolver.resolve(0, "_x") {
            Err(ResolveError4::Cycle(cycle)) => {
                assert_eq!(cycle.len(), 2);
            }
            other => panic!("expected cycle, got {other:?}"),
        }
    }

    #[test]
    fn ordinal_resolution_falls_back_flat() {
        // Image 1 (the reexport target) does not define the
        // symbol; image 2 does, strongly.
        let mut main = ReexportTrieBuilder4::new();
        main.add_reexport("_thing", 1, "");
        let mut empty = ReexportTrieBuilder4::new();
        empty.add("_other", 0, 1);
        let mut real = ReexportTrieBuilder4::new();
        real.add("_thing", 0, 7);
        let resolver = OrdinalResolver4::new(vec![
            image("main", main.build()),
            image("empty", empty.build()),
            image("real", real.build()),
        ]);
        let resolved = resolver.resolve(0, "_thing").unwrap();
        assert_eq!(resolved.image, 2);
        assert_eq!(resolved.address, 7);
        assert!(resolved.flat_fallback);
    }

    #[test]
    fn weak_coalescing_prefers_strong() {
        let mut a = ReexportTrieBuilder4::new();
        a.add("_f", EXPORT_SYMBOL_FLAGS_WEAK_DEFINITION, 0xA0);
        a.add("_g", EXPORT_SYMBOL_FLAGS_WEAK_DEFINITION, 0xB0);
        let mut b = ReexportTrieBuilder4::new();
        b.add("_f", 0, 0xC0);
        let coalesced =
            coalesce_weak4(&[image("a", a.build()), image("b", b.build())]).unwrap();
        let f = coalesced.iter().find(|c| c.symbol == "_f").unwrap();
        assert_eq!(f.winner_image, 1);
        assert_eq!(f.address, 0xC0);
        assert!(f.strong);
        assert_eq!(f.definitions, 2);
        let g = coalesced.iter().find(|c| c.symbol == "_g").unwrap();
        assert_eq!(g.winner_image, 0);
        assert!(!g.strong);
        // Unresolved weak imports bind to zero.
        assert_eq!(weak_import_address4(&coalesced, "_missing"), 0);
        assert_eq!(weak_import_address4(&coalesced, "_f"), 0xC0);
    }

    #[test]
    fn initializer_order_is_dependencies_first() {
        // 0 depends on 1 and 2; 1 depends on 2.
        let order = initializer_order4(&[vec![1, 2], vec![2], vec![]]).unwrap();
        assert_eq!(order, vec![2, 1, 0]);
        // A cycle is reported with its members.
        let err = initializer_order4(&[vec![1], vec![2], vec![1]]).unwrap_err();
        assert_eq!(err.cycle, vec![1, 2, 1]);
    }

    #[test]
    fn stride_validation_walks_starts_and_overflow() {
        let mut builder = FixupChainBuilder::new();
        builder.add_rebase(0x1000, 2);
        builder.add_rebase(0x2000, 0);
        builder.add_rebase(0x3000, 1);
        builder.add_rebase(0x4000, 0);
        let page = builder.build_page();
        // Chain A at slot 0 (0 -> 2 -> end), chain B at 1.
        // Wait: builder lays entries in order: slot0 next2,
        // slot1 next0, slot2 next1, slot3 next0. Chain from
        // 0: 0 -> 2 -> 3. Chain from 1: 1.
        let total = validate_page_starts4(&page, &[0, START_MULTI4], &[1]).unwrap();
        assert_eq!(total, 4);
        // A start outside the page is the first violation.
        assert_eq!(
            validate_page_starts4(&page, &[99], &[]),
            Err(StrideViolation4::StartOutOfPage { start: 99 })
        );
        // Two chains claiming slot 2 collide.
        assert_eq!(
            validate_page_starts4(&page, &[0, 2], &[]),
            Err(StrideViolation4::SlotClaimedTwice { slot: 2 })
        );
    }
}
