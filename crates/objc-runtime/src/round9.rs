//! ObjC round 9 (Milestone 98): tagged pointer encoding,
//! weak reference zeroing, autorelease pool drain
//! ordering, and method-list uniquing across categories.
//!
//! On arm64 a tagged pointer sets bit 63, carries a
//! three-bit tag in bits 62..60, and stores its payload in
//! the low 60 bits. Small integers fit when they are
//! 60-bit signed values; short strings fit in the compact
//! form `NSTaggedPointerString` uses, five bits per
//! character from a 32-character alphabet, up to nine
//! characters, with the length in the top payload bits.
//! Values that do not fit are refused so the caller falls
//! back to a heap object, exactly the decision the real
//! runtime makes.
//!
//! Weak references zero when their object deallocates:
//! every weak slot naming the dead object reads nil from
//! then on, storing a weak reference to a dead object
//! stores nil, and `objc_loadWeakRetained` promotes a
//! live weak reference to a strong one (recorded as a
//! retain) or returns nil for a dead one.
//!
//! Autorelease pools nest. `objc_autoreleasePoolPop`
//! drains only the top pool, releasing its objects in
//! reverse order of autorelease (the pool page pops from
//! its top), and the same object autoreleased twice is
//! released twice. Autoreleasing with no pool on the
//! stack is the leak the real runtime logs; here it is a
//! counted refusal.
//!
//! Method lists unique across categories: category lists
//! are searched before the class's own list and later
//! loads before earlier ones, so the last list in load
//! order defining a selector provides the effective IMP
//! and every earlier definition is shadowed. Uniquing
//! reports the winner and every shadowed definition with
//! its source.

use std::collections::HashMap;

// ---------------------------------------------------------------
// Tagged pointers (arm64 layout)
// ---------------------------------------------------------------

pub const TAGGED_BIT9: u64 = 1 << 63;
pub const TAG_SMALL_INT9: u64 = 0;
pub const TAG_SMALL_STRING9: u64 = 2;

/// The 32-character alphabet of the compact string form:
/// lowercase letters, space, and the punctuation short
/// identifiers commonly carry.
pub const SMALL_STRING_ALPHABET9: [u8; 32] = *b"abcdefghijklmnopqrstuvwxyz .-_/:";

pub fn is_tagged9(pointer: u64) -> bool {
    pointer & TAGGED_BIT9 != 0
}

/// The three-bit tag of a tagged pointer, or `None` for a
/// heap pointer.
pub fn tag_of9(pointer: u64) -> Option<u64> {
    if is_tagged9(pointer) {
        Some((pointer >> 60) & 0x7)
    } else {
        None
    }
}

pub fn payload9(pointer: u64) -> u64 {
    pointer & ((1u64 << 60) - 1)
}

/// Encode a small integer. Refused outside the 60-bit
/// signed range, where `NSNumber` would allocate.
pub fn encode_small_int9(value: i64) -> Option<u64> {
    const MIN: i64 = -(1i64 << 59);
    const MAX: i64 = (1i64 << 59) - 1;
    if !(MIN..=MAX).contains(&value) {
        return None;
    }
    Some(TAGGED_BIT9 | (TAG_SMALL_INT9 << 60) | ((value as u64) & ((1u64 << 60) - 1)))
}

pub fn decode_small_int9(pointer: u64) -> Option<i64> {
    if tag_of9(pointer) != Some(TAG_SMALL_INT9) {
        return None;
    }
    let raw = payload9(pointer);
    // Sign-extend from bit 59.
    if raw & (1u64 << 59) != 0 {
        Some(raw as i64 - (1i64 << 60))
    } else {
        Some(raw as i64)
    }
}

fn alphabet_index9(byte: u8) -> Option<u64> {
    SMALL_STRING_ALPHABET9
        .iter()
        .position(|&c| c == byte)
        .map(|i| i as u64)
}

