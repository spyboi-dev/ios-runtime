//! Synthetic Mach-O fixtures shared by the ios-runtime test suites.
//!
//! Every fixture is built by hand in Rust, with the same layout rules
//! as a real Mach-O file: 32-byte 64-bit header, load commands, then
//! section bytes. All addresses are preferred vmaddrs; a loader slide
//! applies on top. Instruction encodings are the standard AArch64
//! encodings, verified byte for byte by the tests that use them.

pub const TEXT_BASE: u64 = 0x1000_0000_0;
pub const DATA_BASE: u64 = 0x1000_0400_0;
pub const DATA_FILEOFF: u64 = 0x1000;

const MH_MAGIC_64: u32 = 0xfeed_facf;
const CPU_TYPE_ARM64: u32 = 0x0100_000c;
const CPU_SUBTYPE_ARM64_ALL: u32 = 0;
const MH_EXECUTE: u32 = 0x2;
const MH_DYLIB: u32 = 0x6;
const LC_SEGMENT_64: u32 = 0x19;
const LC_LOAD_DYLIB: u32 = 0xc;
const LC_ID_DYLIB: u32 = 0xd;
const LC_RPATH: u32 = 0x1c;
const LC_MAIN: u32 = 0x28;
const LC_DYLD_EXPORTS_TRIE: u32 = 0x33;
const LC_DYLD_CHAINED_FIXUPS: u32 = 0x34;

const DYLD_CHAINED_PTR_64: u16 = 2;
const DYLD_CHAINED_IMPORT: u32 = 1;

fn push_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn push_u64(buf: &mut Vec<u8>, v: u64) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn push_fixed(buf: &mut Vec<u8>, s: &str, n: usize) {
    let mut field = vec![0u8; n];
    field[..s.len()].copy_from_slice(s.as_bytes());
    buf.extend_from_slice(&field);
}

fn align8(v: usize) -> usize {
    v.div_ceil(8) * 8
}

/// Round a load-command size up to a multiple of 8.
fn round8(v: usize) -> usize {
    align8(v)
}

fn uleb(mut v: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let mut b = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
        }
        out.push(b);
        if v == 0 {
            break;
        }
    }
    out
}

// AArch64 instruction encoders. `movz x0, #42` is 0xd2800540 and
// `ret` is 0xd65f03c0; those two are checked against the encoders
// in the tests.

/// movz rd, #imm16 (no shift).
pub fn movz(rd: u32, imm16: u16) -> u32 {
    0xd280_0000 | ((imm16 as u32) << 5) | rd
}

/// adrp rd, page_offset: page_offset is (target page - pc page),
/// a signed 21-bit page count.
pub fn adrp(rd: u32, page_offset: i64) -> u32 {
    let imm = (page_offset as u64) & 0x1f_ffff;
    0x9000_0000 | (((imm & 0x3) as u32) << 29) | ((((imm >> 2) & 0x7_ffff) as u32) << 5) | rd
}

/// add rd, rn, #imm12.
pub fn add_imm(rd: u32, rn: u32, imm12: u16) -> u32 {
    0x9100_0000 | (((imm12 as u32) & 0xfff) << 10) | (rn << 5) | rd
}

/// ldr rt, [rn, #byte_off]: unsigned offset, scaled by 8.
pub fn ldr_u64(rt: u32, rn: u32, byte_off: u16) -> u32 {
    0xf940_0000 | ((((byte_off / 8) as u32) & 0xfff) << 10) | (rn << 5) | rt
}

/// str rt, [rn, #byte_off]: unsigned offset, scaled by 8.
pub fn str_u64(rt: u32, rn: u32, byte_off: u16) -> u32 {
    0xf900_0000 | ((((byte_off / 8) as u32) & 0xfff) << 10) | (rn << 5) | rt
}

/// br rn.
pub fn br(rn: u32) -> u32 {
    0xd61f_0000 | (rn << 5)
}

pub const RET: u32 = 0xd65f_03c0;

/// One entry in an export trie.
#[derive(Debug, Clone, Copy)]
pub struct TrieEntry<'a> {
    pub name: &'a str,
    pub address: u64,
    pub flags: u64,
    /// Import name when `flags` has REEXPORT (0x08) set.
    pub reexport: Option<&'a str>,
}

/// Build an export trie: one edge per entry off the root, no shared
/// prefixes. Terminal bytes are flags ULEB, address ULEB, then the
/// re-export name when the flags ask for it.
pub fn build_trie(entries: &[TrieEntry]) -> Vec<u8> {
    let mut trie: Vec<u8> = Vec::new();
    trie.push(0); // root terminal size
    trie.push(entries.len() as u8); // child count
    let mut cursor = 2usize;
    for e in entries {
        cursor += e.name.len() + 1 + 1; // label + NUL + 1-byte offset
    }
    let mut node_offsets: Vec<usize> = Vec::new();
    for e in entries {
        node_offsets.push(cursor);
        let mut terminal_len = uleb(e.flags).len() + uleb(e.address).len();
        if let Some(r) = e.reexport {
            terminal_len += r.len() + 1;
        }
        cursor += 1 + terminal_len + 1; // size byte + terminal + child count
    }
    for (e, off) in entries.iter().zip(node_offsets.iter()) {
        trie.extend_from_slice(e.name.as_bytes());
        trie.push(0);
        trie.push(*off as u8);
    }
    for (e, off) in entries.iter().zip(node_offsets.iter()) {
        debug_assert_eq!(trie.len(), *off);
        let mut terminal: Vec<u8> = Vec::new();
        terminal.extend_from_slice(&uleb(e.flags));
        terminal.extend_from_slice(&uleb(e.address));
        if let Some(r) = e.reexport {
            terminal.extend_from_slice(r.as_bytes());
            terminal.push(0);
        }
        trie.push(terminal.len() as u8);
        trie.extend_from_slice(&terminal);
        trie.push(0); // child count
    }
    trie
}

