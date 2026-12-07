//! Guest AVFoundation proof: AVPlayer and friends in
//! guest code, with the host media clock, AVFX/WAV
//! decoding, and AVPlayerLayer frame presentation.
//!
//! The player fixture
//! (tests/fixtures/guest-player-app.ipa, built by
//! tools/guest-dylib/build-guest-avfoundation.sh) writes
//! an AVFX file (440 Hz sine WAV, 8 kHz, 2 s; 60 frames
//! 160x90 at 30 fps ramping red -> green with a moving
//! white square) to Documents, plays it through
//! AVURLAsset + AVPlayerItem + AVPlayer + AVPlayerLayer,
//! and exposes Play/Pause/Seek/Read/NoObs buttons plus a
//! periodic-time-observer label. The host ticks playing
//! players by a fixed 1/60 s per render, so playback
//! advances deterministically: 30 renders move the clock
//! 0.5 s. Pixel checks read the video layer's center:
//! red-dominant at t=0, green-dominant after seeking to
//! 1.5 s. The Read label reports currentTime, duration,
//! item status, sink sample count, and rate.
//!
//! Host asserts cover system-image discovery, binding into
//! the guest AVFoundation dylib, and guest-class
//! registration. Execution asserts run under qemu-aarch64.

use std::path::PathBuf;

fn player_fixture_path() -> PathBuf {
    std::env::var_os("GUEST_PLAYER_IPA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/guest-player-app.ipa")
        })
}

fn system_root() -> PathBuf {
    std::env::var_os("GUEST_SYSTEM_IMAGE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tools/guest-dylib/guest-system")
        })
}

fn tap(session: &mut android_bridge::hle_dispatch::RealAppSession, x: f32, y: f32) -> bool {
    use android_bridge::touch::TouchPhase;
    session.touch_window(TouchPhase::Down, x, y).expect("touch down");
    session.touch_window(TouchPhase::Up, x, y).expect("touch up")
}

fn tap_button(session: &mut android_bridge::hle_dispatch::RealAppSession, title: &str) {
    let buttons = session.button_rects();
    let (bx, by, bw, bh, _) = buttons
        .iter()
        .find(|(.., t)| t == title)
        .unwrap_or_else(|| panic!("button {title} present; buttons: {buttons:?}"))
        .clone();
    tap(session, bx + bw / 2.0, by + bh / 2.0);
}

fn has_label(session: &android_bridge::hle_dispatch::RealAppSession, text: &str) -> bool {
    session.ui_stats().label_texts.iter().any(|t| t == text)
}

/// Read label: "R:<time> D:<duration> S:<status>
/// A:<audio samples> P:<rate>".
fn read_fields(session: &android_bridge::hle_dispatch::RealAppSession) -> (f64, f64, i64, i64, f64) {
    let label = session
        .ui_stats()
        .label_texts
        .into_iter()
        .find(|t| t.starts_with("R:"))
        .unwrap_or_else(|| panic!("read label present; labels: {:?}", session.ui_stats().label_texts));
    let mut time = f64::NAN;
    let mut duration = f64::NAN;
    let mut status = -1i64;
    let mut audio = -1i64;
    let mut rate = f64::NAN;
    for field in label.split_whitespace() {
        if let Some(v) = field.strip_prefix("R:") {
            time = v.parse().unwrap_or(f64::NAN);
        } else if let Some(v) = field.strip_prefix("D:") {
            duration = v.parse().unwrap_or(f64::NAN);
        } else if let Some(v) = field.strip_prefix("S:") {
            status = v.parse().unwrap_or(-1);
        } else if let Some(v) = field.strip_prefix("A:") {
            audio = v.parse().unwrap_or(-1);
        } else if let Some(v) = field.strip_prefix("P:") {
            rate = v.parse().unwrap_or(f64::NAN);
        }
    }
    eprintln!("read label: {label}");
    (time, duration, status, audio, rate)
}

fn observer_time(session: &android_bridge::hle_dispatch::RealAppSession) -> f64 {
    let label = session
        .ui_stats()
        .label_texts
        .into_iter()
        .find(|t| t.starts_with("T: "))
        .unwrap_or_else(|| panic!("observer label present; labels: {:?}", session.ui_stats().label_texts));
    eprintln!("observer label: {label}");
    label["T: ".len()..].parse().unwrap_or(f64::NAN)
}

fn route_count(routes: &[(String, String, u64)], class: &str, selector: &str) -> u64 {
    routes
        .iter()
        .filter(|(c, s, _)| c == class && s == selector)
        .map(|(_, _, n)| *n)
        .sum()
}

