//! Dyld round 6 (Milestone 86): chained-fixup starts-table
//! validation across 4K and 16K pages with MULTI overflow
//! chains, chain application with bind resolution, lazy
//! bind stubs with weak coalescing, and initializer
//! ordering with reexport transparency.
//!
//! The starts table is the `dyld_chained_starts_in_segment`
//! shape: a page size, a page count, then one u16 start
//! per page, with overflow starts for MULTI pages stored
//! contiguously after the page starts and terminated by
//! `DYLD_CHAINED_PTR_START_LAST`. Validation refuses bad
//! page sizes, out-of-page or misaligned starts, duplicate
//! starts on one page, unterminated overflow chains, and
//! trailing overflow entries no page consumes. Chain
//! application walks the arm64e chains from the validated
//! starts (the crate's `arm64e` bit layout), rebasing
//! targets by the slide and resolving binds through the
//! imports table; a page whose chain is malformed keeps
//! its bytes. Lazy stubs decode their own bind from the
//! lazy stream and resolve exactly once; weak symbols
//! resolve through the first-definition-wins coalescing
//! of round 5. Initializer ordering treats reexport edges
//! as transparent and weak edges as constraints only when
//! the target is present, reporting the reason each image
//! was placed.

use super::arm64e::{decode_arm64e, Arm64eFixup, PtrauthPolicy};
use super::round5::{coalesce_weak5, WeakDef5};
use super::DyldError;
use std::collections::{HashMap, HashSet};

/// `DYLD_CHAINED_PTR_START_NONE`: the page has no chains.
pub const START_NONE6: u16 = 0xFFFF;
/// `DYLD_CHAINED_PTR_START_MULTI`: the page's starts are
/// in the overflow table.
pub const START_MULTI6: u16 = 0xFFFE;
/// `DYLD_CHAINED_PTR_START_LAST`: last overflow entry for
/// a page.
pub const START_LAST6: u16 = 0x8000;

fn invalid(field: &'static str, offset: usize) -> DyldError {
    DyldError::InvalidFixups { field, offset }
}

/// The validated starts of one segment: per page, the
/// chain start offsets (byte offsets within the page).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartsReport6 {
    pub page_size: u32,
    pub page_starts: Vec<Vec<u16>>,
    pub total_chains: usize,
    pub multi_pages: usize,
}

fn check_start6(start: u16, page_size: u32, page: usize) -> Result<(), DyldError> {
    let start = start as u32;
    if start % 4 != 0 || start + 8 > page_size {
        return Err(invalid("page start", page));
    }
    Ok(())
}

/// Validate a chained-fixups starts table. `starts` holds
/// `page_count` page starts followed by any overflow
/// entries. Page size must be 0x1000 or 0x4000.
pub fn validate_starts6(
    page_size: u32,
    page_count: usize,
    starts: &[u16],
) -> Result<StartsReport6, DyldError> {
    if page_size != 0x1000 && page_size != 0x4000 {
        return Err(invalid("page size", page_size as usize));
    }
    if starts.len() < page_count {
        return Err(invalid("starts table", starts.len()));
    }
    let mut page_starts: Vec<Vec<u16>> = Vec::new();
    let mut overflow = page_count;
    let mut multi_pages = 0;
    for page in 0..page_count {
        let entry = starts[page];
        let mut page_chains: Vec<u16> = Vec::new();
        if entry == START_NONE6 {
            // No chains on this page.
        } else if entry == START_MULTI6 {
            multi_pages += 1;
            loop {
                let Some(&overflow_entry) = starts.get(overflow) else {
                    return Err(invalid("overflow chain", page));
                };
                overflow += 1;
                let start = overflow_entry & !START_LAST6;
                check_start6(start, page_size, page)?;
                if page_chains.contains(&start) {
                    return Err(invalid("duplicate page start", page));
                }
                page_chains.push(start);
                if overflow_entry & START_LAST6 != 0 {
                    break;
                }
            }
            if page_chains.len() < 2 {
                return Err(invalid("multi page with one chain", page));
            }
        } else {
            check_start6(entry, page_size, page)?;
            page_chains.push(entry);
        }
        page_starts.push(page_chains);
    }
    if overflow != starts.len() {
        return Err(invalid("unconsumed overflow entries", overflow));
    }
    let total_chains = page_starts.iter().map(|p| p.len()).sum();
    Ok(StartsReport6 {
        page_size,
        page_starts,
        total_chains,
        multi_pages,
    })
}