/// Encode a short string in the compact form: length in
/// payload bits 59..56, characters at five bits each from
/// bit 55 down, spare low bits zero. Refused past nine
/// characters or outside the alphabet.
pub fn encode_small_string9(text: &str) -> Option<u64> {
    let bytes = text.as_bytes();
    if bytes.len() > 9 {
        return None;
    }
    let mut payload = (bytes.len() as u64) << 56;
    for (i, &byte) in bytes.iter().enumerate() {
        let index = alphabet_index9(byte)?;
        payload |= index << (51 - 5 * i);
    }
    Some(TAGGED_BIT9 | (TAG_SMALL_STRING9 << 60) | payload)
}

pub fn decode_small_string9(pointer: u64) -> Option<String> {
    if tag_of9(pointer) != Some(TAG_SMALL_STRING9) {
        return None;
    }
    let payload = payload9(pointer);
    let len = (payload >> 56) as usize;
    if len > 9 {
        return None;
    }
    // Spare bits below the last character must be zero.
    if len > 0 {
        let lowest_used = 51 - 5 * (len - 1);
        if payload & ((1u64 << lowest_used) - 1) != 0 {
            return None;
        }
    }
    let mut out = String::with_capacity(len);
    for i in 0..len {
        let index = ((payload >> (51 - 5 * i)) & 0x1f) as usize;
        out.push(SMALL_STRING_ALPHABET9[index] as char);
    }
    Some(out)
}

// ---------------------------------------------------------------
// Weak reference zeroing
// ---------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WeakStats9 {
    pub stored: usize,
    pub stored_nil_dead: usize,
    pub zeroed: usize,
    pub retained_loads: usize,
    pub nil_loads: usize,
}

/// Weak slots over a set of live objects. Deallocating an
/// object zeroes every slot naming it.
#[derive(Debug, Default)]
pub struct WeakTable9 {
    alive: HashMap<u64, bool>,
    retains: HashMap<u64, u64>,
    slots: HashMap<u64, Option<u64>>,
    stats: WeakStats9,
}

impl WeakTable9 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stats(&self) -> WeakStats9 {
        self.stats
    }

    pub fn register_object9(&mut self, object: u64) {
        self.alive.insert(object, true);
        self.retains.entry(object).or_insert(0);
    }

    pub fn is_alive9(&self, object: u64) -> bool {
        self.alive.get(&object).copied().unwrap_or(false)
    }

    pub fn retain_count9(&self, object: u64) -> u64 {
        self.retains.get(&object).copied().unwrap_or(0)
    }

    /// `objc_storeWeak`: stores the object when it is
    /// alive; storing a dead (or unknown) object stores
    /// nil and reports `false`.
    pub fn store_weak9(&mut self, slot: u64, object: u64) -> bool {
        if self.is_alive9(object) {
            self.slots.insert(slot, Some(object));
            self.stats.stored += 1;
            true
        } else {
            self.slots.insert(slot, None);
            self.stats.stored_nil_dead += 1;
            false
        }
    }

    /// `objc_loadWeak`: the object, or nil once it has
    /// deallocated.
    pub fn load_weak9(&mut self, slot: u64) -> Option<u64> {
        match self.slots.get(&slot).copied().flatten() {
            Some(object) if self.is_alive9(object) => Some(object),
            _ => {
                self.stats.nil_loads += 1;
                None
            }
        }
    }

    /// `objc_loadWeakRetained`: like `load_weak9`, but a
    /// live result is retained (the retain is recorded).
    pub fn load_weak_retained9(&mut self, slot: u64) -> Option<u64> {
        let object = self.load_weak9(slot)?;
        *self.retains.entry(object).or_insert(0) += 1;
        self.stats.retained_loads += 1;
        Some(object)
    }

    /// Deallocate an object: every weak slot naming it
    /// zeroes. Returns how many slots were zeroed.
    pub fn dealloc9(&mut self, object: u64) -> usize {
        self.alive.insert(object, false);
        let mut zeroed = 0;
        for slot in self.slots.values_mut() {
            if *slot == Some(object) {
                *slot = None;
                zeroed += 1;
            }
        }
        self.stats.zeroed += zeroed;
        zeroed
    }

    pub fn weak_count9(&self, object: u64) -> usize {
        self.slots.values().filter(|s| **s == Some(object)).count()
    }
}

