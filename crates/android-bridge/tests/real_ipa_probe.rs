//! Real-IPA launch probe. Reads an .ipa path from the
//! REAL_IPA_PATH environment variable and walks the launch
//! stages the runtime supports today, printing how far it
//! gets and what blocks it. Without the variable the probe
//! skips, so normal suites stay green. Run with
//! `-- --nocapture` to see the stage report.

use std::collections::BTreeMap;

use macho_loader::ImageLoader;

fn read_undefined_symbols(
    image: &macho_parser::MachOImage,
    bytes: &[u8],
) -> Vec<(String, String)> {
    // (symbol, library) for every N_UNDF | N_EXT entry.
    let Some(symtab) = &image.symtab else {
        return Vec::new();
    };
    let libs: Vec<String> = image
        .dependencies
        .iter()
        .map(|d| d.name.clone())
        .collect();
    let mut out = Vec::new();
    for i in 0..symtab.symbol_count as usize {
        let off = symtab.symbol_offset as usize + i * 16;
        if off + 16 > bytes.len() {
            break;
        }
        let n_strx = u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
        let n_type = bytes[off + 4];
        let n_desc = u16::from_le_bytes(bytes[off + 6..off + 8].try_into().unwrap());
        if n_type & 0x0e != 0 || n_type & 0x01 == 0 {
            continue;
        }
        let str_off = symtab.string_offset as usize + n_strx as usize;
        if str_off >= bytes.len() {
            continue;
        }
        let end = bytes[str_off..]
            .iter()
            .position(|&b| b == 0)
            .map(|p| str_off + p)
            .unwrap_or(bytes.len());
        let name = String::from_utf8_lossy(&bytes[str_off..end]).into_owned();
        let lib_ord = (n_desc >> 8) as usize;
        let lib = if lib_ord >= 1 && lib_ord <= libs.len() {
            libs[lib_ord - 1].clone()
        } else {
            format!("ordinal {lib_ord}")
        };
        out.push((name, lib));
    }
    out
}

#[test]
fn real_ipa_launch_probe() {
    let Ok(path) = std::env::var("REAL_IPA_PATH") else {
        eprintln!("REAL_IPA_PATH unset; probe skipped");
        return;
    };
    let ipa = std::fs::read(&path).expect("read REAL_IPA_PATH");
    eprintln!("== stage 1: parse_ipa ({} bytes)", ipa.len());
    let parsed = ipa_loader::parse_ipa(&ipa).expect("parse_ipa");
    eprintln!(
        "bundle {} ({}) executable {} frameworks {}",
        parsed.bundle_id,
        parsed.bundle_name,
        parsed.executable_name,
        parsed.frameworks.len()
    );

    eprintln!("== stage 2: executable Mach-O");
    let image = &parsed.executable_parsed;
    eprintln!(
        "arch {:?} type {:?} segments {} deps {} entry {:?} cryptid {:?}",
        image.architecture,
        image.file_type,
        image.segments.len(),
        image.dependencies.len(),
        image.entry_offset,
        image.encryption_info.as_ref().map(|e| e.cryptid)
    );
    for dep in &image.dependencies {
        eprintln!("  dep {}", dep.name);
    }

    eprintln!("== stage 3: map_image");
    let mut loader = macho_loader::MachOLoader::new();
    match loader.map_image(image, &parsed.executable) {
        Ok(loaded) => eprintln!(
            "mapped ok: slide {:#x} entry {:?}",
            loaded.slide, loaded.entry
        ),
        Err(e) => eprintln!("map_image failed: {e}"),
    }

    eprintln!("== stage 4: undefined symbol audit");
    let undef = read_undefined_symbols(image, &parsed.executable);
    eprintln!("undefined external symbols: {}", undef.len());
    let ui = uikit::UIKitRuntime::new();
    let foundation = foundation::FoundationRuntime::new();
    let known_class = |name: &str| {
        ui.objc.class_id(name).is_some() || foundation.objc.class_id(name).is_some()
    };
    let mut classes_known = 0;
    let mut classes_unknown: Vec<String> = Vec::new();
    let mut objc_runtime_fns: Vec<String> = Vec::new();
    let mut c_symbols: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (name, lib) in &undef {
        if let Some(class) = name
            .strip_prefix("_OBJC_CLASS_$_")
            .or_else(|| name.strip_prefix("_OBJC_METACLASS_$_"))
        {
            if known_class(class) {
                classes_known += 1;
            } else {
                classes_unknown.push(class.to_string());
            }
        } else if name.starts_with("_objc_") {
            objc_runtime_fns.push(name.clone());
        } else {
            c_symbols.entry(lib.clone()).or_default().push(name.clone());
        }
    }
    eprintln!(
        "objc classes: {classes_known} known to HLE registries, {} unknown",
        classes_unknown.len()
    );
    for class in &classes_unknown {
        eprintln!("  unknown class: {class}");
    }
    eprintln!("objc runtime functions needed: {}", objc_runtime_fns.len());
    for f in &objc_runtime_fns {
        eprintln!("  {f}");
    }
    for (lib, syms) in &c_symbols {
        eprintln!("C/data symbols from {lib}: {}", syms.len());
        for s in syms {
            eprintln!("  {s}");
        }
    }

    #[cfg(target_arch = "aarch64")]
    {
        eprintln!("== stage 5: run_main (guest execution)");
        match ipa_loader::run_main(&ipa) {
            Ok(ret) => eprintln!("run_main returned {ret}"),
            Err(e) => eprintln!("run_main failed: {e}"),
        }
    }
}
