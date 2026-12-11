//! Parallel damage-hash proof: banded tile hashing is
//! bit-identical to the serial loop, presents copy the
//! same bytes on both paths, the active-motion bypass
//! enters/holds/exits on the specified gaps, and a
//! full-frame hash times faster pooled than serial.
//!
//! Pure `damage_present` surface: no guest runs, so
//! there are no dispatches and no unknown count to
//! report. Timing is best-of-N wall clock; under
//! qemu-aarch64 the numbers are relative only.

use std::time::{Duration, Instant};

use android_bridge::damage_present::{
    present_full_copy, tile_hashes, tile_hashes_auto, tile_hashes_parallel, DamageRect,
    PresentCanvas, MOTION_BYPASS_FRAMES,
};

fn frame(w: u32, h: u32, fill: [u8; 4]) -> Vec<u8> {
    let mut v = vec![0u8; (w * h * 4) as usize];
    for px in v.chunks_exact_mut(4) {
        px.copy_from_slice(&fill);
    }
    v
}

fn paint(f: &mut [u8], w: u32, rect: DamageRect, color: [u8; 4]) {
    for y in rect.y..rect.y + rect.h {
        for x in rect.x..rect.x + rect.w {
            let i = ((y * w + x) * 4) as usize;
            f[i..i + 4].copy_from_slice(&color);
        }
    }
}

fn noisy_frame(w: u32, h: u32, seed: u64) -> Vec<u8> {
    let mut state = seed | 1;
    let mut v = vec![0u8; (w * h * 4) as usize];
    for chunk in v.chunks_exact_mut(8) {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        chunk.copy_from_slice(&state.to_le_bytes());
    }
    v
}

#[test]
fn parallel_hashes_byte_identical_to_serial() {
    // Scanout-sized, clipped-edge, and single-row grids.
    // Repeated rounds: band completion accounting must
    // hold across back-to-back jobs of mixed sizes.
    for round in 0..12u64 {
        for (w, h) in [(1170, 2532), (100, 70), (640, 480), (1920, 64), (16, 16)] {
            let f = noisy_frame(
                w,
                h,
                0x2545_f491 ^ (w as u64) << 20 ^ h as u64 ^ round.wrapping_mul(0x9e37_79b9),
            );
            let serial = tile_hashes(&f, w, h);
            assert_eq!(tile_hashes_parallel(&f, w, h), serial, "{w}x{h} parallel r{round}");
            assert_eq!(tile_hashes_auto(&f, w, h).0, serial, "{w}x{h} auto r{round}");
        }
    }
    println!("HASH_IDENTITY rounds=12 identical=true");
}

#[test]
fn concurrent_submitters_hash_identically() {
    // Four threads submit different frames to the shared
    // pool at once; submitters serialize, so every result
    // stays bit-identical to its serial hash.
    let frames: Vec<(u32, u32, Vec<u8>, Vec<u64>)> = (0..4u64)
        .map(|i| {
            let (w, h) = (780, 1688);
            let f = noisy_frame(w, h, 0x9e37_79b9 ^ i.wrapping_mul(0x85eb_ca6b));
            let serial = tile_hashes(&f, w, h);
            (w, h, f, serial)
        })
        .collect();
    std::thread::scope(|scope| {
        for (w, h, f, serial) in &frames {
            scope.spawn(move || {
                for _ in 0..8 {
                    assert_eq!(&tile_hashes_parallel(f, *w, *h), serial);
                }
            });
        }
    });
    println!("CONCURRENT_SUBMITTERS threads=4 rounds=8 identical=true");
}

