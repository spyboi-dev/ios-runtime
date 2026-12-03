//! Swift round 10 (Milestone 98): value witness table
//! layout with extra inhabitants, protocol conformance
//! caching with negative entries, checked continuation
//! resume ordering, and single-payload enum tags in spare
//! bits.
//!
//! A value witness table records a type's size, stride,
//! alignment, and extra inhabitant count: bit patterns
//! that never occur in a valid value and that enums use
//! to encode empty cases without growing. `Optional<T>`
//! spends one extra inhabitant on `.none` when the
//! payload has any; otherwise a tag byte is appended and
//! the enum gains the tag byte's spare values as new
//! extra inhabitants. A single-payload enum with several
//! empty cases spends extra inhabitants first, then tag
//! bytes.
//!
//! When the payload type has spare bits (bits that are
//! always zero, such as the high bits of a pointer), the
//! enum tag combines spare-bit patterns with extra
//! inhabitants: with `k` spare bits and `xi` extra
//! inhabitants there are `(xi + 1) * 2^k - 1` encodable
//! empty cases, the remaining combination (spare bits
//! zero over a real payload) being the payload case
//! itself. This round encodes and decodes
//! that scheme over a 64-bit payload word whose extra
//! inhabitants are its low values.
//!
//! Protocol conformance lookup caches both answers: a
//! missing conformance is cached as a negative entry, and
//! registering a conformance invalidates the negative
//! entry for exactly that (type, protocol) pair.
//!
//! Checked continuations resume exactly once: a second
//! resume is the trap `withCheckedContinuation` raises,
//! modeled here as a typed error. Resumed values drain
//! in resume order, and cancellation marks the
//! continuation so the resumed task can observe it.

use std::collections::HashMap;

// ---------------------------------------------------------------
// Value witness table layout
// ---------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Vwt10 {
    pub size: usize,
    pub stride: usize,
    pub alignment: usize,
    pub extra_inhabitants: u64,
}

pub fn stride_for10(size: usize, alignment: usize) -> usize {
    let alignment = alignment.max(1);
    size.div_ceil(alignment) * alignment
}

impl Vwt10 {
    pub fn new(size: usize, alignment: usize, extra_inhabitants: u64) -> Self {
        Self {
            size,
            stride: stride_for10(size, alignment),
            alignment,
            extra_inhabitants,
        }
    }
}

/// Extra inhabitants of a class reference: null and the
/// low addresses no object can occupy. Capped at
/// `u32::MAX` in this model; the real count is larger
/// than any enum can spend.
pub const POINTER_EXTRA_INHABITANTS10: u64 = u32::MAX as u64;

pub fn pointer_vwt10() -> Vwt10 {
    Vwt10::new(8, 8, POINTER_EXTRA_INHABITANTS10)
}

pub fn bool_vwt10() -> Vwt10 {
    // One byte, values 0 and 1 valid: 254 extra inhabitants.
    Vwt10::new(1, 1, 254)
}

/// `Optional<T>`: spends one extra inhabitant on `.none`
/// when available; otherwise appends a tag byte whose
/// unused values become 255 extra inhabitants.
pub fn optional_vwt10(payload: &Vwt10) -> Vwt10 {
    enum_vwt10(payload, 1)
}

/// A single-payload enum with `empty_cases` payload-free
/// cases. Empty cases spend extra inhabitants first; the
/// remainder need tag bytes (one byte holds 255 further
/// cases beyond the payload-present value 0).
pub fn enum_vwt10(payload: &Vwt10, empty_cases: u64) -> Vwt10 {
    if empty_cases <= payload.extra_inhabitants {
        return Vwt10 {
            extra_inhabitants: payload.extra_inhabitants - empty_cases,
            ..*payload
        };
    }
    let remaining = empty_cases - payload.extra_inhabitants;
    let tag_bytes = remaining.div_ceil(255) as usize;
    let size = payload.size + tag_bytes;
    // Tag bytes hold `remaining` cases; the values left
    // over in the last tag byte are extra inhabitants.
    let capacity = tag_bytes as u64 * 255;
    Vwt10 {
        size,
        stride: stride_for10(size, payload.alignment),
        alignment: payload.alignment,
        extra_inhabitants: capacity - remaining,
    }
}

