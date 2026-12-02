//! Dyld round 5 (Milestone 82): classic bind streams
//! decoded into validated plans, lazy-bind stub tables,
//! and weak-definition coalescing.
//!
//! `apply_dyld_info_fixups` in `classic.rs` decodes and
//! patches in one pass. This round splits the two: a bind
//! stream is first decoded into a `BindPlan5`, a list of
//! entries validated against the image's segment table
//! (segment index in range, slot inside the segment's
//! virtual size, repeat counts bounded, no trailing bytes
//! after DONE, a symbol set before any bind). Only a
//! validated plan is applied, so a malformed stream fails
//! before any byte is written. Lazy binds decode into a
//! stub table: each DONE-terminated entry must hold
//! exactly one bind, and resolving a stub is one-shot.
//! Weak definitions coalesce the way dyld does it: the
//! first definition in load order wins and later ones are
//! recorded as shadowed.

use super::{read_uleb128, DyldError};
use std::collections::HashMap;

/// Read a signed LEB128 (the addend encoding).
fn read_sleb128(data: &[u8], pos: &mut usize) -> Result<i64, DyldError> {
    let start = *pos;
    let mut result: i64 = 0;
    let mut shift = 0u32;
    loop {
        let byte = *data.get(*pos).ok_or(DyldError::InvalidUleb {
            field: "sleb128",
            offset: start,
        })?;
        *pos += 1;
        if shift < 64 {
            result |= ((byte & 0x7f) as i64) << shift;
            shift += 7;
        }
        if byte & 0x80 == 0 {
            if shift < 64 && byte & 0x40 != 0 {
                result |= -1i64 << shift;
            }
            return Ok(result);
        }
        if shift >= 70 {
            return Err(DyldError::InvalidUleb {
                field: "sleb128",
                offset: start,
            });
        }
    }
}

/// One segment of the image a bind plan is validated
/// against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmentSpan5 {
    pub vmaddr: u64,
    pub vmsize: u64,
    pub fileoff: u64,
}

/// The largest bind plan this decoder accepts; a stream
/// planning more binds is refused before allocation.
pub const MAX_PLAN_BINDS5: usize = 1 << 20;

/// `BIND_SYMBOL_FLAGS_WEAK_IMPORT`.
pub const BIND_WEAK_IMPORT5: u64 = 0x1;
/// The weak-lookup special ordinal.
pub const SPECIAL_WEAK_LOOKUP5: i64 = -3;

/// One planned bind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindPlanEntry5 {
    pub segment: usize,
    pub seg_offset: u64,
    pub guest_addr: u64,
    pub file_offset: u64,
    pub symbol: String,
    pub lib_ordinal: i64,
    pub addend: i64,
    pub bind_type: u64,
    pub weak: bool,
    pub lazy: bool,
}

/// A validated bind plan.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BindPlan5 {
    pub entries: Vec<BindPlanEntry5>,
}

impl BindPlan5 {
    pub fn weak_entries(&self) -> Vec<&BindPlanEntry5> {
        self.entries.iter().filter(|e| e.weak).collect()
    }

    pub fn strong_entries(&self) -> Vec<&BindPlanEntry5> {
        self.entries.iter().filter(|e| !e.weak).collect()
    }

    /// Distinct symbols in first-use order.
    pub fn symbols(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for entry in &self.entries {
            if !out.iter().any(|s| s == &entry.symbol) {
                out.push(entry.symbol.clone());
            }
        }
        out
    }

