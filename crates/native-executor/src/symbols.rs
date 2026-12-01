//! Symbol resolution for stack unwinding, round 2.
//!
//! Milestone 51. The plain `unwind` walk returns raw return
//! addresses; this adds names. A `SymbolTable` maps address
//! ranges to symbol names, `unwind_named` attaches the name of
//! the function each frame belongs to, and
//! `validate_frame_chain` checks the chain itself: frame
//! pointers must be 16-byte aligned and strictly increasing
//! toward the caller, and return addresses must be nonzero. A
//! broken chain is reported with the frame where it broke,
//! instead of silently returning a short walk.

use super::{unwind, GuestState};

/// One symbol: a half-open address range `[addr, addr + size)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    pub addr: u64,
    pub size: u64,
}

/// Address ranges with names, kept sorted by address.
#[derive(Debug, Default, Clone)]
pub struct SymbolTable {
    symbols: Vec<Symbol>,
}

impl SymbolTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a symbol. Zero-size symbols never match a lookup.
    pub fn add(&mut self, name: &str, addr: u64, size: u64) {
        self.symbols.push(Symbol {
            name: name.to_string(),
            addr,
            size,
        });
        self.symbols.sort_unstable_by_key(|s| s.addr);
    }

    /// How many symbols are in the table.
    pub fn len(&self) -> usize {
        self.symbols.len()
    }

    pub fn is_empty(&self) -> bool {
        self.symbols.is_empty()
    }

    /// Name of the symbol whose range contains `addr`, or None.
    /// When ranges overlap, the symbol with the latest start
    /// address wins.
    pub fn lookup(&self, addr: u64) -> Option<&str> {
        let idx = self
            .symbols
            .partition_point(|s| s.addr <= addr)
            .checked_sub(1)?;
        let sym = &self.symbols[idx];
        if sym.size > 0 && addr < sym.addr.saturating_add(sym.size) {
            Some(sym.name.as_str())
        } else {
            None
        }
    }

    /// Name of the symbol starting exactly at `addr`, or None.
    pub fn lookup_exact(&self, addr: u64) -> Option<&str> {
        self.symbols
            .iter()
            .find(|s| s.addr == addr)
            .map(|s| s.name.as_str())
    }
}

/// One unwound frame with its symbol name, when known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedFrame {
    pub pc: u64,
    pub fp: u64,
    pub symbol: Option<String>,
}

/// Walk the frame chain and name each frame from the symbol
/// table.
pub fn unwind_named(
    state: &GuestState,
    read_word: &dyn Fn(u64) -> Option<u64>,
    symbols: &SymbolTable,
    max_frames: usize,
) -> Vec<NamedFrame> {
    unwind(state, read_word, max_frames)
        .iter()
        .map(|f| NamedFrame {
            pc: f.pc,
            fp: f.fp,
            symbol: symbols.lookup(f.pc).map(|s| s.to_string()),
        })
        .collect()
}

/// Check the frame chain: every frame pointer must be 16-byte
/// aligned and strictly increasing toward the caller, and every
/// return address must be nonzero. Returns the frame count on
/// success, or a message naming the first broken frame.
pub fn validate_frame_chain(
    state: &GuestState,
    read_word: &dyn Fn(u64) -> Option<u64>,
    max_frames: usize,
) -> Result<usize, String> {
    if max_frames == 0 {
        return Ok(0);
    }
    if state.link_register() == 0 {
        return Err("frame 0 has a zero return address".to_string());
    }
    let mut fp = state.frame_pointer();
    let mut count = 1;
    while fp != 0 && count < max_frames {
        if fp % 16 != 0 {
            return Err(format!(
                "frame {count} has a misaligned frame pointer 0x{fp:x}"
            ));
        }
        let next_fp = match read_word(fp) {
            Some(v) => v,
            None => break,
        };
        let lr = match read_word(fp + 8) {
            Some(v) => v,
            None => break,
        };
        if lr == 0 {
            return Err(format!("frame {count} has a zero return address"));
        }
        count += 1;
        if next_fp == 0 {
            break;
        }
        if next_fp <= fp {
            return Err(format!(
                "frame {count} frame pointer 0x{next_fp:x} does not advance past 0x{fp:x}"
            ));
        }
        fp = next_fp;
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory(words: &[(u64, u64)]) -> impl Fn(u64) -> Option<u64> + '_ {
        move |addr| {
            words
                .iter()
                .find(|(a, _)| *a == addr)
                .map(|(_, v)| *v)
        }
    }

    #[test]
    fn lookup_matches_ranges_and_boundaries() {
        let mut table = SymbolTable::new();
        table.add("main", 0x1000, 0x100);
        table.add("helper", 0x1100, 0x80);
        table.add("empty", 0x2000, 0);
        assert_eq!(table.lookup(0x1000), Some("main"));
        assert_eq!(table.lookup(0x10ff), Some("main"));
        assert_eq!(table.lookup(0x1100), Some("helper"));
        assert_eq!(table.lookup(0x117f), Some("helper"));
        assert_eq!(table.lookup(0x1180), None);
        assert_eq!(table.lookup(0x0fff), None);
        assert_eq!(table.lookup(0x2000), None);
        assert_eq!(table.lookup_exact(0x1000), Some("main"));
        assert_eq!(table.lookup_exact(0x1001), None);
        assert_eq!(table.len(), 3);
    }

    #[test]
    fn unwind_named_resolves_frames() {
        let mut table = SymbolTable::new();
        table.add("main", 0x1000, 0x100);
        table.add("helper", 0x1100, 0x80);
        // fp 0x7000 -> [fp 0x7100, lr 0x1120]; fp 0x7100 -> [0, lr 0x1040].
        let read = memory(&[
            (0x7000, 0x7100),
            (0x7008, 0x1120),
            (0x7100, 0),
            (0x7108, 0x1040),
        ]);
        let mut state = GuestState {
            regs: [0; 31],
            sp: 0x8000,
            pc: 0x1000,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        state.set_x(29, 0x7000);
        state.set_x(30, 0x1180);
        let frames = unwind_named(&state, &read, &table, 8);
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0].pc, 0x1180);
        assert_eq!(frames[0].symbol, None);
        assert_eq!(frames[1].pc, 0x1120);
        assert_eq!(frames[1].symbol.as_deref(), Some("helper"));
        assert_eq!(frames[2].pc, 0x1040);
        assert_eq!(frames[2].symbol.as_deref(), Some("main"));
        assert_eq!(validate_frame_chain(&state, &read, 8).unwrap(), 3);
    }

    #[test]
    fn validate_frame_chain_catches_bad_chains() {
        // Misaligned frame pointer.
        let read = memory(&[(0x7001, 0), (0x7009, 0x1000)]);
        let mut state = GuestState {
            regs: [0; 31],
            sp: 0x8000,
            pc: 0x1000,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        state.set_x(29, 0x7001);
        state.set_x(30, 0x1000);
        assert!(validate_frame_chain(&state, &read, 8).is_err());
        // Frame pointer that goes backwards.
        let read = memory(&[(0x7000, 0x6ff0), (0x7008, 0x1000)]);
        state.set_x(29, 0x7000);
        assert!(validate_frame_chain(&state, &read, 8).is_err());
        // Zero return address in the current frame.
        state.set_x(30, 0);
        assert!(validate_frame_chain(&state, &read, 8).is_err());
        // Zero frames allowed.
        state.set_x(30, 0x1000);
        assert_eq!(validate_frame_chain(&state, &read, 0).unwrap(), 0);
    }
}