/// How many empty cases a payload can encode with no
/// spare bits and no growth.
pub fn free_empty_cases10(payload: &Vwt10) -> u64 {
    payload.extra_inhabitants
}

// ---------------------------------------------------------------
// Single-payload enum tags in spare bits
// ---------------------------------------------------------------

/// What a payload word decodes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnumTag10 {
    Payload,
    Empty(u64),
}

/// Number of empty cases encodable in a payload word
/// with `spare_bits` always-zero bits and `xi` extra
/// inhabitants, without growing the enum:
/// `(xi + 1) * 2^spare_bits - 1`.
pub fn spare_capacity10(spare_bits: u32, xi: u64) -> u64 {
    (xi + 1).saturating_mul(1u64 << spare_bits.min(63)) - 1
}

/// Encode empty case `index` (0-based) into a payload
/// word. Combinations of spare-bit pattern and
/// inhabitant slot enumerate `spare * (xi + 1) + slot`;
/// the combination `spare = 0, slot = xi` (combined value
/// `xi`) is the payload case itself, so empty indices
/// skip it. Slot `xi` means the payload bits hold a
/// non-inhabitant pattern (modeled as the value `xi`
/// itself, the first valid payload value). Returns
/// `None` past capacity.
pub fn encode_empty10(index: u64, spare_mask: u64, xi: u64) -> Option<u64> {
    let spare_bits = spare_mask.count_ones();
    if index >= spare_capacity10(spare_bits, xi) {
        return None;
    }
    let combined = if index < xi { index } else { index + 1 };
    let spare_value = combined / (xi + 1);
    let inhabitant = combined % (xi + 1);
    // Scatter spare_value into the mask's bit positions.
    let mut word = inhabitant;
    let mut remaining = spare_value;
    let mut mask = spare_mask;
    while mask != 0 {
        let bit = mask.trailing_zeros();
        if remaining & 1 == 1 {
            word |= 1u64 << bit;
        }
        remaining >>= 1;
        mask &= mask - 1;
    }
    Some(word)
}

/// Decode a payload word: gather the spare bits, read
/// the inhabitant slot from the payload bits (values
/// below `xi` are extra inhabitants; anything else is a
/// real payload), and combine.
pub fn decode_tag10(word: u64, spare_mask: u64, xi: u64) -> EnumTag10 {
    let mut spare_value = 0u64;
    let mut position = 0u32;
    let mut mask = spare_mask;
    while mask != 0 {
        let bit = mask.trailing_zeros();
        if word & (1u64 << bit) != 0 {
            spare_value |= 1u64 << position;
        }
        position += 1;
        mask &= mask - 1;
    }
    let payload_bits = word & !spare_mask;
    let inhabitant = if payload_bits < xi { payload_bits } else { xi };
    let combined = spare_value * (xi + 1) + inhabitant;
    if combined == xi {
        EnumTag10::Payload
    } else if combined < xi {
        EnumTag10::Empty(combined)
    } else {
        EnumTag10::Empty(combined - 1)
    }
}

// ---------------------------------------------------------------
// Protocol conformance cache
// ---------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConformanceStats10 {
    pub hits: usize,
    pub negative_hits: usize,
    pub misses: usize,
    pub registrations: usize,
    pub invalidations: usize,
}

/// Conformance lookup with positive and negative caching.
/// Registering a conformance invalidates the negative
/// entry for that pair, so a lookup that missed before
/// registration hits after it.
#[derive(Debug, Default)]
pub struct ConformanceCache10 {
    conformances: HashMap<(u64, u64), u64>, // (type, protocol) -> witness table
    cache: HashMap<(u64, u64), Option<u64>>,
    stats: ConformanceStats10,
}

