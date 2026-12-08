//! Audit an IPA against the runtime's coverage, and
//! optionally launch it to collect the hit census.
//!
//! Usage: ipa-audit <ipa-path> [--json <out.json>] [--launch]
//!        [--top <n>]
//!
//! The audit lists every class, selector, and imported symbol
//! the app references and whether the runtime implements it
//! for real or falls back to a bulk stub. With --launch the
//! app runs through the real launch path (guest execution
//! needs an aarch64 host or qemu) and the report adds the
//! census: missing selectors and trapped symbols ordered by
//! actual use, which is the order real implementations get
//! built in.

use std::collections::BTreeMap;
use std::process::ExitCode;

use android_bridge::audit::{
    coverage_report, framework_coverage, missing_by_use, registry_coverage, registry_membership,
    ClassCoverage, CoverageReport, SymbolCoverage,
};
use android_bridge::hle_dispatch::{launch_real_ipa, CoverageProbe};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut ipa_path: Option<String> = None;
    let mut json_path: Option<String> = None;
    let mut launch = false;
    let mut registry = false;
    let mut guest_inventory: Option<String> = None;
    let mut swift_inventory: Option<String> = None;
    let mut dump_real: Option<String> = None;
    let mut top = 25usize;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => {
                i += 1;
                json_path = args.get(i).cloned();
            }
            "--launch" => launch = true,
            "--registry" => registry = true,
            "--guest-inventory" => {
                i += 1;
                guest_inventory = args.get(i).cloned();
            }
            "--swift-inventory" => {
                i += 1;
                swift_inventory = args.get(i).cloned();
            }
            "--dump-real" => {
                i += 1;
                dump_real = args.get(i).cloned();
            }
            "--top" => {
                i += 1;
                top = args.get(i).and_then(|v| v.parse().ok()).unwrap_or(top);
            }
            other => ipa_path = Some(other.to_string()),
        }
        i += 1;
    }
    if registry {
        return print_registry_coverage(guest_inventory.as_deref(), swift_inventory.as_deref());
    }
    if let Some(path) = dump_real {
        return dump_real_set(&path);
    }
    let Some(ipa_path) = ipa_path else {
        eprintln!(
            "usage: ipa-audit <ipa-path> [--json <out.json>] [--launch] [--top <n>]\n       ipa-audit --registry"
        );
        return ExitCode::FAILURE;
    };
    let ipa = match std::fs::read(&ipa_path) {
        Ok(bytes) => bytes,
        Err(e) => {
            eprintln!("read {ipa_path}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let parsed = match ipa_loader::parse_ipa(&ipa) {
        Ok(parsed) => parsed,
        Err(e) => {
            eprintln!("parse_ipa: {e}");
            return ExitCode::FAILURE;
        }
    };
    let audit = ipa_loader::audit::audit_ipa(&parsed);
    let report = coverage_report(&audit);
    print_report(&report, top);
    print_registry_membership(&audit, top);
    if let Some(path) = &json_path {
        let json = report_json(&report, &audit);
        if let Err(e) = std::fs::write(path, json) {
            eprintln!("write {path}: {e}");
            return ExitCode::FAILURE;
        }
        println!("json: {path}");
    }
    if launch {
        return launch_and_report(&ipa, top);
    }
    ExitCode::SUCCESS
}

fn pct(done: usize, total: usize) -> String {
    if total == 0 {
        "n/a".to_string()
    } else {
        format!("{:.1}%", done as f64 * 100.0 / total as f64)
    }
}

/// Guest-adjusted coverage: union the guest-dylib IMP
/// inventory (and the Swift guest inventory) into the host
/// registry numbers without double counting. A registry
/// selector counts real when the host covered set has it OR
/// the guest inventory verdict is "real" for its
/// (owner, selector). A registry class counts real when the
/// host routes it OR the guest implements at least one real
/// method on it. Swift types/functions count real when the
/// Swift inventory carries the type path / Type.member.
/// Denominators are the registry totals, unchanged.
fn print_guest_adjusted(
    coverage: &android_bridge::audit::RegistryCoverage,
    probe: &mut CoverageProbe,
    guest_inventory: Option<&str>,
    swift_inventory: Option<&str>,
) {
    use std::collections::{HashMap, HashSet};
    let covered = probe.covered_selector_set();
    let mut guest_real: HashSet<(String, String)> = HashSet::new();
    let mut guest_classes: HashSet<String> = HashSet::new();
    if let Some(path) = guest_inventory {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        for line in text.lines().skip(1) {
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() >= 3 && f[2] == "real" {
                guest_real.insert((f[0].to_string(), f[1].to_string()));
                guest_classes.insert(f[0].to_string());
            }
        }
    }
    let mut swift_types: HashSet<(String, String)> = HashSet::new();
    let mut swift_members: HashSet<(String, String)> = HashSet::new();
    if let Some(path) = swift_inventory {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        for line in text.lines().skip(1) {
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() >= 3 {
                match f[1] {
                    "type" => {
                        swift_types.insert((f[0].to_string(), f[2].to_string()));
                    }
                    "function" => {
                        swift_members.insert((f[0].to_string(), f[2].to_string()));
                    }
                    _ => {}
                }
            }
        }
    }
    // Per-framework additions beyond the host numbers.
    let mut sel_added: HashMap<&str, usize> = HashMap::new();
    for (framework, owner, selector, _) in api_registry::SELECTORS {
        let key = (owner.to_string(), selector.to_string());
        if guest_real.contains(&key) && !covered.contains(&key) {
            *sel_added.entry(framework).or_default() += 1;
        }
    }
    let mut class_added: HashMap<&str, usize> = HashMap::new();
    for (framework, name, _) in api_registry::CLASSES {
        if guest_classes.contains(*name) && !probe.class_routed(name) {
            *class_added.entry(framework).or_default() += 1;
        }
    }
    // Swift inventory rows carry their module as the
    // framework column (Foundation from libswiftFoundation,
    // Combine from the guest Combine dylib); matches count
    // only under the same framework, since a same-named type
    // in another framework is a different API.
    let mut type_added: HashMap<&str, usize> = HashMap::new();
    for (framework, name, _) in api_registry::SWIFT_TYPES {
        if swift_types.contains(&((*framework).to_string(), (*name).to_string())) {
            *type_added.entry(framework).or_default() += 1;
        }
    }
    let mut fn_added: HashMap<&str, usize> = HashMap::new();
    for (framework, name) in api_registry::SWIFT_FUNCTIONS {
        let base = name.split('(').next().unwrap_or(name);
        if swift_members.contains(&((*framework).to_string(), base.to_string())) {
            *fn_added.entry(framework).or_default() += 1;
        }
    }
    println!("-- guest-adjusted coverage (host union guest dylibs)");
    let (mut total_real, mut total_all) = (0usize, 0usize);
    for fw in &coverage.frameworks {
        if fw.total() == 0 {
            continue;
        }
        let added = sel_added.get(fw.framework.as_str()).copied().unwrap_or(0)
            + class_added.get(fw.framework.as_str()).copied().unwrap_or(0)
            + type_added.get(fw.framework.as_str()).copied().unwrap_or(0)
            + fn_added.get(fw.framework.as_str()).copied().unwrap_or(0);
        let real = fw.real() + added;
        total_real += real;
        total_all += fw.total();
        if added > 0
            || matches!(
                fw.framework.as_str(),
                "UIKit" | "Foundation" | "QuartzCore" | "SwiftUI" | "AVFoundation" | "WebKit"
                    | "Combine" | "Metal"
            )
        {
            println!(
                "   {:<28} host {:>5.1}%  guest +{:<5} adjusted {:>5.1}%  (sel +{} class +{} swift-type +{} swift-fn +{})",
                fw.framework,
                fw.real_percent(),
                added,
                100.0 * real as f64 / fw.total() as f64,
                sel_added.get(fw.framework.as_str()).copied().unwrap_or(0),
                class_added.get(fw.framework.as_str()).copied().unwrap_or(0),
                type_added.get(fw.framework.as_str()).copied().unwrap_or(0),
                fn_added.get(fw.framework.as_str()).copied().unwrap_or(0),
            );
        }
    }
    println!(
        "== guest-adjusted overall real coverage: {:.1}%",
        100.0 * total_real as f64 / total_all as f64
    );
}

fn print_registry_coverage(
    guest_inventory: Option<&str>,
    swift_inventory: Option<&str>,
) -> ExitCode {
    let (classes, protocols, selectors, functions, constants, swift_types, swift_functions) =
        api_registry::totals();
    println!("== API registry ({})", api_registry::SDK_SOURCE);
    println!(
        "   entries: {classes} classes, {protocols} protocols, {selectors} selectors, \
         {functions} functions, {constants} constants, {swift_types} swift types, \
         {swift_functions} swift functions"
    );
    let mut probe = match CoverageProbe::new() {
        Ok(probe) => probe,
        Err(e) => {
            eprintln!("coverage probe: {e:?}");
            return ExitCode::FAILURE;
        }
    };
    let coverage = registry_coverage(&mut probe);
    println!(
        "   runtime union adds {} classes, {} selectors beyond the SDK snapshot",
        coverage.runtime_only_classes, coverage.runtime_only_selectors
    );
    println!(
        "   {:<28} {:>14} {:>14} {:>14} {:>14} {:>14} {:>8}",
        "framework", "classes", "selectors", "functions", "constants", "swift stub", "real %"
    );
    for fw in &coverage.frameworks {
        if fw.total() == 0 {
            continue;
        }
        println!(
            "   {:<28} {:>6}/{:<7} {:>6}/{:<7} {:>6}/{:<7} {:>6}/{:<7} {:>14} {:>7.1}%",
            fw.framework,
            fw.classes_real,
            fw.classes_real + fw.classes_stub,
            fw.selectors_real,
            fw.selectors_real + fw.selectors_stub,
            fw.functions_real,
            fw.functions_real + fw.functions_stub,
            fw.constants_real,
            fw.constants_real + fw.constants_stub,
            fw.swift_types + fw.swift_functions,
            fw.real_percent()
        );
    }
    println!(
        "== overall real coverage: {:.1}% (rest binds as bulk stubs)",
        coverage.overall_real_percent
    );
    if guest_inventory.is_some() || swift_inventory.is_some() {
        print_guest_adjusted(&coverage, &mut probe, guest_inventory, swift_inventory);
    }
    println!("-- implementation wave order (third-party demand x stub share)");
    for (framework, demand, score) in coverage.wave_order.iter().take(15) {
        println!("   {framework:<28} demand {demand:<3} score {score:.1}");
    }
    println!("-- Darling Pocket cross-check");
    for (framework, percent, lacking) in &coverage.darling_crosscheck {
        println!(
            "   {framework:<28} real {percent:>5.1}%{}",
            if *lacking { "  LACKING" } else { "" }
        );
    }
    println!(
        "-- machinery tier: {} real, {} stub, {} missing",
        api_registry::machinery_by_status("real").len(),
        api_registry::machinery_by_status("stub").len(),
        api_registry::machinery_by_status("missing").len()
    );
    for (item, status, note, source) in api_registry::MACHINERY {
        if *status != "real" {
            println!("   [{status}] {item} ({source}): {note}");
        }
    }
    println!(
        "-- system tier: {} services tracked (ios-sweet / ios-extra reference)",
        api_registry::SYSTEM_TIER.len()
    );
    for (service, exercised_by, _) in api_registry::SYSTEM_TIER {
        println!("   {service} <- {exercised_by}");
    }
    println!("-- verification (appdb-style)");
    for (app, bundle, status, stage, note) in api_registry::VERIFICATION {
        println!("   {app} ({bundle}): {status} at {stage} — {note}");
    }
    ExitCode::SUCCESS
}

fn print_registry_membership(audit: &ipa_loader::audit::IpaAudit, top: usize) {
    let membership = registry_membership(audit);
    println!("-- against the API registry");
    println!(
        "   classes: {} in registry, {} outside",
        membership.classes_in,
        membership.classes_outside.len()
    );
    if !membership.classes_outside.is_empty() {
        println!(
            "   outside classes: {}",
            membership
                .classes_outside
                .iter()
                .take(top)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    println!(
        "   selectors: {} in registry, {} outside",
        membership.selectors_in,
        membership.selectors_outside.len()
    );
    println!(
        "   symbols: {} in registry, {} outside",
        membership.symbols_in,
        membership.symbols_outside.len()
    );
    if !membership.symbols_outside.is_empty() {
        println!(
            "   outside symbols: {}",
            membership
                .symbols_outside
                .iter()
                .take(top)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
}

fn print_report(report: &CoverageReport, top: usize) {
    println!(
        "== {} ({}) version {}",
        report.bundle_name, report.bundle_id, report.version
    );
    let (mut classes_done, mut classes_total) = (0usize, 0usize);
    let (mut sels_done, mut sels_total) = (0usize, 0usize);
    let (mut syms_done, mut syms_total) = (0usize, 0usize);
    for image in &report.images {
        println!("-- image {}", image.image_name);
        println!(
            "   classes: {}/{} routed ({})",
            image.classes_routed(),
            image.classes.len(),
            pct(image.classes_routed(), image.classes.len())
        );
        println!(
            "   selectors: {}/{} covered ({})",
            image.selectors_covered(),
            image.selectors.len(),
            pct(image.selectors_covered(), image.selectors.len())
        );
        println!(
            "   symbols: {}/{} real ({})",
            image.symbols_real(),
            image.symbols.len(),
            pct(image.symbols_real(), image.symbols.len())
        );
        classes_done += image.classes_routed();
        classes_total += image.classes.len();
        sels_done += image.selectors_covered();
        sels_total += image.selectors.len();
        syms_done += image.symbols_real();
        syms_total += image.symbols.len();

        let placeholders: Vec<&str> = image
            .classes
            .iter()
            .filter(|c| c.coverage == ClassCoverage::Placeholder)
            .map(|c| c.name.as_str())
            .collect();
        if !placeholders.is_empty() {
            println!(
                "   placeholder classes ({}): {}",
                placeholders.len(),
                placeholders
                    .iter()
                    .take(top)
                    .copied()
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        let bulk: Vec<&str> = image
            .symbols
            .iter()
            .filter(|s| s.coverage == SymbolCoverage::BulkTrap)
            .map(|s| s.name.as_str())
            .collect();
        if !bulk.is_empty() {
            println!(
                "   bulk-trap symbols ({}): {}",
                bulk.len(),
                bulk.iter().take(top).copied().collect::<Vec<_>>().join(", ")
            );
        }
        let missing_sels: Vec<&str> = image
            .selectors
            .iter()
            .filter(|s| !s.covered)
            .map(|s| s.selector.as_str())
            .collect();
        if !missing_sels.is_empty() {
            println!(
                "   uncovered selectors ({}): {}",
                missing_sels.len(),
                missing_sels
                    .iter()
                    .take(top)
                    .copied()
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
    }
    println!("== overall");
    println!(
        "   classes {classes_done}/{classes_total} ({}), selectors {sels_done}/{sels_total} ({}), symbols {syms_done}/{syms_total} ({})",
        pct(classes_done, classes_total),
        pct(sels_done, sels_total),
        pct(syms_done, syms_total)
    );
    println!("   class coverage by framework:");
    for (framework, routed, total) in framework_coverage(report) {
        println!("     {framework}: {routed}/{total} ({})", pct(routed, total));
    }
    let mut by_library: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for image in &report.images {
        for symbol in &image.symbols {
            let entry = by_library.entry(symbol.library.as_str()).or_insert((0, 0));
            entry.1 += 1;
            if symbol.coverage == SymbolCoverage::Real {
                entry.0 += 1;
            }
        }
    }
    println!("   symbol coverage by library:");
    for (library, (real, total)) in by_library {
        println!("     {library}: {real}/{total} ({})", pct(real, total));
    }
}

fn launch_and_report(ipa: &[u8], top: usize) -> ExitCode {
    println!("== launch");
    let report = match launch_real_ipa(ipa) {
        Ok(report) => report,
        Err(e) => {
            eprintln!("launch_real_ipa: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("bundle: {}", report.bundle_id);
    println!(
        "bound symbols: {}, unresolved: {:?}",
        report.bound_symbols, report.unresolved_symbols
    );
    println!(
        "bulk-bound symbols ({}): {}",
        report.bulk_bound_symbols.len(),
        report
            .bulk_bound_symbols
            .iter()
            .take(top)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ")
    );
    println!(
        "initializers: {} run of {} found",
        report.initializers_run, report.initializers_found
    );
    println!("guest classes: {:?}", report.guest_classes);
    println!("placeholder classes: {:?}", report.placeholder_classes);
    println!("executed: {}", report.executed);
    println!("delegate: {:?}", report.delegate_class_name);
    println!("principal: {:?}", report.principal_class_name);
    println!("main_return: {:?}", report.main_return);
    println!("dispatches: {}", report.dispatch_count);
    println!("fatal: {:?}", report.fatal);
    println!("lifecycle: {:?}", report.lifecycle_log);
    for line in &report.log_lines {
        println!("guest log: {line}");
    }
    println!("-- missing by use (top {top})");
    for (name, count) in missing_by_use(&report.selector_census, &report.bulk_trap_hits)
        .into_iter()
        .take(top)
    {
        println!("   {count:>6}  {name}");
    }
    if report.fatal.is_some() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn esc(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn report_json(report: &CoverageReport, audit: &ipa_loader::audit::IpaAudit) -> String {
    let mut out = String::new();
    out.push_str("{\n");
    out.push_str(&format!(
        "  \"bundle_id\": \"{}\",\n  \"bundle_name\": \"{}\",\n  \"version\": \"{}\",\n  \"images\": [\n",
        esc(&report.bundle_id),
        esc(&report.bundle_name),
        esc(&report.version)
    ));
    for (i, image) in report.images.iter().enumerate() {
        let raw = &audit.images[i];
        out.push_str("    {\n");
        out.push_str(&format!(
            "      \"image\": \"{}\",\n      \"dependencies\": [{}],\n",
            esc(&image.image_name),
            raw.dependencies
                .iter()
                .map(|d| format!("\"{}\"", esc(d)))
                .collect::<Vec<_>>()
                .join(", ")
        ));
        out.push_str(&format!(
            "      \"classref_count\": {},\n      \"category_count\": {},\n      \"chained_fixups\": {},\n",
            raw.classref_count, raw.category_count, raw.chained_fixups
        ));
        out.push_str("      \"classes\": [");
        out.push_str(
            &image
                .classes
                .iter()
                .map(|c| {
                    format!(
                        "{{\"name\": \"{}\", \"framework\": \"{}\", \"coverage\": \"{:?}\"}}",
                        esc(&c.name),
                        esc(&c.framework),
                        c.coverage
                    )
                })
                .collect::<Vec<_>>()
                .join(", "),
        );
        out.push_str("],\n      \"selectors\": [");
        out.push_str(
            &image
                .selectors
                .iter()
                .map(|s| {
                    format!(
                        "{{\"selector\": \"{}\", \"covered\": {}}}",
                        esc(&s.selector),
                        s.covered
                    )
                })
                .collect::<Vec<_>>()
                .join(", "),
        );
        out.push_str("],\n      \"symbols\": [");
        out.push_str(
            &image
                .symbols
                .iter()
                .map(|s| {
                    format!(
                        "{{\"name\": \"{}\", \"library\": \"{}\", \"weak\": {}, \"coverage\": \"{:?}\"}}",
                        esc(&s.name),
                        esc(&s.library),
                        s.weak,
                        s.coverage
                    )
                })
                .collect::<Vec<_>>()
                .join(", "),
        );
        out.push_str("]\n    }");
        if i + 1 < report.images.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str("  ]\n}\n");
    out
}

/// Dump the host-real surface as TSV for the guest stub
/// generator: selectors the host implements for real, classes
/// with host routing, and C symbols with real host behavior.
/// The P3 survey stubs must not shadow any of these; they
/// cover exactly the bulk-stub remainder.
fn dump_real_set(path: &str) -> ExitCode {
    let mut probe = match CoverageProbe::new() {
        Ok(probe) => probe,
        Err(e) => {
            eprintln!("probe: {e}");
            return ExitCode::FAILURE;
        }
    };
    let mut lines: Vec<String> = Vec::new();
    let covered = probe.covered_selector_set();
    let mut covered_sorted: Vec<(&String, &String)> =
        covered.iter().map(|(c, s)| (c, s)).collect();
    covered_sorted.sort();
    for (class, selector) in covered_sorted {
        lines.push(format!("selector\t{class}\t{selector}"));
    }
    let mut classes: Vec<&str> = api_registry::CLASSES
        .iter()
        .map(|(_, name, _)| *name)
        .collect();
    classes.sort_unstable();
    classes.dedup();
    for class in classes {
        if probe.class_routed(class) {
            lines.push(format!("class\t{class}"));
        }
    }
    let mut symbols: Vec<&str> = api_registry::FUNCTIONS
        .iter()
        .map(|(_, symbol)| *symbol)
        .chain(api_registry::CONSTANTS.iter().map(|(_, symbol)| *symbol))
        .collect();
    symbols.sort_unstable();
    symbols.dedup();
    for symbol in symbols {
        if probe.symbol_real(symbol) {
            lines.push(format!("symbol\t{symbol}"));
        }
    }
    lines.sort();
    match std::fs::write(path, lines.join("\n") + "\n") {
        Ok(()) => {
            eprintln!("wrote {} host-real entries to {path}", lines.len());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("write {path}: {e}");
            ExitCode::FAILURE
        }
    }
}