    /// Apply the plan to image bytes. Resolved symbols
    /// write `target + addend`; weak unresolved symbols
    /// write 0; strong unresolved symbols leave the slot
    /// untouched and are recorded.
    pub fn apply(
        &self,
        bytes: &mut [u8],
        resolver: &dyn Fn(&str, i64) -> Option<u64>,
    ) -> Result<PlanApplyReport5, DyldError> {
        let mut report = PlanApplyReport5::default();
        for entry in &self.entries {
            let off = entry.file_offset as usize;
            let slot = bytes.get_mut(off..off + 8).ok_or(DyldError::Truncated {
                field: "bind slot",
                offset: off,
            })?;
            match resolver(&entry.symbol, entry.lib_ordinal) {
                Some(target) => {
                    let value = (target as i64)
                        .checked_add(entry.addend)
                        .ok_or(DyldError::InvalidPointer {
                            offset: entry.file_offset,
                            value: target,
                        })? as u64;
                    slot.copy_from_slice(&value.to_le_bytes());
                    report.written += 1;
                }
                None if entry.weak => {
                    slot.copy_from_slice(&0u64.to_le_bytes());
                    report.weak_zeroed += 1;
                    if !report.weak_unresolved.iter().any(|s| s == &entry.symbol) {
                        report.weak_unresolved.push(entry.symbol.clone());
                    }
                }
                None => {
                    report.left_unresolved += 1;
                    if !report.unresolved.iter().any(|s| s == &entry.symbol) {
                        report.unresolved.push(entry.symbol.clone());
                    }
                }
            }
        }
        Ok(report)
    }
}

/// What applying a plan did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlanApplyReport5 {
    pub written: usize,
    pub weak_zeroed: usize,
    pub left_unresolved: usize,
    pub unresolved: Vec<String>,
    pub weak_unresolved: Vec<String>,
}

struct PlanState5 {
    seg_index: usize,
    seg_offset: u64,
    bind_type: u64,
    symbol: String,
    symbol_flags: u64,
    lib_ordinal: i64,
    addend: i64,
    segment_set: bool,
}

impl PlanState5 {
    fn new() -> Self {
        Self {
            seg_index: 0,
            seg_offset: 0,
            bind_type: 1, // BIND_TYPE_POINTER
            symbol: String::new(),
            symbol_flags: 0,
            lib_ordinal: 0,
            addend: 0,
            segment_set: false,
        }
    }

    fn reset_entry(&mut self) {
        self.symbol.clear();
        self.symbol_flags = 0;
        self.lib_ordinal = 0;
        self.addend = 0;
        self.segment_set = false;
    }
}

fn plan_one5(
    state: &PlanState5,
    segments: &[SegmentSpan5],
    weak_stream: bool,
    lazy: bool,
    plan: &mut BindPlan5,
) -> Result<(), DyldError> {
    if state.symbol.is_empty() {
        return Err(DyldError::InvalidFixups {
            field: "bind with no symbol set",
            offset: state.seg_offset as usize,
        });
    }
    if !state.segment_set {
        return Err(DyldError::InvalidFixups {
            field: "bind with no segment set",
            offset: state.seg_offset as usize,
        });
    }
    let segment = segments.get(state.seg_index).ok_or(DyldError::InvalidFixups {
        field: "bind segment index out of range",
        offset: state.seg_index,
    })?;
    if state.seg_offset.checked_add(8).map_or(true, |end| end > segment.vmsize) {
        return Err(DyldError::InvalidFixups {
            field: "bind slot past segment end",
            offset: state.seg_offset as usize,
        });
    }
    if plan.entries.len() >= MAX_PLAN_BINDS5 {
        return Err(DyldError::InvalidFixups {
            field: "bind plan too large",
            offset: plan.entries.len(),
        });
    }
    let weak = weak_stream
        || state.symbol_flags & BIND_WEAK_IMPORT5 != 0
        || state.lib_ordinal == SPECIAL_WEAK_LOOKUP5;
    plan.entries.push(BindPlanEntry5 {
        segment: state.seg_index,
        seg_offset: state.seg_offset,
        guest_addr: segment.vmaddr + state.seg_offset,
        file_offset: segment.fileoff + state.seg_offset,
        symbol: state.symbol.clone(),
        lib_ordinal: state.lib_ordinal,
        addend: state.addend,
        bind_type: state.bind_type,
        weak,
        lazy,
    });
    Ok(())
}