struct SectionSpec<'a> {
    name: &'a str,
    segname: &'a str,
    addr: u64,
    size: u64,
    offset: u32,
    flags: u32,
}

fn segment_cmd(
    name: &str,
    vmaddr: u64,
    vmsize: u64,
    fileoff: u64,
    filesize: u64,
    maxprot: u32,
    initprot: u32,
    sections: &[SectionSpec],
) -> Vec<u8> {
    let mut cmd: Vec<u8> = Vec::new();
    push_u32(&mut cmd, LC_SEGMENT_64);
    push_u32(&mut cmd, 72 + 80 * sections.len() as u32);
    push_fixed(&mut cmd, name, 16);
    push_u64(&mut cmd, vmaddr);
    push_u64(&mut cmd, vmsize);
    push_u64(&mut cmd, fileoff);
    push_u64(&mut cmd, filesize);
    push_u32(&mut cmd, maxprot);
    push_u32(&mut cmd, initprot);
    push_u32(&mut cmd, sections.len() as u32);
    push_u32(&mut cmd, 0);
    for s in sections {
        push_fixed(&mut cmd, s.name, 16);
        push_fixed(&mut cmd, s.segname, 16);
        push_u64(&mut cmd, s.addr);
        push_u64(&mut cmd, s.size);
        push_u32(&mut cmd, s.offset);
        push_u32(&mut cmd, 2); // align 2^2
        push_u32(&mut cmd, 0); // reloff
        push_u32(&mut cmd, 0); // nreloc
        push_u32(&mut cmd, s.flags);
        push_u32(&mut cmd, 0);
        push_u32(&mut cmd, 0);
        push_u32(&mut cmd, 0);
    }
    cmd
}

/// LC_LOAD_DYLIB or LC_ID_DYLIB command with a NUL-terminated name.
fn dylib_cmd(cmd: u32, name: &str) -> Vec<u8> {
    let cmdsize = round8(24 + name.len() + 1);
    let mut c: Vec<u8> = Vec::new();
    push_u32(&mut c, cmd);
    push_u32(&mut c, cmdsize as u32);
    push_u32(&mut c, 24);
    push_u32(&mut c, 0);
    push_u32(&mut c, 0);
    push_u32(&mut c, 0);
    c.extend_from_slice(name.as_bytes());
    c.push(0);
    c.resize(cmdsize, 0);
    c
}

fn rpath_cmd(path: &str) -> Vec<u8> {
    let cmdsize = round8(12 + path.len() + 1);
    let mut c: Vec<u8> = Vec::new();
    push_u32(&mut c, LC_RPATH);
    push_u32(&mut c, cmdsize as u32);
    push_u32(&mut c, 12);
    c.extend_from_slice(path.as_bytes());
    c.push(0);
    c.resize(cmdsize, 0);
    c
}

fn main_cmd(entryoff: u64) -> Vec<u8> {
    let mut c: Vec<u8> = Vec::new();
    push_u32(&mut c, LC_MAIN);
    push_u32(&mut c, 24);
    push_u64(&mut c, entryoff);
    push_u64(&mut c, 0);
    c
}

fn header(file_type: u32, ncmds: u32, sizeofcmds: u32) -> Vec<u8> {
    let mut h: Vec<u8> = Vec::new();
    push_u32(&mut h, MH_MAGIC_64);
    push_u32(&mut h, CPU_TYPE_ARM64);
    push_u32(&mut h, CPU_SUBTYPE_ARM64_ALL);
    push_u32(&mut h, file_type);
    push_u32(&mut h, ncmds);
    push_u32(&mut h, sizeofcmds);
    push_u32(&mut h, 0);
    push_u32(&mut h, 0);
    h
}

/// Chained fixups payload: one segment, one page, one bind chain at
/// page offset 0. `import_name` is the only import, ordinal 0.
fn fixups_payload(import_name: &str) -> Vec<u8> {
    let starts_offset = 28u32;
    let seg_starts_off = starts_offset + 8;
    let imports_offset = seg_starts_off + 24;
    let symbols_offset = imports_offset + 4;
    let mut data: Vec<u8> = Vec::new();
    push_u32(&mut data, 0); // version
    push_u32(&mut data, starts_offset);
    push_u32(&mut data, imports_offset);
    push_u32(&mut data, symbols_offset);
    push_u32(&mut data, 1); // imports_count
    push_u32(&mut data, DYLD_CHAINED_IMPORT);
    push_u32(&mut data, 0); // symbols uncompressed
    push_u32(&mut data, 1); // seg_count
    push_u32(&mut data, 8); // seg_info_offset
    push_u32(&mut data, 24); // segment starts size
    data.extend_from_slice(&0x1000u16.to_le_bytes()); // page_size
    data.extend_from_slice(&DYLD_CHAINED_PTR_64.to_le_bytes());
    // segment_offset is the __DATA segment's file offset: the
    // fixup image is the whole file, so chain offsets land on the
    // __got slot at DATA_FILEOFF, not on the Mach-O header.
    push_u64(&mut data, DATA_FILEOFF); // segment_offset
    push_u32(&mut data, 0xffff_ffff); // max_valid_pointer
    data.extend_from_slice(&1u16.to_le_bytes()); // page_count
    data.extend_from_slice(&0u16.to_le_bytes()); // page_start[0] = 0
    debug_assert_eq!(data.len() as u32, imports_offset);
    push_u32(&mut data, 0); // import: lib 0, weak 0, name_offset 0
    debug_assert_eq!(data.len() as u32, symbols_offset);
    data.extend_from_slice(import_name.as_bytes());
    data.push(0);
    data
}

