//! Running arm64e guest code on a host without FEAT_PAuth.
//!
//! On an ARM64 CPU without pointer authentication the PAC
//! instruction encodings are unallocated: `braa`, `xpaci`,
//! `autia` and friends trap as undefined instructions. In a
//! native HLE runtime that trap lands on the host, and
//! profiling of the same situation in a full-system iOS
//! runtime (iDroid PR #98; oracle notes in
//! `docs/reference/idroid.md`) put the trap cost at 28.9% of
//! boot CPU for `braa` in cache stubs and 7.3% for `xpaci`.
//! The fix there, adopted here in our own code, is to rewrite
//! the PAC instructions in guest code to their plain
//! equivalents at load time, but only on hosts without
//! FEAT_PAuth (`guest_memory::pac::host_has_pauth`). On a
//! PAuth host nothing in this module runs and image bytes are
//! unchanged.
//!
//! Rewrites happen on the writable staging copy of the image
//! (the patched file bytes `apply_fixups_to_file` produces),
//! before the loader maps it, so W^X is never violated: the
//! mapping is created RW, the rewritten bytes are copied in,
//! and it finishes RX, the same shape as every other load.
//!
//! Two regions get different treatment:
//!
//! * Instruction sections (sections whose flags carry
//!   `S_ATTR_PURE_INSTRUCTIONS` or `S_ATTR_SOME_INSTRUCTIONS`,
//!   which includes `__text` and `__stubs`): every PAC
//!   instruction with a plain equivalent is rewritten.
//!   Signing (`pacia`/`pacib`/`pacda`/`pacdb`) and
//!   authentication (`autia`/`autib`/`autda`/`autdb`,
//!   `xpaci`/`xpacd`) become NOP, because on this host every
//!   pointer is plain: signing a plain pointer and stripping
//!   a plain pointer are both the identity, and an
//!   authentication that can only ever see plain pointers
//!   cannot fail. Authenticated branches (`braa`/`brab`,
//!   `blraa`/`blrab`, and the zero-diversifier `braaz` family)
//!   become `br`/`blr`, `retaa`/`retab` becomes `ret`, and
//!   `ldraa`/`ldrab` becomes a plain load when its offset
//!   fits one. A strip-and-compare pointer-validity check
//!   (`xpaci` then compare against the original) stays sound
//!   under the NOP rewrite: fixups store unsigned pointers
//!   (see `PtrauthPolicy::nopauth`), so the strip is the
//!   identity and the check passes exactly for the canonical
//!   pointers the loader stored. What is lost is tamper
//!   detection through PAC validity, which a no-PAuth CPU
//!   cannot provide in the first place.
//! * Headerless executable regions (executable segment bytes
//!   outside any instruction section, and standalone exec
//!   mappings with no Mach-O header): only the exact two
//!   instruction stub pair `ldr x16, [x17]; braa x16, x17`
//!   is rewritten, to `ldr x16, [x17]; br x16`. All 64 fixed
//!   bits must match. Without sections there is no way to
//!   tell code from data, and a single-instruction match
//!   could rewrite a data word that happens to encode a PAC
//!   instruction; the pair is the dyld stub shape and does
//!   not occur as data.
//!
//! The HINT-space PAC instructions (`paciasp`, `autiasp`,
//! `pacia1716`, `xpaclri`, and friends) need no rewrite:
//! HINT encodings execute as NOP on a CPU without FEAT_PAuth.
//! They are counted in the report so the coverage is visible.
//!
//! What has no plain equivalent is reported, not silently
//! left to trap: `pacga`, and `ldraa`/`ldrab` whose offset
//! fits no single plain load (a negative offset below -256
//! without writeback, or a writeback offset outside the
//! pre-index immediate range). `rewrite_image_nopauth`
//! refuses such an image with `DyldError::UnrewrittenPac`;
//! `rewrite_image_nopauth_lenient` rewrites what it can and
//! returns the sites for a caller that prefers to trap only
//! if the site executes.

use crate::DyldError;
use macho_parser::{decode_section_attributes, MachOImage};

/// `nop`.
pub const NOP: u32 = 0xd503_201f;
/// `ldr x16, [x17]`, the first half of the dyld stub pair.
pub const STUB_LDR_X16_X17: u32 = 0xf940_0230;
/// `braa x16, x17`, the second half of the dyld stub pair.
pub const STUB_BRAA_X16_X17: u32 = 0xd71f_0a11;
/// `br x16`, what the stub pair's branch becomes.
pub const STUB_BR_X16: u32 = 0xd61f_0200;

