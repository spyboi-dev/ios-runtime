//! Decrypted-dump acceptance: real-world decrypted IPAs load.
//!
//! Decrypted dumps (the output class of tools like IPA-Decrypt)
//! differ from clean unencrypted IPAs: LC_ENCRYPTION_INFO_64
//! stays present with cryptid 0 but stale cryptoff/cryptsize,
//! signatures are ad-hoc or absent, SC_Info is removed, and the
//! zip is re-packed (different compression, `./` name prefixes,
//! __MACOSX junk, duplicated entries). The loader must accept
//! these when the code is genuinely in clear, keep the typed
//! refusal when cryptid is 1, and keep typed load errors (not
//! crashes) for truncated or bad-magic binaries.
//!
//! Variants are constructed at test time from
//! `tests/fixtures/guest-foundation-app.ipa`, whose executable
//! already carries LC_ENCRYPTION_INFO_64 (cryptid 0). Host
//! asserts cover parse-level acceptance and refusal; execution
//! asserts (dump variant reaches the same gate result as the
//! original) run under qemu-aarch64.

use std::path::PathBuf;

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/guest-foundation-app.ipa")
}

fn system_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tools/guest-dylib/guest-system")
}

const APP_DIR: &str = "Payload/GuestFoundationApp.app/";
const EXE_NAME: &str = "Payload/GuestFoundationApp.app/GuestFoundationApp";

// ------------------------------------------------------------- zip writing

fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for i in 0..256u32 {
        let mut c = i;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xedb88320 ^ (c >> 1) } else { c >> 1 };
        }
        table[i as usize] = c;
    }
    let mut crc = 0xffff_ffffu32;
    for &b in data {
        crc = table[((crc ^ b as u32) & 0xff) as usize] ^ (crc >> 8);
    }
    crc ^ 0xffff_ffff
}