/// Bind word: ordinal:24, addend:8, reserved:19, next:12, bind:1.
fn bind_word(ordinal: u64, addend: u64, next: u64) -> u64 {
    (ordinal & 0xff_ffff) | ((addend & 0xff) << 24) | (next << 51) | (1u64 << 63)
}

// ---------------------------------------------------------------------
// Dylib fixture
// ---------------------------------------------------------------------

/// MH_DYLIB arm64 exporting `_get_answer` (mov x0, #42; ret) with a
/// `__mod_init_func` initializer that stores 1 into a flag word.
#[derive(Debug, Clone)]
pub struct DylibFixture {
    pub file: Vec<u8>,
    pub install_name: &'static str,
    pub get_answer_vmaddr: u64,
    pub init_vmaddr: u64,
    pub flag_vmaddr: u64,
    pub mod_init_func_vmaddr: u64,
}

pub fn dylib_fixture() -> DylibFixture {
    let install_name = "@rpath/libanswer.dylib";
    // Code offsets are computed after the load commands are built.
    // Commands: TEXT seg (152), DATA seg (232), LC_ID_DYLIB (48),
    // LC_DYLD_EXPORTS_TRIE (16, linkedit_data_command): sizeofcmds 448, code at 480.
    let code_off = 480usize;
    let get_answer_vmaddr = TEXT_BASE + code_off as u64;
    let init_vmaddr = TEXT_BASE + (code_off + 8) as u64;
    let flag_vmaddr = DATA_BASE + 8;
    let mod_init_func_vmaddr = DATA_BASE;

    let trie = build_trie(&[TrieEntry {
        name: "_get_answer",
        address: get_answer_vmaddr,
        flags: 0,
        reexport: None,
    }]);
    let trie_off = code_off + 28;
    let text_filesize = (trie_off + trie.len()) as u64;

    let text_seg = segment_cmd(
        "__TEXT",
        TEXT_BASE,
        0x4000,
        0,
        text_filesize,
        7,
        5,
        &[SectionSpec {
            name: "__text",
            segname: "__TEXT",
            addr: TEXT_BASE + code_off as u64,
            size: 28,
            offset: code_off as u32,
            flags: 0x8000_0400,
        }],
    );
    let data_seg = segment_cmd(
        "__DATA",
        DATA_BASE,
        0x4000,
        DATA_FILEOFF,
        16,
        3,
        3,
        &[
            SectionSpec {
                name: "__mod_init_func",
                segname: "__DATA",
                addr: DATA_BASE,
                size: 8,
                offset: DATA_FILEOFF as u32,
                flags: 0x9,
            },
            SectionSpec {
                name: "__data",
                segname: "__DATA",
                addr: DATA_BASE + 8,
                size: 8,
                offset: (DATA_FILEOFF + 8) as u32,
                flags: 0,
            },
        ],
    );
    let mut trie_cmd: Vec<u8> = Vec::new();
    push_u32(&mut trie_cmd, LC_DYLD_EXPORTS_TRIE);
    push_u32(&mut trie_cmd, 16);
    push_u32(&mut trie_cmd, trie_off as u32);
    push_u32(&mut trie_cmd, trie.len() as u32);

    let cmds_len = text_seg.len() + data_seg.len() + dylib_cmd(LC_ID_DYLIB, install_name).len() + 16;
    let mut file = header(MH_DYLIB, 4, cmds_len as u32);
    file.extend_from_slice(&text_seg);
    file.extend_from_slice(&data_seg);
    file.extend_from_slice(&dylib_cmd(LC_ID_DYLIB, install_name));
    file.extend_from_slice(&trie_cmd);
    debug_assert_eq!(file.len(), code_off);

    // __text: get_answer then the initializer.
    // get_answer: mov x0, #42; ret
    file.extend_from_slice(&movz(0, 42).to_le_bytes());
    file.extend_from_slice(&RET.to_le_bytes());
    // init: adrp x0, #4 pages (DATA page - TEXT page); add x0, x0, #8;
    // mov x1, #1; str x1, [x0]; ret
    file.extend_from_slice(&adrp(0, 4).to_le_bytes());
    file.extend_from_slice(&add_imm(0, 0, 8).to_le_bytes());
    file.extend_from_slice(&movz(1, 1).to_le_bytes());
    file.extend_from_slice(&str_u64(1, 0, 0).to_le_bytes());
    file.extend_from_slice(&RET.to_le_bytes());
    debug_assert_eq!(file.len(), trie_off);
    file.extend_from_slice(&trie);
    debug_assert_eq!(file.len() as u64, text_filesize);
    // __DATA at file offset 0x1000: mod_init_func pointer, flag word.
    file.resize(DATA_FILEOFF as usize, 0);
    file.extend_from_slice(&init_vmaddr.to_le_bytes());
    file.extend_from_slice(&0u64.to_le_bytes());

    DylibFixture {
        file,
        install_name,
        get_answer_vmaddr,
        init_vmaddr,
        flag_vmaddr,
        mod_init_func_vmaddr,
    }
}