/// One PAC instruction site the rewriter could not rewrite.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnrewrittenSite {
    /// Byte offset into the image bytes passed to the
    /// rewrite call.
    pub offset: usize,
    /// The instruction word at the site.
    pub word: u32,
    /// Which instruction it is: `"pacga"` or `"ldraa"`.
    pub kind: &'static str,
}

/// Counts from one rewrite pass. Every field counts
/// instructions rewritten, except `hint_pac_noop` (HINT-space
/// PAC instructions left alone because they already execute
/// as NOP) and `unrewritten` (sites with no plain
/// equivalent).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RewriteReport {
    pub xpaci: usize,
    pub xpacd: usize,
    /// `pacia`/`pacib`/`pacda`/`pacdb` to NOP.
    pub pac_sign: usize,
    /// `autia`/`autib`/`autda`/`autdb` to NOP.
    pub pac_auth: usize,
    /// `braa`/`brab`/`blraa`/`blrab` and the `braaz` family
    /// to `br`/`blr`, in instruction sections.
    pub branch_auth: usize,
    /// `retaa`/`retab` to `ret`.
    pub ret_auth: usize,
    /// `ldraa`/`ldrab` to a plain load.
    pub ldraa: usize,
    /// Exact stub pairs rewritten in headerless regions.
    pub stub_pairs: usize,
    /// HINT-space PAC instructions counted, not rewritten.
    pub hint_pac_noop: usize,
    pub unrewritten: Vec<UnrewrittenSite>,
}

impl RewriteReport {
    /// Total instructions rewritten.
    pub fn rewritten(&self) -> usize {
        self.xpaci
            + self.xpacd
            + self.pac_sign
            + self.pac_auth
            + self.branch_auth
            + self.ret_auth
            + self.ldraa
            + self.stub_pairs
    }

    fn merge(&mut self, other: RewriteReport) {
        self.xpaci += other.xpaci;
        self.xpacd += other.xpacd;
        self.pac_sign += other.pac_sign;
        self.pac_auth += other.pac_auth;
        self.branch_auth += other.branch_auth;
        self.ret_auth += other.ret_auth;
        self.ldraa += other.ldraa;
        self.stub_pairs += other.stub_pairs;
        self.hint_pac_noop += other.hint_pac_noop;
        self.unrewritten.extend(other.unrewritten);
    }
}

fn read_word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn write_word(bytes: &mut [u8], offset: usize, word: u32) {
    bytes[offset..offset + 4].copy_from_slice(&word.to_le_bytes());
}

/// Which report counter a rewrite belongs to.
#[derive(Clone, Copy)]
enum Counter {
    Xpaci,
    Xpacd,
    Sign,
    Auth,
    Branch,
    Ret,
    Ldraa,
}