#[test]
fn serial_and_parallel_presents_copy_identical_bytes() {
    let (w, h) = (780, 1688);
    let mut serial = PresentCanvas::default();
    serial.set_force_serial_hash(true);
    let mut pooled = PresentCanvas::default();
    let t0 = Instant::now();
    let mut frames = Vec::new();
    let mut base = noisy_frame(w, h, 7);
    frames.push(base.clone());
    for i in 0..3u32 {
        paint(
            &mut base,
            w,
            DamageRect {
                x: 40 + i * 120,
                y: 90 + i * 200,
                w: 150,
                h: 110,
            },
            [255, i as u8 * 60, 30, 255],
        );
        frames.push(base.clone());
    }
    // 100 ms cadence keeps both canvases out of the
    // bypass, isolating the hashing path as the only
    // variable.
    for (i, f) in frames.iter().enumerate() {
        let at = t0 + Duration::from_millis(100 * i as u64);
        let out_s = serial.present_at(f, w, h, w, h, 0, 0, &[], false, at);
        let out_p = pooled.present_at(f, w, h, w, h, 0, 0, &[], false, at);
        assert_eq!(out_s, out_p, "frame {i} canvas");
        assert_eq!(out_s, present_full_copy(f, w, h, w, h, 0, 0), "frame {i}");
        let (ss, sp) = (serial.stats(), pooled.stats());
        assert_eq!(ss.copied_bytes, sp.copied_bytes, "frame {i} copied");
        assert_eq!(ss.rects, sp.rects, "frame {i} rects");
        assert_eq!(ss.full_presents, sp.full_presents, "frame {i} full");
        println!(
            "PRESENT_IDENTITY frame={i} copied_bytes={} rects={} full_presents={}",
            ss.copied_bytes, ss.rects, ss.full_presents
        );
    }
    let (ss, sp) = (serial.stats(), pooled.stats());
    println!(
        "HASH_PATHS serial_canvas serial={} parallel={} | pooled_canvas serial={} parallel={}",
        ss.serial_hashes, ss.parallel_hashes, sp.serial_hashes, sp.parallel_hashes
    );
    assert_eq!(ss.parallel_hashes, 0);
    assert!(ss.serial_hashes > 0);
    if std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) >= 2 {
        assert!(sp.parallel_hashes > 0, "pool must run on a multi-core host: {sp:?}");
    }
}