// ---------------------------------------------------------------------
// Named dylib fixture
// ---------------------------------------------------------------------

/// MH_DYLIB arm64 exporting one caller-chosen symbol that returns
/// `value` (`mov x0, #value; ret`), with a `__mod_init_func`
/// initializer that stores 1 into a flag word. The install name,
/// symbol, and return value are caller-chosen, so a test can build
/// a set of dylibs that load together. Code offsets are computed
/// from the real command sizes, so a longer name moves the code.
#[derive(Debug, Clone)]
pub struct NamedDylibFixture {
    pub file: Vec<u8>,
    pub install_name: String,
    pub symbol: String,
    pub value: u16,
    pub symbol_vmaddr: u64,
    pub init_vmaddr: u64,
    pub flag_vmaddr: u64,
    pub mod_init_func_vmaddr: u64,
}

pub fn dylib_fixture_named(install_name: &str, symbol: &str, value: u16) -> NamedDylibFixture {
    // Commands: TEXT seg (152), DATA seg (232), LC_ID_DYLIB,
    // LC_DYLD_EXPORTS_TRIE (16, linkedit_data_command).
    let cmds_len = 152 + 232 + dylib_cmd(LC_ID_DYLIB, install_name).len() + 16;
    let code_off = align8(32 + cmds_len);
    let symbol_vmaddr = TEXT_BASE + code_off as u64;
    let init_vmaddr = TEXT_BASE + (code_off + 8) as u64;
    let flag_vmaddr = DATA_BASE + 8;
    let mod_init_func_vmaddr = DATA_BASE;

    let trie = build_trie(&[TrieEntry {
        name: symbol,
        address: symbol_vmaddr,
        flags: 0,
        reexport: None,
    }]);
    let trie_off = code_off + 28;
    let text_filesize = (trie_off + trie.len()) as u64;

    let text_seg = segment_cmd(
        "__TEXT",
        TEXT_BASE,
        0x4000,
        0,
        text_filesize,
        7,
        5,
        &[SectionSpec {
            name: "__text",
            segname: "__TEXT",
            addr: TEXT_BASE + code_off as u64,
            size: 28,
            offset: code_off as u32,
            flags: 0x8000_0400,
        }],
    );
    let data_seg = segment_cmd(
        "__DATA",
        DATA_BASE,
        0x4000,
        DATA_FILEOFF,
        16,
        3,
        3,
        &[
            SectionSpec {
                name: "__mod_init_func",
                segname: "__DATA",
                addr: DATA_BASE,
                size: 8,
                offset: DATA_FILEOFF as u32,
                flags: 0x9,
            },
            SectionSpec {
                name: "__data",
                segname: "__DATA",
                addr: DATA_BASE + 8,
                size: 8,
                offset: (DATA_FILEOFF + 8) as u32,
                flags: 0,
            },
        ],
    );
    let mut trie_cmd: Vec<u8> = Vec::new();
    push_u32(&mut trie_cmd, LC_DYLD_EXPORTS_TRIE);
    push_u32(&mut trie_cmd, 16);
    push_u32(&mut trie_cmd, trie_off as u32);
    push_u32(&mut trie_cmd, trie.len() as u32);

    let mut file = header(MH_DYLIB, 4, cmds_len as u32);
    file.extend_from_slice(&text_seg);
    file.extend_from_slice(&data_seg);
    file.extend_from_slice(&dylib_cmd(LC_ID_DYLIB, install_name));
    file.extend_from_slice(&trie_cmd);
    debug_assert_eq!(file.len(), code_off);

    // __text: the exported function, then the initializer.
    // function: mov x0, #value; ret
    file.extend_from_slice(&movz(0, value).to_le_bytes());
    file.extend_from_slice(&RET.to_le_bytes());
    // init: adrp x0, #4 pages (DATA page - TEXT page); add x0, x0, #8;
    // mov x1, #1; str x1, [x0]; ret
    file.extend_from_slice(&adrp(0, 4).to_le_bytes());
    file.extend_from_slice(&add_imm(0, 0, 8).to_le_bytes());
    file.extend_from_slice(&movz(1, 1).to_le_bytes());
    file.extend_from_slice(&str_u64(1, 0, 0).to_le_bytes());
    file.extend_from_slice(&RET.to_le_bytes());
    debug_assert_eq!(file.len(), trie_off);
    file.extend_from_slice(&trie);
    debug_assert_eq!(file.len() as u64, text_filesize);
    // __DATA at file offset 0x1000: mod_init_func pointer, flag word.
    file.resize(DATA_FILEOFF as usize, 0);
    file.extend_from_slice(&init_vmaddr.to_le_bytes());
    file.extend_from_slice(&0u64.to_le_bytes());

    NamedDylibFixture {
        file,
        install_name: install_name.to_string(),
        symbol: symbol.to_string(),
        value,
        symbol_vmaddr,
        init_vmaddr,
        flag_vmaddr,
        mod_init_func_vmaddr,
    }
}

// ---------------------------------------------------------------------
// Executable-with-dependency fixture
// ---------------------------------------------------------------------

/// MH_EXECUTE arm64 that depends on `@rpath/libanswer.dylib` and
/// calls `_get_answer` through a bound `__got` slot. The entry code
/// loads the slot and branches to it, so the return value is the
/// dylib function's return value. The slot is bound by a chained
/// fixup (bind ordinal 0, import `_get_answer`).
#[derive(Debug, Clone)]
pub struct ExecWithDepFixture {
    pub file: Vec<u8>,
    pub entry_vmaddr: u64,
    pub slot_vmaddr: u64,
    pub dep_name: String,
}

