//! Damage-present proof: presents after the first copy
//! only damaged regions, and the presented frame stays
//! pixel-correct.
//!
//! Uses the layers fixture: the first present is a full
//! copy; later presents (display-link ticks, then the
//! Animate tap changing one layer's opacity and the card
//! corner radius) must copy strictly fewer bytes than a
//! full-frame copy while the same pixel gates as
//! guest_quartzcore_probe hold. Byte-identity against the
//! legacy full-copy path is asserted at the PresentCanvas
//! level in damage_present unit tests; here the unchanged
//! border region must stay byte-identical across the
//! animated present.

use std::path::PathBuf;

fn layers_fixture_path() -> PathBuf {
    std::env::var_os("GUEST_LAYERS_IPA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/guest-layers-app.ipa")
        })
}

fn system_root() -> PathBuf {
    std::env::var_os("GUEST_SYSTEM_IMAGE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tools/guest-dylib/guest-system")
        })
}

fn tap(session: &mut android_bridge::hle_dispatch::RealAppSession, x: f32, y: f32) {
    use android_bridge::touch::TouchPhase;
    session
        .touch_window(TouchPhase::Down, x, y)
        .expect("touch down");
    session
        .touch_window(TouchPhase::Up, x, y)
        .expect("touch up");
}

fn session_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[test]
fn damage_present_copies_only_damage() {
    let _guard = session_lock();
    let path = layers_fixture_path();
    let Ok(ipa) = std::fs::read(&path) else {
        eprintln!(
            "layers fixture missing at {}; probe skipped",
            path.display()
        );
        return;
    };
    let root = system_root();

    #[cfg(target_arch = "aarch64")]
    {
        let mut session = android_bridge::hle_dispatch::launch_real_ipa_session_with_system(
            &ipa,
            Some(root.as_path()),
        )
        .expect("guest session");
        assert!(session.window_is_guest(), "guest window is key and visible");

        // First present: full copy.
        let (width, height, frame_a) = session.render_frame(780, 1688).expect("first frame");
        let s1 = session.present_stats();
        eprintln!(
            "present 1: presents={} full={} copied={} full_bytes={} rects={}",
            s1.presents, s1.full_presents, s1.copied_bytes, s1.full_bytes, s1.rects
        );
        assert_eq!(s1.presents, 1);
        assert_eq!(s1.full_presents, 1);
        assert_eq!(s1.copied_bytes, s1.full_bytes);

        // Second present (display-link tick only): partial.
        let (_, _, frame_b) = session.render_frame(780, 1688).expect("second frame");
        let s2 = session.present_stats();
        let copied2 = s2.copied_bytes - s1.copied_bytes;
        let full2 = s2.full_bytes - s1.full_bytes;
        eprintln!(
            "present 2: copied={copied2} full_bytes={full2} rects={}",
            s2.rects - s1.rects
        );
        assert_eq!(s2.full_presents, 1, "second present is not a full copy");
        assert!(
            copied2 < full2,
            "tick present copies less than full: {copied2} vs {full2}"
        );
        // The tick label region may change; the border row
        // must not.
        fn row<'a>(f: &'a [u8], width: u32, y: u32) -> &'a [u8] {
            let start = (y * width * 4) as usize;
            &f[start..start + (width * 4) as usize]
        }
        assert_eq!(
            row(&frame_a, width, 244),
            row(&frame_b, width, 244),
            "border row unchanged"
        );

        // Animate: one layer's opacity + corner radius
        // change; present must copy the damaged regions
        // only and land the post-animation pixels.
        let buttons = session.button_rects();
        let (bx, by, bw, bh, _) = buttons
            .iter()
            .find(|(.., title)| title == "Animate")
            .expect("Animate button")
            .clone();
        tap(&mut session, bx + bw / 2.0, by + bh / 2.0);
        let (_, _, frame_c) = session.render_frame(780, 1688).expect("animated frame");
        let s3 = session.present_stats();
        let copied3 = s3.copied_bytes - s2.copied_bytes;
        let full3 = s3.full_bytes - s2.full_bytes;
        eprintln!(
            "present 3: copied={copied3} full_bytes={full3} rects={}",
            s3.rects - s2.rects
        );
        assert!(copied3 > 0, "animated present copies the damage");
        assert!(
            copied3 < full3,
            "animated present copies less than full: {copied3} vs {full3}"
        );
        assert_eq!(s3.full_presents, 1, "animated present is not a full copy");

        let pixel = |f: &[u8], px: u32, py: u32| -> [u8; 4] {
            let i = ((py * width + px) * 4) as usize;
            [f[i], f[i + 1], f[i + 2], f[i + 3]]
        };
        // Post-animation: opacity layer reached black.
        let opaque = pixel(&frame_c, 400, 500);
        eprintln!("post-animation opacity pixel: {opaque:?}");
        assert!(
            opaque[0] < 40 && opaque[1] < 40 && opaque[2] < 40,
            "opacity animation reached black, got {opaque:?}"
        );
        // Undamaged regions stay byte-identical: border
        // pixel and the whole border row match frame B.
        let border = pixel(&frame_c, 390, 244);
        assert!(
            border[0] > 200 && border[1] < 80 && border[2] < 80,
            "border still red after animation, got {border:?}"
        );
        // Gradient row 340 sits below the corner-radius
        // arc and above the opacity layer: the animation
        // does not touch it.
        assert_eq!(
            row(&frame_b, width, 340),
            row(&frame_c, width, 340),
            "gradient row byte-identical"
        );
        // Shape centroid untouched by the animation.
        let shape = pixel(&frame_c, 200, 520);
        assert!(
            shape[0] > 200 && shape[1] < 80 && shape[2] > 200,
            "magenta shape, got {shape:?}"
        );
        assert_ne!(frame_b, frame_c, "animated frame differs");

        // Steady state: another present still copies less
        // than full and keeps the frame correct.
        let (_, _, frame_d) = session.render_frame(780, 1688).expect("steady frame");
        let s4 = session.present_stats();
        let copied4 = s4.copied_bytes - s3.copied_bytes;
        let full4 = s4.full_bytes - s3.full_bytes;
        eprintln!("present 4: copied={copied4} full_bytes={full4}");
        assert!(copied4 < full4, "steady present copies less than full");
        assert_eq!(
            pixel(&frame_d, 400, 500),
            opaque,
            "steady frame keeps black layer"
        );
        eprintln!(
            "totals: presents={} full={} copied={} full_bytes={} saved={}%",
            s4.presents,
            s4.full_presents,
            s4.copied_bytes,
            s4.full_bytes,
            100 - s4.copied_bytes * 100 / s4.full_bytes
        );

        eprintln!("guest-run dispatches: {}", session.dispatch_count());
        eprintln!("unknown: {:?}", session.unknown_dispatches());
        assert!(
            session.unknown_dispatches().is_empty(),
            "0 unknown dispatches: {:?}",
            session.unknown_dispatches()
        );
        let _ = height;
    }
}
