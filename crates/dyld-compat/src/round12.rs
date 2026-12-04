//! Round 12: rebase opcode planning, ordinal scope resolution with flat
//! and weak lookup, image unload finalizer ordering.

use std::collections::{HashMap, HashSet};

// ---------- Rebase opcode planning ----------

#[derive(Debug, Clone)]
pub struct SegmentInfo12 {
    pub name: String,
    pub vmaddr: u64,
    pub vmsize: u64,
    pub fileoff: u64,
    pub filesize: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RebaseSlot12 {
    pub segment: usize,
    pub offset: u64,
    pub guest_addr: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RebasePlan12 {
    pub slots: Vec<RebaseSlot12>,
    pub by_segment: Vec<usize>,
    pub opcodes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RebaseError12 {
    UnknownOpcode { offset: usize, opcode: u8 },
    Truncated { offset: usize },
    MissingDone,
    TrailingBytes { offset: usize },
    TypeNotSet { offset: usize },
    BadType(u64),
    NoSegmentSet { offset: usize },
    BadSegment { index: u64 },
    Misaligned { segment: usize, offset: u64 },
    OutOfSegment { segment: usize, offset: u64 },
    Duplicate { segment: usize, offset: u64 },
    TooManySlots,
    AddressOverflow { segment: usize, offset: u64 },
    SlotOutOfFile { segment: usize, offset: u64 },
}

const REBASE_TYPE_POINTER_12: u64 = 1;
const MAX_REBASE_SLOTS_12: usize = 1_000_000;

fn read_uleb12(stream: &[u8], cursor: &mut usize) -> Result<u64, RebaseError12> {
    let start = *cursor;
    let mut result: u64 = 0;
    let mut shift = 0u32;
    loop {
        let byte = *stream
            .get(*cursor)
            .ok_or(RebaseError12::Truncated { offset: start })?;
        *cursor += 1;
        if shift >= 64 {
            return Err(RebaseError12::Truncated { offset: start });
        }
        result |= ((byte & 0x7f) as u64) << shift;
        shift += 7;
        if byte & 0x80 == 0 {
            return Ok(result);
        }
    }
}

/// Decode a classic rebase opcode stream into a validated plan of slot
/// addresses without touching image bytes. Every slot must be 8-byte
/// aligned and inside its segment's file bytes, and a slot may appear
/// only once: applying a duplicate would slide the pointer twice, so the
/// plan refuses it instead of letting the applier guess.
pub fn plan_rebase_opcodes12(
    stream: &[u8],
    segments: &[SegmentInfo12],
) -> Result<RebasePlan12, RebaseError12> {
    let mut plan = RebasePlan12 {
        by_segment: vec![0; segments.len()],
        ..Default::default()
    };
    let mut seen: HashSet<(usize, u64)> = HashSet::new();
    let mut cursor = 0usize;
    let mut segment: Option<usize> = None;
    let mut offset: u64 = 0;
    let mut type_set = false;
    let mut done = false;

    let do_rebase = |plan: &mut RebasePlan12,
                         seen: &mut HashSet<(usize, u64)>,
                         segment: Option<usize>,
                         offset: u64,
                         at: usize,
                         type_set: bool|
     -> Result<(), RebaseError12> {
        if !type_set {
            return Err(RebaseError12::TypeNotSet { offset: at });
        }
        let segment_index = segment.ok_or(RebaseError12::NoSegmentSet { offset: at })?;
        let info = &segments[segment_index];
        if offset % 8 != 0 {
            return Err(RebaseError12::Misaligned {
                segment: segment_index,
                offset,
            });
        }
        if offset + 8 > info.filesize || offset + 8 > info.vmsize {
            return Err(RebaseError12::OutOfSegment {
                segment: segment_index,
                offset,
            });
        }
        if !seen.insert((segment_index, offset)) {
            return Err(RebaseError12::Duplicate {
                segment: segment_index,
                offset,
            });
        }
        if plan.slots.len() >= MAX_REBASE_SLOTS_12 {
            return Err(RebaseError12::TooManySlots);
        }
        plan.slots.push(RebaseSlot12 {
            segment: segment_index,
            offset,
            guest_addr: info.vmaddr + offset,
        });
        plan.by_segment[segment_index] += 1;
        Ok(())
    };

    while cursor < stream.len() {
        let at = cursor;
        let byte = stream[cursor];
        cursor += 1;
        plan.opcodes += 1;
        let opcode = byte & 0xf0;
        let immediate = (byte & 0x0f) as u64;
        match opcode {
            0x00 => {
                if stream[cursor..].iter().any(|b| *b != 0) {
                    return Err(RebaseError12::TrailingBytes { offset: cursor });
                }
                done = true;
                break;
            }
            0x10 => {
                if immediate != REBASE_TYPE_POINTER_12 {
                    return Err(RebaseError12::BadType(immediate));
                }
                type_set = true;
            }
            0x20 => {
                let index = immediate;
                if index as usize >= segments.len() {
                    return Err(RebaseError12::BadSegment { index });
                }
                segment = Some(index as usize);
                offset = read_uleb12(stream, &mut cursor)?;
            }
            0x30 => {
                offset = offset.wrapping_add(read_uleb12(stream, &mut cursor)?);
            }
            0x40 => {
                offset = offset.wrapping_add(immediate * 8);
            }
            0x50 => {
                for _ in 0..immediate {
                    do_rebase(&mut plan, &mut seen, segment, offset, at, type_set)?;
                    offset = offset.wrapping_add(8);
                }
            }
            0x60 => {
                let count = read_uleb12(stream, &mut cursor)?;
                for _ in 0..count {
                    do_rebase(&mut plan, &mut seen, segment, offset, at, type_set)?;
                    offset = offset.wrapping_add(8);
                }
            }
            0x70 => {
                do_rebase(&mut plan, &mut seen, segment, offset, at, type_set)?;
                offset = offset.wrapping_add(read_uleb12(stream, &mut cursor)? + 8);
            }
            0x80 => {
                let count = read_uleb12(stream, &mut cursor)?;
                let skip = read_uleb12(stream, &mut cursor)?;
                for _ in 0..count {
                    do_rebase(&mut plan, &mut seen, segment, offset, at, type_set)?;
                    offset = offset.wrapping_add(skip + 8);
                }
            }
            _ => {
                return Err(RebaseError12::UnknownOpcode {
                    offset: at,
                    opcode: byte,
                });
            }
        }
    }
    if !done {
        return Err(RebaseError12::MissingDone);
    }
    Ok(plan)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RebaseReport12 {
    pub rebased: usize,
    pub segments_touched: usize,
}

/// Apply a plan: every slot's current value is checked for slide overflow
/// before any byte changes, so a refused plan leaves the image untouched.
pub fn apply_rebase_plan12(
    plan: &RebasePlan12,
    bytes: &mut [u8],
    segments: &[SegmentInfo12],
    slide: u64,
) -> Result<RebaseReport12, RebaseError12> {
    let mut writes: Vec<(usize, u64)> = Vec::new();
    let mut touched: HashSet<usize> = HashSet::new();
    for slot in &plan.slots {
        let info = segments
            .get(slot.segment)
            .ok_or(RebaseError12::BadSegment {
                index: slot.segment as u64,
            })?;
        let file_offset = (info.fileoff + slot.offset) as usize;
        if file_offset + 8 > bytes.len() {
            return Err(RebaseError12::SlotOutOfFile {
                segment: slot.segment,
                offset: slot.offset,
            });
        }
        let current = u64::from_le_bytes(bytes[file_offset..file_offset + 8].try_into().unwrap());
        let slid = current
            .checked_add(slide)
            .ok_or(RebaseError12::AddressOverflow {
                segment: slot.segment,
                offset: slot.offset,
            })?;
        writes.push((file_offset, slid));
        touched.insert(slot.segment);
    }
    for (file_offset, value) in &writes {
        bytes[*file_offset..*file_offset + 8].copy_from_slice(&value.to_le_bytes());
    }
    Ok(RebaseReport12 {
        rebased: writes.len(),
        segments_touched: touched.len(),
    })
}

// ---------- Ordinal scope resolution ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Export12 {
    pub addr: u64,
    pub weak: bool,
    /// (image, symbol) this export reexports.
    pub reexport: Option<(String, String)>,
}

impl Export12 {
    pub fn strong12(addr: u64) -> Self {
        Self { addr, weak: false, reexport: None }
    }

    pub fn weak12(addr: u64) -> Self {
        Self { addr, weak: true, reexport: None }
    }

    pub fn reexport12(image: &str, symbol: &str) -> Self {
        Self {
            addr: 0,
            weak: false,
            reexport: Some((image.to_string(), symbol.to_string())),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ImageExports12 {
    pub name: String,
    pub exports: HashMap<String, Export12>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlatResolution12 {
    pub addr: u64,
    pub image: String,
    pub symbol: String,
    pub weak: bool,
    pub searched: Vec<String>,
    pub hops: Vec<(String, String)>,
    pub flat_fallback: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlatError12 {
    BadOrdinal(i64),
    UnknownImage(String),
    Unresolved { symbol: String, searched: Vec<String> },
    ReexportCycle(Vec<(String, String)>),
    MissingReexportTarget { image: String, symbol: String },
}

/// Ordinal-scoped symbol resolution over loaded images. Positive
/// ordinals search only that dependency of the caller, 0 searches the
/// caller's own image, -1 the main executable, -2 flat lookup searches
/// every image in load order with the first definition winning, and -3
/// weak lookup searches every image with a strong definition beating an
/// earlier weak one. Reexports are followed inside the searched scope
/// with cycle detection.
#[derive(Debug)]
pub struct FlatResolver12 {
    pub images: Vec<ImageExports12>,
    pub main_image: String,
}

impl FlatResolver12 {
    pub fn new12(images: Vec<ImageExports12>, main_image: &str) -> Self {
        Self {
            images,
            main_image: main_image.to_string(),
        }
    }

    fn image12(&self, name: &str) -> Option<&ImageExports12> {
        self.images.iter().find(|image| image.name == name)
    }

    fn scope12(
        &self,
        caller_deps: &[String],
        ordinal: i64,
        self_image: &str,
    ) -> Result<(Vec<String>, bool), FlatError12> {
        match ordinal {
            0 => Ok((vec![self_image.to_string()], false)),
            -1 => Ok((vec![self.main_image.clone()], false)),
            -2 | -3 => Ok((
                self.images.iter().map(|image| image.name.clone()).collect(),
                true,
            )),
            positive if positive > 0 => {
                let dep = caller_deps
                    .get((positive - 1) as usize)
                    .ok_or(FlatError12::BadOrdinal(ordinal))?;
                Ok((vec![dep.clone()], false))
            }
            other => Err(FlatError12::BadOrdinal(other)),
        }
    }

    fn follow_reexport12(
        &self,
        image: &str,
        symbol: &str,
        hops: &mut Vec<(String, String)>,
    ) -> Result<(u64, String, bool), FlatError12> {
        let mut current_image = image.to_string();
        let mut current_symbol = symbol.to_string();
        loop {
            let key = (current_image.clone(), current_symbol.clone());
            if hops.contains(&key) {
                let mut cycle = hops.clone();
                cycle.push(key);
                return Err(FlatError12::ReexportCycle(cycle));
            }
            hops.push(key);
            let exports = self
                .image12(&current_image)
                .ok_or_else(|| FlatError12::UnknownImage(current_image.clone()))?;
            let export = exports.exports.get(&current_symbol).ok_or_else(|| {
                FlatError12::MissingReexportTarget {
                    image: current_image.clone(),
                    symbol: current_symbol.clone(),
                }
            })?;
            match &export.reexport {
                Some((next_image, next_symbol)) => {
                    current_image = next_image.clone();
                    current_symbol = next_symbol.clone();
                }
                None => return Ok((export.addr, current_image, export.weak)),
            }
        }
    }

    pub fn resolve12(
        &self,
        caller_deps: &[String],
        ordinal: i64,
        self_image: &str,
        symbol: &str,
    ) -> Result<FlatResolution12, FlatError12> {
        let (scope, flat_fallback) = self.scope12(caller_deps, ordinal, self_image)?;
        for name in &scope {
            if self.image12(name).is_none() {
                return Err(FlatError12::UnknownImage(name.clone()));
            }
        }
        let mut searched: Vec<String> = Vec::new();
        let mut weak_fallback: Option<FlatResolution12> = None;
        for name in &scope {
            searched.push(name.clone());
            let exports = self.image12(name).expect("scope checked");
            let Some(export) = exports.exports.get(symbol) else {
                continue;
            };
            let mut hops = Vec::new();
            let (addr, defining_image, weak) = if export.reexport.is_some() {
                self.follow_reexport12(name, symbol, &mut hops)?
            } else {
                hops.push((name.clone(), symbol.to_string()));
                (export.addr, name.clone(), export.weak)
            };
            let resolution = FlatResolution12 {
                addr,
                image: defining_image,
                symbol: symbol.to_string(),
                weak,
                searched: searched.clone(),
                hops,
                flat_fallback,
            };
            if ordinal == -3 && weak && weak_fallback.is_none() {
                weak_fallback = Some(resolution);
                continue;
            }
            return Ok(resolution);
        }
        if let Some(resolution) = weak_fallback {
            return Ok(FlatResolution12 {
                searched,
                ..resolution
            });
        }
        Err(FlatError12::Unresolved {
            symbol: symbol.to_string(),
            searched,
        })
    }
}

// ---------- Image unload finalizer ordering ----------

#[derive(Debug, Clone)]
pub struct ImageFinalizers12 {
    pub name: String,
    pub refcount: u32,
    pub nodelete: bool,
    pub deps: Vec<String>,
    /// Finalizer names in registration order.
    pub finalizers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FinalizerEffect12 {
    RegisterFinalizer { image: String, name: String },
    Dlopen { image: String },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnloadReport12 {
    pub unmapped: Vec<String>,
    pub finalizers_run: Vec<(String, String)>,
    pub revived: Vec<String>,
    pub blocked: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnloadError12 {
    UnknownImage(String),
}

/// Loaded-image set with unload planning: an image unloads only when its
/// external refcount is zero and no still-loaded dependent needs it.
/// Finalizers run dependents before dependencies and in reverse
/// registration order within an image. A finalizer that registers
/// another finalizer sees it run before unmapping; a finalizer that
/// dlopens a dependency revives it.
#[derive(Debug)]
pub struct UnloadWorld12 {
    images: HashMap<String, ImageFinalizers12>,
    load_order: Vec<String>,
    loaded: HashSet<String>,
}

impl UnloadWorld12 {
    pub fn new12(images: Vec<ImageFinalizers12>) -> Self {
        let load_order: Vec<String> = images.iter().map(|image| image.name.clone()).collect();
        let loaded: HashSet<String> = load_order.iter().cloned().collect();
        let images = images
            .into_iter()
            .map(|image| (image.name.clone(), image))
            .collect();
        Self {
            images,
            load_order,
            loaded,
        }
    }

    pub fn is_loaded12(&self, image: &str) -> bool {
        self.loaded.contains(image)
    }

    pub fn refcount12(&self, image: &str) -> Option<u32> {
        self.images.get(image).map(|record| record.refcount)
    }

    fn effective_refs12(&self, image: &str, unloading: &HashSet<String>) -> u32 {
        let external = self.images.get(image).map(|record| record.refcount).unwrap_or(0);
        let dependents = self
            .images
            .values()
            .filter(|record| {
                self.loaded.contains(&record.name)
                    && !unloading.contains(&record.name)
                    && record.deps.iter().any(|dep| dep == image)
            })
            .count() as u32;
        external + dependents
    }

    /// Drop one external reference on `target` and unload everything that
    /// becomes unreachable, running finalizers with their effects.
    pub fn dlclose12(
        &mut self,
        target: &str,
        effects: &dyn Fn(&str, &str) -> Vec<FinalizerEffect12>,
    ) -> Result<UnloadReport12, UnloadError12> {
        if !self.images.contains_key(target) {
            return Err(UnloadError12::UnknownImage(target.to_string()));
        }
        let mut report = UnloadReport12::default();
        if let Some(record) = self.images.get_mut(target) {
            record.refcount = record.refcount.saturating_sub(1);
        }
        // Fixpoint: collect the unload set.
        let mut unloading: HashSet<String> = HashSet::new();
        loop {
            let mut changed = false;
            for name in &self.load_order {
                if !self.loaded.contains(name) || unloading.contains(name) {
                    continue;
                }
                let record = &self.images[name];
                if record.nodelete {
                    continue;
                }
                if self.effective_refs12(name, &unloading) == 0 {
                    unloading.insert(name.clone());
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        for name in &self.load_order {
            if self.loaded.contains(name) && !unloading.contains(name) {
                let record = &self.images[name];
                let reason = if record.nodelete {
                    "nodelete".to_string()
                } else if record.refcount > 0 {
                    format!("refcount {}", record.refcount)
                } else {
                    "held by a loaded dependent".to_string()
                };
                report.blocked.push((name.clone(), reason));
            }
        }
        // Dependents before dependencies: load order is dependencies
        // first, so unload in reverse.
        let order: Vec<String> = self
            .load_order
            .iter()
            .rev()
            .filter(|name| unloading.contains(*name))
            .cloned()
            .collect();
        for name in order {
            if !self.loaded.contains(&name) {
                continue;
            }
            let mut queue: std::collections::VecDeque<String> = self
                .images
                .get(&name)
                .map(|record| record.finalizers.iter().rev().cloned().collect())
                .unwrap_or_default();
            while let Some(finalizer) = queue.pop_front() {
                report.finalizers_run.push((name.clone(), finalizer.clone()));
                for effect in effects(&name, &finalizer) {
                    match effect {
                        FinalizerEffect12::RegisterFinalizer { image, name: new } => {
                            if let Some(record) = self.images.get_mut(&image) {
                                record.finalizers.push(new.clone());
                            }
                            if image == name {
                                // Registered last, so reverse order runs
                                // it next, before unmapping.
                                queue.push_front(new);
                            }
                        }
                        FinalizerEffect12::Dlopen { image } => {
                            if let Some(record) = self.images.get_mut(&image) {
                                record.refcount += 1;
                            }
                        }
                    }
                }
            }
            // A dlopen during finalization revives the image (or keeps a
            // dependency alive): recheck before unmapping.
            let external = self.images.get(&name).map(|r| r.refcount).unwrap_or(0);
            let held_by_loaded = self.images.values().any(|record| {
                record.name != name
                    && self.loaded.contains(&record.name)
                    && !report.unmapped.contains(&record.name)
                    && record.deps.iter().any(|dep| dep == &name)
                    && !unloading.contains(&record.name)
            });
            if external > 0 || held_by_loaded {
                report.revived.push(name.clone());
                continue;
            }
            self.loaded.remove(&name);
            report.unmapped.push(name);
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segment12(name: &str, vmaddr: u64, filesize: u64) -> SegmentInfo12 {
        SegmentInfo12 {
            name: name.to_string(),
            vmaddr,
            vmsize: filesize,
            fileoff: 0,
            filesize,
        }
    }

    #[test]
    fn rebase_plan_decodes_all_opcode_forms12() {
        let segments = vec![segment12("__DATA", 0x1_0000, 0x400), segment12("__DATA2", 0x2_0000, 0x400)];
        let stream: Vec<u8> = vec![
            0x11, // SET_TYPE pointer
            0x20, 0x00, // SET_SEGMENT 0, offset 0
            0x52, // DO_REBASE_IMM_TIMES 2
            0x41, // ADD_ADDR_IMM_SCALED 1 (skip 8)
            0x70, 0x08, // DO_REBASE_ADD_ADDR_ULEB 8
            0x21, 0x00, // SET_SEGMENT 1, offset 0
            0x80, 0x02, 0x08, // DO_REBASE_ULEB_TIMES_SKIPPING_ULEB 2 skip 8
            0x00, // DONE
        ];
        let plan = plan_rebase_opcodes12(&stream, &segments).unwrap();
        assert_eq!(plan.slots.len(), 5);
        assert_eq!(plan.by_segment, vec![3, 2]);
        assert_eq!(plan.slots[0].guest_addr, 0x1_0000);
        assert_eq!(plan.slots[2].offset, 24);
        assert_eq!(plan.slots[4].offset, 16);
    }

    #[test]
    fn rebase_plan_refuses_duplicate_slot12() {
        let segments = vec![segment12("__DATA", 0x1_0000, 0x400)];
        let stream: Vec<u8> = vec![0x11, 0x20, 0x00, 0x51, 0x20, 0x00, 0x51, 0x00];
        assert_eq!(
            plan_rebase_opcodes12(&stream, &segments),
            Err(RebaseError12::Duplicate { segment: 0, offset: 0 })
        );
    }

    #[test]
    fn rebase_plan_refuses_bad_streams12() {
        let segments = vec![segment12("__DATA", 0x1_0000, 0x40)];
        assert_eq!(
            plan_rebase_opcodes12(&[0x11, 0x20, 0x40, 0x51, 0x00], &segments),
            Err(RebaseError12::OutOfSegment { segment: 0, offset: 64 })
        );
        assert_eq!(
            plan_rebase_opcodes12(&[0x11, 0x20, 0x04, 0x51, 0x00], &segments),
            Err(RebaseError12::Misaligned { segment: 0, offset: 4 })
        );
        assert_eq!(
            plan_rebase_opcodes12(&[0x11, 0x00, 0x01], &segments),
            Err(RebaseError12::TrailingBytes { offset: 2 })
        );
        assert_eq!(
            plan_rebase_opcodes12(&[0x11, 0x20, 0x00], &segments),
            Err(RebaseError12::MissingDone)
        );
        assert_eq!(
            plan_rebase_opcodes12(&[0x20, 0x00, 0x51, 0x00], &segments),
            Err(RebaseError12::TypeNotSet { offset: 2 })
        );
        assert_eq!(
            plan_rebase_opcodes12(&[0x12, 0x00], &segments),
            Err(RebaseError12::BadType(2))
        );
        assert_eq!(
            plan_rebase_opcodes12(&[0x11, 0x90, 0x00], &segments),
            Err(RebaseError12::UnknownOpcode { offset: 1, opcode: 0x90 })
        );
        assert_eq!(
            plan_rebase_opcodes12(&[0x11, 0x51, 0x00], &segments),
            Err(RebaseError12::NoSegmentSet { offset: 1 })
        );
    }

    #[test]
    fn rebase_apply_slides_once_atomically12() {
        let segments = vec![segment12("__DATA", 0x1_0000, 0x40)];
        let stream: Vec<u8> = vec![0x11, 0x20, 0x00, 0x52, 0x00];
        let plan = plan_rebase_opcodes12(&stream, &segments).unwrap();
        let mut bytes = vec![0u8; 0x40];
        bytes[0..8].copy_from_slice(&0x1_0000u64.to_le_bytes());
        bytes[8..16].copy_from_slice(&0x1_0008u64.to_le_bytes());
        let report = apply_rebase_plan12(&plan, &mut bytes, &segments, 0x5000).unwrap();
        assert_eq!(report.rebased, 2);
        assert_eq!(report.segments_touched, 1);
        assert_eq!(u64::from_le_bytes(bytes[0..8].try_into().unwrap()), 0x1_5000);
        bytes[8..16].copy_from_slice(&u64::MAX.to_le_bytes());
        let before = bytes.clone();
        assert_eq!(
            apply_rebase_plan12(&plan, &mut bytes, &segments, 0x5000),
            Err(RebaseError12::AddressOverflow { segment: 0, offset: 8 })
        );
        assert_eq!(bytes, before);
    }

    fn resolver12() -> FlatResolver12 {
        let mut liba = ImageExports12 {
            name: "libA".to_string(),
            exports: HashMap::new(),
        };
        liba.exports.insert("foo".to_string(), Export12::weak12(0xa000));
        liba.exports.insert("only_a".to_string(), Export12::strong12(0xa100));
        let mut libb = ImageExports12 {
            name: "libB".to_string(),
            exports: HashMap::new(),
        };
        libb.exports.insert("foo".to_string(), Export12::strong12(0xb000));
        libb.exports.insert("bar".to_string(), Export12::reexport12("libA", "only_a"));
        let mut main = ImageExports12 {
            name: "App".to_string(),
            exports: HashMap::new(),
        };
        main.exports.insert("main_sym".to_string(), Export12::strong12(0x1000));
        FlatResolver12::new12(vec![main, liba, libb], "App")
    }

    #[test]
    fn flat_lookup_first_definition_wins12() {
        let resolver = resolver12();
        let resolution = resolver.resolve12(&[], -2, "libB", "foo").unwrap();
        assert_eq!(resolution.addr, 0xa000);
        assert_eq!(resolution.image, "libA");
        assert!(resolution.weak);
        assert!(resolution.flat_fallback);
        assert_eq!(resolution.searched, vec!["App".to_string(), "libA".to_string()]);
    }

    #[test]
    fn weak_lookup_prefers_strong12() {
        let resolver = resolver12();
        let resolution = resolver.resolve12(&[], -3, "libB", "foo").unwrap();
        assert_eq!(resolution.addr, 0xb000);
        assert_eq!(resolution.image, "libB");
        assert!(!resolution.weak);
        assert_eq!(
            resolution.searched,
            vec!["App".to_string(), "libA".to_string(), "libB".to_string()]
        );
    }

    #[test]
    fn ordinal_scopes_are_respected12() {
        let resolver = resolver12();
        let deps = vec!["libB".to_string()];
        let scoped = resolver.resolve12(&deps, 1, "App", "foo").unwrap();
        assert_eq!(scoped.addr, 0xb000);
        assert!(!scoped.flat_fallback);
        let own = resolver.resolve12(&deps, 0, "libA", "only_a").unwrap();
        assert_eq!(own.addr, 0xa100);
        let main = resolver.resolve12(&deps, -1, "libA", "main_sym").unwrap();
        assert_eq!(main.addr, 0x1000);
        assert_eq!(
            resolver.resolve12(&deps, 1, "App", "only_a"),
            Err(FlatError12::Unresolved {
                symbol: "only_a".to_string(),
                searched: vec!["libB".to_string()],
            })
        );
        assert_eq!(resolver.resolve12(&deps, 5, "App", "foo"), Err(FlatError12::BadOrdinal(5)));
        assert_eq!(resolver.resolve12(&deps, -9, "App", "foo"), Err(FlatError12::BadOrdinal(-9)));
    }

    #[test]
    fn reexport_chain_and_cycle12() {
        let resolver = resolver12();
        let resolution = resolver.resolve12(&[], -2, "App", "bar").unwrap();
        assert_eq!(resolution.addr, 0xa100);
        assert_eq!(resolution.image, "libA");
        assert_eq!(
            resolution.hops,
            vec![
                ("libB".to_string(), "bar".to_string()),
                ("libA".to_string(), "only_a".to_string()),
            ]
        );
        let mut loop_a = ImageExports12 {
            name: "loopA".to_string(),
            exports: HashMap::new(),
        };
        loop_a.exports.insert("x".to_string(), Export12::reexport12("loopB", "x"));
        let mut loop_b = ImageExports12 {
            name: "loopB".to_string(),
            exports: HashMap::new(),
        };
        loop_b.exports.insert("x".to_string(), Export12::reexport12("loopA", "x"));
        let resolver = FlatResolver12::new12(vec![loop_a, loop_b], "loopA");
        match resolver.resolve12(&[], -2, "loopA", "x") {
            Err(FlatError12::ReexportCycle(cycle)) => assert_eq!(cycle.len(), 3),
            other => panic!("expected cycle, got {other:?}"),
        }
    }

    fn image12(name: &str, refcount: u32, deps: &[&str], finalizers: &[&str]) -> ImageFinalizers12 {
        ImageFinalizers12 {
            name: name.to_string(),
            refcount,
            nodelete: false,
            deps: deps.iter().map(|d| d.to_string()).collect(),
            finalizers: finalizers.iter().map(|f| f.to_string()).collect(),
        }
    }

    #[test]
    fn unload_finalizers_dependents_first_reverse_registration12() {
        let mut world = UnloadWorld12::new12(vec![
            image12("libbase", 0, &[], &["base_fini"]),
            image12("libmid", 0, &["libbase"], &["mid_one", "mid_two"]),
            image12("libtop", 1, &["libmid"], &["top_fini"]),
        ]);
        let report = world.dlclose12("libtop", &|_, _| Vec::new()).unwrap();
        assert_eq!(report.unmapped, vec!["libtop", "libmid", "libbase"]);
        assert_eq!(
            report.finalizers_run,
            vec![
                ("libtop".to_string(), "top_fini".to_string()),
                ("libmid".to_string(), "mid_two".to_string()),
                ("libmid".to_string(), "mid_one".to_string()),
                ("libbase".to_string(), "base_fini".to_string()),
            ]
        );
        assert!(!world.is_loaded12("libbase"));
    }

    #[test]
    fn unload_blocked_by_refcount_and_nodelete12() {
        let mut pinned = image12("libpinned", 0, &[], &["fini"]);
        pinned.nodelete = true;
        let mut world = UnloadWorld12::new12(vec![
            pinned,
            image12("libheld", 2, &[], &["fini"]),
            image12("libtop", 1, &["libpinned", "libheld"], &["fini"]),
        ]);
        let report = world.dlclose12("libtop", &|_, _| Vec::new()).unwrap();
        assert_eq!(report.unmapped, vec!["libtop"]);
        assert!(report
            .blocked
            .contains(&("libpinned".to_string(), "nodelete".to_string())));
        assert!(report
            .blocked
            .contains(&("libheld".to_string(), "refcount 2".to_string())));
        assert!(world.is_loaded12("libpinned"));
    }

    #[test]
    fn unload_finalizer_registering_finalizer_runs_it12() {
        let mut world = UnloadWorld12::new12(vec![image12("libx", 1, &[], &["first"])]);
        let report = world
            .dlclose12("libx", &|image, finalizer| {
                if finalizer == "first" {
                    vec![FinalizerEffect12::RegisterFinalizer {
                        image: image.to_string(),
                        name: "late".to_string(),
                    }]
                } else {
                    Vec::new()
                }
            })
            .unwrap();
        assert_eq!(
            report.finalizers_run,
            vec![
                ("libx".to_string(), "first".to_string()),
                ("libx".to_string(), "late".to_string()),
            ]
        );
        assert_eq!(report.unmapped, vec!["libx"]);
    }

    #[test]
    fn unload_finalizer_dlopen_revives_dependency12() {
        let mut world = UnloadWorld12::new12(vec![
            image12("libdep", 0, &[], &["dep_fini"]),
            image12("libtop", 1, &["libdep"], &["top_fini"]),
        ]);
        let report = world
            .dlclose12("libtop", &|_, finalizer| {
                if finalizer == "top_fini" {
                    vec![FinalizerEffect12::Dlopen {
                        image: "libdep".to_string(),
                    }]
                } else {
                    Vec::new()
                }
            })
            .unwrap();
        assert_eq!(report.unmapped, vec!["libtop"]);
        assert_eq!(report.revived, vec!["libdep"]);
        assert!(world.is_loaded12("libdep"));
        assert_eq!(world.refcount12("libdep"), Some(1));
    }

    #[test]
    fn unload_unknown_image_errors12() {
        let mut world = UnloadWorld12::new12(vec![image12("libx", 1, &[], &[])]);
        assert_eq!(
            world.dlclose12("nope", &|_, _| Vec::new()),
            Err(UnloadError12::UnknownImage("nope".to_string()))
        );
    }
}