// ---------------------------------------------------------------
// Autorelease pool drain ordering
// ---------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoolError9 {
    /// Autorelease with no pool on the stack.
    NoPool,
    /// Pop with no pool on the stack.
    EmptyStack,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PoolStats9 {
    pub pushes: usize,
    pub pops: usize,
    pub autoreleases: usize,
    pub releases: usize,
    pub no_pool_refusals: usize,
}

/// Nested autorelease pools. A pop drains only the top
/// pool, in reverse order of autorelease.
#[derive(Debug, Default)]
pub struct PoolStack9 {
    pools: Vec<Vec<u64>>,
    stats: PoolStats9,
}

impl PoolStack9 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stats(&self) -> PoolStats9 {
        self.stats
    }

    pub fn depth9(&self) -> usize {
        self.pools.len()
    }

    pub fn push_pool9(&mut self) -> usize {
        self.pools.push(Vec::new());
        self.stats.pushes += 1;
        self.pools.len()
    }

    /// Autorelease into the top pool. The same object may
    /// be autoreleased repeatedly; each entry releases
    /// once at drain.
    pub fn autorelease9(&mut self, object: u64) -> Result<(), PoolError9> {
        match self.pools.last_mut() {
            Some(pool) => {
                pool.push(object);
                self.stats.autoreleases += 1;
                Ok(())
            }
            None => {
                self.stats.no_pool_refusals += 1;
                Err(PoolError9::NoPool)
            }
        }
    }

    pub fn pending9(&self) -> usize {
        self.pools.last().map_or(0, |p| p.len())
    }

    /// Pop the top pool and return its objects in release
    /// order: reverse order of autorelease.
    pub fn pop_pool9(&mut self) -> Result<Vec<u64>, PoolError9> {
        let pool = self.pools.pop().ok_or(PoolError9::EmptyStack)?;
        self.stats.pops += 1;
        self.stats.releases += pool.len();
        Ok(pool.into_iter().rev().collect())
    }
}

