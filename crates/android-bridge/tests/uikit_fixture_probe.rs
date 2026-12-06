//! UIKit fixture probe (Framework Wave 2). Launches the
//! guest fixture app (tools/build-uikit-fixture) and drives
//! it: table data-source round-trips, cell tap navigation,
//! nav back, tab selection, controls, text input with the
//! delegate gate, and guest drawRect: pixels. Without the
//! fixture IPA the probe skips. Run under qemu with
//! `-- --nocapture`.

fn tap(
    session: &mut android_bridge::hle_dispatch::RealAppSession,
    x: f32,
    y: f32,
) -> bool {
    use android_bridge::touch::TouchPhase;
    session.touch_window(TouchPhase::Down, x, y).expect("touch down");
    session.touch_window(TouchPhase::Up, x, y).expect("touch up")
}

fn label_center(
    session: &android_bridge::hle_dispatch::RealAppSession,
    text: &str,
) -> (f32, f32) {
    let rects = session.label_rects();
    let (_, x, y, w, h) = rects
        .iter()
        .find(|(t, ..)| t == text)
        .unwrap_or_else(|| panic!("label {text:?} present; have {:?}", rects.iter().map(|r| &r.0).collect::<Vec<_>>()));
    (x + w / 2.0, y + h / 2.0)
}

fn has_label(session: &android_bridge::hle_dispatch::RealAppSession, text: &str) -> bool {
    session
        .ui_stats()
        .label_texts
        .iter()
        .any(|t| t == text)
}

