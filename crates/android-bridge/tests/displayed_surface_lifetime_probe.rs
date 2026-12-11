//! Displayed-surface lifetime proof: the backing block
//! of a known in-place surface is remembered while it is
//! displayed, so releasing an unrelated block cannot
//! clear or free the displayed surface, and releasing
//! the displayed backing keeps the displayed pixels
//! valid as the retained copy until the next
//! successful present replaces them (deferred free).
//! A refused latest present marks the displayed state
//! unknown, and the next present repaints in full
//! instead of trusting damage rects; a late refusal
//! for an older sequence leaves the newer mapping
//! intact (iDroid displayed-surface lifetime semantics,
//! oracle only, our own code).
//!
//! Scenarios, all byte-identical to the full-copy path:
//! - present surface A, release unrelated surface B:
//!   displayed pixels unchanged (retained frame
//!   survives: next unchanged present copies zero
//!   bytes);
//! - own-block release retains the pixels until the
//!   next successful present replaces them;
//! - explicit teardown clears, known or unknown;
//! - unknown mapping (legacy present): an unprovably
//!   unrelated release retains the pixels;
//! - refuse a present: next present repaints fully,
//!   byte-identical to the full-copy reference, even
//!   for an identical frame with a tiny noted rect;
//! - refused replacement attempt (sequence past the
//!   displayed one) marks the state unknown the same
//!   way;
//! - late refusal for an older sequence does not
//!   disturb the newer mapping, and the old block's
//!   release is then unrelated;
//! - a kept surface still honors surface-repaint: a
//!   show event after a kept release re-uploads in
//!   full, and the repaint re-keys the mapping;
//! - letterboxed in-place presents keep/retain the
//!   same way at offset geometry.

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
    let shown = out.clone();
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
    // surface is displayed: it stays, pixels unchanged,
    // every time.
    for block in [7, 1002, 0, u64::MAX] {
        assert_eq!(
            canvas.release_backing_block(block),
            ReleaseOutcome::KeptDisplayed,
            "block {block}"
        );
        assert!(canvas.is_displayed(), "block {block}");
        assert_eq!(
            canvas.displayed_pixels(),
            Some(shown.as_slice()),
            "displayed pixels unchanged after releasing block {block}"
        );
    }
    assert_eq!(canvas.stats().kept_releases, 4);
    assert_eq!(canvas.stats().retained_releases, 0);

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
fn own_block_release_retains_pixels_until_next_present() {
    let (w, h) = (96, 72);
    let mut canvas = PresentCanvas::default();
    let f = frame(w, h, [1, 2, 3, 255]);
    let (seq, shown) = canvas.present_in_place(&f, w, h, w, h, 0, 0, &[], false, 55);

    // Deferred free: releasing the displayed backing
    // keeps the displayed pixels valid.
    assert_eq!(
        canvas.release_backing_block(55),
        ReleaseOutcome::RetainedDisplayed
    );
    assert!(canvas.is_displayed());
    assert_eq!(canvas.displayed_pixels(), Some(shown.as_slice()));
    assert_eq!(
        canvas.displayed_mapping(),
        DisplayedMapping::Retained {
            block: Some(55),
            sequence: seq
        }
    );
    assert_eq!(canvas.stats().retained_releases, 1);

    // The next successful present replaces them,
    // byte-identical to the full-copy reference,
    // diffing against the retained copy.
    let mut f2 = f.clone();
    paint(
        &mut f2,
        w,
        DamageRect { x: 3, y: 3, w: 4, h: 4 },
        [0, 0, 200, 255],
    );
    let before = canvas.stats();
    let (seq2, out) = canvas.present_in_place(&f2, w, h, w, h, 0, 0, &[], false, 57);
    assert_eq!(out, present_full_copy(&f2, w, h, w, h, 0, 0));
    assert_eq!(canvas.stats().full_presents, before.full_presents);
    assert_eq!(
        canvas.displayed_mapping(),
        DisplayedMapping::Known { block: 57, sequence: seq2 }
    );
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
fn unknown_mapping_release_retains_pixels() {
    let (w, h) = (64, 48);
    let mut canvas = PresentCanvas::default();
    let f = frame(w, h, [8, 9, 10, 255]);
    // Legacy present keys no backing: a release cannot
    // be proven unrelated, so the pixels are retained.
    let shown = canvas.present(&f, w, h, w, h, 0, 0, &[], false);
    assert_eq!(
        canvas.release_backing_block(4242),
        ReleaseOutcome::RetainedDisplayed
    );
    assert!(canvas.is_displayed());
    assert_eq!(canvas.displayed_pixels(), Some(shown.as_slice()));
    assert_eq!(canvas.stats().kept_releases, 0);
    assert_eq!(canvas.stats().retained_releases, 1);
    // Not a refusal: the next present still diffs
    // (zero-copy skip).
    let before = canvas.stats();
    let out = canvas.present(&f, w, h, w, h, 0, 0, &[], false);
    assert_eq!(out, present_full_copy(&f, w, h, w, h, 0, 0));
    assert_eq!(canvas.stats().copied_bytes, before.copied_bytes);
}

#[test]
fn refused_present_next_present_repaints_fully() {
    let (w, h) = (96, 72);
    let mut canvas = PresentCanvas::default();
    let f = frame(w, h, [10, 20, 30, 255]);
    let (seq, _) = canvas.present_in_place(&f, w, h, w, h, 0, 0, &[], false, 77);

    // Before the refusal, an unrelated release keeps.
    assert_eq!(
        canvas.release_backing_block(78),
        ReleaseOutcome::KeptDisplayed
    );

    // Refuse the latest present: the displayed state
    // becomes unknown; pixels stay up meanwhile.
    assert!(canvas.note_present_refused(seq));
    assert_eq!(
        canvas.displayed_mapping(),
        DisplayedMapping::Unknown { sequence: seq }
    );
    assert!(canvas.displayed_state_unknown());
    assert!(canvas.is_displayed());
    assert_eq!(canvas.stats().refused_presents, 1);

    // A stalled release against the unknown state
    // retains the pixels (never drops them early).
    assert_eq!(
        canvas.release_backing_block(78),
        ReleaseOutcome::RetainedDisplayed
    );
    assert!(canvas.is_displayed());

    // The next present repaints fully instead of
    // trusting damage rects: even an identical frame
    // with only a tiny noted rect copies in full, and
    // the result is byte-identical to the full-copy
    // reference.
    let before = canvas.stats();
    let noted = [DamageRect { x: 1, y: 1, w: 2, h: 2 }];
    let out = canvas.present(&f, w, h, w, h, 0, 0, &noted, false);
    assert_eq!(out, present_full_copy(&f, w, h, w, h, 0, 0));
    assert_eq!(
        canvas.stats().copied_bytes - before.copied_bytes,
        full_bytes(w, h),
        "refused present forces a full repaint"
    );
    assert_eq!(canvas.stats().full_presents, before.full_presents + 1);
    assert_eq!(canvas.stats().unknown_full_presents, 1);
    assert!(!canvas.displayed_state_unknown());

    // After the repaint the state is trusted again.
    let before = canvas.stats();
    let out = canvas.present(&f, w, h, w, h, 0, 0, &[], false);
    assert_eq!(out, present_full_copy(&f, w, h, w, h, 0, 0));
    assert_eq!(canvas.stats().copied_bytes, before.copied_bytes);
}

#[test]
fn refused_replacement_attempt_marks_mapping_unknown() {
    let (w, h) = (64, 48);
    let mut canvas = PresentCanvas::default();
    let f = frame(w, h, [3, 4, 5, 255]);
    let (seq, _) = canvas.present_in_place(&f, w, h, w, h, 0, 0, &[], false, 31);

    // A replacement present (next sequence) is refused
    // before it ever displays: it is the latest
    // present, so the displayed state goes unknown.
    assert!(canvas.note_present_refused(seq + 1));
    assert_eq!(canvas.latest_sequence(), seq + 1);
    assert_eq!(
        canvas.displayed_mapping(),
        DisplayedMapping::Unknown { sequence: seq }
    );
    assert!(canvas.displayed_state_unknown());

    // The next present repaints in full and re-keys
    // the mapping past the refused sequence.
    let before = canvas.stats();
    let (seq2, out) = canvas.present_in_place(&f, w, h, w, h, 0, 0, &[], false, 33);
    assert_eq!(out, present_full_copy(&f, w, h, w, h, 0, 0));
    assert_eq!(
        canvas.stats().copied_bytes - before.copied_bytes,
        full_bytes(w, h)
    );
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
    // Present in place again to check the own-block
    // retention against block 42.
    let (seq3, shown) = canvas.present_in_place(&f2, w, h, w, h, 0, 0, &[], false, 42);
    assert!(seq3 > seq2);
    assert_eq!(
        canvas.release_backing_block(42),
        ReleaseOutcome::RetainedDisplayed
    );
    assert_eq!(canvas.displayed_pixels(), Some(shown.as_slice()));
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
fn letterboxed_in_place_present_keeps_and_retains() {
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
        ReleaseOutcome::RetainedDisplayed
    );
    assert!(canvas.is_displayed());
    let out = canvas.present(&f, w, h, cw, ch, ox, oy, &[], false);
    assert_eq!(out, present_full_copy(&f, w, h, cw, ch, ox, oy));
}