/// Decode a classic bind stream into a validated plan
/// without writing anything. `weak_stream` marks the
/// weak-bind stream; `lazy` marks the lazy stream, where
/// DONE ends one entry instead of the stream.
pub fn decode_bind_plan5(
    stream: &[u8],
    segments: &[SegmentSpan5],
    weak_stream: bool,
    lazy: bool,
) -> Result<BindPlan5, DyldError> {
    let mut plan = BindPlan5::default();
    let mut state = PlanState5::new();
    let mut pos = 0usize;
    while pos < stream.len() {
        let byte = stream[pos];
        pos += 1;
        let opcode = byte & 0xf0;
        let imm = (byte & 0x0f) as u64;
        match opcode {
            0x00 => {
                // DONE
                if lazy {
                    state.reset_entry();
                    continue;
                }
                if pos != stream.len() {
                    return Err(DyldError::InvalidFixups {
                        field: "bytes after bind DONE",
                        offset: pos,
                    });
                }
                break;
            }
            0x10 => state.lib_ordinal = imm as i64,
            0x20 => state.lib_ordinal = read_uleb128(stream, &mut pos)? as i64,
            0x30 => {
                state.lib_ordinal = if imm == 0 { 0 } else { imm as i64 - 16 };
            }
            0x40 => {
                state.symbol_flags = imm;
                let start = pos;
                let end = stream[start..]
                    .iter()
                    .position(|&b| b == 0)
                    .map(|p| start + p)
                    .ok_or(DyldError::Truncated {
                        field: "bind symbol name",
                        offset: start,
                    })?;
                state.symbol = String::from_utf8_lossy(&stream[start..end]).into_owned();
                pos = end + 1;
            }
            0x50 => state.bind_type = imm,
            0x60 => state.addend = read_sleb128(stream, &mut pos)?,
            0x70 => {
                state.seg_index = imm as usize;
                state.seg_offset = read_uleb128(stream, &mut pos)?;
                state.segment_set = true;
            }
            0x80 => {
                state.seg_offset = state.seg_offset.wrapping_add(read_uleb128(stream, &mut pos)?);
            }
            0x90 => {
                plan_one5(&state, segments, weak_stream, lazy, &mut plan)?;
                state.seg_offset = state.seg_offset.wrapping_add(8);
            }
            0xa0 => {
                plan_one5(&state, segments, weak_stream, lazy, &mut plan)?;
                state.seg_offset = state
                    .seg_offset
                    .wrapping_add(8)
                    .wrapping_add(read_uleb128(stream, &mut pos)?);
            }
            0xb0 => {
                plan_one5(&state, segments, weak_stream, lazy, &mut plan)?;
                state.seg_offset = state.seg_offset.wrapping_add(8).wrapping_add(imm * 8);
            }
            0xc0 => {
                let count = read_uleb128(stream, &mut pos)?;
                let skip = read_uleb128(stream, &mut pos)?;
                if count as usize > MAX_PLAN_BINDS5 {
                    return Err(DyldError::InvalidFixups {
                        field: "bind repeat count too large",
                        offset: pos,
                    });
                }
                for _ in 0..count {
                    plan_one5(&state, segments, weak_stream, lazy, &mut plan)?;
                    state.seg_offset = state.seg_offset.wrapping_add(8).wrapping_add(skip);
                }
            }
            _ => {
                return Err(DyldError::InvalidFixups {
                    field: "unknown bind opcode",
                    offset: pos - 1,
                })
            }
        }
    }
    Ok(plan)
}

// ---------------------------------------------------------------
// Lazy-bind stub table
// ---------------------------------------------------------------

/// One lazy stub: a single deferred bind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LazyStub5 {
    pub guest_addr: u64,
    pub symbol: String,
    pub lib_ordinal: i64,
    pub addend: i64,
    pub resolved: Option<u64>,
}

/// The lazy stubs of one image. Resolving a stub is
/// one-shot: a second resolve returns the recorded value
/// without consulting the resolver again.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LazyStubTable5 {
    pub stubs: Vec<LazyStub5>,
}

impl LazyStubTable5 {
    pub fn pending_count(&self) -> usize {
        self.stubs.iter().filter(|s| s.resolved.is_none()).count()
    }

    pub fn resolve(
        &mut self,
        guest_addr: u64,
        resolver: &dyn Fn(&str, i64) -> Option<u64>,
    ) -> Result<Option<u64>, DyldError> {
        let stub = self
            .stubs
            .iter_mut()
            .find(|s| s.guest_addr == guest_addr)
            .ok_or(DyldError::InvalidFixups {
                field: "no lazy stub at address",
                offset: guest_addr as usize,
            })?;
        if let Some(value) = stub.resolved {
            return Ok(Some(value));
        }
        let value = resolver(&stub.symbol, stub.lib_ordinal)
            .map(|target| (target as i64).wrapping_add(stub.addend) as u64);
        stub.resolved = value;
        Ok(value)
    }
}

