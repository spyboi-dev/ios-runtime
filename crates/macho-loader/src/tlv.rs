//! Guest thread-local variable (TLV) descriptor installation.
//!
//! Darwin thread-local variables are reached through descriptors
//! in `__DATA,__thread_vars` (`S_THREAD_LOCAL_VARIABLES`). Guest
//! code loads the descriptor's thunk pointer and calls it with
//! the descriptor address in x0; the thunk returns the address
//! of the calling thread's copy of the variable. The variable's
//! initial bytes live in the image's thread-local template: the
//! `S_THREAD_LOCAL_REGULAR` sections (`__thread_data`) followed
//! by the `S_THREAD_LOCAL_ZEROFILL` sections (`__thread_bss`).
//! `S_THREAD_LOCAL_INIT_FUNCTION_POINTERS` (`__thread_init`)
//! holds functions that run once per thread when that thread's
//! block is first created, and `S_THREAD_LOCAL_VARIABLE_POINTERS`
//! (`__thread_ptrs`) holds pointers to descriptors for indirect
//! access; those pointers are ordinary rebased pointers and
//! need no TLV-specific work once fixups have run.
//!
//! The runtime descriptor layout installed here is the dyld
//! layout recorded in `docs/reference/mldr-tlv.md`: 24 bytes,
//! `{thunk u64, key u32 @8, offset u32 @12, initRel i32 @16,
//! blockSize u32 @20}`, where `initRel` is relative to
//! `&desc[16]` and points at the variable's bytes in the mapped
//! template. In the file, the third word of each descriptor
//! carries the linker-assigned offset of the variable within
//! the template; the loader validates those offsets and falls
//! back to an even split of the template when
//! they are absent or inconsistent (synthetic images).
//!
//! Installation is split in two: `plan_tlv` reads the image
//! through a caller-supplied reader (guest memory after binds,
//! or file bytes in tests) and produces a `TlvImagePlan`;
//! `install_tlv` writes the encoded descriptors into modelled
//! guest memory. The bridge writes the same encodings through
//! its own memory path and registers the plan with the
//! executor's allocation core (`native_executor::
//! tlv_descriptors`), which owns the thunk and the per-thread
//! blocks.

use crate::LoaderError;
use guest_memory::GuestMemory;
use macho_parser::round3::{section_type, SectionType};
use macho_parser::MachOImage;

/// Size of one runtime TLV descriptor.
pub const TLV_DESCRIPTOR_SIZE: usize = 24;
/// Descriptor field offsets within the 24-byte layout.
pub const TLV_THUNK_OFFSET: usize = 0;
pub const TLV_KEY_OFFSET: usize = 8;
pub const TLV_VAR_OFFSET_OFFSET: usize = 12;
pub const TLV_INIT_REL_OFFSET: usize = 16;
pub const TLV_BLOCK_SIZE_OFFSET: usize = 20;

/// Allocates pthread-style keys for TLV descriptors, one key
/// per descriptor. Key 0 is never handed out: slot 0 of the
/// Darwin TLS block is the pthread self pointer, and the
/// executor's slot model reserves it the same way.
#[derive(Debug, Clone)]
pub struct TlvKeyAllocator {
    next: u32,
}

impl TlvKeyAllocator {
    pub fn new() -> Self {
        Self { next: 1 }
    }

    /// Start allocation at `start` (tests use disjoint ranges
    /// against the executor's process-wide registry).
    pub fn with_start(start: u32) -> Self {
        Self { next: start.max(1) }
    }

    pub fn alloc(&mut self) -> u32 {
        let key = self.next;
        self.next += 1;
        key
    }

    pub fn peek(&self) -> u32 {
        self.next
    }
}

impl Default for TlvKeyAllocator {
    fn default() -> Self {
        Self::new()
    }
}

