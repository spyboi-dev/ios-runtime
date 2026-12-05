//! Round 13: lazy binding stubs with one-shot resolution state,
//! weak definition coalescing with common-symbol merging,
//! arm64e chained-fixup pointer authentication verification.

use std::collections::HashMap;

// ---------- Lazy binding stubs ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StubState13 {
    Unresolved,
    Resolving,
    Resolved(u64),
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stub13 {
    pub slot_addr: u64,
    pub ordinal: i64,
    pub symbol: String,
    pub addend: i64,
    pub weak: bool,
    pub state: StubState13,
    pub calls: u64,
    pub attempts: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LazyError13 {
    UnknownStub(usize),
    Reentrant(usize),
    Unresolved { symbol: String, ordinal: i64 },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LazyStats13 {
    pub resolutions: u64,
    pub retries: u64,
    pub weak_zeros: u64,
    pub direct_calls: u64,
    pub failures: u64,
}

/// The address every unresolved stub slot holds: the lazy binder
/// entry point. Resolved slots hold the target instead.
pub const LAZY_BINDER_ADDR_13: u64 = 0x1_0000_0000;

/// Encode the three-instruction arm64 lazy stub:
/// `adrp x16, slot_page; ldr x16, [x16, slot_off]; br x16`.
/// Returns the instruction words in execution order.
pub fn stub_code13(stub_addr: u64, slot_addr: u64) -> [u32; 3] {
    let page_delta = ((slot_addr & !0xfff) as i64 - (stub_addr & !0xfff) as i64) >> 12;
    let immlo = (page_delta & 0x3) as u32;
    let immhi = ((page_delta >> 2) & 0x7ffff) as u32;
    let adrp = 0x9000_0010 | (immlo << 29) | (immhi << 5);
    let slot_off = ((slot_addr & 0xfff) >> 3) as u32;
    let ldr = 0xf940_0210 | (slot_off << 10);
    let br = 0xd61f_0200;
    [adrp, ldr, br]
}

/// Lazy stub table with an explicit resolution state machine.
/// The first call through a stub moves it Unresolved ->
/// Resolving -> Resolved and patches the slot; later calls go
/// direct. A resolver that re-enters the same stub is refused. A
/// failed strong resolution leaves the stub retryable; a failed
/// weak resolution binds 0 permanently.
#[derive(Debug, Default)]
pub struct LazyStubTable13 {
    stubs: Vec<Stub13>,
    pub stats: LazyStats13,
}

impl LazyStubTable13 {
    pub fn new13() -> Self {
        Self::default()
    }

    pub fn add_stub13(
        &mut self,
        slot_addr: u64,
        ordinal: i64,
        symbol: &str,
        addend: i64,
        weak: bool,
    ) -> usize {
        self.stubs.push(Stub13 {
            slot_addr,
            ordinal,
            symbol: symbol.to_string(),
            addend,
            weak,
            state: StubState13::Unresolved,
            calls: 0,
            attempts: 0,
        });
        self.stubs.len() - 1
    }

    pub fn stub13(&self, index: usize) -> Option<&Stub13> {
        self.stubs.get(index)
    }

    /// What the slot currently holds: the binder address before
    /// resolution, the target after.
    pub fn slot_value13(&self, index: usize) -> Option<u64> {
        self.stubs.get(index).map(|s| match s.state {
            StubState13::Resolved(addr) => addr,
            _ => LAZY_BINDER_ADDR_13,
        })
    }

    /// Call through a stub. `resolver` maps (ordinal, symbol) to
    /// a target address. The resolver receives the table mutably
    /// so re-entrant calls are observable and refused.
    pub fn call13(
        &mut self,
        index: usize,
        resolver: &mut dyn FnMut(&mut LazyStubTable13, i64, &str) -> Option<u64>,
    ) -> Result<u64, LazyError13> {
        let stub = self.stubs.get_mut(index).ok_or(LazyError13::UnknownStub(index))?;
        stub.calls += 1;
        match stub.state {
            StubState13::Resolved(addr) => {
                self.stats.direct_calls += 1;
                Ok(addr)
            }
            StubState13::Resolving => Err(LazyError13::Reentrant(index)),
            StubState13::Unresolved | StubState13::Failed => {
                let retry = stub.state == StubState13::Failed;
                stub.state = StubState13::Resolving;
                stub.attempts += 1;
                let (ordinal, symbol, addend, weak) = (
                    stub.ordinal,
                    stub.symbol.clone(),
                    stub.addend,
                    stub.weak,
                );
                if retry {
                    self.stats.retries += 1;
                }
                match resolver(self, ordinal, &symbol) {
                    Some(target) => {
                        let addr = target.wrapping_add(addend as u64);
                        self.stubs[index].state = StubState13::Resolved(addr);
                        self.stats.resolutions += 1;
                        Ok(addr)
                    }
                    None if weak => {
                        self.stubs[index].state = StubState13::Resolved(0);
                        self.stats.weak_zeros += 1;
                        self.stats.resolutions += 1;
                        Ok(0)
                    }
                    None => {
                        self.stubs[index].state = StubState13::Failed;
                        self.stats.failures += 1;
                        Err(LazyError13::Unresolved { symbol, ordinal })
                    }
                }
            }
        }
    }
}

// ---------- Weak coalescing with commons ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefKind13 {
    Strong,
    Weak,
    /// Tentative definition (common symbol): merged across
    /// images at the largest size and alignment.
    Common { size: u64, align: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Definition13 {
    pub image: String,
    pub symbol: String,
    pub kind: DefKind13,
    pub addr: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoalescedSymbol13 {
    pub symbol: String,
    pub winner_image: String,
    pub addr: u64,
    pub kind: DefKind13,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CoalesceReport13 {
    pub winners: Vec<CoalescedSymbol13>,
    pub commons_merged: usize,
    pub commons_overridden: usize,
    pub multiple_definitions: Vec<String>,
    pub weak_definitions_shadowed: usize,
}

/// Coalesce definitions in load order. The first strong
/// definition wins over everything; failing that, the first weak
/// definition; failing that, common symbols merge into one
/// allocation at the largest size and alignment, placed
/// deterministically from `common_base`. A strong or weak
/// definition overrides commons, which are then reported as
/// overridden rather than allocated. Two strong definitions of
/// one symbol are a multiple-definition error; the first still
/// wins so binding can proceed for reporting.
pub fn coalesce13(defs: &[Definition13], common_base: u64) -> CoalesceReport13 {
    let mut order: Vec<String> = Vec::new();
    let mut by_symbol: HashMap<String, Vec<&Definition13>> = HashMap::new();
    for def in defs {
        if !by_symbol.contains_key(&def.symbol) {
            order.push(def.symbol.clone());
        }
        by_symbol.entry(def.symbol.clone()).or_default().push(def);
    }
    let mut report = CoalesceReport13::default();
    let mut common_cursor = common_base;
    for symbol in order {
        let group = &by_symbol[&symbol];
        let strongs: Vec<&&Definition13> =
            group.iter().filter(|d| d.kind == DefKind13::Strong).collect();
        let weaks: Vec<&&Definition13> =
            group.iter().filter(|d| d.kind == DefKind13::Weak).collect();
        let commons: Vec<&&Definition13> = group
            .iter()
            .filter(|d| matches!(d.kind, DefKind13::Common { .. }))
            .collect();
        if strongs.len() > 1 {
            report.multiple_definitions.push(symbol.clone());
        }
        if let Some(winner) = strongs.first() {
            report.weak_definitions_shadowed += weaks.len();
            report.commons_overridden += commons.len();
            report.winners.push(CoalescedSymbol13 {
                symbol,
                winner_image: winner.image.clone(),
                addr: winner.addr,
                kind: DefKind13::Strong,
            });
        } else if let Some(winner) = weaks.first() {
            report.weak_definitions_shadowed += weaks.len() - 1;
            report.commons_overridden += commons.len();
            report.winners.push(CoalescedSymbol13 {
                symbol,
                winner_image: winner.image.clone(),
                addr: winner.addr,
                kind: DefKind13::Weak,
            });
        } else {
            let size = commons
                .iter()
                .map(|d| match d.kind {
                    DefKind13::Common { size, .. } => size,
                    _ => 0,
                })
                .max()
                .unwrap_or(0);
            let align = commons
                .iter()
                .map(|d| match d.kind {
                    DefKind13::Common { align, .. } => align,
                    _ => 1,
                })
                .max()
                .unwrap_or(1)
                .max(1);
            common_cursor = common_cursor.div_ceil(align) * align;
            let addr = common_cursor;
            common_cursor += size;
            if commons.len() > 1 {
                report.commons_merged += commons.len() - 1;
            }
            report.winners.push(CoalescedSymbol13 {
                symbol,
                winner_image: commons[0].image.clone(),
                addr,
                kind: DefKind13::Common { size, align },
            });
        }
    }
    report
}

/// Bind a weak import against a coalescing report: the winner's
/// address, or 0 when the symbol has no definition.
pub fn bind_weak_import13(report: &CoalesceReport13, symbol: &str) -> u64 {
    report
        .winners
        .iter()
        .find(|w| w.symbol == symbol)
        .map(|w| w.addr)
        .unwrap_or(0)
}

// ---------- Chained-fixup pointer authentication ----------

/// arm64e chained pointer layout used by this round: bit 63
/// bind, bits 51..63 authentication code (12 bits), bits 46..51
/// next stride in 8-byte units, bits 44..46 key, bit 43
/// addrDiv, bits 35..43 diversity, bits 0..35 target offset.
/// Signing folds target, key, diversity, and (when addrDiv) the
/// slot address into the authentication code.
pub const PAC_TARGET_MASK_13: u64 = (1 << 35) - 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacKey13 {
    Ia = 0,
    Ib = 1,
    Da = 2,
    Db = 3,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthEntry13 {
    pub target: u64,
    pub key: PacKey13,
    pub diversity: u16,
    pub addr_div: bool,
    pub next: u64,
    pub bind: bool,
    pub pac: u16,
}

fn pac_hash13(target: u64, key: PacKey13, diversity: u16, slot_addr: u64, addr_div: bool) -> u16 {
    // Splitmix-style mixing; the model needs collision resistance
    // across key/diversity/slot changes, not cryptographic strength.
    let mut x = target ^ ((key as u64) << 56) ^ ((diversity as u64) << 16);
    if addr_div {
        x ^= slot_addr.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^= x >> 31;
    (x >> 16) as u16
}

/// Pack an authenticated chained pointer for storage at
/// `slot_addr`.
pub fn sign13(
    target: u64,
    key: PacKey13,
    diversity: u16,
    addr_div: bool,
    next: u64,
    bind: bool,
    slot_addr: u64,
) -> u64 {
    let pac = pac_hash13(target & PAC_TARGET_MASK_13, key, diversity, slot_addr, addr_div);
    let mut word = target & PAC_TARGET_MASK_13;
    word |= (diversity as u64 & 0xff) << 35;
    if addr_div {
        word |= 1 << 43;
    }
    word |= (key as u64) << 44;
    word |= (next & 0x1f) << 46;
    word |= ((pac & 0xfff) as u64) << 51;
    if bind {
        word |= 1 << 63;
    }
    word
}

/// Decode a chained pointer word into its fields.
pub fn decode13(word: u64) -> AuthEntry13 {
    let key = match (word >> 44) & 0x3 {
        0 => PacKey13::Ia,
        1 => PacKey13::Ib,
        2 => PacKey13::Da,
        _ => PacKey13::Db,
    };
    AuthEntry13 {
        target: word & PAC_TARGET_MASK_13,
        key,
        diversity: ((word >> 35) & 0xff) as u16,
        addr_div: word & (1 << 43) != 0,
        next: (word >> 46) & 0x1f,
        bind: word & (1 << 63) != 0,
        pac: ((word >> 51) & 0xfff) as u16,
    }
}

/// Authenticate a word at its slot: recompute the PAC and
/// compare. Returns the stripped target on success.
pub fn authenticate13(word: u64, slot_addr: u64) -> Option<u64> {
    let entry = decode13(word);
    let expect = pac_hash13(
        entry.target,
        entry.key,
        entry.diversity,
        slot_addr,
        entry.addr_div,
    ) & 0xfff;
    if expect == entry.pac {
        Some(entry.target)
    } else {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PacFault13 {
    /// Authenticates under a different key than recorded.
    KeyMismatch { slot: u64, recorded: PacKey13, actual: PacKey13 },
    /// Authenticates at a different slot: the image moved
    /// without re-signing.
    StaleSlot { slot: u64 },
    /// Does not authenticate under any key at this slot.
    BadSignature { slot: u64 },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PacReport13 {
    pub authenticated: usize,
    pub plain: usize,
    pub faults: Vec<PacFault13>,
}

/// Verify a set of chained-pointer slots after a slide: each
/// authenticated entry must authenticate at its current slot.
/// Faults are classified: key confusion (authenticates under
/// another key), stale slot (authenticates at the pre-slide
/// slot), or a bad signature. Entries with diversity 0 and no
/// addrDiv under key Ia still authenticate; plain rebases are
/// marked by `auth_mask` selecting which slots are signed.
pub fn verify_chain13(
    slots: &[(u64, u64)],
    auth_mask: &[bool],
    slide: u64,
) -> PacReport13 {
    let mut report = PacReport13::default();
    for (i, (slot, word)) in slots.iter().enumerate() {
        if !auth_mask.get(i).copied().unwrap_or(false) {
            report.plain += 1;
            continue;
        }
        if authenticate13(*word, *slot).is_some() {
            report.authenticated += 1;
            continue;
        }
        let entry = decode13(*word);
        // Key confusion?
        let mut classified = None;
        for key in [PacKey13::Ia, PacKey13::Ib, PacKey13::Da, PacKey13::Db] {
            if key == entry.key {
                continue;
            }
            let expect = pac_hash13(entry.target, key, entry.diversity, *slot, entry.addr_div)
                & 0xfff;
            if expect == entry.pac {
                classified = Some(PacFault13::KeyMismatch {
                    slot: *slot,
                    recorded: entry.key,
                    actual: key,
                });
                break;
            }
        }
        if classified.is_none() && entry.addr_div && slide != 0 {
            let old_slot = slot.wrapping_sub(slide);
            if authenticate13(*word, old_slot).is_some() {
                classified = Some(PacFault13::StaleSlot { slot: *slot });
            }
        }
        report
            .faults
            .push(classified.unwrap_or(PacFault13::BadSignature { slot: *slot }));
    }
    report
}

/// Re-sign a word for a new slot and slide: strip, add the
/// slide to the target, sign again at the new slot.
pub fn resign13(word: u64, new_slot: u64, slide: u64) -> u64 {
    let entry = decode13(word);
    sign13(
        entry.target.wrapping_add(slide),
        entry.key,
        entry.diversity,
        entry.addr_div,
        entry.next,
        entry.bind,
        new_slot,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // ----- lazy stubs -----

    #[test]
    fn stub_code_encodes_adrp_ldr_br() {
        let code = stub_code13(0x1_0000_0000, 0x1_0000_8000);
        assert_eq!(code[2], 0xd61f_0200);
        // adrp x16 with page delta 8: immlo=0, immhi=2.
        assert_eq!(code[0], 0x9000_0010 | (2 << 5));
        // ldr x16, [x16, 0]
        assert_eq!(code[1], 0xf940_0210);
        let code = stub_code13(0x1000, 0x2040);
        assert_eq!(code[1], 0xf940_0210 | (8 << 10));
    }

    #[test]
    fn first_call_resolves_later_calls_go_direct() {
        let mut table = LazyStubTable13::new13();
        let idx = table.add_stub13(0x8000, 1, "_foo", 16, false);
        assert_eq!(table.slot_value13(idx), Some(LAZY_BINDER_ADDR_13));
        let mut resolver = |_: &mut LazyStubTable13, ordinal: i64, symbol: &str| {
            assert_eq!(ordinal, 1);
            assert_eq!(symbol, "_foo");
            Some(0x5000)
        };
        assert_eq!(table.call13(idx, &mut resolver), Ok(0x5010));
        assert_eq!(table.slot_value13(idx), Some(0x5010));
        assert_eq!(table.call13(idx, &mut resolver), Ok(0x5010));
        assert_eq!(table.stats.resolutions, 1);
        assert_eq!(table.stats.direct_calls, 1);
        assert_eq!(table.stub13(idx).unwrap().attempts, 1);
        assert_eq!(table.stub13(idx).unwrap().calls, 2);
    }

    #[test]
    fn weak_lazy_binds_zero_strong_retries() {
        let mut table = LazyStubTable13::new13();
        let weak = table.add_stub13(0x8000, -3, "_maybe", 0, true);
        let strong = table.add_stub13(0x8008, 1, "_later", 0, false);
        let mut none = |_: &mut LazyStubTable13, _: i64, _: &str| None;
        assert_eq!(table.call13(weak, &mut none), Ok(0));
        assert_eq!(table.stats.weak_zeros, 1);
        assert_eq!(
            table.call13(strong, &mut none),
            Err(LazyError13::Unresolved {
                symbol: "_later".into(),
                ordinal: 1
            })
        );
        assert_eq!(table.stub13(strong).unwrap().state, StubState13::Failed);
        let mut some = |_: &mut LazyStubTable13, _: i64, _: &str| Some(0x9000);
        assert_eq!(table.call13(strong, &mut some), Ok(0x9000));
        assert_eq!(table.stats.retries, 1);
        assert_eq!(table.stats.failures, 1);
    }

    #[test]
    fn reentrant_resolution_is_refused() {
        let mut table = LazyStubTable13::new13();
        let idx = table.add_stub13(0x8000, 1, "_self", 0, false);
        let mut resolver = |t: &mut LazyStubTable13, _: i64, _: &str| {
            let inner = t.call13(idx, &mut |_, _, _| Some(0x1));
            assert_eq!(inner, Err(LazyError13::Reentrant(idx)));
            Some(0x7000)
        };
        assert_eq!(table.call13(idx, &mut resolver), Ok(0x7000));
        assert_eq!(
            table.call13(99, &mut |_, _, _| Some(0)),
            Err(LazyError13::UnknownStub(99))
        );
    }

    // ----- coalescing -----

    fn def13(image: &str, symbol: &str, kind: DefKind13, addr: u64) -> Definition13 {
        Definition13 {
            image: image.to_string(),
            symbol: symbol.to_string(),
            kind,
            addr,
        }
    }

    #[test]
    fn first_strong_wins_and_shadows_weaks() {
        let defs = vec![
            def13("A", "_f", DefKind13::Weak, 0x100),
            def13("B", "_f", DefKind13::Strong, 0x200),
            def13("C", "_f", DefKind13::Strong, 0x300),
            def13("A", "_g", DefKind13::Weak, 0x110),
            def13("B", "_g", DefKind13::Weak, 0x210),
        ];
        let report = coalesce13(&defs, 0x1_0000);
        assert_eq!(report.winners.len(), 2);
        assert_eq!(report.winners[0].addr, 0x200);
        assert_eq!(report.winners[0].winner_image, "B");
        assert_eq!(report.winners[1].addr, 0x110);
        assert_eq!(report.multiple_definitions, vec!["_f".to_string()]);
        assert_eq!(report.weak_definitions_shadowed, 2);
        assert_eq!(bind_weak_import13(&report, "_g"), 0x110);
        assert_eq!(bind_weak_import13(&report, "_missing"), 0);
    }

    #[test]
    fn commons_merge_at_largest_size_and_alignment() {
        let defs = vec![
            def13("A", "_buf", DefKind13::Common { size: 24, align: 8 }, 0),
            def13("B", "_buf", DefKind13::Common { size: 64, align: 16 }, 0),
            def13("A", "_x", DefKind13::Common { size: 4, align: 4 }, 0),
        ];
        let report = coalesce13(&defs, 0x1_0004);
        assert_eq!(report.commons_merged, 1);
        let buf = &report.winners[0];
        assert_eq!(buf.addr, 0x1_0010);
        assert_eq!(buf.kind, DefKind13::Common { size: 64, align: 16 });
        assert_eq!(report.winners[1].addr, 0x1_0050);
    }

    #[test]
    fn definitions_override_commons() {
        let defs = vec![
            def13("A", "_v", DefKind13::Common { size: 8, align: 8 }, 0),
            def13("B", "_v", DefKind13::Weak, 0x400),
        ];
        let report = coalesce13(&defs, 0x1_0000);
        assert_eq!(report.winners[0].addr, 0x400);
        assert_eq!(report.commons_overridden, 1);
        assert_eq!(report.commons_merged, 0);
    }

    // ----- pointer authentication -----

    #[test]
    fn sign_and_authenticate_round_trip() {
        let word = sign13(0x1234, PacKey13::Ia, 0x42, true, 4, false, 0x8000);
        assert_eq!(authenticate13(word, 0x8000), Some(0x1234));
        assert_eq!(authenticate13(word, 0x8008), None);
        let entry = decode13(word);
        assert_eq!(entry.key, PacKey13::Ia);
        assert_eq!(entry.diversity, 0x42);
        assert_eq!(entry.next, 4);
        assert!(entry.addr_div);
        assert!(!entry.bind);
        // Without addrDiv the slot does not matter.
        let word = sign13(0x1234, PacKey13::Db, 0x07, false, 0, true, 0x8000);
        assert_eq!(authenticate13(word, 0x9000), Some(0x1234));
        assert!(decode13(word).bind);
    }

    #[test]
    fn verify_classifies_stale_slots_and_key_confusion() {
        let slide = 0x4000u64;
        let good = sign13(0x100, PacKey13::Ia, 1, true, 0, false, 0x8000 + slide);
        let stale = sign13(0x200, PacKey13::Ia, 2, true, 0, false, 0x8008);
        // Signed with Ib but recorded as Ia: forge by signing with
        // Ib then flipping the recorded key bits to Ia.
        let mut confused = sign13(0x300, PacKey13::Ib, 3, true, 0, false, 0x8010 + slide);
        confused &= !(0x3u64 << 44);
        let slots = vec![
            (0x8000 + slide, good),
            (0x8008 + slide, stale),
            (0x8010 + slide, confused),
            (0x8018 + slide, 0xdead),
        ];
        let report = verify_chain13(&slots, &[true, true, true, false], slide);
        assert_eq!(report.authenticated, 1);
        assert_eq!(report.plain, 1);
        assert_eq!(report.faults.len(), 2);
        assert_eq!(
            report.faults[0],
            PacFault13::StaleSlot { slot: 0x8008 + slide }
        );
        assert_eq!(
            report.faults[1],
            PacFault13::KeyMismatch {
                slot: 0x8010 + slide,
                recorded: PacKey13::Ia,
                actual: PacKey13::Ib
            }
        );
    }

    #[test]
    fn resign_moves_signature_to_new_slot() {
        let word = sign13(0x100, PacKey13::Da, 9, true, 2, false, 0x8000);
        let moved = resign13(word, 0xc000, 0x4000);
        assert_eq!(authenticate13(moved, 0xc000), Some(0x4100));
        assert_eq!(authenticate13(moved, 0x8000), None);
        let report = verify_chain13(&[(0xc000, moved)], &[true], 0x4000);
        assert_eq!(report.authenticated, 1);
        assert!(report.faults.is_empty());
    }

    #[test]
    fn bad_signature_reported_when_nothing_matches() {
        let word = sign13(0x100, PacKey13::Ia, 1, false, 0, false, 0x8000) ^ 0x10;
        let report = verify_chain13(&[(0x8000, word)], &[true], 0);
        assert_eq!(report.authenticated, 0);
        assert_eq!(
            report.faults,
            vec![PacFault13::BadSignature { slot: 0x8000 }]
        );
    }
}
