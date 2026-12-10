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
    let ipa = match std::fs::read(&path) {
        Ok(ipa) => ipa,
        Err(e) => {
            // CI sets the path but the IPA itself is not in
            // the repo; skip instead of failing the job.
            eprintln!("REAL_IPA_PATH unreadable ({e}); probe skipped");
            return;
        }
    };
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

    eprintln!("== stage 6: guest window + first frame");
    // mut is used by the aarch64-only frame/touch calls below.
    #[allow(unused_mut)]
    let mut session =
        android_bridge::hle_dispatch::launch_real_ipa_session(&ipa).expect("launch session");
    let report = session.report().clone();
    eprintln!("guest delegate instantiated: {}", report.guest_delegate_instantiated);
    eprintln!("guest IMP calls: {}", report.guest_imp_calls);
    eprintln!("guest window present: {}", report.guest_window_present);
    eprintln!("categories merged: {}", report.categories_merged);
    eprintln!("window size: {:?}", session.window_size());
    let stats = session.ui_stats();
    eprintln!(
        "ui: {} buttons, {} subviews, labels {:?}",
        stats.buttons, stats.subviews, stats.label_texts
    );
    let rects = session.button_rects();
    eprintln!("button rects: {}", rects.len());
    for (x, y, w, h, title) in &rects {
        eprintln!("  button {title:?} at ({x}, {y}) {w}x{h}");
    }
    let png_path = std::env::var("REAL_IPA_FRAME_PNG")
        .unwrap_or_else(|_| "/home/hatch/workspace/calc-first-frame.png".to_string());
    #[cfg(target_arch = "aarch64")]
    {
        assert!(report.guest_delegate_instantiated, "guest delegate ran");
        assert!(report.guest_imp_calls > 0, "guest IMPs executed");
        assert!(report.guest_window_present, "guest window is key and visible");
        assert!(session.window_is_guest(), "session window is the guest's");
        assert!(stats.buttons >= 21, "at least 21 buttons built, got {}", stats.buttons);
        assert!(
            stats.label_texts.iter().any(|t| t == "0"),
            "result label shows 0: {:?}",
            stats.label_texts
        );
        // Render at 2x the 390x844 window.
        let (width, height, rgba) = session
            .render_frame(780, 1688)
            .expect("guest window renders");
        let pixel = |x: u32, y: u32| -> [u8; 4] {
            let i = ((y * width + x) * 4) as usize;
            [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
        };
        // The guest set the view background to lightGray.
        let bg = pixel(10, 1000);
        assert!(
            (160..=180).contains(&bg[0]) && (160..=180).contains(&bg[1]) && (160..=180).contains(&bg[2]),
            "background is lightGray, got {bg:?}"
        );
        // Label ink: dark glyph pixels inside the result label
        // rect (10,0,300,90 points -> 20..620, 0..180 pixels).
        let mut label_ink = 0usize;
        for y in 0..180 {
            for x in 20..620 {
                let p = pixel(x, y);
                if p[0] < 100 && p[1] < 100 && p[2] < 100 {
                    label_ink += 1;
                }
            }
        }
        eprintln!("label ink pixels: {label_ink}");
        assert!(label_ink > 20, "result label text painted");
        // Button grid: blue title ink inside each button rect.
        let mut painted = 0usize;
        for (x, y, w, h, _title) in &rects {
            let (x0, y0) = ((x * 2.0) as u32, (y * 2.0) as u32);
            let (x1, y1) = (((x + w) * 2.0) as u32, ((y + h) * 2.0) as u32);
            let mut ink = 0usize;
            for py in y0..y1.min(height) {
                for px in x0..x1.min(width) {
                    let p = pixel(px, py);
                    if p[2] > 150 && p[0] < 120 {
                        ink += 1;
                    }
                }
            }
            if ink >= 3 {
                painted += 1;
            }
        }
        eprintln!("painted button rects: {painted} of {}", rects.len());
        assert!(painted >= 21, "at least 21 button rects painted");
        session
            .render_png(780, 1688, &png_path)
            .expect("write first-frame PNG");
        eprintln!("first frame PNG: {png_path}");
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        eprintln!("stage 6 frame proof runs under qemu-aarch64 only");
        let _ = png_path;
    }

    eprintln!("== stage 7: guest tap delivery + compute");
    #[cfg(target_arch = "aarch64")]
    {
        use android_bridge::hle_dispatch::RealAppSession;
        use android_bridge::touch::TouchPhase;

        fn button_center(rects: &[(f32, f32, f32, f32, String)], title: &str) -> (f32, f32) {
            let (x, y, w, h, _) = rects
                .iter()
                .find(|r| r.4 == title)
                .unwrap_or_else(|| panic!("button {title:?} present in {rects:?}"));
            (x + w / 2.0, y + h / 2.0)
        }
        fn tap(session: &mut RealAppSession, rects: &[(f32, f32, f32, f32, String)], title: &str) {
            let (x, y) = button_center(rects, title);
            session.touch_window(TouchPhase::Down, x, y).unwrap();
            assert!(
                session.touch_window(TouchPhase::Up, x, y).unwrap(),
                "tap {title:?} delivered to the guest handler"
            );
        }
        fn label_text(session: &RealAppSession) -> String {
            // The result label sits at the top of the window;
            // button title labels share the label list, so pick
            // by laid-out position, not walk order.
            let mut rects = session.label_rects();
            rects.retain(|(_, _, _, w, h)| *w > 0.0 && *h > 0.0);
            rects.sort_by(|a, b| {
                a.2.partial_cmp(&b.2)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then(a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
            });
            rects
                .first()
                .map(|(text, ..)| text.clone())
                .unwrap_or_default()
        }
        fn label_ink(session: &mut RealAppSession) -> usize {
            // Result label rect (10,0,300,90) points at 2x.
            let (width, _height, rgba) = session.render_frame(780, 1688).expect("frame renders");
            let mut ink = 0usize;
            for y in 0..180u32 {
                for x in 20..620u32 {
                    let i = ((y * width + x) * 4) as usize;
                    if rgba[i] < 100 && rgba[i + 1] < 100 && rgba[i + 2] < 100 {
                        ink += 1;
                    }
                }
            }
            ink
        }

        let rects = session.button_rects();
        let imp_calls_at_launch = session.guest_imp_calls();
        let ink_zero = label_ink(&mut session);
        eprintln!("label ink for 0: {ink_zero}");

        // A tap on the result label presses nothing.
        assert!(!session.touch_window(TouchPhase::Down, 150.0, 45.0).unwrap());
        assert!(!session.touch_window(TouchPhase::Up, 150.0, 45.0).unwrap());
        // A cancelled touch on a button presses nothing.
        let (cx, cy) = button_center(&rects, "7");
        session.touch_window(TouchPhase::Down, cx, cy).unwrap();
        assert!(!session.touch_window(TouchPhase::Cancel, cx, cy).unwrap());
        assert_eq!(session.guest_presses(), 0, "no delivery yet");
        assert_eq!(label_text(&session), "0");

        // Compute 7 + 8 = 15 through the guest handler.
        tap(&mut session, &rects, "7");
        assert_eq!(label_text(&session), "7");
        tap(&mut session, &rects, "+");
        assert_eq!(label_text(&session), "7");
        tap(&mut session, &rects, "8");
        assert_eq!(label_text(&session), "8");
        tap(&mut session, &rects, "=");
        assert_eq!(label_text(&session), "15", "7 + 8 computed by guest code");
        let ink_fifteen = label_ink(&mut session);
        eprintln!("label ink for 15: {ink_fifteen}");
        assert!(
            ink_fifteen > ink_zero,
            "frame shows 15: ink {ink_zero} -> {ink_fifteen}"
        );

        // The guest root background fills the whole window.
        let (width, _height, rgba) = session.render_frame(780, 1688).expect("frame renders");
        let pixel = |x: u32, y: u32| -> [u8; 4] {
            let i = ((y * width + x) * 4) as usize;
            [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
        };
        for (x, y) in [(700, 1600), (400, 1000), (700, 100)] {
            let bg = pixel(x, y);
            assert!(
                (160..=180).contains(&bg[0])
                    && (160..=180).contains(&bg[1])
                    && (160..=180).contains(&bg[2]),
                "background fills to ({x},{y}), got {bg:?}"
            );
        }
        let compute_png = std::env::var("REAL_IPA_COMPUTE_PNG")
            .unwrap_or_else(|_| "/home/hatch/workspace/calc-compute-frame.png".to_string());
        session
            .render_png(780, 1688, &compute_png)
            .expect("write compute-frame PNG");
        eprintln!("compute frame PNG: {compute_png}");

        // A second computation: AC, then 9 x 6 = 54.
        tap(&mut session, &rects, "AC");
        assert_eq!(label_text(&session), "0");
        tap(&mut session, &rects, "9");
        assert_eq!(label_text(&session), "9");
        tap(&mut session, &rects, "×");
        assert_eq!(label_text(&session), "9");
        tap(&mut session, &rects, "6");
        assert_eq!(label_text(&session), "6");
        tap(&mut session, &rects, "=");
        assert_eq!(label_text(&session), "54", "9 x 6 computed by guest code");

        assert_eq!(session.guest_presses(), 9, "nine delivered presses");
        assert!(
            session.guest_imp_calls() > imp_calls_at_launch,
            "guest handler IMPs ran: {} -> {}",
            imp_calls_at_launch,
            session.guest_imp_calls()
        );
        assert!(
            session.unknown_dispatches().is_empty(),
            "no unknown dispatches across compute: {:?}",
            session.unknown_dispatches()
        );
        eprintln!(
            "stage 7: {} deliveries, {} guest IMP calls, {} dispatches",
            session.guest_presses(),
            session.guest_imp_calls(),
            session.dispatch_count()
        );
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        eprintln!("stage 7 compute proof runs under qemu-aarch64 only");
    }
}