/// One descriptor ready to install.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TlvDescriptorPlan {
    /// Guest address of the descriptor (`__thread_vars` entry).
    pub desc_addr: u64,
    /// Key allocated for this descriptor.
    pub key: u32,
    /// Offset of the variable within the per-thread block.
    pub offset: u32,
    /// Variable size in bytes (distance to the next variable,
    /// or to the end of the block for the last one).
    pub var_size: u32,
    /// Offset from `&desc[16]` to the variable's template
    /// bytes in mapped guest memory.
    pub init_rel: i32,
    /// Total per-thread block size for the image.
    pub block_size: u32,
}

/// Everything the executor needs to serve one image's TLVs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlvImagePlan {
    pub descriptors: Vec<TlvDescriptorPlan>,
    /// Template bytes: `S_THREAD_LOCAL_REGULAR` contents in
    /// section order, then zeroes for the zerofill sections.
    /// Length equals `block_size`.
    pub template: Vec<u8>,
    pub block_size: u32,
    /// Guest addresses from `S_THREAD_LOCAL_INIT_FUNCTION_
    /// POINTERS`, PAC-stripped, in section order. Run once
    /// per thread when its block is created.
    pub init_fn_addrs: Vec<u64>,
    /// Number of `__thread_ptrs` entries that point at a
    /// descriptor of this image. Informational: the pointers
    /// themselves are handled by ordinary fixups.
    pub thread_ptr_count: usize,
}

fn align_up(v: u64, a: u64) -> u64 {
    v.div_ceil(a) * a
}

