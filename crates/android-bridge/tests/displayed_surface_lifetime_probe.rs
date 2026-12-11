//! Displayed-surface lifetime proof: the backing block
//! of a known in-place surface is remembered while it is
//! displayed, so a stalled release of an unrelated block
//! cannot clear the frame before the host window copies
//! it. Releases of the surface's own block, releases
//! against an unknown mapping, and explicit teardown
//! keep the old clear behavior. A refused latest
//! replacement present marks the mapping unknown (a
//! stalled release may then clear it); a late refusal
//! for an older sequence leaves the newer mapping
//! intact (iDroid displayed-surface lifetime semantics,
//! oracle only, our own code).
//!
//! Scenarios, all byte-identical to the full-copy path:
//! - unrelated release while displayed keeps the frame
//!   (retained frame survives: next unchanged present
//!   copies zero bytes);
//! - own-block release clears (next present is full);
//! - explicit teardown clears, known or unknown;
//! - unknown mapping (legacy present) clears on any
//!   release;
//! - refused latest present -> mapping unknown -> a
//!   stalled unrelated release clears;
//! - refused replacement attempt (sequence past the
//!   displayed one) -> mapping unknown -> release
//!   clears;
//! - late refusal for an older sequence does not
//!   disturb the newer mapping, and the old block's
//!   release is then unrelated;
//! - a kept surface still honors surface-repaint: a
//!   show event after a kept release re-uploads in
//!   full, and the repaint re-keys the mapping;
//! - letterboxed in-place presents keep/clear the same
//!   way at offset geometry.

