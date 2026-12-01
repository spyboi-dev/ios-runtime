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
    // Shared with the ipa-audit tool: ipa_loader::audit.
    ipa_loader::audit::undefined_symbols(image, bytes)
        .into_iter()
        .map(|s| (s.name, s.library))
        .collect()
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

    eprintln!("== stage 5: launch_real_ipa (bind + guest main)");
    let report = android_bridge::hle_dispatch::launch_real_ipa(&ipa).expect("launch_real_ipa");
    eprintln!("bundle: {}", report.bundle_id);
    eprintln!(
        "bound symbols: {}, unresolved: {:?}",
        report.bound_symbols, report.unresolved_symbols
    );
    eprintln!(
        "initializers: {} run of {} found",
        report.initializers_run, report.initializers_found
    );
    eprintln!("guest classes: {:?}", report.guest_classes);
    eprintln!("categories: {}", report.category_count);
    eprintln!("placeholder classes: {:?}", report.placeholder_classes);
    eprintln!("executed: {}", report.executed);
    eprintln!("delegate: {:?}", report.delegate_class_name);
    eprintln!("principal: {:?}", report.principal_class_name);
    eprintln!("argc {} argv0 {:?}", report.argc, report.argv0);
    eprintln!("main_return: {:?}", report.main_return);
    eprintln!("dispatches: {}", report.dispatch_count);
    eprintln!("unknown dispatches: {:?}", report.unknown_dispatches);
    eprintln!("traps: {:?}", report.traps);
    eprintln!("fatal: {:?}", report.fatal);
    eprintln!("lifecycle: {:?}", report.lifecycle_log);
    for line in &report.log_lines {
        eprintln!("guest log: {line}");
    }
    eprintln!("bulk-bound symbols: {:?}", report.bulk_bound_symbols);
    eprintln!("bulk trap hits: {:?}", report.bulk_trap_hits);
    eprintln!("-- missing by use (top 15)");
    for (name, count) in
        android_bridge::audit::missing_by_use(&report.selector_census, &report.bulk_trap_hits)
            .into_iter()
            .take(15)
    {
        eprintln!("   {count:>6}  {name}");
    }
    assert!(
        report.unresolved_symbols.is_empty(),
        "every import binds: {:?}",
        report.unresolved_symbols
    );
    assert!(
        report.bulk_bound_symbols.is_empty(),
        "the calculator binds fully for real, no bulk stubs: {:?}",
        report.bulk_bound_symbols
    );
    assert!(report.fatal.is_none(), "no fatal error: {:?}", report.fatal);
    #[cfg(target_arch = "aarch64")]
    {
        assert!(report.executed, "guest code executed");
        assert_eq!(
            report.delegate_class_name.as_deref(),
            Some("AppDelegate"),
            "UIApplicationMain recorded the delegate class name"
        );
        assert_eq!(
            report.initializers_run, report.initializers_found,
            "all initializers ran"
        );
        assert_eq!(report.main_return, Some(0), "main returned 0");
    }
}