/// Plan TLV installation for one image. Returns `None` when
/// the image has no `__thread_vars` descriptors.
///
/// `read` reads guest bytes at a slid guest address; it is
/// called for descriptor bytes, template bytes, init-function
/// pointers, and thread pointers. A failed read of required
/// bytes is an error, never a silent skip.
pub fn plan_tlv(
    image: &MachOImage,
    slide: u64,
    read: &dyn Fn(u64, usize) -> Option<Vec<u8>>,
    keys: &mut TlvKeyAllocator,
) -> Result<Option<TlvImagePlan>, LoaderError> {
    // Collect the thread-local sections in image order.
    let mut vars_sections: Vec<(u64, u64)> = Vec::new(); // (addr, size)
    let mut template_sections: Vec<(u64, u64, bool)> = Vec::new(); // (addr, size, zerofill)
    let mut init_sections: Vec<(u64, u64)> = Vec::new();
    let mut ptrs_sections: Vec<(u64, u64)> = Vec::new();
    for segment in &image.segments {
        for section in &segment.sections {
            match section_type(section.flags) {
                SectionType::ThreadLocalVariables => {
                    vars_sections.push((section.addr, section.size));
                }
                SectionType::ThreadLocalRegular => {
                    template_sections.push((section.addr, section.size, false));
                }
                SectionType::ThreadLocalZerofill => {
                    template_sections.push((section.addr, section.size, true));
                }
                SectionType::ThreadLocalInitFunctionPointers => {
                    init_sections.push((section.addr, section.size));
                }
                SectionType::ThreadLocalVariablePointers => {
                    ptrs_sections.push((section.addr, section.size));
                }
                _ => {}
            }
        }
    }
    if vars_sections.is_empty() {
        return Ok(None);
    }

    // Descriptor guest addresses and their file (linker)
    // offsets, read from the third word of each descriptor.
    let mut desc_addrs: Vec<u64> = Vec::new();
    let mut linker_offsets: Vec<u64> = Vec::new();
    for (addr, size) in &vars_sections {
        if size % (TLV_DESCRIPTOR_SIZE as u64) != 0 {
            return Err(LoaderError::InvalidMetadata(format!(
                "__thread_vars size {size} is not a multiple of {TLV_DESCRIPTOR_SIZE}"
            )));
        }
        let bytes = read(addr + slide, *size as usize).ok_or_else(|| {
            LoaderError::InvalidMetadata(format!(
                "cannot read __thread_vars at {:#x}",
                addr + slide
            ))
        })?;
        for (i, chunk) in bytes.chunks_exact(TLV_DESCRIPTOR_SIZE).enumerate() {
            desc_addrs.push(addr + slide + (i * TLV_DESCRIPTOR_SIZE) as u64);
            linker_offsets.push(u64::from_le_bytes(chunk[16..24].try_into().unwrap()));
        }
    }
    if desc_addrs.is_empty() {
        return Ok(None);
    }

    // Template: regular bytes then zerofill zeroes. Track
    // each section's template start so a variable offset maps
    // back to its guest template address for `initRel`.
    let mut template: Vec<u8> = Vec::new();
    let mut section_spans: Vec<(u64, u64, u64)> = Vec::new(); // (template_start, size, guest_addr)
    for (addr, size, zerofill) in &template_sections {
        section_spans.push((template.len() as u64, *size, addr + slide));
        if *zerofill {
            template.resize(template.len() + *size as usize, 0);
        } else {
            let bytes = read(addr + slide, *size as usize).ok_or_else(|| {
                LoaderError::InvalidMetadata(format!(
                    "cannot read thread-local template at {:#x}",
                    addr + slide
                ))
            })?;
            template.extend_from_slice(&bytes);
        }
    }
    if template.is_empty() {
        return Err(LoaderError::InvalidMetadata(
            "image has __thread_vars but no thread-local template".to_string(),
        ));
    }
    let block_size = align_up(template.len() as u64, 16);
    template.resize(block_size as usize, 0);
    if block_size > u32::MAX as u64 {
        return Err(LoaderError::InvalidMetadata(
            "thread-local block exceeds u32".to_string(),
        ));
    }

    // Variable offsets: trust the linker offsets when they
    // are strictly increasing and inside the block; otherwise
    // split the block evenly (16-byte aligned) in descriptor
    // order.
    let linker_ok = linker_offsets.first() == Some(&0)
        && linker_offsets.windows(2).all(|w| w[0] < w[1])
        && linker_offsets.iter().all(|o| *o < block_size);
    let offsets: Vec<u64> = if linker_ok {
        linker_offsets
    } else {
        let n = desc_addrs.len() as u64;
        let slot = (block_size / n) & !7;
        if slot == 0 {
            return Err(LoaderError::InvalidMetadata(
                "thread-local block too small for descriptor count".to_string(),
            ));
        }
        (0..n).map(|i| i * slot).collect()
    };
    if let Some(last) = offsets.last() {
        if *last >= block_size {
            return Err(LoaderError::InvalidMetadata(
                "thread-local variable offset outside block".to_string(),
            ));
        }
    }

    let template_addr_of = |offset: u64| -> Option<u64> {
        for (start, size, guest) in &section_spans {
            if offset >= *start && offset < start + size {
                return Some(guest + (offset - start));
            }
        }
        // Offset in the alignment tail past the last section:
        // point at the last section's end.
        section_spans
            .last()
            .map(|(start, size, guest)| guest + (offset - start).min(*size))
    };

    let mut descriptors = Vec::with_capacity(desc_addrs.len());
    for (i, desc_addr) in desc_addrs.iter().enumerate() {
        let offset = offsets[i];
        let var_size = offsets
            .get(i + 1)
            .map(|next| next - offset)
            .unwrap_or(block_size - offset);
        let var_template_addr = template_addr_of(offset).ok_or_else(|| {
            LoaderError::InvalidMetadata("no template section for TLV variable".to_string())
        })?;
        let init_rel = var_template_addr as i64 - (*desc_addr as i64 + 16);
        let init_rel = i32::try_from(init_rel).map_err(|_| {
            LoaderError::InvalidMetadata("TLV initRel does not fit i32".to_string())
        })?;
        descriptors.push(TlvDescriptorPlan {
            desc_addr: *desc_addr,
            key: keys.alloc(),
            offset: offset as u32,
            var_size: var_size as u32,
            init_rel,
            block_size: block_size as u32,
        });
    }

    // Init-function pointers: guest code addresses, run once
    // per thread. PAC bits from signed fixups are stripped;
    // the executor calls the canonical address.
    let mut init_fn_addrs = Vec::new();
    for (addr, size) in &init_sections {
        if size % 8 != 0 {
            return Err(LoaderError::InvalidMetadata(format!(
                "__thread_init size {size} is not a multiple of 8"
            )));
        }
        let bytes = read(addr + slide, *size as usize).ok_or_else(|| {
            LoaderError::InvalidMetadata(format!(
                "cannot read __thread_init at {:#x}",
                addr + slide
            ))
        })?;
        for chunk in bytes.chunks_exact(8) {
            let raw = u64::from_le_bytes(chunk.try_into().unwrap());
            let addr = guest_memory::pac::strip_pac(raw);
            if addr != 0 {
                init_fn_addrs.push(addr);
            }
        }
    }

    // __thread_ptrs entries are rebased pointers to
    // descriptors; count the ones that land on this image's
    // descriptors. Nothing is written for them here.
    let mut thread_ptr_count = 0usize;
    for (addr, size) in &ptrs_sections {
        if let Some(bytes) = read(addr + slide, *size as usize) {
            for chunk in bytes.chunks_exact(8) {
                let raw = u64::from_le_bytes(chunk.try_into().unwrap());
                let target = guest_memory::pac::strip_pac(raw);
                if desc_addrs.contains(&target) {
                    thread_ptr_count += 1;
                }
            }
        }
    }

    Ok(Some(TlvImagePlan {
        descriptors,
        template,
        block_size: block_size as u32,
        init_fn_addrs,
        thread_ptr_count,
    }))
}