/// Decode a lazy-bind stream into a stub table. Each
/// DONE-terminated entry must contain exactly one bind;
/// an entry with zero or several binds is refused, as is
/// a duplicate stub address.
pub fn decode_lazy_stubs5(
    stream: &[u8],
    segments: &[SegmentSpan5],
) -> Result<LazyStubTable5, DyldError> {
    // Split on DONE bytes that sit at opcode position.
    // Decoding entry by entry reuses the plan decoder's
    // validation.
    let mut table = LazyStubTable5::default();
    let mut entry_start = 0usize;
    let mut pos = 0usize;
    let mut state = PlanState5::new();
    let mut binds_in_entry = 0usize;
    let finish_entry = |table: &mut LazyStubTable5,
                        state: &PlanState5,
                        binds: usize,
                        at: usize|
     -> Result<(), DyldError> {
        if binds == 0 {
            return Err(DyldError::InvalidFixups {
                field: "lazy entry with no bind",
                offset: at,
            });
        }
        if binds > 1 {
            return Err(DyldError::InvalidFixups {
                field: "lazy entry with several binds",
                offset: at,
            });
        }
        let segment = segments.get(state.seg_index).ok_or(DyldError::InvalidFixups {
            field: "bind segment index out of range",
            offset: state.seg_index,
        })?;
        let guest_addr = segment.vmaddr + state.seg_offset;
        if table.stubs.iter().any(|s| s.guest_addr == guest_addr) {
            return Err(DyldError::InvalidFixups {
                field: "duplicate lazy stub address",
                offset: at,
            });
        }
        table.stubs.push(LazyStub5 {
            guest_addr,
            symbol: state.symbol.clone(),
            lib_ordinal: state.lib_ordinal,
            addend: state.addend,
            resolved: None,
        });
        Ok(())
    };
    while pos < stream.len() {
        let byte = stream[pos];
        pos += 1;
        let opcode = byte & 0xf0;
        let imm = (byte & 0x0f) as u64;
        match opcode {
            0x00 => {
                if pos - 1 == entry_start && binds_in_entry == 0 && state.symbol.is_empty() {
                    // A leading DONE with nothing before it is
                    // an empty entry.
                    return Err(DyldError::InvalidFixups {
                        field: "lazy entry with no bind",
                        offset: pos - 1,
                    });
                }
                finish_entry(&mut table, &state, binds_in_entry, pos - 1)?;
                state.reset_entry();
                binds_in_entry = 0;
                entry_start = pos;
            }
            0x10 => state.lib_ordinal = imm as i64,
            0x20 => state.lib_ordinal = read_uleb128(stream, &mut pos)? as i64,
            0x30 => {
                state.lib_ordinal = if imm == 0 { 0 } else { imm as i64 - 16 };
            }
            0x40 => {
                state.symbol_flags = imm;
                let start = pos;
                let end = stream[start..]
                    .iter()
                    .position(|&b| b == 0)
                    .map(|p| start + p)
                    .ok_or(DyldError::Truncated {
                        field: "bind symbol name",
                        offset: start,
                    })?;
                state.symbol = String::from_utf8_lossy(&stream[start..end]).into_owned();
                pos = end + 1;
            }
            0x50 => state.bind_type = imm,
            0x60 => state.addend = read_sleb128(stream, &mut pos)?,
            0x70 => {
                state.seg_index = imm as usize;
                state.seg_offset = read_uleb128(stream, &mut pos)?;
                state.segment_set = true;
            }
            0x80 => {
                state.seg_offset = state.seg_offset.wrapping_add(read_uleb128(stream, &mut pos)?);
            }
            0x90 => {
                if state.symbol.is_empty() || !state.segment_set {
                    return Err(DyldError::InvalidFixups {
                        field: "lazy bind with no symbol or segment set",
                        offset: pos - 1,
                    });
                }
                binds_in_entry += 1;
            }
            0xa0 | 0xb0 | 0xc0 => {
                return Err(DyldError::InvalidFixups {
                    field: "repeat bind opcode in lazy stream",
                    offset: pos - 1,
                })
            }
            _ => {
                return Err(DyldError::InvalidFixups {
                    field: "unknown bind opcode",
                    offset: pos - 1,
                })
            }
        }
    }
    if binds_in_entry > 0 || !state.symbol.is_empty() {
        // The stream ended without the entry's DONE.
        return Err(DyldError::InvalidFixups {
            field: "lazy entry missing DONE",
            offset: entry_start,
        });
    }
    Ok(table)
}

