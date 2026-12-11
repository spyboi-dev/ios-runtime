//! Surface-repaint proof: a host surface that is
//! created, resized, rescaled, or exposed repaints from
//! the retained frame even when the guest draws nothing;
//! focus, touch, and key events never trigger a draw;
//! hide+show inside one event batch still draws
//! (reims-vgpu surface repaint semantics, oracle only,
//! our own code).
//!
//! Scenarios, all byte-identical to the full-copy path:
//! - unchanged frame with no surface event copies zero
//!   bytes (the damage-tiles skip survives);
//! - unchanged frame after Created / Shown / Exposed /
//!   Restored / Resized / ScaleChanged copies the full
//!   frame, then the flag clears and the next unchanged
//!   present is free again;
//! - focus / touch / key / hide events copy nothing and
//!   do not move the epoch;
//! - batches read their last show/hide outcome:
//!   hide+show repaints, show+hide does not, and a batch
//!   ending hidden never cancels a repaint already owed;
//! - a show-type event landing mid-diff (surface hook)
//!   forces the full repair, for unchanged and changed
//!   frames alike; a non-show event mid-diff does not;
//! - letterboxed canvases and resized surfaces repaint
//!   byte-identically at the new geometry.

use android_bridge::damage_present::{
    present_full_copy, surface_batch_forces_repaint, DamageRect, PresentCanvas, SurfaceEvent,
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
fn unchanged_frame_without_surface_event_copies_nothing() {
    let (w, h) = (130, 90);
    let mut canvas = PresentCanvas::default();
    let f = frame(w, h, [1, 2, 3, 255]);
    let out = canvas.present(&f, w, h, w, h, 0, 0, &[], false);
    assert_eq!(out, present_full_copy(&f, w, h, w, h, 0, 0));
    let before = canvas.stats();
    let epoch_before = canvas.epoch();
    assert!(!canvas.needs_full_upload());

    let out = canvas.present(&f, w, h, w, h, 0, 0, &[], false);
    assert_eq!(out, present_full_copy(&f, w, h, w, h, 0, 0));
    assert_eq!(canvas.stats().copied_bytes, before.copied_bytes);
    assert_eq!(canvas.stats().rects, before.rects);
    assert_eq!(canvas.stats().full_presents, before.full_presents);
    assert_eq!(canvas.stats().surface_repaints, 0);
    assert_eq!(canvas.epoch(), epoch_before);
}

#[test]
fn unchanged_frame_after_show_event_copies_full_frame() {
    use SurfaceEvent::*;
    let (w, h) = (96, 72);
    let mut canvas = PresentCanvas::default();
    let f = frame(w, h, [10, 20, 30, 255]);
    canvas.present(&f, w, h, w, h, 0, 0, &[], false);

    // Every show-type event forces a full re-upload of
    // the byte-identical frame, exactly once.
    for event in [Created, Shown, Exposed, Restored, Resized, ScaleChanged] {
        let epoch_before = canvas.epoch();
        canvas.note_surface_event(event);
        assert!(canvas.needs_full_upload(), "{event:?} owes a repaint");
        assert_eq!(canvas.epoch(), epoch_before + 1, "{event:?} bumps epoch");

        let before = canvas.stats();
        let out = canvas.present(&f, w, h, w, h, 0, 0, &[], false);
        assert_eq!(out, present_full_copy(&f, w, h, w, h, 0, 0), "{event:?}");
        assert_eq!(
            canvas.stats().copied_bytes - before.copied_bytes,
            full_bytes(w, h),
            "{event:?} copies the full frame"
        );
        assert_eq!(canvas.stats().full_presents, before.full_presents + 1);
        assert_eq!(canvas.stats().surface_repaints, before.surface_repaints + 1);
        assert!(!canvas.needs_full_upload(), "{event:?} flag clears");

        // Cleared flag: the next unchanged present is free.
        let before = canvas.stats();
        let out = canvas.present(&f, w, h, w, h, 0, 0, &[], false);
        assert_eq!(out, present_full_copy(&f, w, h, w, h, 0, 0));
        assert_eq!(canvas.stats().copied_bytes, before.copied_bytes);
    }
    assert_eq!(canvas.stats().surface_repaints, 6);
}

#[test]
fn non_show_events_copy_nothing() {
    use SurfaceEvent::*;
    let (w, h) = (64, 48);
    let mut canvas = PresentCanvas::default();
    let f = frame(w, h, [4, 5, 6, 255]);
    canvas.present(&f, w, h, w, h, 0, 0, &[], false);

    for event in [
        FocusGained,
        FocusLost,
        Touched,
        KeyPressed,
        Hidden,
        Destroyed,
    ] {
        let epoch_before = canvas.epoch();
        canvas.note_surface_event(event);
        assert!(!canvas.needs_full_upload(), "{event:?} owes no repaint");
        assert_eq!(canvas.epoch(), epoch_before, "{event:?} is a no-op");

        let before = canvas.stats();
        let out = canvas.present(&f, w, h, w, h, 0, 0, &[], false);
        assert_eq!(out, present_full_copy(&f, w, h, w, h, 0, 0), "{event:?}");
        assert_eq!(
            canvas.stats().copied_bytes,
            before.copied_bytes,
            "{event:?} copies nothing"
        );
        assert_eq!(canvas.stats().full_presents, before.full_presents);
        assert_eq!(canvas.stats().surface_repaints, 0);
    }
}

#[test]
fn batch_reads_last_show_hide_outcome() {
    use SurfaceEvent::*;
    let (w, h) = (64, 48);
    let mut canvas = PresentCanvas::default();
    let f = frame(w, h, [8, 9, 10, 255]);
    canvas.present(&f, w, h, w, h, 0, 0, &[], false);

    // Batches whose last show/hide outcome is shown
    // repaint in full, including hide+show in one batch.
    for batch in [
        vec![Hidden, Shown],
        vec![Hidden, Exposed],
        vec![Destroyed, Created],
        vec![Touched, Hidden, Restored, KeyPressed],
        vec![Shown, Hidden, Shown],
        vec![Hidden, Resized],
    ] {
        assert!(surface_batch_forces_repaint(&batch), "{batch:?}");
        canvas.note_surface_event_batch(&batch);
        assert!(canvas.needs_full_upload(), "{batch:?}");
        let before = canvas.stats();
        let out = canvas.present(&f, w, h, w, h, 0, 0, &[], false);
        assert_eq!(out, present_full_copy(&f, w, h, w, h, 0, 0), "{batch:?}");
        assert_eq!(
            canvas.stats().copied_bytes - before.copied_bytes,
            full_bytes(w, h),
            "{batch:?} copies the full frame"
        );
        assert!(!canvas.needs_full_upload());
    }

    // Batches ending hidden, and batches with no show/hide
    // outcome, add no repaint.
    for batch in [
        vec![Shown, Hidden],
        vec![Resized, Destroyed],
        vec![Hidden],
        vec![FocusGained, Touched, KeyPressed],
        vec![],
    ] {
        assert!(!surface_batch_forces_repaint(&batch), "{batch:?}");
        let epoch_before = canvas.epoch();
        canvas.note_surface_event_batch(&batch);
        assert!(!canvas.needs_full_upload(), "{batch:?}");
        assert_eq!(canvas.epoch(), epoch_before, "{batch:?} is a no-op");
        let before = canvas.stats();
        let out = canvas.present(&f, w, h, w, h, 0, 0, &[], false);
        assert_eq!(out, present_full_copy(&f, w, h, w, h, 0, 0), "{batch:?}");
        assert_eq!(canvas.stats().copied_bytes, before.copied_bytes);
    }

    // A batch ending hidden never cancels a repaint an
    // earlier show already owes.
    canvas.note_surface_event(Exposed);
    assert!(canvas.needs_full_upload());
    canvas.note_surface_event_batch(&[Shown, Hidden]);
    assert!(canvas.needs_full_upload(), "owed repaint survives");
    let before = canvas.stats();
    let out = canvas.present(&f, w, h, w, h, 0, 0, &[], false);
    assert_eq!(out, present_full_copy(&f, w, h, w, h, 0, 0));
    assert_eq!(
        canvas.stats().copied_bytes - before.copied_bytes,
        full_bytes(w, h)
    );
}

#[test]
fn surface_event_mid_diff_forces_full_repair() {
    use SurfaceEvent::*;
    let (w, h) = (96, 72);
    let mut canvas = PresentCanvas::default();
    let f1 = frame(w, h, [10, 20, 30, 255]);
    canvas.present(&f1, w, h, w, h, 0, 0, &[], false);

    // Unchanged frame, Exposed lands while hashing: the
    // diff is discarded and the present repairs in full.
    let before = canvas.stats();
    let out = canvas.present_with_surface_hook(&f1, w, h, w, h, 0, 0, &[], false, &|sink| {
        sink.note_surface_event(Exposed)
    });
    assert_eq!(out, present_full_copy(&f1, w, h, w, h, 0, 0));
    assert_eq!(
        canvas.stats().copied_bytes - before.copied_bytes,
        full_bytes(w, h)
    );
    assert_eq!(canvas.stats().full_presents, before.full_presents + 1);
    assert_eq!(canvas.stats().surface_repaints, before.surface_repaints + 1);
    assert!(!canvas.needs_full_upload(), "repair satisfies the repaint");

    // The flag did not stick: next unchanged present free.
    let before = canvas.stats();
    canvas.present(&f1, w, h, w, h, 0, 0, &[], false);
    assert_eq!(canvas.stats().copied_bytes, before.copied_bytes);

    // Changed frame (4x4), Resized lands mid-diff: full
    // repair, not the partial 4x4 copy.
    let mut f2 = f1.clone();
    paint(
        &mut f2,
        w,
        DamageRect {
            x: 5,
            y: 5,
            w: 4,
            h: 4,
        },
        [200, 0, 0, 255],
    );
    let before = canvas.stats();
    let out = canvas.present_with_surface_hook(&f2, w, h, w, h, 0, 0, &[], false, &|sink| {
        sink.note_surface_event(Resized)
    });
    assert_eq!(out, present_full_copy(&f2, w, h, w, h, 0, 0));
    assert_eq!(
        canvas.stats().copied_bytes - before.copied_bytes,
        full_bytes(w, h)
    );
    assert_eq!(canvas.stats().surface_repaints, before.surface_repaints + 1);

    // Non-show events mid-diff leave the diff alone: an
    // unchanged frame still copies nothing, and a small
    // change still copies only its rect.
    let before = canvas.stats();
    let out = canvas.present_with_surface_hook(&f2, w, h, w, h, 0, 0, &[], false, &|sink| {
        sink.note_surface_event_batch(&[FocusGained, Touched, KeyPressed])
    });
    assert_eq!(out, present_full_copy(&f2, w, h, w, h, 0, 0));
    assert_eq!(canvas.stats().copied_bytes, before.copied_bytes);
    assert_eq!(canvas.stats().surface_repaints, before.surface_repaints);

    let mut f3 = f2.clone();
    paint(
        &mut f3,
        w,
        DamageRect {
            x: 20,
            y: 20,
            w: 4,
            h: 4,
        },
        [0, 200, 0, 255],
    );
    let before = canvas.stats();
    let out = canvas.present_with_surface_hook(&f3, w, h, w, h, 0, 0, &[], false, &|sink| {
        sink.note_surface_event(Hidden)
    });
    assert_eq!(out, present_full_copy(&f3, w, h, w, h, 0, 0));
    assert_eq!(
        canvas.stats().copied_bytes - before.copied_bytes,
        4 * 4 * 4 * 2,
        "partial copy survives a mid-diff hide"
    );
    assert_eq!(canvas.stats().full_presents, before.full_presents);
}

#[test]
fn repaint_covers_changed_frame_and_letterbox() {
    use SurfaceEvent::*;
    // Letterboxed canvas: frame 40x30 at offset (5, 7)
    // in a 50x44 canvas.
    let (w, h) = (40, 30);
    let (cw, ch, ox, oy) = (50, 44, 5, 7);
    let mut canvas = PresentCanvas::default();
    let f1 = frame(w, h, [10, 20, 30, 255]);
    let out = canvas.present(&f1, w, h, cw, ch, ox, oy, &[], false);
    assert_eq!(out, present_full_copy(&f1, w, h, cw, ch, ox, oy));

    // A small change plus a surface event: the repaint
    // copies the full frame, not just the changed rect,
    // and the letterbox stays byte-identical.
    let mut f2 = f1.clone();
    paint(
        &mut f2,
        w,
        DamageRect {
            x: 3,
            y: 4,
            w: 6,
            h: 5,
        },
        [200, 0, 0, 255],
    );
    canvas.note_surface_event(ScaleChanged);
    let before = canvas.stats();
    let out = canvas.present(&f2, w, h, cw, ch, ox, oy, &[], false);
    assert_eq!(out, present_full_copy(&f2, w, h, cw, ch, ox, oy));
    assert_eq!(
        canvas.stats().copied_bytes - before.copied_bytes,
        full_bytes(w, h)
    );
    assert_eq!(canvas.stats().surface_repaints, 1);

    // Without the event the same shape of change is
    // partial again.
    let mut f3 = f2.clone();
    paint(
        &mut f3,
        w,
        DamageRect {
            x: 20,
            y: 10,
            w: 6,
            h: 5,
        },
        [0, 200, 0, 255],
    );
    let before = canvas.stats();
    let out = canvas.present(&f3, w, h, cw, ch, ox, oy, &[], false);
    assert_eq!(out, present_full_copy(&f3, w, h, cw, ch, ox, oy));
    assert_eq!(
        canvas.stats().copied_bytes - before.copied_bytes,
        6 * 5 * 4 * 2
    );
    assert_eq!(canvas.stats().surface_repaints, 1);
}

#[test]
fn surface_event_before_first_present_and_resize_geometry() {
    use SurfaceEvent::*;
    let mut canvas = PresentCanvas::default();
    // Created arrives before any frame: the first present
    // is full anyway, and the owed flag clears with it.
    canvas.note_surface_event(Created);
    assert!(canvas.needs_full_upload());
    let f = frame(32, 24, [3, 4, 5, 255]);
    let out = canvas.present(&f, 32, 24, 32, 24, 0, 0, &[], false);
    assert_eq!(out, present_full_copy(&f, 32, 24, 32, 24, 0, 0));
    assert!(!canvas.needs_full_upload());
    let before = canvas.stats();
    canvas.present(&f, 32, 24, 32, 24, 0, 0, &[], false);
    assert_eq!(canvas.stats().copied_bytes, before.copied_bytes);

    // Resized to new geometry: full present at the new
    // size, byte-identical, flag cleared.
    canvas.note_surface_event(Resized);
    let g = frame(48, 36, [6, 7, 8, 255]);
    let before = canvas.stats();
    let out = canvas.present(&g, 48, 36, 48, 36, 0, 0, &[], false);
    assert_eq!(out, present_full_copy(&g, 48, 36, 48, 36, 0, 0));
    assert_eq!(
        canvas.stats().copied_bytes - before.copied_bytes,
        full_bytes(48, 36)
    );
    assert_eq!(canvas.stats().surface_repaints, before.surface_repaints + 1);
    assert!(!canvas.needs_full_upload());
}