pub fn exec_with_dep_fixture() -> ExecWithDepFixture {
    exec_with_dep_fixture_named("@rpath/libanswer.dylib")
}

/// Same as `exec_with_dep_fixture` with an arbitrary dependency
/// install name. The code offset is computed from the real command
/// sizes, so a longer name moves the code.
pub fn exec_with_dep_fixture_named(dep_name: &str) -> ExecWithDepFixture {
    let fixups = fixups_payload("_get_answer");
    // Commands: TEXT seg (152), DATA seg (152), LC_LOAD_DYLIB,
    // LC_RPATH (32), LC_MAIN (24), LC_DYLD_CHAINED_FIXUPS (16).
    let cmds_len = 152
        + 152
        + dylib_cmd(LC_LOAD_DYLIB, dep_name).len()
        + rpath_cmd("@loader_path").len()
        + 24
        + 16;
    let code_off = align8(32 + cmds_len);
    let fixups_off = code_off + 12;
    let text_filesize = (fixups_off + fixups.len()) as u64;

    let text_seg = segment_cmd(
        "__TEXT",
        TEXT_BASE,
        0x4000,
        0,
        text_filesize,
        7,
        5,
        &[SectionSpec {
            name: "__text",
            segname: "__TEXT",
            addr: TEXT_BASE + code_off as u64,
            size: 12,
            offset: code_off as u32,
            flags: 0x8000_0400,
        }],
    );
    let data_seg = segment_cmd(
        "__DATA",
        DATA_BASE,
        0x4000,
        DATA_FILEOFF,
        8,
        3,
        3,
        &[SectionSpec {
            name: "__got",
            segname: "__DATA",
            addr: DATA_BASE,
            size: 8,
            offset: DATA_FILEOFF as u32,
            flags: 0x6,
        }],
    );
    let mut fixups_cmd: Vec<u8> = Vec::new();
    push_u32(&mut fixups_cmd, LC_DYLD_CHAINED_FIXUPS);
    push_u32(&mut fixups_cmd, 16);
    push_u32(&mut fixups_cmd, fixups_off as u32);
    push_u32(&mut fixups_cmd, fixups.len() as u32);

    let cmds_len = text_seg.len()
        + data_seg.len()
        + dylib_cmd(LC_LOAD_DYLIB, dep_name).len()
        + rpath_cmd("@loader_path").len()
        + 24
        + 16;
    let mut file = header(MH_EXECUTE, 6, cmds_len as u32);
    file.extend_from_slice(&text_seg);
    file.extend_from_slice(&data_seg);
    file.extend_from_slice(&dylib_cmd(LC_LOAD_DYLIB, dep_name));
    file.extend_from_slice(&rpath_cmd("@loader_path"));
    file.extend_from_slice(&main_cmd(code_off as u64));
    file.extend_from_slice(&fixups_cmd);
    debug_assert_eq!(file.len(), code_off);

    // Entry: adrp x0, #4 pages; ldr x0, [x0, #0]; br x0.
    file.extend_from_slice(&adrp(0, 4).to_le_bytes());
    file.extend_from_slice(&ldr_u64(0, 0, 0).to_le_bytes());
    file.extend_from_slice(&br(0).to_le_bytes());
    debug_assert_eq!(file.len(), fixups_off);
    file.extend_from_slice(&fixups);
    debug_assert_eq!(file.len() as u64, text_filesize);
    // __DATA at file offset 0x1000: the __got slot starts holding the
    // raw chained-fixup bind word (ordinal 0, addend 0, bind bit set).
    // apply_chained_fixups reads that word to learn what to bind,
    // then overwrites the slot with the bound address.
    file.resize(DATA_FILEOFF as usize, 0);
    file.extend_from_slice(&bind_word(0, 0, 0).to_le_bytes());

    ExecWithDepFixture {
        file,
        entry_vmaddr: TEXT_BASE + code_off as u64,
        slot_vmaddr: DATA_BASE,
        dep_name: dep_name.to_string(),
    }
}

// ---------------------------------------------------------------------
// Re-export dylib fixture
// ---------------------------------------------------------------------

/// MH_DYLIB that re-exports `_get_answer` from libanswer: its trie
/// entry carries the REEXPORT flag and the import name.
#[derive(Debug, Clone)]
pub struct ReexportFixture {
    pub file: Vec<u8>,
    pub install_name: &'static str,
}