fn session_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// AVFoundation pairs the player fixture sends. In the
/// guest run every one must be guest-served and absent
/// from host routing.
#[cfg(target_arch = "aarch64")]
const COVERED: &[(&str, &str)] = &[
    ("AVURLAsset", "URLAssetWithURL:options:"),
    ("AVPlayerItem", "playerItemWithAsset:"),
    ("AVPlayerItem", "duration"),
    ("AVPlayerItem", "status"),
    ("AVPlayer", "playerWithPlayerItem:"),
    ("AVPlayer", "initWithPlayerItem:"),
    ("AVPlayer", "replaceCurrentItemWithPlayerItem:"),
    ("AVPlayer", "play"),
    ("AVPlayer", "pause"),
    ("AVPlayer", "seekToTime:"),
    ("AVPlayer", "currentTime"),
    ("AVPlayer", "currentItem"),
    ("AVPlayer", "rate"),
    ("AVPlayer", "setVolume:"),
    ("AVPlayer", "setMuted:"),
    ("AVPlayer", "addPeriodicTimeObserverForInterval:queue:usingBlock:"),
    ("AVPlayer", "removeTimeObserver:"),
    ("AVPlayerLayer", "playerLayerWithPlayer:"),
    ("AVPlayerLayer", "setPlayer:"),
    ("AVPlayerLayer", "setVideoGravity:"),
];

#[cfg(target_arch = "aarch64")]
fn assert_split(
    session: &android_bridge::hle_dispatch::RealAppSession,
    covered: &[(&str, &str)],
) {
    let guest_routes = session.guest_imp_dispatches();
    let host_routes = session.host_dispatches();
    let mut covered_total = 0u64;
    for (class, selector) in covered {
        let guest = route_count(&guest_routes, class, selector);
        let host = route_count(&host_routes, class, selector);
        assert_eq!(
            host, 0,
            "{class} {selector} must not be host-routed (guest {guest})"
        );
        assert!(
            guest > 0,
            "{class} {selector} must be guest-served in the fixture run"
        );
        covered_total += guest;
        eprintln!("split {class} {selector}: guest {guest}, host {host}");
    }
    eprintln!("covered guest-served dispatches: {covered_total}");
    eprintln!("guest routes: {:?}", guest_routes);
    eprintln!("host routes: {:?}", host_routes);
}

