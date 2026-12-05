//! Round 16: string bridging and UTF-8 validation, array buffer
//! growth, dictionary hashing and probing, and optional
//! chaining evaluation.
//!
//! UTF-8 decoding rejects overlong forms, encoded surrogates,
//! and values past U+10FFFF with the byte offset of the fault.
//! Grapheme clusters follow the simplified rules guest code
//! depends on: combining marks, variation selectors, and emoji
//! modifiers attach to their base, ZWJ sequences stay together,
//! and regional indicators pair up. Array buffers grow by
//! doubling and copy on write when shared. The dictionary is an
//! open-addressing table with tombstones and a 0.75 load
//! factor. Optional chaining short-circuits: arguments and
//! default values on a nil path never evaluate.

use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Utf8Fault16 {
    Overlong,
    Surrogate,
    OutOfRange,
    Truncated,
    InvalidLead,
    InvalidContinuation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Swift16Error {
    InvalidUtf8 { offset: usize, fault: Utf8Fault16 },
    LoneSurrogate { index: usize },
    InvalidClusterIndex { index: usize },
    IndexOutOfBounds { index: usize, len: usize },
    TrapForceUnwrap { path: String },
    Thrown { message: String },
    UnknownString { id: u64 },
}

impl std::fmt::Display for Swift16Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for Swift16Error {}

fn continuation16(bytes: &[u8], at: usize, lead_at: usize) -> Result<u32, Swift16Error> {
    match bytes.get(at) {
        None => Err(Swift16Error::InvalidUtf8 {
            offset: lead_at,
            fault: Utf8Fault16::Truncated,
        }),
        Some(b) if (0x80..=0xbf).contains(b) => Ok((b & 0x3f) as u32),
        Some(_) => Err(Swift16Error::InvalidUtf8 {
            offset: at,
            fault: Utf8Fault16::InvalidContinuation,
        }),
    }
}

pub fn decode_utf8_16(bytes: &[u8]) -> Result<Vec<u32>, Swift16Error> {
    let mut scalars = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b < 0x80 {
            scalars.push(b as u32);
            i += 1;
        } else if b == 0xc0 || b == 0xc1 {
            return Err(Swift16Error::InvalidUtf8 {
                offset: i,
                fault: Utf8Fault16::Overlong,
            });
        } else if (0xc2..=0xdf).contains(&b) {
            let c1 = continuation16(bytes, i + 1, i)?;
            scalars.push(((b as u32 & 0x1f) << 6) | c1);
            i += 2;
        } else if (0xe0..=0xef).contains(&b) {
            let second = bytes.get(i + 1).copied().ok_or(Swift16Error::InvalidUtf8 {
                offset: i,
                fault: Utf8Fault16::Truncated,
            })?;
            if b == 0xe0 && second < 0xa0 {
                return Err(Swift16Error::InvalidUtf8 {
                    offset: i,
                    fault: Utf8Fault16::Overlong,
                });
            }
            if b == 0xed && second > 0x9f {
                return Err(Swift16Error::InvalidUtf8 {
                    offset: i,
                    fault: Utf8Fault16::Surrogate,
                });
            }
            let c1 = continuation16(bytes, i + 1, i)?;
            let c2 = continuation16(bytes, i + 2, i)?;
            scalars.push(((b as u32 & 0x0f) << 12) | (c1 << 6) | c2);
            i += 3;
        } else if (0xf0..=0xf4).contains(&b) {
            let second = bytes.get(i + 1).copied().ok_or(Swift16Error::InvalidUtf8 {
                offset: i,
                fault: Utf8Fault16::Truncated,
            })?;
            if b == 0xf0 && second < 0x90 {
                return Err(Swift16Error::InvalidUtf8 {
                    offset: i,
                    fault: Utf8Fault16::Overlong,
                });
            }
            if b == 0xf4 && second > 0x8f {
                return Err(Swift16Error::InvalidUtf8 {
                    offset: i,
                    fault: Utf8Fault16::OutOfRange,
                });
            }
            let c1 = continuation16(bytes, i + 1, i)?;
            let c2 = continuation16(bytes, i + 2, i)?;
            let c3 = continuation16(bytes, i + 3, i)?;
            scalars.push(((b as u32 & 0x07) << 18) | (c1 << 12) | (c2 << 6) | c3);
            i += 4;
        } else if b >= 0xf5 {
            return Err(Swift16Error::InvalidUtf8 {
                offset: i,
                fault: Utf8Fault16::OutOfRange,
            });
        } else {
            return Err(Swift16Error::InvalidUtf8 {
                offset: i,
                fault: Utf8Fault16::InvalidContinuation,
            });
        }
    }
    Ok(scalars)
}

pub fn validate_utf8_16(bytes: &[u8]) -> Result<usize, Swift16Error> {
    Ok(decode_utf8_16(bytes)?.len())
}

pub fn encode_utf8_16(scalars: &[u32]) -> Result<Vec<u8>, Swift16Error> {
    let mut out = Vec::new();
    for (index, scalar) in scalars.iter().enumerate() {
        let s = *scalar;
        if (0xd800..=0xdfff).contains(&s) {
            return Err(Swift16Error::InvalidUtf8 {
                offset: index,
                fault: Utf8Fault16::Surrogate,
            });
        }
        if s > 0x10ffff {
            return Err(Swift16Error::InvalidUtf8 {
                offset: index,
                fault: Utf8Fault16::OutOfRange,
            });
        }
        if s < 0x80 {
            out.push(s as u8);
        } else if s < 0x800 {
            out.push(0xc0 | (s >> 6) as u8);
            out.push(0x80 | (s & 0x3f) as u8);
        } else if s < 0x10000 {
            out.push(0xe0 | (s >> 12) as u8);
            out.push(0x80 | ((s >> 6) & 0x3f) as u8);
            out.push(0x80 | (s & 0x3f) as u8);
        } else {
            out.push(0xf0 | (s >> 18) as u8);
            out.push(0x80 | ((s >> 12) & 0x3f) as u8);
            out.push(0x80 | ((s >> 6) & 0x3f) as u8);
            out.push(0x80 | (s & 0x3f) as u8);
        }
    }
    Ok(out)
}