pub fn reexport_fixture() -> ReexportFixture {
    let install_name = "@rpath/libreexport.dylib";
    let trie = build_trie(&[TrieEntry {
        name: "_get_answer",
        address: 0,
        flags: 0x08, // EXPORT_SYMBOL_FLAGS_REEXPORT
        reexport: Some("_get_answer"),
    }]);
    // The trie offset is computed from the real command sizes: the
    // install name is 24 chars, so LC_ID_DYLIB is 56 bytes, not 48.
    let id_cmd = dylib_cmd(LC_ID_DYLIB, install_name);
    let load_cmd = dylib_cmd(LC_LOAD_DYLIB, "@rpath/libanswer.dylib");
    let cmds_len = 72 + id_cmd.len() + load_cmd.len() + 16;
    let trie_off = 32 + cmds_len;
    let text_filesize = (trie_off + trie.len()) as u64;
    let text_seg = segment_cmd("__TEXT", TEXT_BASE, 0x1000, 0, text_filesize, 7, 5, &[]);
    let mut trie_cmd: Vec<u8> = Vec::new();
    push_u32(&mut trie_cmd, LC_DYLD_EXPORTS_TRIE);
    push_u32(&mut trie_cmd, 16);
    push_u32(&mut trie_cmd, trie_off as u32);
    push_u32(&mut trie_cmd, trie.len() as u32);
    let mut file = header(MH_DYLIB, 4, cmds_len as u32);
    file.extend_from_slice(&text_seg);
    file.extend_from_slice(&dylib_cmd(LC_ID_DYLIB, install_name));
    file.extend_from_slice(&dylib_cmd(LC_LOAD_DYLIB, "@rpath/libanswer.dylib"));
    file.extend_from_slice(&trie_cmd);
    debug_assert_eq!(file.len(), trie_off);
    file.extend_from_slice(&trie);
    debug_assert_eq!(file.len() as u64, text_filesize);
    ReexportFixture { file, install_name }
}

// ---------------------------------------------------------------------
// Objective-C fixture
// ---------------------------------------------------------------------

/// MH_EXECUTE arm64 with one Objective-C class `Answerer` and one
/// method `answer` (mov x0, #42; ret). Sections: `__objc_classlist`,
/// `__objc_selrefs`, `__objc_msgrefs`, `__objc_data`.
#[derive(Debug, Clone)]
pub struct ObjCFixture {
    pub file: Vec<u8>,
    pub class_vmaddr: u64,
    pub class_ro_vmaddr: u64,
    pub method_list_vmaddr: u64,
    pub method_impl_vmaddr: u64,
    pub sel_string_vmaddr: u64,
    pub class_name: &'static str,
    pub method_name: &'static str,
}

pub fn objc_fixture() -> ObjCFixture {
    // class_ro_t is 72 bytes (4 u32s + 7 pointers), so it runs
    // 0x40..0x88, not 0x40..0x80. The method list, name, selector,
    // and types strings follow it at the shifted addresses below;
    // the old 0x80/0xa0/0xa9/0xb0 values overlapped class_ro and
    // made the parser reject the method list.
    let class_vmaddr = DATA_BASE + 0x20;
    let class_ro_vmaddr = DATA_BASE + 0x40;
    let method_list_vmaddr = DATA_BASE + 0x88;
    let name_vmaddr = DATA_BASE + 0xa8;
    let sel_string_vmaddr = DATA_BASE + 0xb1;
    let types_vmaddr = DATA_BASE + 0xb8;
    // Commands: TEXT seg (152), DATA seg (392), LC_MAIN (24):
    // sizeofcmds 568, code at 600.
    let code_off = 600usize;
    let method_impl_vmaddr = TEXT_BASE + code_off as u64;

    let text_seg = segment_cmd(
        "__TEXT",
        TEXT_BASE,
        0x4000,
        0,
        (code_off + 8) as u64,
        7,
        5,
        &[SectionSpec {
            name: "__text",
            segname: "__TEXT",
            addr: TEXT_BASE + code_off as u64,
            size: 8,
            offset: code_off as u32,
            flags: 0x8000_0400,
        }],
    );
    let data_seg = segment_cmd(
        "__DATA",
        DATA_BASE,
        0x4000,
        DATA_FILEOFF,
        188,
        3,
        3,
        &[
            SectionSpec {
                name: "__objc_classlist",
                segname: "__DATA",
                addr: DATA_BASE,
                size: 8,
                offset: DATA_FILEOFF as u32,
                flags: 0,
            },
            SectionSpec {
                name: "__objc_selrefs",
                segname: "__DATA",
                addr: DATA_BASE + 8,
                size: 8,
                offset: (DATA_FILEOFF + 8) as u32,
                flags: 0,
            },
            SectionSpec {
                name: "__objc_msgrefs",
                segname: "__DATA",
                addr: DATA_BASE + 0x10,
                size: 16,
                offset: (DATA_FILEOFF + 0x10) as u32,
                flags: 0,
            },
            SectionSpec {
                name: "__objc_data",
                segname: "__DATA",
                addr: DATA_BASE + 0x20,
                size: 156,
                offset: (DATA_FILEOFF + 0x20) as u32,
                flags: 0,
            },
        ],
    );
    let cmds_len = text_seg.len() + data_seg.len() + 24;
    let mut file = header(MH_EXECUTE, 3, cmds_len as u32);
    file.extend_from_slice(&text_seg);
    file.extend_from_slice(&data_seg);
    file.extend_from_slice(&main_cmd(code_off as u64));
    debug_assert_eq!(file.len(), code_off);
    file.extend_from_slice(&movz(0, 42).to_le_bytes());
    file.extend_from_slice(&RET.to_le_bytes());
    debug_assert_eq!(file.len(), code_off + 8);
    file.resize(DATA_FILEOFF as usize, 0);
    // __objc_classlist: [class struct vmaddr]
    file.extend_from_slice(&class_vmaddr.to_le_bytes());
    // __objc_selrefs: [selector string vmaddr]
    file.extend_from_slice(&sel_string_vmaddr.to_le_bytes());
    // __objc_msgrefs: [imp vmaddr, sel string vmaddr]
    file.extend_from_slice(&method_impl_vmaddr.to_le_bytes());
    file.extend_from_slice(&sel_string_vmaddr.to_le_bytes());
    // __objc_data at DATA_BASE + 0x20:
    // class struct: isa 0, superclass 0, cache 0, bits = class_ro
    file.extend_from_slice(&0u64.to_le_bytes());
    file.extend_from_slice(&0u64.to_le_bytes());
    file.extend_from_slice(&0u64.to_le_bytes());
    file.extend_from_slice(&class_ro_vmaddr.to_le_bytes());
    // class_ro_t: flags, instanceStart, instanceSize, reserved,
    // ivarLayout, name, baseMethods, baseProtocols, ivars,
    // weakIvarLayout, baseProperties
    push_u32(&mut file, 0);
    push_u32(&mut file, 8);
    push_u32(&mut file, 8);
    push_u32(&mut file, 0);
    push_u64(&mut file, 0);
    push_u64(&mut file, name_vmaddr);
    push_u64(&mut file, method_list_vmaddr);
    push_u64(&mut file, 0);
    push_u64(&mut file, 0);
    push_u64(&mut file, 0);
    push_u64(&mut file, 0);
    // method_list_t: entsizeAndFlags 24, count 1, then one method:
    // name, types, imp
    push_u32(&mut file, 24);
    push_u32(&mut file, 1);
    push_u64(&mut file, sel_string_vmaddr);
    push_u64(&mut file, types_vmaddr);
    push_u64(&mut file, method_impl_vmaddr);
    // "Answerer\0" at DATA_BASE + 0xa8
    debug_assert_eq!(file.len() as u64, DATA_FILEOFF + 0xa8);
    file.extend_from_slice(b"Answerer\0");
    // "answer\0" at DATA_BASE + 0xb1
    debug_assert_eq!(file.len() as u64, DATA_FILEOFF + 0xb1);
    file.extend_from_slice(b"answer\0");
    // "i@:\0" at DATA_BASE + 0xb8
    debug_assert_eq!(file.len() as u64, DATA_FILEOFF + 0xb8);
    file.extend_from_slice(b"i@:\0");
    debug_assert_eq!(file.len() as u64, DATA_FILEOFF + 188);

    ObjCFixture {
        file,
        class_vmaddr,
        class_ro_vmaddr,
        method_list_vmaddr,
        method_impl_vmaddr,
        sel_string_vmaddr,
        class_name: "Answerer",
        method_name: "answer",
    }
}