#[test]
fn motion_bypass_probe() {
    let (w, h) = (780, 1688);
    let full_bytes = (w * h * 4) as u64 * 2;
    let mut canvas = PresentCanvas::default();
    let t0 = Instant::now();
    let f1 = frame(w, h, [12, 12, 12, 255]);
    canvas.present_at(&f1, w, h, w, h, 0, 0, &[], false, t0);
    assert!(!canvas.stats().bypass_active, "first frame cannot trigger");

    // Full-screen change 8 ms later (120 Hz animation):
    // trigger frame diffs normally, bypass arms.
    let f2 = noisy_frame(w, h, 99);
    let out = canvas.present_at(&f2, w, h, w, h, 0, 0, &[], false, t0 + Duration::from_millis(8));
    assert_eq!(out, present_full_copy(&f2, w, h, w, h, 0, 0));
    let s = canvas.stats();
    assert!(s.bypass_active, "motion sequence enters bypass: {s:?}");
    assert_eq!(canvas.bypass_remaining(), MOTION_BYPASS_FRAMES);
    assert_eq!(s.bypass_entries, 1);
    println!("BYPASS_ENTER entries={} remaining={}", s.bypass_entries, canvas.bypass_remaining());

    // Bypass frames: full-damage copies, no hashing,
    // byte-identical output.
    let mut prev = f2.clone();
    for i in 0..4u64 {
        let mut f = prev.clone();
        paint(
            &mut f,
            w,
            DamageRect {
                x: 100 + i as u32 * 50,
                y: 800,
                w: 200,
                h: 150,
            },
            [0, 255, 0, 255],
        );
        let before = canvas.stats();
        let out = canvas.present_at(
            &f,
            w,
            h,
            w,
            h,
            0,
            0,
            &[],
            false,
            t0 + Duration::from_millis(16 + 8 * i),
        );
        let after = canvas.stats();
        assert_eq!(out, present_full_copy(&f, w, h, w, h, 0, 0), "bypass frame {i}");
        assert_eq!(
            after.copied_bytes - before.copied_bytes,
            full_bytes,
            "bypass frame {i} is a full-damage copy"
        );
        assert_eq!(
            after.parallel_hashes + after.serial_hashes,
            before.parallel_hashes + before.serial_hashes,
            "bypass frame {i} hashes nothing"
        );
        assert_eq!(after.bypass_presents, before.bypass_presents + 1);
        println!(
            "BYPASS_FRAME i={i} copied={} remaining={}",
            after.copied_bytes - before.copied_bytes,
            canvas.bypass_remaining()
        );
        prev = f;
    }

    // Pause of 60 ms: bypass exits, present re-probes
    // with hashing, small change copies small.
    let mut f3 = prev.clone();
    paint(
        &mut f3,
        w,
        DamageRect {
            x: 10,
            y: 10,
            w: 8,
            h: 8,
        },
        [255, 255, 0, 255],
    );
    let before = canvas.stats();
    let out = canvas.present_at(
        &f3,
        w,
        h,
        w,
        h,
        0,
        0,
        &[],
        false,
        t0 + Duration::from_millis(16 + 32 + 60),
    );
    let after = canvas.stats();
    assert_eq!(out, present_full_copy(&f3, w, h, w, h, 0, 0));
    assert!(!after.bypass_active, "pause >=40 ms exits bypass: {after:?}");
    assert_eq!(canvas.bypass_remaining(), 0);
    assert_eq!(after.copied_bytes - before.copied_bytes, 8 * 8 * 4 * 2);
    assert!(
        after.parallel_hashes + after.serial_hashes > before.parallel_hashes + before.serial_hashes,
        "exit frame hashes again"
    );
    println!(
        "BYPASS_EXIT copied={} hashes_delta={}",
        after.copied_bytes - before.copied_bytes,
        (after.parallel_hashes + after.serial_hashes)
            - (before.parallel_hashes + before.serial_hashes)
    );

    // Hashes are live after the exit rehash: unchanged
    // frame copies zero bytes.
    let before = canvas.stats();
    canvas.present_at(&f3, w, h, w, h, 0, 0, &[], false, t0 + Duration::from_millis(300));
    assert_eq!(canvas.stats().copied_bytes, before.copied_bytes);
}

#[test]
fn parallel_hash_timing() {
    // 1170x2532 RGBA = 11.8 MiB scanout, 760 tiles.
    let (w, h) = (1170, 2532);
    let f = noisy_frame(w, h, 0x1234_5678);
    let serial_ref = tile_hashes(&f, w, h);
    assert_eq!(tile_hashes_parallel(&f, w, h), serial_ref);

    let best = |run: &dyn Fn() -> Vec<u64>| -> (u64, Vec<u64>) {
        let mut best_us = u64::MAX;
        let mut out = Vec::new();
        for _ in 0..9 {
            let start = Instant::now();
            out = run();
            best_us = best_us.min(start.elapsed().as_micros() as u64);
        }
        (best_us, out)
    };
    let (serial_us, serial_out) = best(&|| tile_hashes(&f, w, h));
    let (parallel_us, parallel_out) = best(&|| tile_hashes_parallel(&f, w, h));
    assert_eq!(serial_out, parallel_out);
    println!(
        "HASH_TIMING frame={w}x{h} bytes={} serial_us={serial_us} parallel_us={parallel_us} (best of 9; qemu numbers relative only)",
        f.len()
    );
    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    // Below 4 cores the pool's wakeup cost can exceed the
    // hashing saved (and qemu timeshares threads onto few
    // host CPUs), so the speedup assertion only binds
    // where parallelism can actually pay.
    if cores >= 4 {
        assert!(
            parallel_us < serial_us,
            "parallel {parallel_us} us must beat serial {serial_us} us on {cores} cores"
        );
    }
}