/// Minimal stored-entry zip writer. Entries are written in the
/// given order; duplicate names are written as-is.
fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    let mut central: Vec<u8> = Vec::new();
    for (name, data) in entries {
        let crc = crc32(data);
        let local_off = out.len() as u32;
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // method: stored
        out.extend_from_slice(&0u16.to_le_bytes()); // time
        out.extend_from_slice(&0u16.to_le_bytes()); // date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0u16.to_le_bytes()); // flags
        central.extend_from_slice(&0u16.to_le_bytes()); // method
        central.extend_from_slice(&0u16.to_le_bytes()); // time
        central.extend_from_slice(&0u16.to_le_bytes()); // date
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra len
        central.extend_from_slice(&0u16.to_le_bytes()); // comment len
        central.extend_from_slice(&0u16.to_le_bytes()); // disk number
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central.extend_from_slice(&local_off.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let cd_off = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // disk
    out.extend_from_slice(&0u16.to_le_bytes()); // cd disk
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_off.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len
    out
}

// ------------------------------------------------------------- Mach-O patch

/// Patch the LC_ENCRYPTION_INFO_64 fields of a mach_header_64
/// binary. Panics when the command is absent: the fixture is
/// known to carry it.
fn patch_encryption(exe: &[u8], cryptoff: u32, cryptsize: u32, cryptid: u32) -> Vec<u8> {
    let mut out = exe.to_vec();
    let ncmds = u32::from_le_bytes(out[16..20].try_into().unwrap());
    let mut pos = 32usize;
    for _ in 0..ncmds {
        let cmd = u32::from_le_bytes(out[pos..pos + 4].try_into().unwrap());
        let size = u32::from_le_bytes(out[pos + 4..pos + 8].try_into().unwrap()) as usize;
        if cmd == 0x2c {
            out[pos + 8..pos + 12].copy_from_slice(&cryptoff.to_le_bytes());
            out[pos + 12..pos + 16].copy_from_slice(&cryptsize.to_le_bytes());
            out[pos + 16..pos + 20].copy_from_slice(&cryptid.to_le_bytes());
            return out;
        }
        pos += size;
    }
    panic!("fixture executable has no LC_ENCRYPTION_INFO_64");
}

// ------------------------------------------------------------- variants

struct FixtureParts {
    exe: Vec<u8>,
    plist: Vec<u8>,
    pkginfo: Vec<u8>,
}

fn fixture_parts() -> FixtureParts {
    let ipa = std::fs::read(fixture_path()).expect("fixture ipa");
    let archive = ipa_loader::IpaArchive::open(ipa).expect("fixture zip");
    FixtureParts {
        exe: archive.read_required(EXE_NAME).expect("exe"),
        plist: archive
            .read_required(&format!("{APP_DIR}Info.plist"))
            .expect("plist"),
        pkginfo: archive
            .read_required(&format!("{APP_DIR}PkgInfo"))
            .expect("pkginfo"),
    }
}

/// Store-style original: SC_Info present, plain names.
fn store_style_variant(parts: &FixtureParts) -> Vec<u8> {
    build_zip(&[
        (EXE_NAME, &parts.exe),
        (&format!("{APP_DIR}Info.plist"), &parts.plist),
        (&format!("{APP_DIR}PkgInfo"), &parts.pkginfo),
        (&format!("{APP_DIR}SC_Info/Manifest.plist"), b"store manifest"),
        (&format!("{APP_DIR}SC_Info/SupplementalContentInfo.plist"), b"store sci"),
    ])
}

/// Decrypted dump: cryptid 0 with a stale region beyond EOF,
/// SC_Info stripped, `./` name prefixes, __MACOSX junk, a stale
/// duplicate Info.plist ahead of the real one, all stored.
fn dump_variant(parts: &FixtureParts) -> Vec<u8> {
    let exe = patch_encryption(&parts.exe, 0x7fff_0000, 0x1_0000, 0);
    build_zip(&[
        ("__MACOSX/Payload/._GuestFoundationApp.app", b"junk"),
        (&format!("./{APP_DIR}Info.plist"), b"stale plist, not xml"),
        (&format!("./{EXE_NAME}"), &exe),
        (&format!("./{APP_DIR}PkgInfo"), &parts.pkginfo),
        (&format!("./{APP_DIR}Info.plist"), &parts.plist),
    ])
}

/// Still-encrypted: cryptid 1 with an in-file region.
fn cryptid1_variant(parts: &FixtureParts) -> Vec<u8> {
    let exe = patch_encryption(&parts.exe, 16384, 16384, 1);
    build_zip(&[
        (EXE_NAME, &exe),
        (&format!("{APP_DIR}Info.plist"), &parts.plist),
        (&format!("{APP_DIR}PkgInfo"), &parts.pkginfo),
    ])
}

/// cryptid 0 but truncated mid-__TEXT: typed load error, no crash.
fn truncated_variant(parts: &FixtureParts) -> Vec<u8> {
    let exe = patch_encryption(&parts.exe, 0x7fff_0000, 0x1_0000, 0);
    let exe = exe[..30_000].to_vec();
    build_zip(&[
        (EXE_NAME, &exe),
        (&format!("{APP_DIR}Info.plist"), &parts.plist),
        (&format!("{APP_DIR}PkgInfo"), &parts.pkginfo),
    ])
}

/// cryptid 0 but bad magic: typed load error, no crash.
fn bad_magic_variant(parts: &FixtureParts) -> Vec<u8> {
    let mut exe = patch_encryption(&parts.exe, 0x7fff_0000, 0x1_0000, 0);
    exe[0..4].copy_from_slice(&[0xde, 0xad, 0xbe, 0xef]);
    build_zip(&[
        (EXE_NAME, &exe),
        (&format!("{APP_DIR}Info.plist"), &parts.plist),
        (&format!("{APP_DIR}PkgInfo"), &parts.pkginfo),
    ])
}

// ------------------------------------------------------------- tests

#[test]
fn dump_variant_parses_with_stale_crypt_range() {
    let parts = fixture_parts();
    let dump = dump_variant(&parts);
    let parsed = ipa_loader::parse_ipa(&dump).expect("dump variant parses");
    let info = parsed
        .executable_parsed
        .encryption_info
        .expect("encryption info recorded");
    assert_eq!(info.cryptid, 0);
    assert_eq!(info.cryptoff, 0x7fff_0000, "stale range recorded, not checked");
    assert!(!info.is_encrypted());
}

#[test]
fn store_style_variant_with_sc_info_parses() {
    let parts = fixture_parts();
    let store = store_style_variant(&parts);
    ipa_loader::parse_ipa(&store).expect("store-style variant parses");
}

#[test]
fn cryptid1_variant_is_refused_typed() {
    let parts = fixture_parts();
    let encrypted = cryptid1_variant(&parts);
    let err = ipa_loader::parse_ipa(&encrypted).expect_err("cryptid 1 refused");
    assert!(
        matches!(err, ipa_loader::IpaError::EncryptedExecutable { cryptid: 1 }),
        "typed refusal: {err}"
    );
}

#[test]
fn truncated_and_bad_magic_variants_error_typed() {
    let parts = fixture_parts();
    let err = ipa_loader::parse_ipa(&truncated_variant(&parts)).expect_err("truncated refused");
    assert!(
        matches!(err, ipa_loader::IpaError::ExecutableNotMachO(_)),
        "typed load error: {err}"
    );
    let err = ipa_loader::parse_ipa(&bad_magic_variant(&parts)).expect_err("bad magic refused");
    assert!(
        matches!(err, ipa_loader::IpaError::ExecutableNotMachO(_)),
        "typed load error: {err}"
    );
}

#[cfg(target_arch = "aarch64")]
#[test]
fn dump_variant_launches_like_original() {
    let parts = fixture_parts();
    let root = system_root();

    let store = store_style_variant(&parts);
    let original = android_bridge::hle_dispatch::launch_real_ipa_with_system(&store, &root)
        .expect("store-style launch");
    eprintln!(
        "original: main_return={:?} dispatches={} unknown={:?}",
        original.main_return, original.dispatch_count, original.unknown_dispatches
    );
    assert_eq!(original.main_return, Some(42));
    assert!(original.unknown_dispatches.is_empty());

    let dump = dump_variant(&parts);
    let dumped = android_bridge::hle_dispatch::launch_real_ipa_with_system(&dump, &root)
        .expect("dump launch");
    eprintln!(
        "dump: main_return={:?} dispatches={} unknown={:?}",
        dumped.main_return, dumped.dispatch_count, dumped.unknown_dispatches
    );
    assert_eq!(dumped.main_return, Some(42), "dump reaches the same gate");
    assert_eq!(
        dumped.dispatch_count, original.dispatch_count,
        "identical dispatch counts"
    );
    assert_eq!(dumped.guest_run_dispatches, original.guest_run_dispatches);
    assert!(dumped.unknown_dispatches.is_empty());

    let encrypted = cryptid1_variant(&parts);
    let err = android_bridge::hle_dispatch::launch_real_ipa_with_system(&encrypted, &root)
        .expect_err("cryptid 1 launch refused");
    eprintln!("cryptid1 launch error: {err}");
    assert!(
        err.to_string().contains("FairPlay-encrypted (cryptid 1)"),
        "typed refusal at launch: {err}"
    );
}