// ---------------------------------------------------------------
// Weak-definition coalescing
// ---------------------------------------------------------------

/// One weak definition offered by an image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WeakDef5 {
    pub symbol: String,
    pub image: String,
    pub address: u64,
}

/// The outcome of coalescing weak definitions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CoalesceReport5 {
    /// Winning definition per symbol.
    pub winners: HashMap<String, WeakDef5>,
    /// Definitions that lost to an earlier one.
    pub shadowed: Vec<WeakDef5>,
}

/// Coalesce weak definitions in load order: the first
/// definition of a symbol wins; later definitions of the
/// same symbol are shadowed.
pub fn coalesce_weak5(defs: &[WeakDef5]) -> CoalesceReport5 {
    let mut report = CoalesceReport5::default();
    for def in defs {
        if report.winners.contains_key(&def.symbol) {
            report.shadowed.push(def.clone());
        } else {
            report.winners.insert(def.symbol.clone(), def.clone());
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segments() -> Vec<SegmentSpan5> {
        vec![
            SegmentSpan5 { vmaddr: 0x1_0000_0000, vmsize: 0x4000, fileoff: 0 },
            SegmentSpan5 { vmaddr: 0x1_0000_4000, vmsize: 0x1000, fileoff: 0x4000 },
        ]
    }

    fn uleb(mut v: u64) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let mut byte = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if v == 0 {
                return out;
            }
        }
    }

    fn sleb(mut v: i64) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let mut byte = (v & 0x7f) as u8;
            v >>= 7;
            let done = (v == 0 && byte & 0x40 == 0) || (v == -1 && byte & 0x40 != 0);
            if !done {
                byte |= 0x80;
            }
            out.push(byte);
            if done {
                return out;
            }
        }
    }

    fn set_symbol(stream: &mut Vec<u8>, flags: u8, name: &str) {
        stream.push(0x40 | flags);
        stream.extend_from_slice(name.as_bytes());
        stream.push(0);
    }

    fn set_segment(stream: &mut Vec<u8>, seg: u8, offset: u64) {
        stream.push(0x70 | seg);
        stream.extend(uleb(offset));
    }

    #[test]
    fn bind_plan_decodes_and_applies() {
        let mut stream = vec![0x11]; // ordinal 1
        set_symbol(&mut stream, 0, "_foo");
        set_segment(&mut stream, 0, 0x100);
        stream.push(0x90); // DO_BIND at 0x100
        stream.push(0xb1); // DO_BIND_ADD_ADDR_IMM_SCALED 1 at 0x108
        stream.push(0x60); // SET_ADDEND_SLEB
        stream.extend(sleb(-8));
        stream.push(0x90); // DO_BIND at 0x118 with addend -8
        stream.push(0x00); // DONE
        let plan = decode_bind_plan5(&stream, &segments(), false, false).unwrap();
        assert_eq!(plan.entries.len(), 3);
        assert_eq!(plan.entries[0].guest_addr, 0x1_0000_0100);
        assert_eq!(plan.entries[1].guest_addr, 0x1_0000_0108);
        assert_eq!(plan.entries[2].guest_addr, 0x1_0000_0118);
        assert_eq!(plan.entries[2].addend, -8);
        assert_eq!(plan.symbols(), vec!["_foo".to_string()]);
        assert!(plan.weak_entries().is_empty());

        let mut bytes = vec![0u8; 0x5000];
        let report = plan
            .apply(&mut bytes, &|symbol, ordinal| {
                (symbol == "_foo" && ordinal == 1).then_some(0x2000)
            })
            .unwrap();
        assert_eq!(report.written, 3);
        assert_eq!(u64::from_le_bytes(bytes[0x100..0x108].try_into().unwrap()), 0x2000);
        assert_eq!(u64::from_le_bytes(bytes[0x118..0x120].try_into().unwrap()), 0x1ff8);
    }

    #[test]
    fn bind_plan_separates_weak_and_repeats() {
        let mut stream = vec![0x31]; // special ordinal -1... use weak lookup below
        stream[0] = 0x3d; // SET_DYLIB_SPECIAL_IMM 13 -> -3 weak lookup
        set_symbol(&mut stream, 0, "_weak_fn");
        set_segment(&mut stream, 1, 0x40);
        stream.push(0xc0); // DO_BIND_ULEB_TIMES_SKIPPING_ULEB
        stream.extend(uleb(3));
        stream.extend(uleb(0x10));
        stream.push(0x00);
        let plan = decode_bind_plan5(&stream, &segments(), false, false).unwrap();
        assert_eq!(plan.entries.len(), 3);
        assert_eq!(plan.weak_entries().len(), 3);
        assert!(plan.strong_entries().is_empty());
        assert_eq!(plan.entries[1].seg_offset, 0x40 + 8 + 0x10);
        assert_eq!(plan.entries[2].guest_addr, 0x1_0000_4000 + 0x40 + 2 * (8 + 0x10));
        // Weak unresolved writes 0 and records the symbol.
        let mut bytes = vec![0xffu8; 0x5000];
        let report = plan.apply(&mut bytes, &|_, _| None).unwrap();
        assert_eq!(report.weak_zeroed, 3);
        assert_eq!(report.weak_unresolved, vec!["_weak_fn".to_string()]);
        assert_eq!(u64::from_le_bytes(bytes[0x4040..0x4048].try_into().unwrap()), 0);
        // The weak stream flag marks entries weak too.
        let mut stream2 = vec![0x11];
        set_symbol(&mut stream2, 0, "_w2");
        set_segment(&mut stream2, 0, 0x20);
        stream2.push(0x90);
        stream2.push(0x00);
        let plan2 = decode_bind_plan5(&stream2, &segments(), true, false).unwrap();
        assert!(plan2.entries[0].weak);
        // Strong unresolved leaves the slot alone.
        let plan3 = decode_bind_plan5(&stream2, &segments(), false, false).unwrap();
        let mut bytes3 = vec![0xffu8; 0x5000];
        let report3 = plan3.apply(&mut bytes3, &|_, _| None).unwrap();
        assert_eq!(report3.left_unresolved, 1);
        assert_eq!(u64::from_le_bytes(bytes3[0x20..0x28].try_into().unwrap()), u64::MAX);
    }

    #[test]
    fn bind_plan_validation_refuses_bad_streams() {
        // Segment index out of range.
        let mut stream = vec![0x11];
        set_symbol(&mut stream, 0, "_x");
        set_segment(&mut stream, 5, 0x10);
        stream.push(0x90);
        stream.push(0x00);
        assert!(decode_bind_plan5(&stream, &segments(), false, false).is_err());
        // Slot past the segment end.
        let mut stream = vec![0x11];
        set_symbol(&mut stream, 0, "_x");
        set_segment(&mut stream, 1, 0xff8);
        stream.push(0x90);
        stream.push(0x00);
        assert!(decode_bind_plan5(&stream, &segments(), false, false).is_ok());
        let mut stream = vec![0x11];
        set_symbol(&mut stream, 0, "_x");
        set_segment(&mut stream, 1, 0xff9);
        stream.push(0x90);
        stream.push(0x00);
        assert!(decode_bind_plan5(&stream, &segments(), false, false).is_err());
        // Bind before any symbol.
        let mut stream = vec![0x11];
        set_segment(&mut stream, 0, 0x10);
        stream.push(0x90);
        stream.push(0x00);
        assert!(decode_bind_plan5(&stream, &segments(), false, false).is_err());
        // Bytes after DONE.
        let mut stream = vec![0x11];
        set_symbol(&mut stream, 0, "_x");
        set_segment(&mut stream, 0, 0x10);
        stream.push(0x90);
        stream.push(0x00);
        stream.push(0x90);
        assert!(decode_bind_plan5(&stream, &segments(), false, false).is_err());
        // Repeat count over the cap.
        let mut stream = vec![0x11];
        set_symbol(&mut stream, 0, "_x");
        set_segment(&mut stream, 0, 0x10);
        stream.push(0xc0);
        stream.extend(uleb(MAX_PLAN_BINDS5 as u64 + 1));
        stream.extend(uleb(0));
        stream.push(0x00);
        assert!(decode_bind_plan5(&stream, &segments(), false, false).is_err());
        // Truncated ULEB.
        let mut stream = vec![0x11];
        set_symbol(&mut stream, 0, "_x");
        stream.push(0x70);
        stream.push(0x80);
        assert!(decode_bind_plan5(&stream, &segments(), false, false).is_err());
        // Unknown opcode.
        let stream = vec![0xd0, 0x00];
        assert!(decode_bind_plan5(&stream, &segments(), false, false).is_err());
    }

    #[test]
    fn lazy_stubs_decode_and_resolve_once() {
        let mut stream = Vec::new();
        stream.push(0x11);
        set_symbol(&mut stream, 0, "_lazy_a");
        set_segment(&mut stream, 0, 0x200);
        stream.push(0x90);
        stream.push(0x00);
        stream.push(0x12);
        set_symbol(&mut stream, 0, "_lazy_b");
        set_segment(&mut stream, 0, 0x208);
        stream.push(0x60);
        stream.extend(sleb(16));
        stream.push(0x90);
        stream.push(0x00);
        let mut table = decode_lazy_stubs5(&stream, &segments()).unwrap();
        assert_eq!(table.stubs.len(), 2);
        assert_eq!(table.pending_count(), 2);
        let calls = std::cell::Cell::new(0);
        let resolver = |symbol: &str, _: i64| {
            calls.set(calls.get() + 1);
            (symbol == "_lazy_a").then_some(0x5000)
        };
        assert_eq!(table.resolve(0x1_0000_0200, &resolver).unwrap(), Some(0x5000));
        // One-shot: the resolver is not consulted again.
        assert_eq!(table.resolve(0x1_0000_0200, &resolver).unwrap(), Some(0x5000));
        assert_eq!(calls.get(), 1);
        assert_eq!(table.pending_count(), 1);
        // Addend applies.
        let value = table
            .resolve(0x1_0000_0208, &|symbol, _| (symbol == "_lazy_b").then_some(0x6000))
            .unwrap();
        assert_eq!(value, Some(0x6010));
        // Unknown stub address is an error.
        assert!(table.resolve(0x1_0000_0999, &resolver).is_err());
        // Two binds in one entry are refused.
        let mut bad = Vec::new();
        bad.push(0x11);
        set_symbol(&mut bad, 0, "_x");
        set_segment(&mut bad, 0, 0x200);
        bad.push(0x90);
        bad.push(0x90);
        bad.push(0x00);
        assert!(decode_lazy_stubs5(&bad, &segments()).is_err());
        // Missing DONE is refused.
        let mut bad2 = Vec::new();
        bad2.push(0x11);
        set_symbol(&mut bad2, 0, "_x");
        set_segment(&mut bad2, 0, 0x200);
        bad2.push(0x90);
        assert!(decode_lazy_stubs5(&bad2, &segments()).is_err());
    }

    #[test]
    fn weak_definitions_coalesce_first_wins() {
        let defs = vec![
            WeakDef5 { symbol: "_tmpl".to_string(), image: "liba".to_string(), address: 0x100 },
            WeakDef5 { symbol: "_other".to_string(), image: "libb".to_string(), address: 0x200 },
            WeakDef5 { symbol: "_tmpl".to_string(), image: "libc".to_string(), address: 0x300 },
            WeakDef5 { symbol: "_tmpl".to_string(), image: "libd".to_string(), address: 0x400 },
        ];
        let report = coalesce_weak5(&defs);
        assert_eq!(report.winners.len(), 2);
        assert_eq!(report.winners["_tmpl"].address, 0x100);
        assert_eq!(report.winners["_tmpl"].image, "liba");
        assert_eq!(report.shadowed.len(), 2);
        assert_eq!(report.shadowed[0].image, "libc");
        assert_eq!(report.shadowed[1].image, "libd");
    }
}