/// The plain equivalent of one PAC instruction word, when
/// one exists. Returns the replacement and which report
/// counter it belongs to. `Err(kind)` names a PAC
/// instruction with no single-instruction plain equivalent.
fn plain_equivalent(word: u32) -> Option<Result<(u32, Counter), &'static str>> {
    use Counter::*;
    let rn = (word >> 5) & 0x1f;
    let rd = word & 0x1f;
    // xpaci/xpacd Xd: 0xdac143e0 / 0xdac147e0 with Rd in
    // bits 4:0.
    if word & 0xffff_ffe0 == 0xdac1_43e0 {
        return Some(Ok((NOP, Xpaci)));
    }
    if word & 0xffff_ffe0 == 0xdac1_47e0 {
        return Some(Ok((NOP, Xpacd)));
    }
    // pacia/pacib/pacda/pacdb Xd, Xn: 0xdac10000 with the
    // key in bits 11:10, Rn in bits 9:5, Rd in bits 4:0.
    if word & 0xffff_f000 == 0xdac1_0000 {
        return Some(Ok((NOP, Sign)));
    }
    // autia/autib/autda/autdb Xd, Xn: 0xdac11000, same
    // register fields.
    if word & 0xffff_f000 == 0xdac1_1000 {
        return Some(Ok((NOP, Auth)));
    }
    // braa/brab Xn, Xm: 0xd71f0800 with bit 10 selecting
    // the B key, Xn in bits 9:5, Xm in bits 4:0. Becomes
    // br Xn.
    if word & 0xffff_f800 == 0xd71f_0800 {
        return Some(Ok((0xd61f_0000 | (rn << 5), Branch)));
    }
    // blraa/blrab Xn, Xm: 0xd73f0800, same fields. Becomes
    // blr Xn.
    if word & 0xffff_f800 == 0xd73f_0800 {
        return Some(Ok((0xd63f_0000 | (rn << 5), Branch)));
    }
    // braaz/brabz Xn: 0xd61f081f with Xn in bits 9:5 and
    // Xm fixed at 31. Becomes br Xn.
    if word & 0xffff_f81f == 0xd61f_081f {
        return Some(Ok((0xd61f_0000 | (rn << 5), Branch)));
    }
    // blraaz/blrabz Xn: 0xd63f081f. Becomes blr Xn.
    if word & 0xffff_f81f == 0xd63f_081f {
        return Some(Ok((0xd63f_0000 | (rn << 5), Branch)));
    }
    // retaa/retab: 0xd65f0bff with bit 10 selecting the B
    // key. Becomes ret (0xd65f03c0).
    if word & 0xffff_fbff == 0xd65f_0bff {
        return Some(Ok((0xd65f_03c0, Ret)));
    }
    // ldraa/ldrab Xt, [Xn, #offset]: 0xf8200400 with M in
    // bit 23, S in bit 22, imm9 in bits 20:12, W in bit 11,
    // Rn in bits 9:5, Rt in bits 4:0. The offset is the
    // sign-extended 10-bit (S:imm9) scaled by 8.
    if word & 0xff20_0400 == 0xf820_0400 {
        let imm10 = (((word >> 22) & 1) << 9) | ((word >> 12) & 0x1ff);
        let offset = ((imm10 << 22) as i32 >> 22) * 8;
        let writeback = word & 0x800 != 0;
        let plain = if writeback {
            // Pre-index ldr takes a signed 9-bit byte offset.
            (-256..=255)
                .contains(&offset)
                .then(|| 0xf840_0c00 | (((offset as u32) & 0x1ff) << 12) | (rn << 5) | rd)
        } else if offset >= 0 {
            // Unsigned-offset ldr: imm12 is offset / 8.
            Some(0xf940_0000 | (((offset / 8) as u32) << 10) | (rn << 5) | rd)
        } else if offset >= -256 {
            // ldur: signed 9-bit byte offset.
            Some(0xf840_0000 | (((offset as u32) & 0x1ff) << 12) | (rn << 5) | rd)
        } else {
            None
        };
        return Some(match plain {
            Some(w) => Ok((w, Ldraa)),
            None => Err("ldraa"),
        });
    }
    // pacga Xd, Xn, Xm: 0x9ac03000 with Rm in bits 20:16.
    // Generic authentication has no plain equivalent: the
    // result is a PAC value guest code may compare.
    if word & 0xffe0_fc00 == 0x9ac0_3000 {
        return Some(Err("pacga"));
    }
    None
}

/// Whether `word` is a HINT-space PAC instruction. These
/// execute as NOP without FEAT_PAuth and need no rewrite.
/// HINT numbers: xpaclri 7, pacia1716 8, pacib1716 10,
/// autia1716 12, autib1716 14, paciasp 25, pacibsp 27,
/// autiasp 29, autibsp 31.
fn is_hint_pac(word: u32) -> bool {
    if word & 0xffff_f01f != 0xd503_201f {
        return false;
    }
    matches!((word >> 5) & 0x7f, 7 | 8 | 10 | 12 | 14 | 25 | 27 | 29 | 31)
}

/// Rewrite every PAC instruction in one instruction-section
/// byte range. The range is scanned in 4-byte steps from its
/// start; a trailing partial word is left alone. Returns
/// the counts for this range; unrewritable sites are
/// recorded with offsets relative to `bytes`.
pub fn rewrite_instruction_section(bytes: &mut [u8]) -> RewriteReport {
    let mut report = RewriteReport::default();
    let mut offset = 0;
    while offset + 4 <= bytes.len() {
        let word = read_word(bytes, offset);
        if is_hint_pac(word) {
            report.hint_pac_noop += 1;
        } else if let Some(result) = plain_equivalent(word) {
            match result {
                Ok((replacement, counter)) => {
                    write_word(bytes, offset, replacement);
                    match counter {
                        Counter::Xpaci => report.xpaci += 1,
                        Counter::Xpacd => report.xpacd += 1,
                        Counter::Sign => report.pac_sign += 1,
                        Counter::Auth => report.pac_auth += 1,
                        Counter::Branch => report.branch_auth += 1,
                        Counter::Ret => report.ret_auth += 1,
                        Counter::Ldraa => report.ldraa += 1,
                    }
                }
                Err(kind) => report
                    .unrewritten
                    .push(UnrewrittenSite { offset, word, kind }),
            }
        }
        offset += 4;
    }
    report
}