/// One chained-fixups import, indexed by bind ordinal.
#[derive(Debug, Clone)]
pub struct ChainImport6 {
    pub name: String,
    pub lib_ordinal: i64,
    pub weak: bool,
}

/// What applying chains did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChainApplyReport6 {
    pub rebased: usize,
    pub bound: usize,
    pub weak_zeroed: usize,
    pub auth_stripped: usize,
    pub pages_touched: usize,
}

/// Apply every chain in `pages` (one buffer of
/// `page_count * page_size` bytes) from the validated
/// starts. Rebases write `target + slide` with the high8
/// byte preserved; binds resolve through `resolver` by
/// import name and library ordinal, writing
/// `target + addend`; weak imports that do not resolve
/// write 0; strong imports that do not resolve fail the
/// page before any of its bytes change. Authenticated
/// entries are stripped under `policy` and counted.
pub fn apply_chains6(
    report: &StartsReport6,
    pages: &mut [u8],
    slide: u64,
    imports: &[ChainImport6],
    resolver: &dyn Fn(&str, i64) -> Option<u64>,
    policy: &PtrauthPolicy,
) -> Result<ChainApplyReport6, DyldError> {
    let page_size = report.page_size as usize;
    if pages.len() != page_size * report.page_starts.len() {
        return Err(invalid("page buffer", pages.len()));
    }
    let mut out = ChainApplyReport6::default();
    for (page_index, chains) in report.page_starts.iter().enumerate() {
        if chains.is_empty() {
            continue;
        }
        let page_at = page_index * page_size;
        // Plan the page first: collect (offset, value) so a
        // malformed chain writes nothing.
        let mut writes: Vec<(usize, u64)> = Vec::new();
        let mut page_report = ChainApplyReport6::default();
        for &start in chains {
            let mut offset = start as usize;
            let mut steps = 0usize;
            loop {
                if offset + 8 > page_size {
                    return Err(invalid("chain leaves page", page_index));
                }
                steps += 1;
                if steps > page_size / 8 {
                    return Err(invalid("chain does not terminate", page_index));
                }
                let at = page_at + offset;
                let raw = u64::from_le_bytes(pages[at..at + 8].try_into().unwrap());
                let (value, next) = match decode_arm64e(raw) {
                    Arm64eFixup::Rebase { target, next } => {
                        // `target` already carries high8
                        // folded into bits 56..63.
                        let low = target & 0x00ff_ffff_ffff_ffff;
                        let rebased = low.checked_add(slide).ok_or(
                            DyldError::InvalidPointer {
                                offset: at as u64,
                                value: target,
                            },
                        )?;
                        page_report.rebased += 1;
                        ((target & 0xff00_0000_0000_0000) | (rebased & 0x00ff_ffff_ffff_ffff), next)
                    }
                    Arm64eFixup::Bind {
                        ordinal,
                        addend,
                        next,
                    } => {
                        let import = imports
                            .get(ordinal as usize)
                            .ok_or(DyldError::InvalidImport {
                                ordinal: ordinal as usize,
                            })?;
                        match resolver(&import.name, import.lib_ordinal) {
                            Some(target) => {
                                let value = (target as i64)
                                    .checked_add(addend)
                                    .ok_or(DyldError::InvalidPointer {
                                        offset: at as u64,
                                        value: target,
                                    })? as u64;
                                page_report.bound += 1;
                                (value, next)
                            }
                            None if import.weak => {
                                page_report.weak_zeroed += 1;
                                (0, next)
                            }
                            None => {
                                return Err(DyldError::UnresolvedImport {
                                    name: import.name.clone(),
                                });
                            }
                        }
                    }
                    Arm64eFixup::AuthRebase { .. } | Arm64eFixup::AuthBind { .. } => {
                        let (target, _info) = policy.strip(raw)?;
                        page_report.auth_stripped += 1;
                        let next = match decode_arm64e(raw) {
                            Arm64eFixup::AuthRebase { next, .. } => next,
                            Arm64eFixup::AuthBind { next, .. } => next,
                            _ => unreachable!(),
                        };
                        (target, next)
                    }
                };
                writes.push((at, value));
                if next == 0 {
                    break;
                }
                offset += next as usize * 8;
            }
        }
        for (at, value) in writes {
            pages[at..at + 8].copy_from_slice(&value.to_le_bytes());
        }
        out.rebased += page_report.rebased;
        out.bound += page_report.bound;
        out.weak_zeroed += page_report.weak_zeroed;
        out.auth_stripped += page_report.auth_stripped;
        out.pages_touched += 1;
    }
    Ok(out)
}