pub fn utf8_to_utf16_16(bytes: &[u8]) -> Result<Vec<u16>, Swift16Error> {
    let scalars = decode_utf8_16(bytes)?;
    let mut units = Vec::new();
    for scalar in scalars {
        if scalar < 0x10000 {
            units.push(scalar as u16);
        } else {
            let v = scalar - 0x10000;
            units.push(0xd800 + (v >> 10) as u16);
            units.push(0xdc00 + (v & 0x3ff) as u16);
        }
    }
    Ok(units)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoneSurrogatePolicy16 {
    Refuse,
    Replace,
}

pub fn utf16_to_scalars16(
    units: &[u16],
    policy: LoneSurrogatePolicy16,
) -> Result<(Vec<u32>, usize), Swift16Error> {
    let mut scalars = Vec::new();
    let mut replacements = 0;
    let mut i = 0;
    while i < units.len() {
        let unit = units[i];
        if (0xd800..=0xdbff).contains(&unit) {
            match units.get(i + 1) {
                Some(next) if (0xdc00..=0xdfff).contains(next) => {
                    let scalar = 0x10000 + (((unit as u32 - 0xd800) << 10) | (*next as u32 - 0xdc00));
                    scalars.push(scalar);
                    i += 2;
                }
                _ => match policy {
                    LoneSurrogatePolicy16::Refuse => {
                        return Err(Swift16Error::LoneSurrogate { index: i })
                    }
                    LoneSurrogatePolicy16::Replace => {
                        scalars.push(0xfffd);
                        replacements += 1;
                        i += 1;
                    }
                },
            }
        } else if (0xdc00..=0xdfff).contains(&unit) {
            match policy {
                LoneSurrogatePolicy16::Refuse => {
                    return Err(Swift16Error::LoneSurrogate { index: i })
                }
                LoneSurrogatePolicy16::Replace => {
                    scalars.push(0xfffd);
                    replacements += 1;
                    i += 1;
                }
            }
        } else {
            scalars.push(unit as u32);
            i += 1;
        }
    }
    Ok((scalars, replacements))
}

pub fn utf16_to_utf8_16(
    units: &[u16],
    policy: LoneSurrogatePolicy16,
) -> Result<(Vec<u8>, usize), Swift16Error> {
    let (scalars, replacements) = utf16_to_scalars16(units, policy)?;
    Ok((encode_utf8_16(&scalars)?, replacements))
}

fn is_combining16(scalar: u32) -> bool {
    matches!(scalar,
        0x0300..=0x036f
        | 0x1ab0..=0x1aff
        | 0x1dc0..=0x1dff
        | 0x20d0..=0x20ff
        | 0xfe20..=0xfe2f)
}

fn is_variation_selector16(scalar: u32) -> bool {
    matches!(scalar, 0xfe00..=0xfe0f | 0xe0100..=0xe01ef)
}

fn is_emoji_modifier16(scalar: u32) -> bool {
    (0x1f3fb..=0x1f3ff).contains(&scalar)
}

fn is_regional_indicator16(scalar: u32) -> bool {
    (0x1f1e6..=0x1f1ff).contains(&scalar)
}

const ZWJ16: u32 = 0x200d;

/// Cluster ranges as (start, end) scalar index pairs.
pub fn grapheme_clusters16(scalars: &[u32]) -> Vec<(usize, usize)> {
    let mut clusters = Vec::new();
    let mut i = 0;
    while i < scalars.len() {
        let start = i;
        i += 1;
        if is_regional_indicator16(scalars[start])
            && i < scalars.len()
            && is_regional_indicator16(scalars[i])
        {
            i += 1;
        }
        loop {
            if i >= scalars.len() {
                break;
            }
            let next = scalars[i];
            if is_combining16(next) || is_variation_selector16(next) || is_emoji_modifier16(next) {
                i += 1;
            } else if next == ZWJ16 && i + 1 < scalars.len() {
                i += 2;
            } else {
                break;
            }
        }
        clusters.push((start, i));
    }
    clusters
}

pub fn cluster_count16(bytes: &[u8]) -> Result<usize, Swift16Error> {
    Ok(grapheme_clusters16(&decode_utf8_16(bytes)?).len())
}

pub fn cluster_slice16(
    bytes: &[u8],
    start_cluster: usize,
    end_cluster: usize,
) -> Result<Vec<u8>, Swift16Error> {
    let scalars = decode_utf8_16(bytes)?;
    let clusters = grapheme_clusters16(&scalars);
    if start_cluster > end_cluster || end_cluster > clusters.len() {
        return Err(Swift16Error::InvalidClusterIndex {
            index: end_cluster,
        });
    }
    if start_cluster == end_cluster {
        return Ok(Vec::new());
    }
    let from = clusters[start_cluster].0;
    let to = clusters[end_cluster - 1].1;
    encode_utf8_16(&scalars[from..to])
}

#[derive(Debug, Clone)]
struct StringStorage16 {
    bytes: Vec<u8>,
    capacity: usize,
    refs: usize,
}

#[derive(Debug, Clone)]
struct BridgedString16 {
    storage: usize,
    start: usize,
    len: usize,
    inline: bool,
}

#[derive(Debug, Default)]
pub struct StringBridge16 {
    storages: Vec<StringStorage16>,
    strings: HashMap<u64, BridgedString16>,
    next_id: u64,
    copies_on_write: usize,
}

impl StringBridge16 {
    pub fn new16() -> Self {
        Self::default()
    }

    fn heap_capacity(len: usize) -> usize {
        let mut capacity = 16;
        while capacity < len {
            capacity *= 2;
        }
        capacity
    }

    pub fn make16(&mut self, bytes: &[u8]) -> Result<u64, Swift16Error> {
        validate_utf8_16(bytes)?;
        let inline = bytes.len() <= 15;
        let capacity = if inline { 15 } else { Self::heap_capacity(bytes.len()) };
        self.storages.push(StringStorage16 {
            bytes: bytes.to_vec(),
            capacity,
            refs: 1,
        });
        self.next_id += 1;
        let id = self.next_id;
        self.strings.insert(
            id,
            BridgedString16 {
                storage: self.storages.len() - 1,
                start: 0,
                len: bytes.len(),
                inline,
            },
        );
        Ok(id)
    }

    fn string(&self, id: u64) -> Result<&BridgedString16, Swift16Error> {
        self.strings
            .get(&id)
            .ok_or(Swift16Error::UnknownString { id })
    }

    pub fn bytes16(&self, id: u64) -> Result<Vec<u8>, Swift16Error> {
        let string = self.string(id)?;
        let storage = &self.storages[string.storage];
        Ok(storage.bytes[string.start..string.start + string.len].to_vec())
    }

    pub fn is_inline16(&self, id: u64) -> Result<bool, Swift16Error> {
        Ok(self.string(id)?.inline)
    }

    pub fn storage_refs16(&self, id: u64) -> Result<usize, Swift16Error> {
        Ok(self.storages[self.string(id)?.storage].refs)
    }

    pub fn capacity16(&self, id: u64) -> Result<usize, Swift16Error> {
        Ok(self.storages[self.string(id)?.storage].capacity)
    }

    pub fn copies_on_write16(&self) -> usize {
        self.copies_on_write
    }

    pub fn substring16(
        &mut self,
        id: u64,
        start_byte: usize,
        len_bytes: usize,
    ) -> Result<u64, Swift16Error> {
        let string = self.string(id)?.clone();
        if start_byte + len_bytes > string.len {
            return Err(Swift16Error::IndexOutOfBounds {
                index: start_byte + len_bytes,
                len: string.len,
            });
        }
        let slice = &self.storages[string.storage].bytes
            [string.start + start_byte..string.start + start_byte + len_bytes];
        validate_utf8_16(slice)?;
        self.storages[string.storage].refs += 1;
        self.next_id += 1;
        let new_id = self.next_id;
        self.strings.insert(
            new_id,
            BridgedString16 {
                storage: string.storage,
                start: string.start + start_byte,
                len: len_bytes,
                inline: false,
            },
        );
        Ok(new_id)
    }

    pub fn append16(&mut self, id: u64, bytes: &[u8]) -> Result<(), Swift16Error> {
        validate_utf8_16(bytes)?;
        let string = self.string(id)?.clone();
        let current = self.bytes16(id)?;
        let mut combined = current;
        combined.extend_from_slice(bytes);
        if self.storages[string.storage].refs > 1 {
            self.storages[string.storage].refs -= 1;
            self.copies_on_write += 1;
            let inline = combined.len() <= 15;
            let capacity = if inline { 15 } else { Self::heap_capacity(combined.len()) };
            self.storages.push(StringStorage16 {
                bytes: combined.clone(),
                capacity,
                refs: 1,
            });
            let entry = self.strings.get_mut(&id).expect("checked");
            entry.storage = self.storages.len() - 1;
            entry.start = 0;
            entry.len = combined.len();
            entry.inline = inline;
            return Ok(());
        }
        let storage = &mut self.storages[string.storage];
        storage.bytes = combined.clone();
        if combined.len() > storage.capacity {
            storage.capacity = Self::heap_capacity(combined.len());
        }
        let entry = self.strings.get_mut(&id).expect("checked");
        entry.start = 0;
        entry.len = combined.len();
        entry.inline = combined.len() <= 15;
        Ok(())
    }
}

#[derive(Debug, Default)]
pub struct ArrayBuffer16 {
    elements: Vec<i64>,
    capacity: usize,
    shared: bool,
    copies: usize,
    growths: usize,
    shifts: usize,
}

impl ArrayBuffer16 {
    pub fn new16() -> Self {
        Self::default()
    }

    pub fn with_capacity16(capacity: usize) -> Self {
        Self {
            elements: Vec::new(),
            capacity,
            shared: false,
            copies: 0,
            growths: 0,
            shifts: 0,
        }
    }

    pub fn count16(&self) -> usize {
        self.elements.len()
    }

    pub fn capacity16(&self) -> usize {
        self.capacity
    }

    pub fn copies16(&self) -> usize {
        self.copies
    }

    pub fn growths16(&self) -> usize {
        self.growths
    }

    pub fn shifts16(&self) -> usize {
        self.shifts
    }

    pub fn elements16(&self) -> &[i64] {
        &self.elements
    }

    pub fn share16(&mut self) {
        self.shared = true;
    }

    fn next_capacity(current: usize, needed: usize) -> usize {
        let mut capacity = if current == 0 { 4 } else { current };
        while capacity < needed {
            capacity *= 2;
        }
        capacity
    }

    fn copy_on_write(&mut self) {
        if self.shared {
            self.copies += 1;
            self.shared = false;
        }
    }

    fn grow_for(&mut self, needed: usize) {
        if needed > self.capacity {
            self.capacity = Self::next_capacity(self.capacity, needed);
            self.growths += 1;
        }
    }

    pub fn append16(&mut self, value: i64) {
        self.copy_on_write();
        self.grow_for(self.elements.len() + 1);
        self.elements.push(value);
    }

    pub fn append_contents16(&mut self, values: &[i64]) {
        self.copy_on_write();
        self.grow_for(self.elements.len() + values.len());
        self.elements.extend_from_slice(values);
    }

    pub fn reserve16(&mut self, minimum_capacity: usize) {
        if minimum_capacity > self.capacity {
            self.copy_on_write();
            self.capacity = Self::next_capacity(self.capacity, minimum_capacity);
            self.growths += 1;
        }
    }

    pub fn insert16(&mut self, index: usize, value: i64) -> Result<(), Swift16Error> {
        if index > self.elements.len() {
            return Err(Swift16Error::IndexOutOfBounds {
                index,
                len: self.elements.len(),
            });
        }
        self.copy_on_write();
        self.grow_for(self.elements.len() + 1);
        self.shifts += self.elements.len() - index;
        self.elements.insert(index, value);
        Ok(())
    }

    pub fn remove16(&mut self, index: usize) -> Result<i64, Swift16Error> {
        if index >= self.elements.len() {
            return Err(Swift16Error::IndexOutOfBounds {
                index,
                len: self.elements.len(),
            });
        }
        self.copy_on_write();
        self.shifts += self.elements.len() - index - 1;
        Ok(self.elements.remove(index))
    }

    pub fn remove_all16(&mut self, keep_capacity: bool) {
        if self.shared && keep_capacity {
            self.copies += 1;
        }
        self.shared = false;
        self.elements.clear();
        if !keep_capacity {
            self.capacity = 0;
        }
    }

    pub fn bridged_snapshot16(&self) -> Vec<i64> {
        self.elements.clone()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum DictSlot16 {
    Empty,
    Tombstone,
    Occupied { key: String, value: i64, hash: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DictStats16 {
    pub count: usize,
    pub capacity: usize,
    pub tombstones: usize,
    pub probes_total: usize,
    pub max_probe: usize,
    pub rehashes: usize,
    pub average_probe_x100: usize,
}

#[derive(Debug)]
pub struct Dictionary16 {
    slots: Vec<DictSlot16>,
    count: usize,
    tombstones: usize,
    seed: u64,
    probes_total: usize,
    max_probe: usize,
    rehashes: usize,
    ops: usize,
}

impl Dictionary16 {
    pub fn new16(seed: u64) -> Self {
        Self {
            slots: Vec::new(),
            count: 0,
            tombstones: 0,
            seed,
            probes_total: 0,
            max_probe: 0,
            rehashes: 0,
            ops: 0,
        }
    }

    fn hash16(&self, key: &str) -> u64 {
        let mut hash = 0xcbf29ce484222325u64 ^ self.seed;
        for byte in key.bytes() {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
        hash
    }

    pub fn count16(&self) -> usize {
        self.count
    }

    pub fn capacity16(&self) -> usize {
        self.slots.len()
    }

    pub fn stats16(&self) -> DictStats16 {
        DictStats16 {
            count: self.count,
            capacity: self.slots.len(),
            tombstones: self.tombstones,
            probes_total: self.probes_total,
            max_probe: self.max_probe,
            rehashes: self.rehashes,
            average_probe_x100: if self.ops == 0 {
                0
            } else {
                self.probes_total * 100 / self.ops
            },
        }
    }

    fn capacity_for(count: usize) -> usize {
        let mut capacity = 8;
        while count * 4 > capacity * 3 {
            capacity *= 2;
        }
        capacity
    }

    fn rehash(&mut self, new_capacity: usize) {
        let old = std::mem::replace(&mut self.slots, vec![DictSlot16::Empty; new_capacity]);
        self.tombstones = 0;
        self.rehashes += 1;
        let mask = new_capacity - 1;
        for slot in old {
            if let DictSlot16::Occupied { key, value, hash } = slot {
                let mut index = (hash as usize) & mask;
                while self.slots[index] != DictSlot16::Empty {
                    index = (index + 1) & mask;
                }
                self.slots[index] = DictSlot16::Occupied { key, value, hash };
            }
        }
    }

    fn ensure_capacity_for_insert(&mut self) {
        if self.slots.is_empty() {
            self.rehash(8);
            return;
        }
        let used = self.count + self.tombstones;
        if (used + 1) * 4 > self.slots.len() * 3 {
            let needed = Self::capacity_for(self.count + 1);
            let new_capacity = needed.max(self.slots.len());
            self.rehash(new_capacity);
        }
    }

    pub fn reserve16(&mut self, minimum_count: usize) {
        let needed = Self::capacity_for(minimum_count);
        if needed > self.slots.len() {
            self.rehash(needed);
        }
    }

    fn probe(&mut self, key: &str, hash: u64) -> (Option<usize>, Option<usize>, usize) {
        let mask = self.slots.len() - 1;
        let mut index = (hash as usize) & mask;
        let mut first_tombstone = None;
        let mut probes = 0;
        loop {
            probes += 1;
            match &self.slots[index] {
                DictSlot16::Empty => return (None, first_tombstone.or(Some(index)), probes),
                DictSlot16::Tombstone => {
                    if first_tombstone.is_none() {
                        first_tombstone = Some(index);
                    }
                }
                DictSlot16::Occupied { key: existing, .. } => {
                    if existing == key {
                        return (Some(index), first_tombstone, probes);
                    }
                }
            }
            index = (index + 1) & mask;
        }
    }

    fn record_probes(&mut self, probes: usize) {
        self.probes_total += probes;
        self.max_probe = self.max_probe.max(probes);
        self.ops += 1;
    }

    pub fn insert16(&mut self, key: &str, value: i64) -> Option<i64> {
        self.ensure_capacity_for_insert();
        let hash = self.hash16(key);
        let (found, slot, probes) = self.probe(key, hash);
        self.record_probes(probes);
        if let Some(index) = found {
            if let DictSlot16::Occupied { value: old, .. } = &mut self.slots[index] {
                return Some(std::mem::replace(old, value));
            }
            unreachable!();
        }
        let index = slot.expect("probe returns a slot");
        if self.slots[index] == DictSlot16::Tombstone {
            self.tombstones -= 1;
        }
        self.slots[index] = DictSlot16::Occupied {
            key: key.to_string(),
            value,
            hash,
        };
        self.count += 1;
        None
    }

    pub fn get16(&mut self, key: &str) -> Option<i64> {
        if self.slots.is_empty() {
            return None;
        }
        let hash = self.hash16(key);
        let (found, _, probes) = self.probe(key, hash);
        self.record_probes(probes);
        found.and_then(|index| match &self.slots[index] {
            DictSlot16::Occupied { value, .. } => Some(*value),
            _ => None,
        })
    }

    pub fn contains16(&mut self, key: &str) -> bool {
        self.get16(key).is_some()
    }

    pub fn remove16(&mut self, key: &str) -> Option<i64> {
        if self.slots.is_empty() {
            return None;
        }
        let hash = self.hash16(key);
        let (found, _, probes) = self.probe(key, hash);
        self.record_probes(probes);
        let index = found?;
        let old = match std::mem::replace(&mut self.slots[index], DictSlot16::Tombstone) {
            DictSlot16::Occupied { value, .. } => value,
            _ => unreachable!(),
        };
        self.count -= 1;
        self.tombstones += 1;
        Some(old)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapOp16 {
    Add(i64),
    Mul(i64),
    Negate,
}

impl MapOp16 {
    fn apply(self, value: i64) -> i64 {
        match self {
            Self::Add(n) => value + n,
            Self::Mul(n) => value * n,
            Self::Negate => -value,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlatOp16 {
    WrapIfPositive,
    DoubleIfEven,
}

impl FlatOp16 {
    fn apply(self, value: i64) -> Option<i64> {
        match self {
            Self::WrapIfPositive => {
                if value > 0 {
                    Some(value)
                } else {
                    None
                }
            }
            Self::DoubleIfEven => {
                if value % 2 == 0 {
                    Some(value * 2)
                } else {
                    None
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessOp16 {
    Field(i64),
    Square,
}

impl AccessOp16 {
    fn apply(self, value: i64) -> i64 {
        match self {
            Self::Field(offset) => value + offset,
            Self::Square => value * value,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expr16 {
    Value(i64),
    Optional(Option<i64>),
    Effect(i64),
    Throw(String),
    Map(Box<Expr16>, MapOp16),
    FlatMap(Box<Expr16>, FlatOp16),
    ForceUnwrap(Box<Expr16>),
    NilCoalesce(Box<Expr16>, Box<Expr16>),
    TryOptional(Box<Expr16>),
    Access(Box<Expr16>, AccessOp16),
    Call(Box<Expr16>, Box<Expr16>),
}

#[derive(Debug, Default)]
pub struct OptionalChain16 {
    effects: usize,
    recorded_errors: Vec<String>,
}

impl OptionalChain16 {
    pub fn new16() -> Self {
        Self::default()
    }

    pub fn effects16(&self) -> usize {
        self.effects
    }

    pub fn recorded_errors16(&self) -> &[String] {
        &self.recorded_errors
    }

    pub fn eval16(&mut self, expr: &Expr16) -> Result<Option<i64>, Swift16Error> {
        self.eval_inner(expr, "chain")
    }

    fn eval_inner(
        &mut self,
        expr: &Expr16,
        path: &str,
    ) -> Result<Option<i64>, Swift16Error> {
        match expr {
            Expr16::Value(v) => Ok(Some(*v)),
            Expr16::Optional(v) => Ok(*v),
            Expr16::Effect(v) => {
                self.effects += 1;
                Ok(Some(*v))
            }
            Expr16::Throw(message) => Err(Swift16Error::Thrown {
                message: message.clone(),
            }),
            Expr16::Map(inner, op) => {
                let value = self.eval_inner(inner, &format!("{path}.map"))?;
                Ok(value.map(|v| op.apply(v)))
            }
            Expr16::FlatMap(inner, op) => {
                let value = self.eval_inner(inner, &format!("{path}.flatMap"))?;
                Ok(value.and_then(|v| op.apply(v)))
            }
            Expr16::ForceUnwrap(inner) => {
                let value = self.eval_inner(inner, &format!("{path}.forceUnwrap"))?;
                match value {
                    Some(v) => Ok(Some(v)),
                    None => Err(Swift16Error::TrapForceUnwrap {
                        path: format!("{path}.forceUnwrap"),
                    }),
                }
            }
            Expr16::NilCoalesce(inner, default) => {
                let value = self.eval_inner(inner, &format!("{path}.nilCoalesce"))?;
                match value {
                    Some(v) => Ok(Some(v)),
                    None => self.eval_inner(default, &format!("{path}.nilCoalesce.default")),
                }
            }
            Expr16::TryOptional(inner) => {
                match self.eval_inner(inner, &format!("{path}.tryOptional")) {
                    Ok(value) => Ok(value),
                    Err(Swift16Error::Thrown { message }) => {
                        self.recorded_errors.push(message);
                        Ok(None)
                    }
                    Err(other) => Err(other),
                }
            }
            Expr16::Access(inner, op) => {
                let value = self.eval_inner(inner, &format!("{path}.access"))?;
                Ok(value.map(|v| op.apply(v)))
            }
            Expr16::Call(base, arg) => {
                let callee = self.eval_inner(base, &format!("{path}.call"))?;
                match callee {
                    None => Ok(None),
                    Some(function) => {
                        let argument = self.eval_inner(arg, &format!("{path}.call.arg"))?;
                        Ok(argument.map(|a| a + function))
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_validation_accepts_ascii_and_multibyte() {
        assert_eq!(validate_utf8_16(b"hello").unwrap(), 5);
        assert_eq!(decode_utf8_16("héllo→😀".as_bytes()).unwrap().len(), 7);
        assert_eq!(
            decode_utf8_16(&[0xf0, 0x9f, 0x98, 0x80]).unwrap(),
            vec![0x1f600]
        );
    }

    #[test]
    fn utf8_validation_rejects_overlong_and_surrogate_forms() {
        assert_eq!(
            decode_utf8_16(&[0xc0, 0xaf]),
            Err(Swift16Error::InvalidUtf8 { offset: 0, fault: Utf8Fault16::Overlong })
        );
        assert_eq!(
            decode_utf8_16(&[0xe0, 0x80, 0xaf]),
            Err(Swift16Error::InvalidUtf8 { offset: 0, fault: Utf8Fault16::Overlong })
        );
        assert_eq!(
            decode_utf8_16(&[0xed, 0xa0, 0x80]),
            Err(Swift16Error::InvalidUtf8 { offset: 0, fault: Utf8Fault16::Surrogate })
        );
    }

    #[test]
    fn utf8_validation_rejects_out_of_range_truncated_and_stray_bytes() {
        assert_eq!(
            decode_utf8_16(&[0xf4, 0x90, 0x80, 0x80]),
            Err(Swift16Error::InvalidUtf8 { offset: 0, fault: Utf8Fault16::OutOfRange })
        );
        assert_eq!(
            decode_utf8_16(&[0xf5, 0x80]),
            Err(Swift16Error::InvalidUtf8 { offset: 0, fault: Utf8Fault16::OutOfRange })
        );
        assert_eq!(
            decode_utf8_16(&[0x61, 0xe2, 0x82]),
            Err(Swift16Error::InvalidUtf8 { offset: 1, fault: Utf8Fault16::Truncated })
        );
        assert_eq!(
            decode_utf8_16(&[0x61, 0x80]),
            Err(Swift16Error::InvalidUtf8 { offset: 1, fault: Utf8Fault16::InvalidContinuation })
        );
        assert_eq!(
            decode_utf8_16(&[0xc2, 0x41]),
            Err(Swift16Error::InvalidUtf8 { offset: 1, fault: Utf8Fault16::InvalidContinuation })
        );
    }

    #[test]
    fn utf8_utf16_round_trip_with_surrogate_pairs() {
        let units = utf8_to_utf16_16("a😀b".as_bytes()).unwrap();
        assert_eq!(units, vec![0x61, 0xd83d, 0xde00, 0x62]);
        let (bytes, replacements) = utf16_to_utf8_16(&units, LoneSurrogatePolicy16::Refuse).unwrap();
        assert_eq!(bytes, "a😀b".as_bytes());
        assert_eq!(replacements, 0);
    }

    #[test]
    fn utf16_lone_surrogates_refuse_or_replace() {
        assert_eq!(
            utf16_to_scalars16(&[0xd800, 0x61], LoneSurrogatePolicy16::Refuse),
            Err(Swift16Error::LoneSurrogate { index: 0 })
        );
        let (scalars, replacements) =
            utf16_to_scalars16(&[0xd800, 0x61, 0xdc00], LoneSurrogatePolicy16::Replace).unwrap();
        assert_eq!(scalars, vec![0xfffd, 0x61, 0xfffd]);
        assert_eq!(replacements, 2);
    }

    #[test]
    fn grapheme_clusters_attach_combining_marks_and_selectors() {
        // e + combining acute, a + variation selector, plain x.
        let scalars = vec![0x65, 0x301, 0x61, 0xfe0f, 0x78];
        assert_eq!(grapheme_clusters16(&scalars), vec![(0, 2), (2, 4), (4, 5)]);
        assert_eq!(cluster_count16("e\u{301}x".as_bytes()).unwrap(), 2);
    }

    #[test]
    fn grapheme_clusters_keep_zwj_sequences_and_flag_pairs_together() {
        // person + ZWJ + laptop, then a flag (two regional indicators), then one lone RI.
        let scalars = vec![0x1f9d1, 0x200d, 0x1f4bb, 0x1f1ee, 0x1f1f3, 0x1f1fa];
        assert_eq!(grapheme_clusters16(&scalars), vec![(0, 3), (3, 5), (5, 6)]);
        let skin = vec![0x1f44d, 0x1f3fd, 0x21];
        assert_eq!(grapheme_clusters16(&skin), vec![(0, 2), (2, 3)]);
    }

    #[test]
    fn cluster_slice_returns_whole_clusters_only() {
        let bytes = "a e\u{301}😀".as_bytes();
        assert_eq!(cluster_slice16(bytes, 1, 3).unwrap(), " e\u{301}".as_bytes());
        assert_eq!(cluster_slice16(bytes, 0, 0).unwrap(), Vec::<u8>::new());
        assert_eq!(
            cluster_slice16(bytes, 0, 99),
            Err(Swift16Error::InvalidClusterIndex { index: 99 })
        );
    }

    #[test]
    fn bridged_strings_use_inline_storage_up_to_fifteen_bytes() {
        let mut bridge = StringBridge16::new16();
        let small = bridge.make16(b"short").unwrap();
        assert!(bridge.is_inline16(small).unwrap());
        assert_eq!(bridge.capacity16(small).unwrap(), 15);
        let big = bridge.make16(b"a much longer string value").unwrap();
        assert!(!bridge.is_inline16(big).unwrap());
        assert_eq!(bridge.capacity16(big).unwrap(), 32);
        assert_eq!(bridge.bytes16(big).unwrap(), b"a much longer string value");
        assert_eq!(
            bridge.make16(&[0xff]),
            Err(Swift16Error::InvalidUtf8 { offset: 0, fault: Utf8Fault16::OutOfRange })
        );
    }

    #[test]
    fn substring_shares_storage_and_append_copies_on_write() {
        let mut bridge = StringBridge16::new16();
        let whole = bridge.make16(b"hello world, hello runtime").unwrap();
        let part = bridge.substring16(whole, 6, 5).unwrap();
        assert_eq!(bridge.bytes16(part).unwrap(), b"world");
        assert_eq!(bridge.storage_refs16(whole).unwrap(), 2);
        bridge.append16(whole, b"!").unwrap();
        assert_eq!(bridge.copies_on_write16(), 1);
        assert_eq!(bridge.bytes16(whole).unwrap(), b"hello world, hello runtime!");
        assert_eq!(bridge.bytes16(part).unwrap(), b"world");
        assert_eq!(bridge.storage_refs16(part).unwrap(), 1);
    }

    #[test]
    fn substring_rejects_non_boundary_slices() {
        let mut bridge = StringBridge16::new16();
        let s = bridge.make16("héllo".as_bytes()).unwrap();
        assert!(bridge.substring16(s, 2, 2).is_err());
        assert_eq!(
            bridge.substring16(s, 0, 99),
            Err(Swift16Error::IndexOutOfBounds { index: 99, len: 6 })
        );
        assert_eq!(bridge.bytes16(999), Err(Swift16Error::UnknownString { id: 999 }));
    }

    #[test]
    fn array_buffer_grows_by_doubling() {
        let mut buffer = ArrayBuffer16::new16();
        buffer.append16(1);
        assert_eq!(buffer.capacity16(), 4);
        for v in 2..=4 {
            buffer.append16(v);
        }
        assert_eq!((buffer.count16(), buffer.capacity16(), buffer.growths16()), (4, 4, 1));
        buffer.append16(5);
        assert_eq!((buffer.capacity16(), buffer.growths16()), (8, 2));
        buffer.append_contents16(&[6, 7, 8, 9, 10, 11, 12]);
        assert_eq!((buffer.count16(), buffer.capacity16(), buffer.growths16()), (12, 16, 3));
    }

    #[test]
    fn array_buffer_reserve_grows_once() {
        let mut buffer = ArrayBuffer16::new16();
        buffer.reserve16(100);
        assert_eq!((buffer.capacity16(), buffer.growths16()), (128, 1));
        buffer.reserve16(50);
        assert_eq!(buffer.growths16(), 1);
        for v in 0..100 {
            buffer.append16(v);
        }
        assert_eq!(buffer.growths16(), 1);
    }

    #[test]
    fn array_buffer_copies_on_write_when_shared() {
        let mut buffer = ArrayBuffer16::new16();
        buffer.append_contents16(&[1, 2, 3]);
        buffer.share16();
        buffer.append16(4);
        assert_eq!(buffer.copies16(), 1);
        buffer.append16(5);
        assert_eq!(buffer.copies16(), 1);
        buffer.share16();
        buffer.insert16(0, 0).unwrap();
        assert_eq!(buffer.copies16(), 2);
        assert_eq!(buffer.elements16(), [0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn array_buffer_insert_remove_count_shifts_and_bounds() {
        let mut buffer = ArrayBuffer16::new16();
        buffer.append_contents16(&[1, 2, 3, 4]);
        buffer.insert16(1, 9).unwrap();
        assert_eq!(buffer.elements16(), [1, 9, 2, 3, 4]);
        assert_eq!(buffer.shifts16(), 3);
        assert_eq!(buffer.remove16(0).unwrap(), 1);
        assert_eq!(buffer.shifts16(), 7);
        assert_eq!(
            buffer.insert16(99, 0),
            Err(Swift16Error::IndexOutOfBounds { index: 99, len: 4 })
        );
        assert_eq!(
            buffer.remove16(4),
            Err(Swift16Error::IndexOutOfBounds { index: 4, len: 4 })
        );
    }

    #[test]
    fn array_buffer_remove_all_and_bridged_snapshot() {
        let mut buffer = ArrayBuffer16::new16();
        buffer.append_contents16(&[1, 2, 3]);
        let snapshot = buffer.bridged_snapshot16();
        buffer.append16(4);
        assert_eq!(snapshot, vec![1, 2, 3]);
        let capacity = buffer.capacity16();
        buffer.remove_all16(true);
        assert_eq!((buffer.count16(), buffer.capacity16()), (0, capacity));
        buffer.remove_all16(false);
        assert_eq!(buffer.capacity16(), 0);
    }

    #[test]
    fn dictionary_inserts_updates_and_reads() {
        let mut dict = Dictionary16::new16(7);
        assert_eq!(dict.insert16("alpha", 1), None);
        assert_eq!(dict.insert16("beta", 2), None);
        assert_eq!(dict.insert16("alpha", 10), Some(1));
        assert_eq!(dict.count16(), 2);
        assert_eq!(dict.get16("alpha"), Some(10));
        assert_eq!(dict.get16("missing"), None);
        assert!(dict.contains16("beta"));
    }

    #[test]
    fn dictionary_remove_leaves_tombstone_and_reinsert_reuses_it() {
        let mut dict = Dictionary16::new16(3);
        for i in 0..20 {
            dict.insert16(&format!("k{i}"), i);
        }
        assert_eq!(dict.remove16("k5"), Some(5));
        assert_eq!(dict.stats16().tombstones, 1);
        assert_eq!(dict.get16("k5"), None);
        assert_eq!(dict.get16("k6"), Some(6));
        assert_eq!(dict.insert16("k5", 55), None);
        assert_eq!(dict.stats16().tombstones, 0);
        assert_eq!(dict.get16("k5"), Some(55));
        assert_eq!(dict.remove16("nope"), None);
    }

    #[test]
    fn dictionary_grows_at_load_factor_and_rehashes() {
        let mut dict = Dictionary16::new16(11);
        dict.insert16("a", 1);
        assert_eq!(dict.capacity16(), 8);
        for i in 0..30 {
            dict.insert16(&format!("key{i}"), i);
        }
        let stats = dict.stats16();
        assert_eq!(stats.count, 31);
        assert!(stats.capacity >= 64);
        assert!(stats.rehashes >= 3);
        assert!(stats.max_probe >= 1);
        assert!(stats.average_probe_x100 >= 100);
        for i in 0..30 {
            assert_eq!(dict.get16(&format!("key{i}")), Some(i));
        }
    }

    #[test]
    fn dictionary_reserve_sizes_for_the_requested_count() {
        let mut dict = Dictionary16::new16(5);
        dict.reserve16(100);
        assert_eq!(dict.capacity16(), 256);
        for i in 0..100 {
            dict.insert16(&format!("r{i}"), i);
        }
        assert_eq!(dict.capacity16(), 256);
        assert_eq!(dict.count16(), 100);
    }

    #[test]
    fn dictionary_probe_stats_track_collisions() {
        let mut dict = Dictionary16::new16(0);
        for i in 0..50 {
            dict.insert16(&format!("probe{i}"), i);
        }
        let stats = dict.stats16();
        assert!(stats.probes_total >= 50);
        assert!(stats.max_probe >= 2);
        let before = stats.probes_total;
        dict.get16("probe25");
        assert!(dict.stats16().probes_total > before);
    }

    #[test]
    fn optional_map_and_flatmap_transform_some_and_pass_none() {
        let mut chain = OptionalChain16::new16();
        let mapped = Expr16::Map(Box::new(Expr16::Optional(Some(3))), MapOp16::Mul(4));
        assert_eq!(chain.eval16(&mapped).unwrap(), Some(12));
        let mapped_none = Expr16::Map(Box::new(Expr16::Optional(None)), MapOp16::Mul(4));
        assert_eq!(chain.eval16(&mapped_none).unwrap(), None);
        let flat = Expr16::FlatMap(Box::new(Expr16::Optional(Some(4))), FlatOp16::DoubleIfEven);
        assert_eq!(chain.eval16(&flat).unwrap(), Some(8));
        let flat_none = Expr16::FlatMap(Box::new(Expr16::Optional(Some(3))), FlatOp16::DoubleIfEven);
        assert_eq!(chain.eval16(&flat_none).unwrap(), None);
        let nested = Expr16::FlatMap(Box::new(Expr16::Optional(Some(-1))), FlatOp16::WrapIfPositive);
        assert_eq!(chain.eval16(&nested).unwrap(), None);
    }

    #[test]
    fn optional_chain_short_circuits_call_arguments_on_nil() {
        let mut chain = OptionalChain16::new16();
        let call = Expr16::Call(
            Box::new(Expr16::Optional(None)),
            Box::new(Expr16::Effect(9)),
        );
        assert_eq!(chain.eval16(&call).unwrap(), None);
        assert_eq!(chain.effects16(), 0);
        let call = Expr16::Call(
            Box::new(Expr16::Optional(Some(100))),
            Box::new(Expr16::Effect(9)),
        );
        assert_eq!(chain.eval16(&call).unwrap(), Some(109));
        assert_eq!(chain.effects16(), 1);
    }

    #[test]
    fn optional_access_on_nil_skips_the_access() {
        let mut chain = OptionalChain16::new16();
        let access = Expr16::Access(Box::new(Expr16::Optional(Some(6))), AccessOp16::Square);
        assert_eq!(chain.eval16(&access).unwrap(), Some(36));
        let access = Expr16::Access(Box::new(Expr16::Optional(None)), AccessOp16::Field(5));
        assert_eq!(chain.eval16(&access).unwrap(), None);
    }

    #[test]
    fn nil_coalesce_evaluates_the_default_lazily() {
        let mut chain = OptionalChain16::new16();
        let expr = Expr16::NilCoalesce(
            Box::new(Expr16::Optional(Some(1))),
            Box::new(Expr16::Effect(2)),
        );
        assert_eq!(chain.eval16(&expr).unwrap(), Some(1));
        assert_eq!(chain.effects16(), 0);
        let expr = Expr16::NilCoalesce(
            Box::new(Expr16::Optional(None)),
            Box::new(Expr16::Effect(2)),
        );
        assert_eq!(chain.eval16(&expr).unwrap(), Some(2));
        assert_eq!(chain.effects16(), 1);
    }

    #[test]
    fn force_unwrap_of_nil_traps_with_the_chain_path() {
        let mut chain = OptionalChain16::new16();
        let expr = Expr16::ForceUnwrap(Box::new(Expr16::Map(
            Box::new(Expr16::Optional(None)),
            MapOp16::Add(1),
        )));
        assert_eq!(
            chain.eval16(&expr),
            Err(Swift16Error::TrapForceUnwrap {
                path: "chain.forceUnwrap".to_string()
            })
        );
        let expr = Expr16::ForceUnwrap(Box::new(Expr16::Value(5)));
        assert_eq!(chain.eval16(&expr).unwrap(), Some(5));
    }

    #[test]
    fn try_optional_turns_throws_into_nil_and_records_them() {
        let mut chain = OptionalChain16::new16();
        let expr = Expr16::TryOptional(Box::new(Expr16::Throw("bad input".to_string())));
        assert_eq!(chain.eval16(&expr).unwrap(), None);
        assert_eq!(chain.recorded_errors16(), ["bad input"]);
        let expr = Expr16::TryOptional(Box::new(Expr16::Value(3)));
        assert_eq!(chain.eval16(&expr).unwrap(), Some(3));
        let expr = Expr16::Throw("uncaught".to_string());
        assert_eq!(
            chain.eval16(&expr),
            Err(Swift16Error::Thrown { message: "uncaught".to_string() })
        );
    }

    #[test]
    fn nested_chain_evaluates_end_to_end() {
        let mut chain = OptionalChain16::new16();
        // ((5 + 1) * 2) ?? 0, then force-unwrapped.
        let expr = Expr16::ForceUnwrap(Box::new(Expr16::NilCoalesce(
            Box::new(Expr16::Map(
                Box::new(Expr16::Map(
                    Box::new(Expr16::Optional(Some(5))),
                    MapOp16::Add(1),
                )),
                MapOp16::Mul(2),
            )),
            Box::new(Expr16::Value(0)),
        )));
        assert_eq!(chain.eval16(&expr).unwrap(), Some(12));
    }
}