/// Rewrite the exact dyld stub pair in a headerless
/// executable region: `ldr x16, [x17]` followed by
/// `braa x16, x17` becomes `ldr x16, [x17]` followed by
/// `br x16`. Both words must match exactly; a lone `braa`,
/// a different register pair, or a different load is left
/// alone. The region is scanned in 4-byte steps from its
/// start, so a pair is only matched at instruction
/// alignment relative to the region.
pub fn rewrite_headerless_region(bytes: &mut [u8]) -> RewriteReport {
    let mut report = RewriteReport::default();
    let mut offset = 0;
    while offset + 8 <= bytes.len() {
        if read_word(bytes, offset) == STUB_LDR_X16_X17
            && read_word(bytes, offset + 4) == STUB_BRAA_X16_X17
        {
            write_word(bytes, offset + 4, STUB_BR_X16);
            report.stub_pairs += 1;
            offset += 8;
        } else {
            offset += 4;
        }
    }
    report
}

fn section_range(
    bytes_len: usize,
    offset: u32,
    size: u64,
    what: &'static str,
) -> Result<(usize, usize), DyldError> {
    let start = offset as usize;
    let end = start
        .checked_add(size as usize)
        .ok_or(DyldError::Truncated {
            field: what,
            offset: start,
        })?;
    if end > bytes_len {
        return Err(DyldError::Truncated {
            field: what,
            offset: start,
        });
    }
    Ok((start, end))
}

/// Rewrite one image's bytes for a no-PAuth host: the full
/// PAC set in instruction sections, then the exact stub
/// pair in executable segment bytes outside those sections
/// (stub areas and gaps with no section coverage). Sites
/// with no plain equivalent are reported in the returned
/// report and left in place.
pub fn rewrite_image_nopauth_lenient(
    image: &MachOImage,
    bytes: &mut [u8],
) -> Result<RewriteReport, DyldError> {
    let mut report = RewriteReport::default();
    let mut instruction_ranges: Vec<(usize, usize)> = Vec::new();
    for segment in &image.segments {
        for section in &segment.sections {
            if !decode_section_attributes(section.flags).has_instructions() {
                continue;
            }
            let (start, end) = section_range(
                bytes.len(),
                section.offset,
                section.size,
                "instruction section",
            )?;
            instruction_ranges.push((start, end));
            let mut sub = rewrite_instruction_section(&mut bytes[start..end]);
            for site in &mut sub.unrewritten {
                site.offset += start;
            }
            report.merge(sub);
        }
    }
    // Stub-pair pass over executable segment file bytes. The
    // pair inside an instruction section was already handled
    // by the branch rewrite (its `braa` is now `br`), so the
    // pair no longer matches there; the scan is safe over the
    // whole segment range and only fires outside sections.
    const PROT_EXEC: u32 = 0x4;
    for segment in &image.segments {
        if segment.initprot & PROT_EXEC == 0 || segment.filesize == 0 {
            continue;
        }
        let (start, end) = section_range(
            bytes.len(),
            segment.fileoff as u32,
            segment.filesize,
            "executable segment",
        )?;
        let sub = rewrite_headerless_region(&mut bytes[start..end]);
        report.stub_pairs += sub.stub_pairs;
    }
    Ok(report)
}