use android_bridge::damage_present::{
    present_full_copy, DamageRect, DisplayedMapping, PresentCanvas, ReleaseOutcome, SurfaceEvent,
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

/// Full-frame copy cost for one present: retained frame
/// plus canvas.
fn full_bytes(w: u32, h: u32) -> u64 {
    (w * h * 4 * 2) as u64
}

#[test]
fn unrelated_release_while_displayed_keeps_frame() {
    let (w, h) = (130, 90);
    let mut canvas = PresentCanvas::default();
    assert_eq!(canvas.displayed_mapping(), DisplayedMapping::NotDisplayed);
    assert_eq!(
        canvas.release_backing_block(1),
        ReleaseOutcome::NoDisplayedSurface
    );

    let f = frame(w, h, [10, 20, 30, 255]);
    let (seq, out) = canvas.present_in_place(&f, w, h, w, h, 0, 0, &[], false, 1001);
    assert_eq!(out, present_full_copy(&f, w, h, w, h, 0, 0));
    assert_eq!(
        canvas.displayed_mapping(),
        DisplayedMapping::Known {
            block: 1001,
            sequence: seq
        }
    );
    assert_eq!(canvas.displayed_sequence(), Some(seq));
    assert_eq!(canvas.latest_sequence(), seq);

    // Stalled releases of other blocks land while the
    // surface is displayed: it stays, every time.
    for block in [7, 1002, 0, u64::MAX] {
        assert_eq!(
            canvas.release_backing_block(block),
            ReleaseOutcome::KeptDisplayed,
            "block {block}"
        );
        assert!(canvas.is_displayed(), "block {block}");
    }
    assert_eq!(canvas.stats().kept_releases, 4);
    assert_eq!(canvas.stats().cleared_releases, 0);

    // The retained frame survived: an unchanged present
    // is still the zero-copy skip, byte-identical.
    let before = canvas.stats();
    let out = canvas.present(&f, w, h, w, h, 0, 0, &[], false);
    assert_eq!(out, present_full_copy(&f, w, h, w, h, 0, 0));
    assert_eq!(canvas.stats().copied_bytes, before.copied_bytes);
    assert_eq!(canvas.stats().full_presents, before.full_presents);

    // A changed frame still diffs against the kept
    // retained frame (partial copy, not a full one).
    let mut f2 = f.clone();
    paint(
        &mut f2,
        w,
        DamageRect {
            x: 5,
            y: 6,
            w: 6,
            h: 5,
        },
        [200, 0, 0, 255],
    );
    let (seq2, out) = canvas.present_in_place(&f2, w, h, w, h, 0, 0, &[], false, 1001);
    assert_eq!(out, present_full_copy(&f2, w, h, w, h, 0, 0));
    assert!(seq2 > seq, "sequences increase per present");
    assert_eq!(canvas.stats().full_presents, before.full_presents);
}

#[test]
fn own_block_release_clears_and_next_present_is_full() {
    let (w, h) = (96, 72);
    let mut canvas = PresentCanvas::default();
    let f = frame(w, h, [1, 2, 3, 255]);
    canvas.present_in_place(&f, w, h, w, h, 0, 0, &[], false, 55);

    assert_eq!(
        canvas.release_backing_block(55),
        ReleaseOutcome::ClearedDisplayed
    );
    assert!(!canvas.is_displayed());
    assert_eq!(canvas.displayed_mapping(), DisplayedMapping::NotDisplayed);
    assert_eq!(canvas.displayed_sequence(), None);
    assert_eq!(canvas.stats().cleared_releases, 1);

    // The retained frame is gone: even the identical
    // frame re-uploads in full.
    let before = canvas.stats();
    let out = canvas.present(&f, w, h, w, h, 0, 0, &[], false);
    assert_eq!(out, present_full_copy(&f, w, h, w, h, 0, 0));
    assert_eq!(
        canvas.stats().copied_bytes - before.copied_bytes,
        full_bytes(w, h)
    );
    assert_eq!(canvas.stats().full_presents, before.full_presents + 1);
}

#[test]
fn teardown_clears_known_and_unknown() {
    let (w, h) = (64, 48);
    let mut canvas = PresentCanvas::default();
    let f = frame(w, h, [4, 5, 6, 255]);

    // Known mapping: unrelated release keeps, teardown
    // clears anyway.
    canvas.present_in_place(&f, w, h, w, h, 0, 0, &[], false, 9);
    assert_eq!(
        canvas.release_backing_block(10),
        ReleaseOutcome::KeptDisplayed
    );
    assert_eq!(
        canvas.teardown_displayed(),
        ReleaseOutcome::ClearedDisplayed
    );
    assert!(!canvas.is_displayed());
    assert_eq!(canvas.stats().teardowns, 1);
    assert_eq!(
        canvas.teardown_displayed(),
        ReleaseOutcome::NoDisplayedSurface
    );

    // Unknown mapping: teardown clears the same way,
    // and the next present is full.
    canvas.present(&f, w, h, w, h, 0, 0, &[], false);
    assert!(matches!(
        canvas.displayed_mapping(),
        DisplayedMapping::Unknown { .. }
    ));
    assert_eq!(
        canvas.teardown_displayed(),
        ReleaseOutcome::ClearedDisplayed
    );
    let before = canvas.stats();
    canvas.present(&f, w, h, w, h, 0, 0, &[], false);
    assert_eq!(
        canvas.stats().copied_bytes - before.copied_bytes,
        full_bytes(w, h)
    );
}

#[test]
fn unknown_mapping_clears_on_any_release() {
    let (w, h) = (64, 48);
    let mut canvas = PresentCanvas::default();
    let f = frame(w, h, [8, 9, 10, 255]);
    // Legacy present keys no backing: old behavior.
    canvas.present(&f, w, h, w, h, 0, 0, &[], false);
    assert_eq!(
        canvas.release_backing_block(4242),
        ReleaseOutcome::ClearedDisplayed
    );
    assert!(!canvas.is_displayed());
    assert_eq!(canvas.stats().kept_releases, 0);
    assert_eq!(canvas.stats().cleared_releases, 1);
}

#[test]
fn refused_latest_present_lets_stalled_release_clear() {
    let (w, h) = (96, 72);
    let mut canvas = PresentCanvas::default();
    let f = frame(w, h, [10, 20, 30, 255]);
    let (seq, _) = canvas.present_in_place(&f, w, h, w, h, 0, 0, &[], false, 77);

    // Before the refusal, an unrelated release keeps.
    assert_eq!(
        canvas.release_backing_block(78),
        ReleaseOutcome::KeptDisplayed
    );

    // The host refuses the latest present: mapping
    // unknown, frame still displayed until a release.
    assert!(canvas.note_present_refused(seq));
    assert_eq!(
        canvas.displayed_mapping(),
        DisplayedMapping::Unknown { sequence: seq }
    );
    assert!(canvas.is_displayed());
    assert_eq!(canvas.stats().refused_presents, 1);

    // Now the stalled release clears it.
    assert_eq!(
        canvas.release_backing_block(78),
        ReleaseOutcome::ClearedDisplayed
    );
    assert!(!canvas.is_displayed());

    // And the next present starts full.
    let before = canvas.stats();
    let out = canvas.present(&f, w, h, w, h, 0, 0, &[], false);
    assert_eq!(out, present_full_copy(&f, w, h, w, h, 0, 0));
    assert_eq!(
        canvas.stats().copied_bytes - before.copied_bytes,
        full_bytes(w, h)
    );
}

#[test]
fn refused_replacement_attempt_marks_mapping_unknown() {
    let (w, h) = (64, 48);
    let mut canvas = PresentCanvas::default();
    let f = frame(w, h, [3, 4, 5, 255]);
    let (seq, _) = canvas.present_in_place(&f, w, h, w, h, 0, 0, &[], false, 31);

    // A replacement present (next sequence) is refused
    // before it ever displays: it is the latest
    // present, so the mapping goes unknown.
    assert!(canvas.note_present_refused(seq + 1));
    assert_eq!(canvas.latest_sequence(), seq + 1);
    assert_eq!(
        canvas.displayed_mapping(),
        DisplayedMapping::Unknown { sequence: seq }
    );
    assert_eq!(
        canvas.release_backing_block(32),
        ReleaseOutcome::ClearedDisplayed
    );

    // A fresh in-place present re-keys the mapping past
    // the refused sequence.
    let (seq2, _) = canvas.present_in_place(&f, w, h, w, h, 0, 0, &[], false, 33);
    assert!(seq2 > seq + 1);
    assert_eq!(
        canvas.displayed_mapping(),
        DisplayedMapping::Known {
            block: 33,
            sequence: seq2
        }
    );
    assert_eq!(
        canvas.release_backing_block(32),
        ReleaseOutcome::KeptDisplayed
    );
}

#[test]
fn late_refusal_does_not_disturb_newer_mapping() {
    let (w, h) = (96, 72);
    let mut canvas = PresentCanvas::default();
    let f1 = frame(w, h, [10, 20, 30, 255]);
    let (seq1, _) = canvas.present_in_place(&f1, w, h, w, h, 0, 0, &[], false, 41);

    let mut f2 = f1.clone();
    paint(
        &mut f2,
        w,
        DamageRect {
            x: 8,
            y: 8,
            w: 4,
            h: 4,
        },
        [0, 200, 0, 255],
    );
    let (seq2, out) = canvas.present_in_place(&f2, w, h, w, h, 0, 0, &[], false, 42);
    assert_eq!(out, present_full_copy(&f2, w, h, w, h, 0, 0));

    // Late refusal for the older present: ignored.
    assert!(!canvas.note_present_refused(seq1));
    assert_eq!(
        canvas.displayed_mapping(),
        DisplayedMapping::Known {
            block: 42,
            sequence: seq2
        }
    );
    assert_eq!(canvas.stats().refused_presents, 0);
    assert_eq!(canvas.latest_sequence(), seq2);

    // The superseded block's release is unrelated now;
    // the current block's release clears.
    assert_eq!(
        canvas.release_backing_block(41),
        ReleaseOutcome::KeptDisplayed
    );
    let before = canvas.stats();
    let out = canvas.present(&f2, w, h, w, h, 0, 0, &[], false);
    assert_eq!(out, present_full_copy(&f2, w, h, w, h, 0, 0));
    assert_eq!(
        canvas.stats().copied_bytes,
        before.copied_bytes,
        "kept surface still skips the unchanged present"
    );
    // That legacy present re-keyed the mapping unknown;
    // present in place again to check the own-block
    // clear against block 42.
    let (seq3, _) = canvas.present_in_place(&f2, w, h, w, h, 0, 0, &[], false, 42);
    assert!(seq3 > seq2);
    assert_eq!(
        canvas.release_backing_block(42),
        ReleaseOutcome::ClearedDisplayed
    );
}

#[test]
fn kept_surface_still_repaints_on_show_event() {
    let (w, h) = (96, 72);
    let mut canvas = PresentCanvas::default();
    let f = frame(w, h, [6, 7, 8, 255]);
    canvas.present_in_place(&f, w, h, w, h, 0, 0, &[], false, 60);
    assert_eq!(
        canvas.release_backing_block(61),
        ReleaseOutcome::KeptDisplayed
    );

    // Surface-repaint still applies to the kept frame:
    // a show event re-uploads in full, byte-identical,
    // and the repaint present re-keys the mapping.
    canvas.note_surface_event(SurfaceEvent::Exposed);
    let before = canvas.stats();
    let (seq, out) = canvas.present_in_place(&f, w, h, w, h, 0, 0, &[], false, 60);
    assert_eq!(out, present_full_copy(&f, w, h, w, h, 0, 0));
    assert_eq!(
        canvas.stats().copied_bytes - before.copied_bytes,
        full_bytes(w, h)
    );
    assert_eq!(canvas.stats().surface_repaints, 1);
    assert_eq!(
        canvas.displayed_mapping(),
        DisplayedMapping::Known {
            block: 60,
            sequence: seq
        }
    );
    assert_eq!(
        canvas.release_backing_block(61),
        ReleaseOutcome::KeptDisplayed
    );
}

#[test]
fn letterboxed_in_place_present_keeps_and_clears() {
    // Frame 40x30 at offset (5, 7) in a 50x44 canvas.
    let (w, h) = (40, 30);
    let (cw, ch, ox, oy) = (50, 44, 5, 7);
    let mut canvas = PresentCanvas::default();
    let f = frame(w, h, [10, 20, 30, 255]);
    let (_, out) = canvas.present_in_place(&f, w, h, cw, ch, ox, oy, &[], false, 500);
    assert_eq!(out, present_full_copy(&f, w, h, cw, ch, ox, oy));

    assert_eq!(
        canvas.release_backing_block(501),
        ReleaseOutcome::KeptDisplayed
    );
    let before = canvas.stats();
    let out = canvas.present(&f, w, h, cw, ch, ox, oy, &[], false);
    assert_eq!(out, present_full_copy(&f, w, h, cw, ch, ox, oy));
    assert_eq!(canvas.stats().copied_bytes, before.copied_bytes);

    canvas.present_in_place(&f, w, h, cw, ch, ox, oy, &[], false, 500);
    assert_eq!(
        canvas.release_backing_block(500),
        ReleaseOutcome::ClearedDisplayed
    );
    let before = canvas.stats();
    let out = canvas.present(&f, w, h, cw, ch, ox, oy, &[], false);
    assert_eq!(out, present_full_copy(&f, w, h, cw, ch, ox, oy));
    assert_eq!(
        canvas.stats().copied_bytes - before.copied_bytes,
        full_bytes(w, h)
    );
}