/// Swift nominal type descriptor + protocol conformance fixture.
/// Buffer layout, all offsets in bytes from the buffer start:
///   0: nominal descriptor (flags=1 Struct, parent=0, name rel,
///      access=0)
///   16: conformance descriptor (protocol rel, type rel, witness
///       rel, flags=0)
///   32: witness table [0x1000, 0x2000]
///   48: "Answer\0"  55: "Answerable\0"
#[derive(Debug, Clone)]
pub struct SwiftFixture {
    pub data: Vec<u8>,
    pub descriptor_offset: usize,
    pub conformance_offset: usize,
    pub witness_offset: usize,
}

pub fn swift_fixture() -> SwiftFixture {
    let descriptor_offset = 0usize;
    let conformance_offset = 16usize;
    let witness_offset = 32usize;
    let name_offset = 48usize;
    let protocol_offset = 55usize;
    let mut data = Vec::new();
    // Nominal descriptor.
    push_u32(&mut data, 1);
    push_u32(&mut data, 0);
    push_u32(&mut data, (name_offset as i32 - 8) as u32);
    push_u32(&mut data, 0);
    // Conformance descriptor: protocol field at 16, type at 20,
    // witness at 24, flags at 28.
    push_u32(&mut data, (protocol_offset as i32 - 16) as u32);
    push_u32(&mut data, (name_offset as i32 - 20) as u32);
    push_u32(&mut data, (witness_offset as i32 - 24) as u32);
    push_u32(&mut data, 0);
    // Witness table.
    push_u64(&mut data, 0x1000);
    push_u64(&mut data, 0x2000);
    debug_assert_eq!(data.len(), name_offset);
    data.extend_from_slice(b"Answer\0");
    debug_assert_eq!(data.len(), protocol_offset);
    data.extend_from_slice(b"Answerable\0");
    SwiftFixture {
        data,
        descriptor_offset,
        conformance_offset,
        witness_offset,
    }
}

/// Generic Swift nominal descriptor: flags = Struct | generic,
/// generic context header num_params=1, num_key_arguments=1.
pub fn swift_generic_fixture() -> SwiftFixture {
    let descriptor_offset = 0usize;
    let name_offset = 24usize;
    let mut data = Vec::new();
    push_u32(&mut data, 1 | (1 << 16));
    push_u32(&mut data, 0);
    push_u32(&mut data, (name_offset as i32 - 8) as u32);
    push_u32(&mut data, 0);
    // Generic context header at +16.
    data.extend_from_slice(&1u16.to_le_bytes());
    data.extend_from_slice(&0u16.to_le_bytes());
    data.extend_from_slice(&1u16.to_le_bytes());
    data.extend_from_slice(&0u16.to_le_bytes());
    debug_assert_eq!(data.len(), name_offset);
    data.extend_from_slice(b"Box\0");
    SwiftFixture {
        data,
        descriptor_offset,
        conformance_offset: 0,
        witness_offset: 0,
    }
}

/// Value witness table bytes: size 16, stride 16, alignment 8,
/// flags 0, extra inhabitant count 0.
pub fn swift_value_witness_fixture() -> Vec<u8> {
    let mut data = Vec::new();
    push_u64(&mut data, 16);
    push_u64(&mut data, 16);
    push_u32(&mut data, 8);
    push_u32(&mut data, 0);
    push_u32(&mut data, 0);
    data
}