impl ConformanceCache10 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stats(&self) -> ConformanceStats10 {
        self.stats
    }

    pub fn register10(&mut self, type_id: u64, protocol_id: u64, witness_table: u64) {
        self.conformances
            .insert((type_id, protocol_id), witness_table);
        self.stats.registrations += 1;
        if self.cache.remove(&(type_id, protocol_id)).is_some() {
            self.stats.invalidations += 1;
        }
    }

    /// Look up a conformance, caching the answer either
    /// way.
    pub fn lookup10(&mut self, type_id: u64, protocol_id: u64) -> Option<u64> {
        let key = (type_id, protocol_id);
        if let Some(cached) = self.cache.get(&key) {
            match cached {
                Some(_) => self.stats.hits += 1,
                None => self.stats.negative_hits += 1,
            }
            return *cached;
        }
        self.stats.misses += 1;
        let found = self.conformances.get(&key).copied();
        self.cache.insert(key, found);
        found
    }

    /// Whether the pair's answer is currently cached, and
    /// whether it is a negative entry.
    pub fn cached10(&self, type_id: u64, protocol_id: u64) -> Option<bool> {
        self.cache
            .get(&(type_id, protocol_id))
            .map(|entry| entry.is_none())
    }

    /// Drop every cached answer (the runtime does this
    /// when new metadata registers in bulk).
    pub fn flush10(&mut self) {
        self.stats.invalidations += self.cache.len();
        self.cache.clear();
    }
}