// ---------------------------------------------------------------
// Method-list uniquing across categories
// ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MethodEntry9 {
    pub selector: String,
    pub imp: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MethodList9 {
    /// The class or category the list came from.
    pub source: String,
    pub methods: Vec<MethodEntry9>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shadowed9 {
    pub selector: String,
    pub winner_source: String,
    pub loser_source: String,
    pub loser_imp: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Uniqued9 {
    /// Effective methods in first-appearance order of
    /// their selectors.
    pub effective: Vec<MethodEntry9>,
    pub shadowed: Vec<Shadowed9>,
}

/// Unique method lists given in load order (the class's
/// own list first, then categories in load order). The
/// last list defining a selector wins, matching the
/// runtime's search order; within one list the first
/// definition wins. Every losing definition is reported
/// as shadowed.
pub fn unique_methods9(lists: &[MethodList9]) -> Uniqued9 {
    // Winner per selector: scan lists last-to-first,
    // first hit in that scan wins.
    let mut winners: HashMap<&str, (usize, &MethodEntry9)> = HashMap::new();
    for (list_index, list) in lists.iter().enumerate().rev() {
        for entry in &list.methods {
            winners
                .entry(entry.selector.as_str())
                .or_insert((list_index, entry));
        }
    }
    let mut effective = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for list in lists {
        for entry in &list.methods {
            if !seen.contains(&entry.selector.as_str()) {
                seen.push(entry.selector.as_str());
                let (_, winner) = winners[entry.selector.as_str()];
                effective.push(winner.clone());
            }
        }
    }
    let mut shadowed = Vec::new();
    for (list_index, list) in lists.iter().enumerate() {
        for entry in &list.methods {
            let (winner_index, winner) = winners[entry.selector.as_str()];
            let is_winner = winner_index == list_index && winner.imp == entry.imp;
            if !is_winner {
                shadowed.push(Shadowed9 {
                    selector: entry.selector.clone(),
                    winner_source: lists[winner_index].source.clone(),
                    loser_source: list.source.clone(),
                    loser_imp: entry.imp,
                });
            }
        }
    }
    Uniqued9 {
        effective,
        shadowed,
    }
}

pub fn lookup9(uniqued: &Uniqued9, selector: &str) -> Option<u64> {
    uniqued
        .effective
        .iter()
        .find(|e| e.selector == selector)
        .map(|e| e.imp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_int_round_trips_at_range_edges() {
        for value in [0i64, 1, -1, 42, -42, (1i64 << 59) - 1, -(1i64 << 59)] {
            let pointer = encode_small_int9(value).expect("in range");
            assert!(is_tagged9(pointer));
            assert_eq!(tag_of9(pointer), Some(TAG_SMALL_INT9));
            assert_eq!(decode_small_int9(pointer), Some(value));
        }
        assert_eq!(encode_small_int9(1i64 << 59), None);
        assert_eq!(encode_small_int9(-(1i64 << 59) - 1), None);
        assert_eq!(encode_small_int9(i64::MAX), None);
    }

    #[test]
    fn heap_pointers_are_not_tagged() {
        assert!(!is_tagged9(0x0000_0001_2345_6000));
        assert_eq!(tag_of9(0x0000_0001_2345_6000), None);
        assert_eq!(decode_small_int9(0x0000_0001_2345_6000), None);
        assert_eq!(decode_small_string9(0x0000_0001_2345_6000), None);
    }

    #[test]
    fn small_string_round_trips() {
        for text in ["", "a", "hello", "nsobject", "a b-c_d/e", "x:y", "zzzzzzzzz"] {
            let pointer = encode_small_string9(text).expect("encodable");
            assert_eq!(tag_of9(pointer), Some(TAG_SMALL_STRING9));
            assert_eq!(decode_small_string9(pointer).as_deref(), Some(text));
        }
    }

    #[test]
    fn small_string_refusals() {
        assert_eq!(encode_small_string9("0123456789"), None); // too long
        assert_eq!(encode_small_string9("Hello"), None); // uppercase outside alphabet
        assert_eq!(encode_small_string9("abc1"), None); // digit outside alphabet
        // A hand-built pointer with spare bits set is not
        // a valid compact string.
        let bad = TAGGED_BIT9 | (TAG_SMALL_STRING9 << 60) | (1u64 << 56) | 1;
        assert_eq!(decode_small_string9(bad), None);
    }

    #[test]
    fn weak_zeroes_on_dealloc() {
        let mut t = WeakTable9::new();
        t.register_object9(10);
        t.register_object9(11);
        assert!(t.store_weak9(1, 10));
        assert!(t.store_weak9(2, 10));
        assert!(t.store_weak9(3, 11));
        assert_eq!(t.weak_count9(10), 2);
        assert_eq!(t.dealloc9(10), 2);
        assert_eq!(t.load_weak9(1), None);
        assert_eq!(t.load_weak9(2), None);
        assert_eq!(t.load_weak9(3), Some(11));
        assert_eq!(t.stats().zeroed, 2);
    }

    #[test]
    fn store_weak_to_dead_object_stores_nil() {
        let mut t = WeakTable9::new();
        t.register_object9(10);
        t.dealloc9(10);
        assert!(!t.store_weak9(1, 10));
        assert_eq!(t.load_weak9(1), None);
        assert!(!t.store_weak9(2, 999)); // unknown object
        assert_eq!(t.stats().stored_nil_dead, 2);
    }

    #[test]
    fn load_weak_retained_records_retain() {
        let mut t = WeakTable9::new();
        t.register_object9(10);
        t.store_weak9(1, 10);
        assert_eq!(t.load_weak_retained9(1), Some(10));
        assert_eq!(t.retain_count9(10), 1);
        assert_eq!(t.load_weak_retained9(1), Some(10));
        assert_eq!(t.retain_count9(10), 2);
        t.dealloc9(10);
        assert_eq!(t.load_weak_retained9(1), None);
        assert_eq!(t.retain_count9(10), 2);
    }

    #[test]
    fn pool_drains_in_reverse_order() {
        let mut p = PoolStack9::new();
        p.push_pool9();
        p.autorelease9(1).unwrap();
        p.autorelease9(2).unwrap();
        p.autorelease9(3).unwrap();
        assert_eq!(p.pop_pool9().unwrap(), vec![3, 2, 1]);
        assert_eq!(p.stats().releases, 3);
    }

    #[test]
    fn nested_pools_drain_independently() {
        let mut p = PoolStack9::new();
        p.push_pool9();
        p.autorelease9(1).unwrap();
        p.push_pool9();
        p.autorelease9(2).unwrap();
        p.autorelease9(3).unwrap();
        assert_eq!(p.depth9(), 2);
        assert_eq!(p.pop_pool9().unwrap(), vec![3, 2]);
        // The outer pool still holds its object.
        assert_eq!(p.pending9(), 1);
        p.autorelease9(4).unwrap();
        assert_eq!(p.pop_pool9().unwrap(), vec![4, 1]);
    }

    #[test]
    fn pool_refusals_and_duplicate_autorelease() {
        let mut p = PoolStack9::new();
        assert_eq!(p.autorelease9(1), Err(PoolError9::NoPool));
        assert_eq!(p.pop_pool9(), Err(PoolError9::EmptyStack));
        p.push_pool9();
        p.autorelease9(7).unwrap();
        p.autorelease9(7).unwrap();
        // Each autorelease releases once.
        assert_eq!(p.pop_pool9().unwrap(), vec![7, 7]);
        assert_eq!(p.stats().no_pool_refusals, 1);
    }

    fn list(source: &str, methods: &[(&str, u64)]) -> MethodList9 {
        MethodList9 {
            source: source.into(),
            methods: methods
                .iter()
                .map(|(s, imp)| MethodEntry9 {
                    selector: s.to_string(),
                    imp: *imp,
                })
                .collect(),
        }
    }

    #[test]
    fn later_category_wins_and_shadows_class() {
        let lists = vec![
            list("Foo", &[("bar", 100), ("baz", 101)]),
            list("Foo+Cat", &[("bar", 200)]),
        ];
        let uniqued = unique_methods9(&lists);
        assert_eq!(lookup9(&uniqued, "bar"), Some(200));
        assert_eq!(lookup9(&uniqued, "baz"), Some(101));
        assert_eq!(uniqued.shadowed.len(), 1);
        assert_eq!(uniqued.shadowed[0].selector, "bar");
        assert_eq!(uniqued.shadowed[0].winner_source, "Foo+Cat");
        assert_eq!(uniqued.shadowed[0].loser_source, "Foo");
        assert_eq!(uniqued.shadowed[0].loser_imp, 100);
    }

    #[test]
    fn last_of_three_lists_wins() {
        let lists = vec![
            list("Foo", &[("bar", 100)]),
            list("Foo+A", &[("bar", 200), ("qux", 201)]),
            list("Foo+B", &[("bar", 300)]),
        ];
        let uniqued = unique_methods9(&lists);
        assert_eq!(lookup9(&uniqued, "bar"), Some(300));
        assert_eq!(lookup9(&uniqued, "qux"), Some(201));
        assert_eq!(uniqued.shadowed.len(), 2);
        // Effective order follows first appearance.
        assert_eq!(uniqued.effective[0].selector, "bar");
        assert_eq!(uniqued.effective[1].selector, "qux");
    }

    #[test]
    fn first_definition_wins_within_one_list() {
        let lists = vec![list("Foo", &[("bar", 100), ("bar", 101)])];
        let uniqued = unique_methods9(&lists);
        assert_eq!(lookup9(&uniqued, "bar"), Some(100));
        assert_eq!(uniqued.shadowed.len(), 1);
        assert_eq!(uniqued.shadowed[0].loser_imp, 101);
    }

    #[test]
    fn uniquing_empty_and_missing() {
        let uniqued = unique_methods9(&[]);
        assert!(uniqued.effective.is_empty());
        assert_eq!(lookup9(&uniqued, "bar"), None);
        let lists = vec![list("Foo", &[("bar", 100)])];
        let uniqued = unique_methods9(&lists);
        assert!(uniqued.shadowed.is_empty());
        assert_eq!(lookup9(&uniqued, "nope"), None);
    }
}