/// Encode one descriptor in the runtime layout.
pub fn encode_descriptor(thunk_addr: u64, desc: &TlvDescriptorPlan) -> [u8; TLV_DESCRIPTOR_SIZE] {
    let mut out = [0u8; TLV_DESCRIPTOR_SIZE];
    out[TLV_THUNK_OFFSET..TLV_THUNK_OFFSET + 8].copy_from_slice(&thunk_addr.to_le_bytes());
    out[TLV_KEY_OFFSET..TLV_KEY_OFFSET + 4].copy_from_slice(&desc.key.to_le_bytes());
    out[TLV_VAR_OFFSET_OFFSET..TLV_VAR_OFFSET_OFFSET + 4]
        .copy_from_slice(&desc.offset.to_le_bytes());
    out[TLV_INIT_REL_OFFSET..TLV_INIT_REL_OFFSET + 4].copy_from_slice(&desc.init_rel.to_le_bytes());
    out[TLV_BLOCK_SIZE_OFFSET..TLV_BLOCK_SIZE_OFFSET + 4]
        .copy_from_slice(&desc.block_size.to_le_bytes());
    out
}

/// Decode one descriptor from its 24 runtime bytes:
/// `(thunk, key, offset, init_rel, block_size)`.
pub fn decode_descriptor(bytes: &[u8]) -> Option<(u64, u32, u32, i32, u32)> {
    if bytes.len() < TLV_DESCRIPTOR_SIZE {
        return None;
    }
    Some((
        u64::from_le_bytes(bytes[0..8].try_into().ok()?),
        u32::from_le_bytes(bytes[8..12].try_into().ok()?),
        u32::from_le_bytes(bytes[12..16].try_into().ok()?),
        i32::from_le_bytes(bytes[16..20].try_into().ok()?),
        u32::from_le_bytes(bytes[20..24].try_into().ok()?),
    ))
}