// ---------------------------------------------------------------
// Lazy bind stubs with weak coalescing
// ---------------------------------------------------------------

/// One lazy stub: where its bind lives in the lazy stream
/// and the GOT slot it patches.
#[derive(Debug, Clone)]
pub struct LazyStubSpec6 {
    pub stream_offset: usize,
    pub got_offset: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum StubState6 {
    Unresolved,
    Bound(u64),
    BoundZero,
}

#[derive(Debug, Clone)]
struct LazyStub6 {
    symbol: String,
    lib_ordinal: i64,
    addend: i64,
    weak: bool,
    got_offset: u64,
    state: StubState6,
}

/// Lazy bind stubs decoded from the lazy bind stream.
/// Each stub resolves exactly once; later resolutions
/// return the bound address without consulting the
/// resolver again. Weak symbols resolve through the
/// coalesced definition map (first definition wins, per
/// round 5); a weak symbol with no definition binds 0 and
/// invoking it is a typed error.
#[derive(Debug, Default)]
pub struct LazyBinder6 {
    stubs: Vec<LazyStub6>,
    pub resolver_calls: usize,
    pub resolutions: usize,
}

fn read_uleb6(stream: &[u8], pos: &mut usize) -> Result<u64, DyldError> {
    let mut result: u64 = 0;
    let mut shift = 0;
    loop {
        let byte = *stream.get(*pos).ok_or(DyldError::Truncated {
            field: "lazy bind stream",
            offset: *pos,
        })?;
        *pos += 1;
        result |= ((byte & 0x7f) as u64) << shift;
        if byte & 0x80 == 0 {
            return Ok(result);
        }
        shift += 7;
        if shift >= 64 {
            return Err(DyldError::InvalidUleb {
                field: "lazy bind stream",
                offset: *pos,
            });
        }
    }
}

fn read_sleb6(stream: &[u8], pos: &mut usize) -> Result<i64, DyldError> {
    let mut result: i64 = 0;
    let mut shift = 0;
    loop {
        let byte = *stream.get(*pos).ok_or(DyldError::Truncated {
            field: "lazy bind stream",
            offset: *pos,
        })?;
        *pos += 1;
        result |= (((byte & 0x7f) as i64) << shift) as i64;
        shift += 7;
        if byte & 0x80 == 0 {
            if shift < 64 && byte & 0x40 != 0 {
                result |= -1i64 << shift;
            }
            return Ok(result);
        }
        if shift >= 64 {
            return Err(DyldError::InvalidUleb {
                field: "lazy bind stream",
                offset: *pos,
            });
        }
    }
}

impl LazyBinder6 {
    /// Decode every stub's bind from the lazy stream. Each
    /// stub's stream slice runs to its `BIND_OPCODE_DONE`;
    /// the bind it describes must be a single `DO_BIND`.
    pub fn decode6(stream: &[u8], specs: &[LazyStubSpec6]) -> Result<Self, DyldError> {
        let mut stubs = Vec::new();
        for spec in specs {
            let mut pos = spec.stream_offset;
            let mut symbol = String::new();
            let mut lib_ordinal: i64 = 0;
            let mut addend: i64 = 0;
            let mut weak = false;
            let mut bound = false;
            loop {
                let byte = *stream.get(pos).ok_or(DyldError::Truncated {
                    field: "lazy bind stream",
                    offset: pos,
                })?;
                pos += 1;
                let opcode = byte & 0xf0;
                let imm = (byte & 0x0f) as u64;
                match opcode {
                    0x00 => break, // DONE
                    0x10 => lib_ordinal = imm as i64, // SET_DYLIB_ORDINAL_IMM
                    0x20 => lib_ordinal = read_uleb6(stream, &mut pos)? as i64,
                    0x30 => {
                        // SET_DYLIB_SPECIAL_IMM: sign-extended imm.
                        lib_ordinal = if imm == 0 {
                            0
                        } else {
                            (imm as i64) - 16
                        };
                    }
                    0x40 => {
                        // SET_SYMBOL_TRAILING_FLAGS_IMM
                        weak = imm & 1 != 0;
                        let start = pos;
                        while pos < stream.len() && stream[pos] != 0 {
                            pos += 1;
                        }
                        if pos >= stream.len() {
                            return Err(DyldError::Truncated {
                                field: "lazy symbol",
                                offset: start,
                            });
                        }
                        symbol = String::from_utf8_lossy(&stream[start..pos]).into_owned();
                        pos += 1;
                    }
                    0x50 => {} // SET_TYPE_IMM
                    0x60 => addend = read_sleb6(stream, &mut pos)?, // SET_ADDEND_SLEB
                    0x70 => {
                        // SET_SEGMENT_AND_OFFSET_ULEB
                        let _ = read_uleb6(stream, &mut pos)?;
                    }
                    0x80 => {
                        let _ = read_uleb6(stream, &mut pos)?; // ADD_ADDR_ULEB
                    }
                    0x90 => bound = true, // DO_BIND
                    _ => {
                        return Err(DyldError::InvalidFixups {
                            field: "lazy bind opcode",
                            offset: pos - 1,
                        });
                    }
                }
            }
            if !bound || symbol.is_empty() {
                return Err(DyldError::InvalidFixups {
                    field: "lazy stub bind",
                    offset: spec.stream_offset,
                });
            }
            stubs.push(LazyStub6 {
                symbol,
                lib_ordinal,
                addend,
                weak,
                got_offset: spec.got_offset,
                state: StubState6::Unresolved,
            });
        }
        Ok(Self {
            stubs,
            resolver_calls: 0,
            resolutions: 0,
        })
    }