#[test]
fn uikit_fixture_probe() {
    let path = std::env::var("UIKIT_FIXTURE_IPA")
        .unwrap_or_else(|_| "/home/hatch/workspace/uikit-fixture-test/UIKitFixture.ipa".to_string());
    let Ok(ipa) = std::fs::read(&path) else {
        eprintln!("fixture IPA missing at {path}; probe skipped");
        return;
    };
    eprintln!("== fixture: {} bytes", ipa.len());
    let report = android_bridge::hle_dispatch::launch_real_ipa(&ipa).expect("launch_real_ipa");
    eprintln!("bound {}, unresolved {:?}", report.bound_symbols, report.unresolved_symbols);
    eprintln!("bulk-bound: {:?}", report.bulk_bound_symbols);
    eprintln!("unknown dispatches: {:?}", report.unknown_dispatches);
    eprintln!("fatal: {:?}", report.fatal);
    assert!(report.unresolved_symbols.is_empty(), "every import binds");
    assert!(report.fatal.is_none(), "no fatal error: {:?}", report.fatal);
    assert!(
        report.unknown_dispatches.is_empty(),
        "fixture routes fully: {:?}",
        report.unknown_dispatches
    );

    #[allow(unused_mut)]
    let mut session =
        android_bridge::hle_dispatch::launch_real_ipa_session(&ipa).expect("launch session");
    eprintln!("window size: {:?}", session.window_size());
    let stats = session.ui_stats();
    eprintln!("labels: {:?}", stats.label_texts);

    #[cfg(target_arch = "aarch64")]
    {
        assert!(session.window_is_guest(), "guest window is key and visible");
        // Table data source round-trip: guest cells with text.
        for title in ["Alpha", "Beta", "Gamma", "Delta", "Epsilon"] {
            assert!(has_label(&session, title), "cell label {title} present");
        }
        session
            .render_png(780, 1688, "/home/hatch/workspace/wave2-fixture-list.png")
            .expect("list PNG");

        // Tap Beta -> detail pushes with drawRect: content.
        let (x, y) = label_center(&session, "Beta");
        tap(&mut session, x, y);
        assert!(has_label(&session, "Detail: Beta"), "detail pushed");
        let (width, height, rgba) = session.render_frame(780, 1688).expect("detail frame");
        let pixel = |px: u32, py: u32| -> [u8; 4] {
            let i = ((py * width + px) * 4) as usize;
            [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
        };
        // DrawView frame (20,180,350,220) points; its center
        // is orange from guest drawRect:.
        session
            .render_png(780, 1688, "/home/hatch/workspace/wave2-fixture-detail.png")
            .expect("detail PNG");
        // DrawView center in window points: nav content starts
        // below the 91pt bar, DrawView frame is (20,180,350,220)
        // in the detail view, so its center is (195, 381).
        let center = pixel((195.0 * 2.0) as u32, (381.0 * 2.0) as u32);
        eprintln!("draw center pixel: {center:?} ({width}x{height})");
        assert!(
            center[0] > 200 && (90..=170).contains(&center[1]) && center[2] < 80,
            "guest drawRect: painted orange, got {center:?}"
        );

        // Nav back button returns to the list.
        tap(&mut session, 40.0, 69.0);
        assert!(has_label(&session, "Alpha"), "back to list");
        assert!(!has_label(&session, "Detail: Beta"), "detail popped");

        // Second tab: controls.
        tap(&mut session, 292.0, 819.0);
        assert!(has_label(&session, "Count: 0"), "controls tab selected");
        assert!(has_label(&session, "Stack A"), "stack view arranged");
        assert!(has_label(&session, "Centered"), "anchored label present");
        let centered = session
            .label_rects()
            .into_iter()
            .find(|(text, ..)| text == "Centered")
            .expect("centered label rect");
        eprintln!("centered rect: {centered:?}");
        let (_, cx, cy, cw, ch) = centered;
        assert!(cw > 150.0 && ch > 20.0, "anchored label sized: {centered:?}");
        assert!(
            (cx + cw / 2.0 - 195.0).abs() < 3.0,
            "anchored label centered horizontally: {centered:?}"
        );
        session
            .render_png(780, 1688, "/home/hatch/workspace/wave2-fixture-controls.png")
            .expect("controls PNG");

        // Counter button.
        let buttons = session.button_rects();
        let (bx, by, bw, bh, _) = buttons
            .iter()
            .find(|(.., title)| title == "Increment")
            .expect("Increment button")
            .clone();
        tap(&mut session, bx + bw / 2.0, by + bh / 2.0);
        tap(&mut session, bx + bw / 2.0, by + bh / 2.0);
        assert!(has_label(&session, "Count: 2"), "counter incremented twice");

        // Switch.
        let switches = session.rects_of_class("UISwitch");
        assert_eq!(switches.len(), 1, "one switch");
        let (sx, sy, sw, sh) = switches[0];
        tap(&mut session, sx + sw / 2.0, sy + sh / 2.0);
        assert!(has_label(&session, "Switch: ON"), "switch toggled on");

        // Slider at 75%.
        let sliders = session.rects_of_class("UISlider");
        assert_eq!(sliders.len(), 1, "one slider");
        let (sx, sy, sw, sh) = sliders[0];
        tap(&mut session, sx + sw * 0.75, sy + sh / 2.0);
        let slider_text = session
            .ui_stats()
            .label_texts
            .into_iter()
            .find(|t| t.starts_with("Slider:"))
            .expect("slider label");
        eprintln!("slider label: {slider_text}");
        assert!(
            slider_text.starts_with("Slider: 0.7"),
            "slider near 0.75, got {slider_text}"
        );

        // Text field with the 8-character delegate gate.
        let fields = session.rects_of_class("UITextField");
        assert_eq!(fields.len(), 1, "one text field");
        let (fx, fy, fw, fh) = fields[0];
        tap(&mut session, fx + fw / 2.0, fy + fh / 2.0);
        session.keyboard_input("hello").expect("type hello");
        assert!(has_label(&session, "Text: hello"), "text mirrored");
        session.keyboard_input("toolongtext").expect("type long");
        assert!(
            has_label(&session, "Text: hello"),
            "delegate gate rejected over-long insert"
        );
        session.keyboard_delete().expect("delete");
        assert!(has_label(&session, "Text: hell"), "delete backward");

        assert!(
            session.guest_presses() >= 2,
            "button presses delivered: {}",
            session.guest_presses()
        );
        assert!(
            session.unknown_dispatches().is_empty(),
            "no unknown dispatches during the run: {:?}",
            session.unknown_dispatches()
        );
        eprintln!(
            "fixture done: {} presses, {} dispatches",
            session.guest_presses(),
            session.dispatch_count()
        );
    }
}