/// Write every descriptor of a plan into modelled guest
/// memory, pointing the thunk field at `thunk_addr`.
pub fn install_tlv(
    memory: &mut GuestMemory,
    plan: &TlvImagePlan,
    thunk_addr: u64,
) -> Result<(), LoaderError> {
    for desc in &plan.descriptors {
        memory.write_bytes(desc.desc_addr, &encode_descriptor(thunk_addr, desc))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use guest_memory::PAGE_SIZE;
    use macho_parser::{Architecture, FileType, Section, Segment};
    use std::collections::HashMap;

    const DATA_ADDR: u64 = 0x1_0000_4000;
    const SLIDE: u64 = 0x4000;
    // Section layout inside __DATA (offsets from DATA_ADDR):
    //   __thread_data  +0x00, 24 bytes: var0 u64, var1 u64, var2 u32+pad
    //   __thread_bss   +0x20, 8 bytes zerofill (var3)
    //   __thread_vars  +0x40, 4 descriptors
    //   __thread_init  +0xA0, 1 pointer
    //   __thread_ptrs  +0xA8, 2 pointers
    const THUNK: u64 = 0xDEAD_0000;

    fn section(name: &str, off: u64, size: u64, flags: u32) -> Section {
        Section {
            name: name.to_string(),
            segment_name: "__DATA".to_string(),
            addr: DATA_ADDR + off,
            size,
            offset: 0,
            flags,
        }
    }

    fn fixture_image(linker_offsets: [u64; 4]) -> (MachOImage, HashMap<u64, Vec<u8>>) {
        let image = MachOImage {
            architecture: Architecture::Arm64,
            file_type: FileType::Dylib,
            flags: 0,
            segments: vec![Segment {
                name: "__DATA".to_string(),
                vmaddr: DATA_ADDR,
                vmsize: 0x4000,
                fileoff: 0,
                filesize: 0x4000,
                maxprot: 3,
                initprot: 3,
                flags: 0,
                sections: vec![
                    section("__thread_data", 0x00, 24, 17),
                    section("__thread_bss", 0x20, 8, 18),
                    section("__thread_vars", 0x40, 96, 19),
                    section("__thread_init", 0xA0, 8, 21),
                    section("__thread_ptrs", 0xA8, 16, 20),
                ],
            }],
            dependencies: vec![],
            install_name: None,
            rpaths: vec![],
            exports_trie: None,
            chained_fixups: None,
            dyld_info: None,
            symtab: None,
            entry_offset: None,
            uuid: None,
            build_platform: None,
            encryption_info: None,
            load_command_kinds: vec![],
        };
        let mut mem: HashMap<u64, Vec<u8>> = HashMap::new();
        // Template: var0 = 0x1122334455667788, var1 = 42,
        // var2 = 7 (u32 at offset 16).
        let mut data = vec![0u8; 24];
        data[0..8].copy_from_slice(&0x1122_3344_5566_7788u64.to_le_bytes());
        data[8..16].copy_from_slice(&42u64.to_le_bytes());
        data[16..20].copy_from_slice(&7u32.to_le_bytes());
        mem.insert(DATA_ADDR + SLIDE, data);
        // Descriptors in file form: thunk 0, key 0, linker offset.
        let mut vars = vec![0u8; 96];
        for (i, off) in linker_offsets.iter().enumerate() {
            vars[i * 24 + 16..i * 24 + 24].copy_from_slice(&off.to_le_bytes());
        }
        mem.insert(DATA_ADDR + SLIDE + 0x40, vars);
        // One init function at a guest code address.
        mem.insert(
            DATA_ADDR + SLIDE + 0xA0,
            0x1_0000_1234u64.to_le_bytes().to_vec(),
        );
        // Two thread pointers: descriptors 0 and 2.
        let mut ptrs = Vec::new();
        ptrs.extend_from_slice(&(DATA_ADDR + SLIDE + 0x40).to_le_bytes());
        ptrs.extend_from_slice(&(DATA_ADDR + SLIDE + 0x40 + 48).to_le_bytes());
        mem.insert(DATA_ADDR + SLIDE + 0xA8, ptrs);
        (image, mem)
    }

    fn reader(mem: &HashMap<u64, Vec<u8>>) -> impl Fn(u64, usize) -> Option<Vec<u8>> + '_ {
        move |addr, len| {
            // Exact-region reads only; the planner reads whole
            // sections.
            mem.get(&addr).and_then(|b| {
                if b.len() >= len {
                    Some(b[..len].to_vec())
                } else {
                    None
                }
            })
        }
    }

    #[test]
    fn plan_installs_dyld_layout_with_linker_offsets() {
        let (image, mem) = fixture_image([0, 8, 16, 24]);
        let mut keys = TlvKeyAllocator::with_start(100);
        let plan = plan_tlv(&image, SLIDE, &reader(&mem), &mut keys)
            .unwrap()
            .expect("plan");
        assert_eq!(plan.descriptors.len(), 4);
        assert_eq!(plan.block_size, 32); // 24 regular + 8 zerofill
        assert_eq!(plan.template.len(), 32);
        assert_eq!(
            u64::from_le_bytes(plan.template[0..8].try_into().unwrap()),
            0x1122_3344_5566_7788
        );
        assert_eq!(&plan.template[24..32], &[0u8; 8]); // zerofill var3
        assert_eq!(plan.init_fn_addrs, vec![0x1_0000_1234]);
        assert_eq!(plan.thread_ptr_count, 2);

        let offsets: Vec<u32> = plan.descriptors.iter().map(|d| d.offset).collect();
        assert_eq!(offsets, vec![0, 8, 16, 24]);
        let sizes: Vec<u32> = plan.descriptors.iter().map(|d| d.var_size).collect();
        assert_eq!(sizes, vec![8, 8, 8, 8]);
        let keys_seen: Vec<u32> = plan.descriptors.iter().map(|d| d.key).collect();
        assert_eq!(keys_seen, vec![100, 101, 102, 103]);

        // initRel lands on the variable's template bytes:
        // vars 0-2 in __thread_data at +0x00, var3 in
        // __thread_bss at +0x20 (template offset 24).
        for desc in &plan.descriptors {
            let target = (desc.desc_addr as i64 + 16 + desc.init_rel as i64) as u64;
            let expected = if desc.offset < 24 {
                DATA_ADDR + SLIDE + desc.offset as u64
            } else {
                DATA_ADDR + SLIDE + 0x20 + (desc.offset as u64 - 24)
            };
            assert_eq!(target, expected);
        }

        // Install into modelled memory and decode back.
        let mut memory = GuestMemory::new();
        memory
            .map(DATA_ADDR + SLIDE, PAGE_SIZE, 3, "__DATA")
            .unwrap();
        install_tlv(&mut memory, &plan, THUNK).unwrap();
        for desc in &plan.descriptors {
            let bytes = memory.read_bytes(desc.desc_addr, 24).unwrap();
            let (thunk, key, offset, init_rel, block_size) = decode_descriptor(&bytes).unwrap();
            assert_eq!(thunk, THUNK);
            assert_eq!(key, desc.key);
            assert_eq!(offset, desc.offset);
            assert_eq!(init_rel, desc.init_rel);
            assert_eq!(block_size, 32);
        }
    }

    #[test]
    fn plan_falls_back_when_linker_offsets_are_absent() {
        let (image, mem) = fixture_image([0, 0, 0, 0]);
        let mut keys = TlvKeyAllocator::new();
        let plan = plan_tlv(&image, SLIDE, &reader(&mem), &mut keys)
            .unwrap()
            .expect("plan");
        // 32-byte block, 4 descriptors: even split into
        // 8-byte slots in descriptor order. (Real linkers
        // always fill offsets; this pins the fallback.)
        let offsets: Vec<u32> = plan.descriptors.iter().map(|d| d.offset).collect();
        assert_eq!(offsets, vec![0, 8, 16, 24]);
    }

    #[test]
    fn no_thread_vars_no_plan() {
        let (mut image, mem) = fixture_image([0, 8, 16, 24]);
        image.segments[0]
            .sections
            .retain(|s| s.name != "__thread_vars");
        let mut keys = TlvKeyAllocator::new();
        assert!(plan_tlv(&image, SLIDE, &reader(&mem), &mut keys)
            .unwrap()
            .is_none());
    }

    #[test]
    fn malformed_thread_vars_size_is_refused() {
        let (mut image, mem) = fixture_image([0, 8, 16, 24]);
        image.segments[0].sections[2].size = 25;
        let mut keys = TlvKeyAllocator::new();
        assert!(plan_tlv(&image, SLIDE, &reader(&mem), &mut keys).is_err());
    }
}
