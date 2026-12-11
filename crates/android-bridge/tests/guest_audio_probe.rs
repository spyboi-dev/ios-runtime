//! Guest audio output proof: AVPlayer playback reaches the
//! host audio channel (44.1 kHz stereo PCM16 ring) that the
//! Android launcher drains into an AudioTrack, while the
//! per-player WAV sink keeps recording exactly as before.
//!
//! The player fixture plays a 440 Hz sine (8 kHz mono, 2 s,
//! amplitude 0.5) at player volume 0.8. One second of
//! renders (60 ticks at 1/60 s) must push ~44,100 stereo
//! frames into the channel with sine-level peak/RMS, the
//! WAV sink count must match the virtual clock, pause must
//! freeze the channel, and the Vol button must land the
//! AVAudioSession output volume host-side.
//!
//! Host asserts cover guest AVAudioSession registration.
//! Execution asserts run under qemu-aarch64.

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
fn read_fields(session: &android_bridge::hle_dispatch::RealAppSession) -> (f64, i64) {
    let label = session
        .ui_stats()
        .label_texts
        .into_iter()
        .find(|t| t.starts_with("R:"))
        .unwrap_or_else(|| panic!("read label present; labels: {:?}", session.ui_stats().label_texts));
    let mut time = f64::NAN;
    let mut audio = -1i64;
    for field in label.split_whitespace() {
        if let Some(v) = field.strip_prefix("R:") {
            time = v.parse().unwrap_or(f64::NAN);
        } else if let Some(v) = field.strip_prefix("A:") {
            audio = v.parse().unwrap_or(-1);
        }
    }
    eprintln!("read label: {label}");
    (time, audio)
}

fn session_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[test]
fn player_audio_reaches_host_channel() {
    let _guard = session_lock();
    let path = player_fixture_path();
    let Ok(ipa) = std::fs::read(&path) else {
        eprintln!("player fixture missing at {}; probe skipped", path.display());
        return;
    };
    let root = system_root();

    let report = android_bridge::hle_dispatch::launch_real_ipa_with_system(&ipa, &root)
        .expect("launch_real_ipa_with_system");
    assert!(
        report.guest_classes.iter().any(|c| c == "AVAudioSession"),
        "guest class AVAudioSession registered: {:?}",
        report.guest_classes
    );
    assert!(report.fatal.is_none(), "no fatal error: {:?}", report.fatal);

    #[cfg(target_arch = "aarch64")]
    {
        android_bridge::audio_out::reset();
        let mut session = android_bridge::hle_dispatch::launch_real_ipa_session_with_system(
            &ipa,
            Some(root.as_path()),
        )
        .expect("guest session");
        assert!(session.window_is_guest(), "guest window is key and visible");
        assert!(has_label(&session, "V: 1.0"), "volume label starts at 1.0");

        let stats0 = android_bridge::audio_out::stats();
        assert_eq!(stats0.frames_pushed, 0, "no audio before play");
        assert_eq!(stats0.session_volume, 1.0, "session volume starts at 1.0");

        // Play for one virtual second: 60 renders at 1/60 s.
        tap_button(&mut session, "Play");
        for _ in 0..60 {
            session.render_frame(390, 844).expect("playing frame");
        }
        tap_button(&mut session, "Read");
        let (time, wav_audio) = read_fields(&session);
        assert!(time > 0.9 && time < 1.1, "one second played, got {time}");
        // WAV sink unchanged: 8 kHz mono samples for the
        // elapsed virtual time.
        let expected_wav = (time * 8000.0).round() as i64;
        assert!(
            (wav_audio - expected_wav).abs() <= 200,
            "WAV sink count {wav_audio} vs clock {expected_wav}"
        );

        let stats = android_bridge::audio_out::stats();
        eprintln!("audio stats after 1s: {stats:?}");
        // 44.1 kHz stereo: one second is 44,100 frames,
        // within one tick (735 frames) of resample rounding.
        assert!(
            (stats.frames_pushed as i64 - 44100).abs() <= 735,
            "channel frames {} vs 44100",
            stats.frames_pushed
        );
        assert_eq!(stats.dropped_frames, 0, "no dropped frames");
        // Sine amplitude 0.5 at player volume 0.8: peak
        // ~13,107, RMS ~9,268.
        assert!(
            stats.peak > 10000 && stats.peak < 16000,
            "sine peak, got {}",
            stats.peak
        );
        assert!(stats.rms > 5000.0, "non-silent RMS, got {}", stats.rms);

        // Pull the buffered second the way the launcher
        // does: stereo, mono source duplicated, non-silent.
        let mut pcm = vec![0i16; 44100 * 2];
        let pulled = android_bridge::audio_out::pull_pcm(&mut pcm);
        assert_eq!(pulled, 44100, "pull fills the request");
        let mut sum_sq = 0f64;
        let mut nonzero = 0usize;
        for frame in pcm.chunks_exact(2) {
            assert_eq!(frame[0], frame[1], "mono duplicated to stereo");
            sum_sq += (frame[0] as f64) * (frame[0] as f64);
            if frame[0] != 0 {
                nonzero += 1;
            }
        }
        let pulled_rms = (sum_sq / 44100.0).sqrt();
        eprintln!("pulled RMS {pulled_rms:.1}, nonzero frames {nonzero}");
        assert!(pulled_rms > 5000.0, "pulled audio non-silent");
        assert!(nonzero > 40000, "sine is dense, got {nonzero}");

        // Pause freezes the channel.
        tap_button(&mut session, "Pause");
        let frozen = android_bridge::audio_out::stats().frames_pushed;
        for _ in 0..10 {
            session.render_frame(390, 844).expect("paused frame");
        }
        assert_eq!(
            android_bridge::audio_out::stats().frames_pushed,
            frozen,
            "pause freezes channel"
        );

        // Vol drives the session volume host-side.
        tap_button(&mut session, "Vol");
        assert!(has_label(&session, "V: 0.5"), "volume label reads back 0.5");
        assert_eq!(
            android_bridge::audio_out::session_volume(),
            0.5,
            "session volume landed host-side"
        );
        assert_eq!(
            android_bridge::ios_runtime_audio_volume_milli(),
            500,
            "JNI volume reads 500"
        );

        // Host->guest: an Android media-volume change lands
        // in the same session store op 70 reads, and the
        // guest's own set overrides it back.
        let gen_before = android_bridge::audio_out::session_volume_generation();
        assert_eq!(android_bridge::ios_runtime_set_host_volume_milli(250), 250);
        assert_eq!(
            android_bridge::audio_out::session_volume(),
            0.25,
            "host volume reached the session store"
        );
        assert!(android_bridge::audio_out::session_volume_from_host());
        assert_eq!(
            android_bridge::audio_out::session_volume_generation(),
            gen_before + 1,
            "host change bumped the generation once"
        );
        tap_button(&mut session, "Vol");
        assert!(has_label(&session, "V: 0.5"), "guest set overrides host");
        assert_eq!(android_bridge::audio_out::session_volume(), 0.5);
        assert!(!android_bridge::audio_out::session_volume_from_host());

        eprintln!("guest-run dispatches: {}", session.dispatch_count());
        eprintln!("guest IMP calls: {}", session.guest_imp_calls());
        eprintln!("unknown: {:?}", session.unknown_dispatches());
        assert!(
            session.unknown_dispatches().is_empty(),
            "0 unknown dispatches: {:?}",
            session.unknown_dispatches()
        );
    }
}