#[test]
fn player_fixture_on_guest_avfoundation() {
    let _guard = session_lock();
    let path = player_fixture_path();
    let Ok(ipa) = std::fs::read(&path) else {
        eprintln!("player fixture missing at {}; probe skipped", path.display());
        return;
    };
    let root = system_root();

    let report = android_bridge::hle_dispatch::launch_real_ipa_with_system(&ipa, &root)
        .expect("launch_real_ipa_with_system");
    eprintln!("system images: {:?}", report.system_images);
    eprintln!("guest classes: {:?}", report.guest_classes);
    eprintln!("unresolved: {:?}", report.unresolved_symbols);
    eprintln!("fatal: {:?}", report.fatal);
    for image in [
        "/System/Library/Frameworks/UIKit.framework/UIKit",
        "/System/Library/Frameworks/QuartzCore.framework/QuartzCore",
        "/System/Library/Frameworks/AVFoundation.framework/AVFoundation",
    ] {
        assert!(
            report.system_images.iter().any(|name| name == image),
            "guest image {image} loaded"
        );
    }
    for symbol in [
        "_OBJC_CLASS_$_AVPlayer",
        "_OBJC_CLASS_$_AVPlayerItem",
        "_OBJC_CLASS_$_AVPlayerLayer",
        "_OBJC_CLASS_$_AVURLAsset",
    ] {
        assert!(
            report.system_bound_symbols.iter().any(|s| s == symbol),
            "fixture import {symbol} bound into guest AVFoundation"
        );
    }
    for class in [
        "AVPlayer",
        "AVPlayerItem",
        "AVPlayerLayer",
        "AVAsset",
        "AVURLAsset",
        "AVAssetTrack",
    ] {
        assert!(
            report.guest_classes.iter().any(|c| c == class),
            "guest class {class} registered"
        );
    }
    assert!(report.unresolved_symbols.is_empty(), "every import binds");
    assert!(report.fatal.is_none(), "no fatal error: {:?}", report.fatal);

    #[cfg(target_arch = "aarch64")]
    {
        let mut session = android_bridge::hle_dispatch::launch_real_ipa_session_with_system(
            &ipa,
            Some(root.as_path()),
        )
        .expect("guest session");
        eprintln!("window size: {:?}", session.window_size());
        eprintln!("labels: {:?}", session.ui_stats().label_texts);
        eprintln!("dispatches: {}", session.dispatch_count());
        eprintln!("guest IMP calls: {}", session.guest_imp_calls());
        eprintln!("unknown: {:?}", session.unknown_dispatches());
        assert!(session.window_is_guest(), "guest window is key and visible");
        assert_eq!(session.window_size(), (390.0, 844.0));
        assert!(has_label(&session, "Guest Player"), "title label");

        // Initial readback: duration ~2.0, ready, t=0,
        // no audio yet, rate 0.
        let (time, duration, status, audio, rate) = read_fields(&session);
        assert!((duration - 2.0).abs() < 0.1, "duration ~2.0, got {duration}");
        assert_eq!(status, 1, "item ready to play");
        assert!(time.abs() < 0.01, "initial time 0, got {time}");
        assert_eq!(audio, 0, "no audio before play");
        assert!(rate.abs() < 0.01, "initial rate 0, got {rate}");
        assert!(observer_time(&session).abs() < 0.01, "observer starts at 0");

        // Video layer center: point (195, 230) in the
        // 320x180 video view at (35, 140); 780x1688 is 2x.
        let center_pixel = |session: &mut android_bridge::hle_dispatch::RealAppSession| {
            let (width, _height, rgba) = session.render_frame(780, 1688).expect("frame");
            let i = ((460 * width + 390) * 4) as usize;
            [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
        };

        let initial = center_pixel(&mut session);
        eprintln!("initial center pixel: {initial:?}");
        session
            .render_png(780, 1688, "/home/hatch/workspace/guest-player-initial.png")
            .expect("initial PNG");
        assert!(
            initial[0] > 180 && initial[1] < 80 && initial[2] < 80,
            "t=0 center red-dominant, got {initial:?}"
        );

        // Play: 36 renders at 1/60 s advance 0.6 s; the
        // 0.25 s periodic observer fires (twice) and the
        // sink fills.
        tap_button(&mut session, "Play");
        eprintln!("tapped Play");
        for i in 0..36 {
            session.render_frame(390, 844).expect("playing frame");
            if i % 6 == 5 {
                eprintln!("played renders {}", i + 1);
            }
        }
        let observed = observer_time(&session);
        eprintln!("observer label after play: T: {observed:.1}");
        assert!(observed >= 0.4, "observer fired, label time {observed}");
        tap_button(&mut session, "Read");
        let (time1, _, _, audio1, rate1) = read_fields(&session);
        assert!(time1 > 0.5 && time1 < 0.8, "time advanced, got {time1}");
        assert!(audio1 > 0, "audio sink has samples, got {audio1}");
        assert!((rate1 - 1.0).abs() < 0.01, "rate 1 while playing, got {rate1}");
        session
            .render_png(780, 1688, "/home/hatch/workspace/guest-player-playing.png")
            .expect("playing PNG");

        // Keep playing: time and audio both grow.
        for _ in 0..30 {
            session.render_frame(390, 844).expect("playing frame");
        }
        tap_button(&mut session, "Read");
        let (time2, _, _, audio2, _) = read_fields(&session);
        assert!(time2 > time1 + 0.3, "time grows {time1} -> {time2}");
        assert!(audio2 > audio1, "audio grows {audio1} -> {audio2}");

        // Seek to 1.5 s: the center pixel turns
        // green-dominant.
        tap_button(&mut session, "Seek");
        let seeked = center_pixel(&mut session);
        eprintln!("seeked center pixel: {seeked:?}");
        session
            .render_png(780, 1688, "/home/hatch/workspace/guest-player-seek.png")
            .expect("seek PNG");
        assert!(
            seeked[1] > 150 && seeked[1] > seeked[0] + 50,
            "t=1.5 center green-dominant, got {seeked:?}"
        );
        tap_button(&mut session, "Read");
        let (time3, _, _, _, _) = read_fields(&session);
        assert!(time3 > 1.45 && time3 < 1.65, "seek landed ~1.5, got {time3}");

        // Pause freezes the clock and the sink.
        tap_button(&mut session, "Pause");
        tap_button(&mut session, "Read");
        let (time_a, _, _, audio_a, rate_a) = read_fields(&session);
        assert!(rate_a.abs() < 0.01, "rate 0 while paused, got {rate_a}");
        for _ in 0..10 {
            session.render_frame(390, 844).expect("paused frame");
        }
        tap_button(&mut session, "Read");
        let (time_b, _, _, audio_b, _) = read_fields(&session);
        assert!(
            (time_b - time_a).abs() < 0.005,
            "pause freezes time {time_a} -> {time_b}"
        );
        assert_eq!(audio_b, audio_a, "pause freezes audio {audio_a} -> {audio_b}");

        // Removing the observer stops its label updates
        // while playback still advances.
        let observed_before = observer_time(&session);
        tap_button(&mut session, "NoObs");
        tap_button(&mut session, "Play");
        for _ in 0..30 {
            session.render_frame(390, 844).expect("playing frame");
        }
        let observed_after = observer_time(&session);
        assert!(
            (observed_after - observed_before).abs() < 0.005,
            "observer removed: {observed_before} -> {observed_after}"
        );
        tap_button(&mut session, "Read");
        let (time4, _, _, _, _) = read_fields(&session);
        assert!(time4 > time_b + 0.3, "playback resumed {time_b} -> {time4}");
        session
            .render_png(780, 1688, "/home/hatch/workspace/guest-player-final.png")
            .expect("final PNG");

        eprintln!("guest-run dispatches: {}", session.dispatch_count());
        eprintln!("guest IMP calls: {}", session.guest_imp_calls());
        eprintln!("unknown: {:?}", session.unknown_dispatches());
        assert!(
            session.unknown_dispatches().is_empty(),
            "0 unknown dispatches: {:?}",
            session.unknown_dispatches()
        );
        assert_split(&session, COVERED);
        assert!(
            session.unknown_dispatches().is_empty(),
            "0 unknown after interactions"
        );
    }
}