/// `rewrite_image_nopauth_lenient`, refusing the image when
/// any PAC instruction has no plain equivalent. The refusal
/// is typed (`DyldError::UnrewrittenPac`) and names the
/// first site, so a load fails at load time instead of
/// trapping when the site executes.
pub fn rewrite_image_nopauth(
    image: &MachOImage,
    bytes: &mut [u8],
) -> Result<RewriteReport, DyldError> {
    let report = rewrite_image_nopauth_lenient(image, bytes)?;
    if let Some(first) = report.unrewritten.first() {
        return Err(DyldError::UnrewrittenPac {
            offset: first.offset,
            word: first.word,
            count: report.unrewritten.len(),
        });
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(list: &[u32]) -> Vec<u8> {
        list.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    fn word_at(bytes: &[u8], index: usize) -> u32 {
        read_word(bytes, index * 4)
    }

    // Encodings verified against clang
    // (-march=armv8.3-a+pauth) output.
    const XPACI_X5: u32 = 0xdac1_43e5;
    const XPACD_X6: u32 = 0xdac1_47e6;
    const PACIA_X0_X1: u32 = 0xdac1_0020;
    const PACIB_X2_X3: u32 = 0xdac1_0462;
    const PACDA_X4_X5: u32 = 0xdac1_08a4;
    const PACDB_X6_X7: u32 = 0xdac1_0ce6;
    const AUTIA_X0_X1: u32 = 0xdac1_1020;
    const AUTIB_X2_X3: u32 = 0xdac1_1462;
    const AUTDA_X4_X5: u32 = 0xdac1_18a4;
    const AUTDB_X6_X7: u32 = 0xdac1_1ce6;
    const BRAA_X16_X17: u32 = 0xd71f_0a11;
    const BRAB_X16_X17: u32 = 0xd71f_0e11;
    const BLRAA_X16_X17: u32 = 0xd73f_0a11;
    const BRAAZ_X16: u32 = 0xd61f_0a1f;
    const BLRABZ_X16: u32 = 0xd63f_0e1f;
    const RETAA: u32 = 0xd65f_0bff;
    const RETAB: u32 = 0xd65f_0fff;
    const LDRAA_X8_X0: u32 = 0xf820_0408;
    const LDRAA_X8_X0_16: u32 = 0xf820_2408;
    const LDRAA_X8_X0_NEG16: u32 = 0xf87f_e408;
    const LDRAA_X8_X0_NEG2048: u32 = 0xf870_0408;
    const LDRAB_X9_X1_8_WB: u32 = 0xf8a0_1c29;
    const PACIASP: u32 = 0xd503_233f;
    const AUTIBSP: u32 = 0xd503_23ff;
    const XPACLRI: u32 = 0xd503_20ff;
    const PACGA_X0_X1_X2: u32 = 0x9ac2_3020;
    const ADD_X0_X0_1: u32 = 0x9100_0400;
    const LDR_X8_X0_16: u32 = 0xf940_0808;
    const LDUR_X8_X0_NEG16: u32 = 0xf85f_0008;
    const LDR_X9_X1_8_PRE: u32 = 0xf840_8c29;
    const BR_X16: u32 = 0xd61f_0200;
    const BLR_X16: u32 = 0xd63f_0200;
    const RET: u32 = 0xd65f_03c0;

    #[test]
    fn probe_instruction_section_rewrites_full_pac_set() {
        let mut bytes = words(&[
            XPACI_X5,
            XPACD_X6,
            PACIA_X0_X1,
            PACIB_X2_X3,
            PACDA_X4_X5,
            PACDB_X6_X7,
            AUTIA_X0_X1,
            AUTIB_X2_X3,
            AUTDA_X4_X5,
            AUTDB_X6_X7,
            BRAA_X16_X17,
            BRAB_X16_X17,
            BLRAA_X16_X17,
            BRAAZ_X16,
            BLRABZ_X16,
            RETAA,
            RETAB,
            LDRAA_X8_X0,
            LDRAA_X8_X0_16,
            LDRAA_X8_X0_NEG16,
            LDRAB_X9_X1_8_WB,
            PACIASP,
            AUTIBSP,
            XPACLRI,
            ADD_X0_X0_1,
        ]);
        let report = rewrite_instruction_section(&mut bytes);
        assert_eq!(report.xpaci, 1);
        assert_eq!(report.xpacd, 1);
        assert_eq!(report.pac_sign, 4);
        assert_eq!(report.pac_auth, 4);
        assert_eq!(report.branch_auth, 5);
        assert_eq!(report.ret_auth, 2);
        assert_eq!(report.ldraa, 4);
        assert_eq!(report.hint_pac_noop, 3);
        assert_eq!(report.stub_pairs, 0);
        assert!(report.unrewritten.is_empty());
        assert_eq!(report.rewritten(), 21);
        for i in 0..10 {
            assert_eq!(word_at(&bytes, i), NOP, "word {i} becomes nop");
        }
        assert_eq!(word_at(&bytes, 10), BR_X16);
        assert_eq!(word_at(&bytes, 11), BR_X16);
        assert_eq!(word_at(&bytes, 12), BLR_X16);
        assert_eq!(word_at(&bytes, 13), BR_X16);
        assert_eq!(word_at(&bytes, 14), BLR_X16);
        assert_eq!(word_at(&bytes, 15), RET);
        assert_eq!(word_at(&bytes, 16), RET);
        assert_eq!(word_at(&bytes, 17), 0xf940_0008, "ldraa [x0] -> ldr [x0]");
        assert_eq!(word_at(&bytes, 18), LDR_X8_X0_16);
        assert_eq!(word_at(&bytes, 19), LDUR_X8_X0_NEG16);
        assert_eq!(word_at(&bytes, 20), LDR_X9_X1_8_PRE);
        assert_eq!(word_at(&bytes, 21), PACIASP, "hint pac untouched");
        assert_eq!(word_at(&bytes, 22), AUTIBSP, "hint pac untouched");
        assert_eq!(word_at(&bytes, 23), XPACLRI, "hint pac untouched");
        assert_eq!(word_at(&bytes, 24), ADD_X0_X0_1, "plain code untouched");
    }

    #[test]
    fn probe_unrewritable_sites_are_reported_not_rewritten() {
        let mut bytes = words(&[LDRAA_X8_X0_NEG2048, PACGA_X0_X1_X2, XPACI_X5]);
        let report = rewrite_instruction_section(&mut bytes);
        assert_eq!(report.xpaci, 1);
        assert_eq!(report.ldraa, 0);
        assert_eq!(report.unrewritten.len(), 2);
        assert_eq!(report.unrewritten[0].offset, 0);
        assert_eq!(report.unrewritten[0].word, LDRAA_X8_X0_NEG2048);
        assert_eq!(report.unrewritten[0].kind, "ldraa");
        assert_eq!(report.unrewritten[1].offset, 4);
        assert_eq!(report.unrewritten[1].kind, "pacga");
        assert_eq!(word_at(&bytes, 0), LDRAA_X8_X0_NEG2048);
        assert_eq!(word_at(&bytes, 1), PACGA_X0_X1_X2);
        assert_eq!(word_at(&bytes, 2), NOP);
    }

    #[test]
    fn probe_headerless_region_rewrites_only_the_exact_pair() {
        const BRAA_X16_X18: u32 = 0xd71f_0a12;
        const BRAA_X17_X17: u32 = 0xd71f_0a31;
        const LDR_X16_X18: u32 = 0xf940_0250;
        let mut bytes = words(&[
            STUB_LDR_X16_X17,
            STUB_BRAA_X16_X17, // exact pair: rewrite
            STUB_LDR_X16_X17,
            BRAA_X16_X18, // near miss: wrong diversifier register
            LDR_X16_X18,
            STUB_BRAA_X16_X17, // near miss: wrong load base
            STUB_LDR_X16_X17,
            BRAA_X17_X17, // near miss: wrong branch register
            BRAA_X16_X17, // lone braa: no rewrite in headerless code
            XPACI_X5,     // lone xpaci: no rewrite in headerless code
            STUB_LDR_X16_X17,
            STUB_BRAA_X16_X17, // second exact pair: rewrite
        ]);
        let report = rewrite_headerless_region(&mut bytes);
        assert_eq!(report.stub_pairs, 2);
        assert_eq!(report.rewritten(), 2);
        assert_eq!(word_at(&bytes, 0), STUB_LDR_X16_X17);
        assert_eq!(word_at(&bytes, 1), STUB_BR_X16);
        assert_eq!(word_at(&bytes, 3), BRAA_X16_X18);
        assert_eq!(word_at(&bytes, 5), STUB_BRAA_X16_X17);
        assert_eq!(word_at(&bytes, 7), BRAA_X17_X17);
        assert_eq!(word_at(&bytes, 8), BRAA_X16_X17);
        assert_eq!(word_at(&bytes, 9), XPACI_X5);
        assert_eq!(word_at(&bytes, 11), STUB_BR_X16);
    }

    #[test]
    fn probe_headerless_pair_at_region_tail_is_safe() {
        // A lone load at the tail has no second word; the
        // scan must not read past the region.
        let mut bytes = words(&[STUB_BRAA_X16_X17, STUB_LDR_X16_X17]);
        let report = rewrite_headerless_region(&mut bytes);
        assert_eq!(report.stub_pairs, 0);
        assert_eq!(word_at(&bytes, 1), STUB_LDR_X16_X17);
    }
}