    pub fn stub_count(&self) -> usize {
        self.stubs.len()
    }

    pub fn symbol_of(&self, stub: usize) -> Option<&str> {
        self.stubs.get(stub).map(|s| s.symbol.as_str())
    }

    /// Resolve one stub. Weak symbols consult the coalesced
    /// definition map first (built by [`coalesce_weak5`]
    /// over `weak_defs`); strong symbols and weak symbols
    /// with no definition fall to `resolver`. A weak symbol
    /// nothing resolves binds 0. Resolving an already-bound
    /// stub returns the bound address without new resolver
    /// calls.
    pub fn resolve6(
        &mut self,
        stub: usize,
        weak_defs: &[WeakDef5],
        resolver: &dyn Fn(&str, i64) -> Option<u64>,
    ) -> Result<u64, DyldError> {
        let entry = self.stubs.get_mut(stub).ok_or(DyldError::InvalidFixups {
            field: "lazy stub index",
            offset: stub,
        })?;
        match entry.state {
            StubState6::Bound(addr) => return Ok(addr),
            StubState6::BoundZero => return Ok(0),
            StubState6::Unresolved => {}
        }
        self.resolutions += 1;
        let resolved = if entry.weak {
            let coalesced = coalesce_weak5(weak_defs);
            coalesced
                .winners
                .get(&entry.symbol)
                .map(|w| w.address)
                .or_else(|| {
                    self.resolver_calls += 1;
                    resolver(&entry.symbol, entry.lib_ordinal)
                })
        } else {
            self.resolver_calls += 1;
            resolver(&entry.symbol, entry.lib_ordinal)
        };
        match resolved {
            Some(target) => {
                let value = (target as i64)
                    .checked_add(entry.addend)
                    .ok_or(DyldError::InvalidPointer {
                        offset: entry.got_offset,
                        value: target,
                    })? as u64;
                entry.state = StubState6::Bound(value);
                Ok(value)
            }
            None if entry.weak => {
                entry.state = StubState6::BoundZero;
                Ok(0)
            }
            None => Err(DyldError::UnresolvedImport {
                name: entry.symbol.clone(),
            }),
        }
    }

    /// The address a call through the stub reaches. An
    /// unresolved stub resolves first; a weak stub bound
    /// to 0 is a typed error, as calling through it would
    /// fault.
    pub fn invoke6(
        &mut self,
        stub: usize,
        weak_defs: &[WeakDef5],
        resolver: &dyn Fn(&str, i64) -> Option<u64>,
    ) -> Result<u64, DyldError> {
        let addr = self.resolve6(stub, weak_defs, resolver)?;
        if addr == 0 {
            let name = self.stubs[stub].symbol.clone();
            return Err(DyldError::UnresolvedImport { name });
        }
        Ok(addr)
    }