/// Existential container bytes: type metadata 0x3000, one witness
/// table pointer 0x4000, value 42 as u64.
#[derive(Debug, Clone)]
pub struct SwiftExistentialFixture {
    pub data: Vec<u8>,
    pub num_witness_tables: usize,
}

pub fn swift_existential_fixture() -> SwiftExistentialFixture {
    let mut data = Vec::new();
    push_u64(&mut data, 0x3000);
    push_u64(&mut data, 0x4000);
    push_u64(&mut data, 42);
    SwiftExistentialFixture {
        data,
        num_witness_tables: 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoders_match_known_bytes() {
        assert_eq!(movz(0, 42).to_le_bytes(), [0x40, 0x05, 0x80, 0xd2]);
        assert_eq!(adrp(0, 4).to_le_bytes(), [0x20, 0x00, 0x00, 0x90]);
        assert_eq!(adrp(0, 0).to_le_bytes(), [0x00, 0x00, 0x00, 0x90]);
        assert_eq!(adrp(0, 1).to_le_bytes(), [0x00, 0x00, 0x00, 0xb0]);
        assert_eq!(add_imm(0, 0, 8).to_le_bytes(), [0x00, 0x20, 0x00, 0x91]);
        assert_eq!(ldr_u64(0, 0, 0).to_le_bytes(), [0x00, 0x00, 0x40, 0xf9]);
        assert_eq!(str_u64(1, 0, 0).to_le_bytes(), [0x01, 0x00, 0x00, 0xf9]);
        assert_eq!(br(0).to_le_bytes(), [0x00, 0x00, 0x1f, 0xd6]);
        assert_eq!(RET.to_le_bytes(), [0xc0, 0x03, 0x5f, 0xd6]);
    }

    #[test]
    fn dylib_fixture_layout_is_consistent() {
        let f = dylib_fixture();
        assert_eq!(f.get_answer_vmaddr, TEXT_BASE + 480);
        assert_eq!(f.init_vmaddr, TEXT_BASE + 488);
        assert_eq!(f.flag_vmaddr, DATA_BASE + 8);
        // get_answer bytes: mov x0, #42; ret
        assert_eq!(&f.file[480..488], [0x40, 0x05, 0x80, 0xd2, 0xc0, 0x03, 0x5f, 0xd6]);
        // init bytes: adrp x0, #4; add x0, x0, #8; mov x1, #1; str x1, [x0]; ret
        assert_eq!(&f.file[488..492], [0x20, 0x00, 0x00, 0x90]);
        assert_eq!(&f.file[492..496], [0x00, 0x20, 0x00, 0x91]);
        assert_eq!(&f.file[496..500], [0x21, 0x00, 0x80, 0xd2]);
        assert_eq!(&f.file[500..504], [0x01, 0x00, 0x00, 0xf9]);
        assert_eq!(&f.file[504..508], [0xc0, 0x03, 0x5f, 0xd6]);
        // __mod_init_func points at the initializer.
        assert_eq!(
            u64::from_le_bytes(f.file[0x1000..0x1008].try_into().unwrap()),
            f.init_vmaddr
        );
        // flag word starts 0.
        assert_eq!(
            u64::from_le_bytes(f.file[0x1008..0x1010].try_into().unwrap()),
            0
        );
    }

    #[test]
    fn exec_with_dep_fixture_layout_is_consistent() {
        let f = exec_with_dep_fixture();
        assert_eq!(f.entry_vmaddr, TEXT_BASE + 456);
        assert_eq!(f.slot_vmaddr, DATA_BASE);
        // entry bytes: adrp x0, #4; ldr x0, [x0, #0]; br x0
        assert_eq!(&f.file[456..460], [0x20, 0x00, 0x00, 0x90]);
        assert_eq!(&f.file[460..464], [0x00, 0x00, 0x40, 0xf9]);
        assert_eq!(&f.file[464..468], [0x00, 0x00, 0x1f, 0xd6]);
        // __got slot starts holding the bind word (bind bit set).
        assert_eq!(
            u64::from_le_bytes(f.file[0x1000..0x1008].try_into().unwrap()),
            1u64 << 63
        );
    }

    #[test]
    fn objc_fixture_layout_is_consistent() {
        let f = objc_fixture();
        assert_eq!(f.method_impl_vmaddr, TEXT_BASE + 600);
        assert_eq!(&f.file[600..608], [0x40, 0x05, 0x80, 0xd2, 0xc0, 0x03, 0x5f, 0xd6]);
        assert_eq!(
            u64::from_le_bytes(f.file[0x1000..0x1008].try_into().unwrap()),
            f.class_vmaddr
        );
        assert_eq!(
            u64::from_le_bytes(f.file[0x1008..0x1010].try_into().unwrap()),
            f.sel_string_vmaddr
        );
        assert_eq!(
            u64::from_le_bytes(f.file[0x1010..0x1018].try_into().unwrap()),
            f.method_impl_vmaddr
        );
        // Strings follow class_ro_t (72 bytes) + method list (32):
        // name at +0xa8, selector at +0xb1, types at +0xb8.
        assert_eq!(&f.file[0x10a8..0x10b1], b"Answerer\0");
        assert_eq!(&f.file[0x10b1..0x10b8], b"answer\0");
        assert_eq!(&f.file[0x10b8..0x10bc], b"i@:\0");
    }
}