// ---------------------------------------------------------------
// Checked continuations
// ---------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContinuationError10 {
    /// Resuming a continuation twice traps in the real
    /// runtime; here it is a typed error.
    DoubleResume,
    Unknown,
    Duplicate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContinuationState10 {
    Suspended,
    Resumed,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ContinuationStats10 {
    pub suspended: usize,
    pub resumed: usize,
    pub double_resume_refusals: usize,
    pub cancellations: usize,
}

/// Checked continuations: each suspends once, resumes
/// exactly once with a value or an error, and resumed
/// results drain in resume order.
#[derive(Debug, Default)]
pub struct ContinuationQueue10 {
    states: HashMap<u64, ContinuationState10>,
    cancelled: HashMap<u64, bool>,
    resumed: Vec<(u64, Result<u64, u64>)>,
    stats: ContinuationStats10,
}

impl ContinuationQueue10 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stats(&self) -> ContinuationStats10 {
        self.stats
    }

    pub fn suspend10(&mut self, id: u64) -> Result<(), ContinuationError10> {
        if self.states.contains_key(&id) {
            return Err(ContinuationError10::Duplicate);
        }
        self.states.insert(id, ContinuationState10::Suspended);
        self.cancelled.insert(id, false);
        self.stats.suspended += 1;
        Ok(())
    }

    fn resume_common(
        &mut self,
        id: u64,
        result: Result<u64, u64>,
    ) -> Result<(), ContinuationError10> {
        match self.states.get(&id) {
            None => Err(ContinuationError10::Unknown),
            Some(ContinuationState10::Resumed) => {
                self.stats.double_resume_refusals += 1;
                Err(ContinuationError10::DoubleResume)
            }
            Some(ContinuationState10::Suspended) => {
                self.states.insert(id, ContinuationState10::Resumed);
                self.resumed.push((id, result));
                self.stats.resumed += 1;
                Ok(())
            }
        }
    }

    pub fn resume10(&mut self, id: u64, value: u64) -> Result<(), ContinuationError10> {
        self.resume_common(id, Ok(value))
    }

    pub fn resume_throwing10(
        &mut self,
        id: u64,
        error: u64,
    ) -> Result<(), ContinuationError10> {
        self.resume_common(id, Err(error))
    }

    /// Mark a continuation's task cancelled. Cancellation
    /// does not resume the continuation; the resumed task
    /// observes it through `was_cancelled10`.
    pub fn cancel10(&mut self, id: u64) -> Result<(), ContinuationError10> {
        if !self.states.contains_key(&id) {
            return Err(ContinuationError10::Unknown);
        }
        self.cancelled.insert(id, true);
        self.stats.cancellations += 1;
        Ok(())
    }

    pub fn was_cancelled10(&self, id: u64) -> bool {
        self.cancelled.get(&id).copied().unwrap_or(false)
    }

    pub fn is_suspended10(&self, id: u64) -> bool {
        self.states.get(&id) == Some(&ContinuationState10::Suspended)
    }

    /// Drain resumed results in resume order.
    pub fn drain_resumed10(&mut self) -> Vec<(u64, Result<u64, u64>)> {
        std::mem::take(&mut self.resumed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stride_rounds_up_to_alignment() {
        assert_eq!(stride_for10(0, 8), 0);
        assert_eq!(stride_for10(1, 8), 8);
        assert_eq!(stride_for10(9, 8), 16);
        assert_eq!(stride_for10(12, 4), 12);
        assert_eq!(Vwt10::new(5, 4, 0).stride, 8);
    }

    #[test]
    fn optional_spends_extra_inhabitant() {
        let opt = optional_vwt10(&pointer_vwt10());
        assert_eq!(opt.size, 8);
        assert_eq!(opt.stride, 8);
        assert_eq!(opt.extra_inhabitants, POINTER_EXTRA_INHABITANTS10 - 1);
        let opt_bool = optional_vwt10(&bool_vwt10());
        assert_eq!(opt_bool.size, 1);
        assert_eq!(opt_bool.extra_inhabitants, 253);
    }

    #[test]
    fn optional_without_inhabitants_appends_tag_byte() {
        let payload = Vwt10::new(4, 4, 0); // e.g. Int32
        let opt = optional_vwt10(&payload);
        assert_eq!(opt.size, 5);
        assert_eq!(opt.stride, 8);
        assert_eq!(opt.extra_inhabitants, 254);
        // Nested optional spends the tag byte's inhabitants
        // before growing again.
        let opt2 = optional_vwt10(&opt);
        assert_eq!(opt2.size, 5);
        assert_eq!(opt2.extra_inhabitants, 253);
    }

    #[test]
    fn enum_spends_inhabitants_then_tag_bytes() {
        let payload = Vwt10::new(1, 1, 254); // Bool
        let e = enum_vwt10(&payload, 254);
        assert_eq!(e.size, 1);
        assert_eq!(e.extra_inhabitants, 0);
        let e = enum_vwt10(&payload, 255);
        assert_eq!(e.size, 2);
        assert_eq!(e.extra_inhabitants, 254);
        let e = enum_vwt10(&payload, 254 + 255 + 1);
        assert_eq!(e.size, 3);
        assert_eq!(e.extra_inhabitants, 254);
        assert_eq!(free_empty_cases10(&payload), 254);
    }

    #[test]
    fn spare_capacity_formula() {
        assert_eq!(spare_capacity10(0, 0), 0);
        assert_eq!(spare_capacity10(0, 5), 5);
        assert_eq!(spare_capacity10(2, 0), 3);
        assert_eq!(spare_capacity10(2, 3), 15);
        assert_eq!(spare_capacity10(1, 1), 3);
    }

    #[test]
    fn spare_bit_tags_round_trip() {
        // High two bits spare, 3 extra inhabitants.
        let mask = 0b11u64 << 62;
        for index in 0..spare_capacity10(2, 3) {
            let word = encode_empty10(index, mask, 3).expect("in capacity");
            assert_eq!(decode_tag10(word, mask, 3), EnumTag10::Empty(index));
        }
        assert_eq!(encode_empty10(15, mask, 3), None);
        // A real payload word (spare bits zero, payload
        // value not an inhabitant) decodes as payload.
        assert_eq!(decode_tag10(0x1234, mask, 3), EnumTag10::Payload);
        assert_eq!(decode_tag10(0, mask, 3), EnumTag10::Empty(0));
    }

    #[test]
    fn spare_bits_without_inhabitants() {
        // 3 spare bits, no extra inhabitants: 7 empty
        // cases, payload distinguished by all-zero spare.
        let mask = 0b111u64 << 61;
        for index in 0..7 {
            let word = encode_empty10(index, mask, 0).expect("in capacity");
            assert_eq!(decode_tag10(word, mask, 0), EnumTag10::Empty(index));
        }
        assert_eq!(decode_tag10(42, mask, 0), EnumTag10::Payload);
        assert_eq!(encode_empty10(7, mask, 0), None);
    }

    #[test]
    fn conformance_negative_cache_and_invalidation() {
        let mut c = ConformanceCache10::new();
        assert_eq!(c.lookup10(1, 2), None);
        assert_eq!(c.cached10(1, 2), Some(true));
        assert_eq!(c.lookup10(1, 2), None);
        assert_eq!(c.stats().negative_hits, 1);
        assert_eq!(c.stats().misses, 1);
        // Registration invalidates the negative entry.
        c.register10(1, 2, 77);
        assert_eq!(c.cached10(1, 2), None);
        assert_eq!(c.lookup10(1, 2), Some(77));
        assert_eq!(c.lookup10(1, 2), Some(77));
        assert_eq!(c.stats().hits, 1);
        assert_eq!(c.stats().invalidations, 1);
    }

    #[test]
    fn conformance_flush_clears_cache_not_conformances() {
        let mut c = ConformanceCache10::new();
        c.register10(1, 2, 77);
        assert_eq!(c.lookup10(1, 2), Some(77));
        c.flush10();
        assert_eq!(c.cached10(1, 2), None);
        // Still registered: the next lookup misses the
        // cache and finds it.
        assert_eq!(c.lookup10(1, 2), Some(77));
        assert_eq!(c.stats().misses, 2);
    }

    #[test]
    fn continuation_resumes_exactly_once() {
        let mut q = ContinuationQueue10::new();
        q.suspend10(1).unwrap();
        assert_eq!(q.suspend10(1), Err(ContinuationError10::Duplicate));
        q.resume10(1, 42).unwrap();
        assert_eq!(q.resume10(1, 43), Err(ContinuationError10::DoubleResume));
        assert_eq!(
            q.resume_throwing10(1, 9),
            Err(ContinuationError10::DoubleResume)
        );
        assert_eq!(q.resume10(99, 1), Err(ContinuationError10::Unknown));
        assert_eq!(q.stats().double_resume_refusals, 2);
    }

    #[test]
    fn continuation_drain_follows_resume_order() {
        let mut q = ContinuationQueue10::new();
        for id in 1..=3 {
            q.suspend10(id).unwrap();
        }
        q.resume10(3, 30).unwrap();
        q.resume_throwing10(1, 7).unwrap();
        q.resume10(2, 20).unwrap();
        assert_eq!(
            q.drain_resumed10(),
            vec![(3, Ok(30)), (1, Err(7)), (2, Ok(20))]
        );
        assert!(q.drain_resumed10().is_empty());
    }

    #[test]
    fn continuation_cancellation_is_observable_not_resuming() {
        let mut q = ContinuationQueue10::new();
        q.suspend10(1).unwrap();
        q.cancel10(1).unwrap();
        assert!(q.was_cancelled10(1));
        assert!(q.is_suspended10(1));
        q.resume10(1, 5).unwrap();
        assert!(q.was_cancelled10(1));
        assert_eq!(q.cancel10(99), Err(ContinuationError10::Unknown));
        assert_eq!(q.stats().cancellations, 1);
    }
}