    pub fn bound_count(&self) -> usize {
        self.stubs
            .iter()
            .filter(|s| s.state != StubState6::Unresolved)
            .count()
    }
}

// ---------------------------------------------------------------
// Initializer ordering with reexport transparency
// ---------------------------------------------------------------

/// How one image depends on another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DepKind6 {
    Normal,
    /// The dependency reexports the target: ordering
    /// constraints pass through it.
    Reexport,
    /// A weak dependency: constrains order only when the
    /// target is in the image set.
    Weak,
}

#[derive(Debug, Clone)]
pub struct Dep6 {
    pub name: String,
    pub kind: DepKind6,
}

#[derive(Debug, Clone)]
pub struct InitImage6 {
    pub name: String,
    pub deps: Vec<Dep6>,
}

/// One placed image and why it sits where it does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitPlacement6 {
    pub name: String,
    pub reason: String,
}

/// Order initializers dependencies-first. Reexport edges
/// are transparent: if A reexports B and B depends on C,
/// C runs before A with the reason recorded. Weak edges to
/// absent images impose nothing. Ties break by name, so
/// the order is deterministic. A cycle is an error naming
/// the cycle path.
pub fn initializer_order6(images: &[InitImage6]) -> Result<Vec<InitPlacement6>, DyldError> {
    let names: HashSet<&str> = images.iter().map(|i| i.name.as_str()).collect();
    // Effective constraints: image -> set of images that
    // must run first, with the reason for each.
    let mut constraints: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for image in images {
        let mut edges: Vec<(String, String)> = Vec::new();
        let mut frontier: Vec<(String, Option<String>)> = image
            .deps
            .iter()
            .map(|d| (d.name.clone(), None))
            .collect();
        let mut seen: HashSet<String> = HashSet::new();
        while let Some((dep, via)) = frontier.pop() {
            if !seen.insert(dep.clone()) {
                continue;
            }
            let Some(dep_image) = images.iter().find(|i| i.name == dep) else {
                // Absent: a weak edge imposes nothing; a
                // normal or reexport edge to a missing image
                // is a load error.
                let kind = image
                    .deps
                    .iter()
                    .find(|d| d.name == dep)
                    .map(|d| d.kind);
                if kind == Some(DepKind6::Weak) {
                    continue;
                }
                return Err(DyldError::DependencyNotFound(dep));
            };
            let reason = match &via {
                Some(through) => format!("reexported through {through}"),
                None => {
                    let kind = image
                        .deps
                        .iter()
                        .find(|d| d.name == dep)
                        .map(|d| d.kind)
                        .unwrap_or(DepKind6::Normal);
                    match kind {
                        DepKind6::Reexport => format!("reexported by {}", image.name),
                        DepKind6::Weak => "weak dependency present".to_string(),
                        DepKind6::Normal => "dependency".to_string(),
                    }
                }
            };
            edges.push((dep.clone(), reason));
            // Reexport transparency: constraints flow
            // through reexport edges only.
            let flows = image
                .deps
                .iter()
                .any(|d| d.name == dep && d.kind == DepKind6::Reexport)
                || via.is_some();
            if flows {
                for next in &dep_image.deps {
                    if names.contains(next.name.as_str()) {
                        frontier.push((next.name.clone(), Some(dep.clone())));
                    }
                }
            }
        }
        constraints.insert(image.name.clone(), edges);
    }

    // Kahn's algorithm with name tie-break.
    let mut placed: Vec<InitPlacement6> = Vec::new();
    let mut placed_names: HashSet<String> = HashSet::new();
    let mut remaining: Vec<&InitImage6> = images.iter().collect();
    while !remaining.is_empty() {
        let mut ready: Vec<&InitImage6> = remaining
            .iter()
            .filter(|image| {
                constraints[image.name.as_str()]
                    .iter()
                    .all(|(dep, _)| placed_names.contains(dep))
            })
            .copied()
            .collect();
        if ready.is_empty() {
            // Report a cycle path.
            let start = remaining[0].name.clone();
            let mut path = vec![start.clone()];
            let mut current = start;
            loop {
                let next = constraints[current.as_str()]
                    .iter()
                    .map(|(dep, _)| dep.clone())
                    .find(|dep| !placed_names.contains(dep));
                match next {
                    Some(dep) => {
                        if path.contains(&dep) {
                            path.push(dep);
                            break;
                        }
                        path.push(dep.clone());
                        current = dep;
                    }
                    None => break,
                }
            }
            return Err(DyldError::DependencyNotFound(format!(
                "initializer cycle: {}",
                path.join(" -> ")
            )));
        }
        ready.sort_by(|a, b| a.name.cmp(&b.name));
        let next = ready[0];
        let reason = if constraints[next.name.as_str()].is_empty() {
            "no dependencies".to_string()
        } else {
            let (dep, why) = &constraints[next.name.as_str()][0];
            format!("after {dep} ({why})")
        };
        placed.push(InitPlacement6 {
            name: next.name.clone(),
            reason,
        });
        placed_names.insert(next.name.clone());
        remaining.retain(|i| i.name != next.name);
    }
    Ok(placed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rebase_word(target: u64, next: u64) -> u64 {
        (target & ((1u64 << 43) - 1)) | (next << 51)
    }

    fn bind_word(ordinal: u64, addend: i64, next: u64) -> u64 {
        let addend_bits = (addend as u64) & ((1u64 << 19) - 1);
        ordinal | (addend_bits << 32) | (next << 51) | (1u64 << 62)
    }

    #[test]
    fn starts_validation_accepts_4k_and_16k_with_multi() {
        // 4K: page 0 one chain at 16, page 1 none, page 2
        // MULTI with starts 8 and 64.
        let starts = vec![16, START_NONE6, START_MULTI6, 8, 64 | START_LAST6];
        let report = validate_starts6(0x1000, 3, &starts).unwrap();
        assert_eq!(report.page_starts[0], vec![16]);
        assert!(report.page_starts[1].is_empty());
        assert_eq!(report.page_starts[2], vec![8, 64]);
        assert_eq!(report.total_chains, 3);
        assert_eq!(report.multi_pages, 1);
        // 16K: a start near the end of the page is legal.
        let report = validate_starts6(0x4000, 1, &[0x3ff8]).unwrap();
        assert_eq!(report.total_chains, 1);
        // The same start is out of a 4K page.
        assert!(validate_starts6(0x1000, 1, &[0x3ff8]).is_err());
    }

    #[test]
    fn starts_validation_refuses_malformed_tables() {
        // Bad page size.
        assert!(validate_starts6(0x2000, 1, &[0]).is_err());
        // Short table.
        assert!(validate_starts6(0x1000, 3, &[0, 0]).is_err());
        // Misaligned start.
        assert!(validate_starts6(0x1000, 1, &[2]).is_err());
        // Start leaving no room for the slot.
        assert!(validate_starts6(0x1000, 1, &[0xffc]).is_err());
        // Unterminated overflow chain.
        assert!(validate_starts6(0x1000, 1, &[START_MULTI6, 8]).is_err());
        // MULTI with a single chain.
        assert!(validate_starts6(0x1000, 1, &[START_MULTI6, 8 | START_LAST6]).is_err());
        // Duplicate starts on one page.
        assert!(validate_starts6(
            0x1000,
            1,
            &[START_MULTI6, 8, 8 | START_LAST6]
        )
        .is_err());
        // Trailing overflow entries no page consumes.
        assert!(validate_starts6(0x1000, 1, &[16, 8 | START_LAST6]).is_err());
    }

    #[test]
    fn chain_application_rebases_binds_and_zeroes_weak() {
        // One 4K page: chain at 0: rebase -> bind(0, +8)
        // -> bind(1 weak) -> rebase end.
        let mut page = vec![0u8; 0x1000];
        let put = |page: &mut [u8], offset: usize, word: u64| {
            page[offset..offset + 8].copy_from_slice(&word.to_le_bytes());
        };
        put(&mut page, 0, rebase_word(0x4000, 1));
        put(&mut page, 8, bind_word(0, 8, 1));
        put(&mut page, 16, bind_word(1, 0, 1));
        put(&mut page, 24, rebase_word(0x5000, 0));
        let report = validate_starts6(0x1000, 1, &[0]).unwrap();
        let imports = vec![
            ChainImport6 {
                name: "_strong".to_string(),
                lib_ordinal: 1,
                weak: false,
            },
            ChainImport6 {
                name: "_weak".to_string(),
                lib_ordinal: 1,
                weak: true,
            },
        ];
        let resolver = |name: &str, _ord: i64| -> Option<u64> {
            if name == "_strong" {
                Some(0x9000)
            } else {
                None
            }
        };
        let applied = apply_chains6(
            &report,
            &mut page,
            0x1000,
            &imports,
            &resolver,
            &PtrauthPolicy::permissive(),
        )
        .unwrap();
        assert_eq!(applied.rebased, 2);
        assert_eq!(applied.bound, 1);
        assert_eq!(applied.weak_zeroed, 1);
        let word = |page: &[u8], offset: usize| {
            u64::from_le_bytes(page[offset..offset + 8].try_into().unwrap())
        };
        assert_eq!(word(&page, 0), 0x5000);
        assert_eq!(word(&page, 8), 0x9008);
        assert_eq!(word(&page, 16), 0);
        assert_eq!(word(&page, 24), 0x6000);
    }

    #[test]
    fn chain_application_failure_leaves_page_untouched() {
        let mut page = vec![0u8; 0x1000];
        let put = |page: &mut [u8], offset: usize, word: u64| {
            page[offset..offset + 8].copy_from_slice(&word.to_le_bytes());
        };
        put(&mut page, 0, rebase_word(0x4000, 1));
        put(&mut page, 8, bind_word(0, 0, 0));
        let before = page.clone();
        let report = validate_starts6(0x1000, 1, &[0]).unwrap();
        let imports = vec![ChainImport6 {
            name: "_missing".to_string(),
            lib_ordinal: 1,
            weak: false,
        }];
        let resolver = |_: &str, _: i64| -> Option<u64> { None };
        let err = apply_chains6(
            &report,
            &mut page,
            0x1000,
            &imports,
            &resolver,
            &PtrauthPolicy::permissive(),
        );
        assert!(matches!(err, Err(DyldError::UnresolvedImport { .. })));
        assert_eq!(page, before);
        // A chain that strides out of the page also fails
        // cleanly.
        put(&mut page, 0, rebase_word(0x4000, 0x7ff));
        let err = apply_chains6(
            &report,
            &mut page,
            0x1000,
            &imports,
            &resolver,
            &PtrauthPolicy::permissive(),
        );
        assert!(err.is_err());
        // Wrong buffer size is refused.
        let mut short = vec![0u8; 16];
        assert!(apply_chains6(
            &report,
            &mut short,
            0,
            &imports,
            &resolver,
            &PtrauthPolicy::permissive()
        )
        .is_err());
    }

    fn lazy_stream() -> (Vec<u8>, Vec<LazyStubSpec6>) {
        // Stub 0: ordinal 1, symbol "_foo", addend 4.
        // Stub 1: weak symbol "_bar" via special ordinal -3
        // (weak lookup), addend 0.
        let mut stream = Vec::new();
        let stub0 = stream.len();
        stream.push(0x11); // SET_DYLIB_ORDINAL_IMM 1
        stream.push(0x40); // SET_SYMBOL_TRAILING_FLAGS_IMM 0
        stream.extend_from_slice(b"_foo\0");
        stream.push(0x60); // SET_ADDEND_SLEB
        stream.push(4);
        stream.push(0x90); // DO_BIND
        stream.push(0x00); // DONE
        let stub1 = stream.len();
        stream.push(0x3d); // SET_DYLIB_SPECIAL_IMM -3
        stream.push(0x41); // SET_SYMBOL_TRAILING_FLAGS_IMM weak
        stream.extend_from_slice(b"_bar\0");
        stream.push(0x90);
        stream.push(0x00);
        (
            stream,
            vec![
                LazyStubSpec6 {
                    stream_offset: stub0,
                    got_offset: 0x100,
                },
                LazyStubSpec6 {
                    stream_offset: stub1,
                    got_offset: 0x108,
                },
            ],
        )
    }

    #[test]
    fn lazy_stubs_resolve_once_and_coalesce_weak() {
        let (stream, specs) = lazy_stream();
        let mut binder = LazyBinder6::decode6(&stream, &specs).unwrap();
        assert_eq!(binder.stub_count(), 2);
        assert_eq!(binder.symbol_of(0), Some("_foo"));
        assert_eq!(binder.symbol_of(1), Some("_bar"));
        let resolver = |name: &str, ord: i64| -> Option<u64> {
            match (name, ord) {
                ("_foo", 1) => Some(0x8000),
                _ => None,
            }
        };
        assert_eq!(binder.invoke6(0, &[], &resolver).unwrap(), 0x8004);
        assert_eq!(binder.resolver_calls, 1);
        // Second resolution is served from the bound state.
        assert_eq!(binder.invoke6(0, &[], &resolver).unwrap(), 0x8004);
        assert_eq!(binder.resolver_calls, 1);
        assert_eq!(binder.resolutions, 1);
        // Weak _bar: two definitions coalesce, first wins.
        let defs = vec![
            WeakDef5 {
                symbol: "_bar".to_string(),
                address: 0x1111,
                image: "libA".to_string(),
            },
            WeakDef5 {
                symbol: "_bar".to_string(),
                address: 0x2222,
                image: "libB".to_string(),
            },
        ];
        assert_eq!(binder.invoke6(1, &defs, &resolver).unwrap(), 0x1111);
        assert_eq!(binder.bound_count(), 2);
    }

    #[test]
    fn lazy_weak_unresolved_binds_zero_and_invoke_fails() {
        let (stream, specs) = lazy_stream();
        let mut binder = LazyBinder6::decode6(&stream, &specs).unwrap();
        let resolver = |_: &str, _: i64| -> Option<u64> { None };
        assert_eq!(binder.resolve6(1, &[], &resolver).unwrap(), 0);
        let err = binder.invoke6(1, &[], &resolver);
        assert!(matches!(err, Err(DyldError::UnresolvedImport { .. })));
        // Strong unresolved is an error at resolve time and
        // the stub stays unresolved for a later retry.
        let err = binder.resolve6(0, &[], &resolver);
        assert!(matches!(err, Err(DyldError::UnresolvedImport { .. })));
        let good = |_: &str, _: i64| -> Option<u64> { Some(0x4000) };
        assert_eq!(binder.resolve6(0, &[], &good).unwrap(), 0x4004);
        // Malformed streams are refused.
        assert!(LazyBinder6::decode6(
            &[0x40, b'x'],
            &[LazyStubSpec6 {
                stream_offset: 0,
                got_offset: 0
            }]
        )
        .is_err());
        assert!(LazyBinder6::decode6(
            &[0x00],
            &[LazyStubSpec6 {
                stream_offset: 0,
                got_offset: 0
            }]
        )
        .is_err());
    }

    fn image(name: &str, deps: Vec<(&str, DepKind6)>) -> InitImage6 {
        InitImage6 {
            name: name.to_string(),
            deps: deps
                .into_iter()
                .map(|(n, k)| Dep6 {
                    name: n.to_string(),
                    kind: k,
                })
                .collect(),
        }
    }

    #[test]
    fn initializer_order_flows_through_reexports() {
        // App -> LibB (reexport) -> LibC; App -> LibD (weak,
        // absent); LibD present in second scenario.
        let images = vec![
            image(
                "App",
                vec![("LibB", DepKind6::Reexport), ("LibD", DepKind6::Weak)],
            ),
            image("LibB", vec![("LibC", DepKind6::Normal)]),
            image("LibC", vec![]),
        ];
        let order = initializer_order6(&images).unwrap();
        let names: Vec<&str> = order.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["LibC", "LibB", "App"]);
        // App's placement mentions the reexport chain.
        let app = &order[2];
        assert!(
            app.reason.contains("LibB") || app.reason.contains("LibC"),
            "reason: {}",
            app.reason
        );
        // With LibD present, the weak edge constrains App
        // after LibD. LibC goes first (LibB needs it); then
        // LibB and LibD are both ready and name order wins.
        let mut images = images;
        images.push(image("LibD", vec![]));
        let order = initializer_order6(&images).unwrap();
        let names: Vec<&str> = order.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["LibC", "LibB", "LibD", "App"]);
        // A missing normal dependency is a load error.
        let bad = vec![image("App", vec![("Ghost", DepKind6::Normal)])];
        assert!(matches!(
            initializer_order6(&bad),
            Err(DyldError::DependencyNotFound(_))
        ));
        // A cycle names its path.
        let cyclic = vec![
            image("A", vec![("B", DepKind6::Normal)]),
            image("B", vec![("A", DepKind6::Normal)]),
        ];
        match initializer_order6(&cyclic) {
            Err(DyldError::DependencyNotFound(msg)) => {
                assert!(msg.contains("cycle"), "msg: {msg}");
                assert!(msg.contains("A") && msg.contains("B"));
            }
            other => panic!("unexpected {other:?}"),
        }
    }
}
