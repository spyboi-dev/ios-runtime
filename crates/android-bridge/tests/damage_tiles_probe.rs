//! Damage-tiles proof: tile-hash diff, per-buffer damage
//! accumulation, the 8-rect cap, and the epoch guard, all
//! at the public `damage_present` surface.
//!
//! Scenarios (OneiOS #227 semantics, our own code):
//! - two-buffer rotation: buffer B, written second, must
//!   receive frame 1's damage plus frame 2's, and blitting
//!   that set repairs B byte-identically;
//! - an epoch bump mid-diff forces a full-frame repair;
//! - a 9th sparse damage rect merges only the
//!   least-inflating pair, keeping 8 rects and the other
//!   rects exact (no bounding-box fold);
//! - an unchanged frame copies zero bytes;
//! - tiles clip at frame edges (non-multiple frame size).

use android_bridge::damage_present::{
    blit_damage, cap_rects, present_full_copy, tile_diff_rects, tile_grid, tile_hashes,
    tile_refined_diff_rects, BufferChain, DamageRect, DamageSet, PresentCanvas, TILE_SIZE,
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

#[test]
fn two_buffer_rotation_buffer_b_gets_both_frames_damage() {
    let (w, h) = (200, 100);
    let mut chain = BufferChain::new(2, w, h);

    // Frame 0 into buffer 0; buffer 1 still owes a full copy.
    let f0 = frame(w, h, [10, 10, 10, 255]);
    let (b0, d0) = chain.acquire_next();
    assert_eq!(b0, 0);
    let mut buf0 = vec![0u8; f0.len()];
    assert_eq!(blit_damage(&mut buf0, &f0, w, h, &d0), (w * h * 4) as u64);
    assert_eq!(buf0, f0);

    // Frame 1 changes region A and lands in buffer 1.
    let region_a = DamageRect {
        x: 10,
        y: 10,
        w: 20,
        h: 10,
    };
    let mut f1 = f0.clone();
    paint(&mut f1, w, region_a, [200, 0, 0, 255]);
    chain.note_frame_damage(&tile_refined_diff_rects(&f1, &f0, w, h));
    let (b1, d1) = chain.acquire_next();
    assert_eq!(b1, 1);
    let mut buf1 = vec![0u8; f0.len()];
    blit_damage(&mut buf1, &f1, w, h, &d1);
    assert_eq!(buf1, f1);

    // Frame 2 changes region B only. Buffer 0 was not
    // written for frame 1, so its pending set must hold
    // frame 1's A plus frame 2's B; buffer 1 holds B only.
    let region_b = DamageRect {
        x: 150,
        y: 60,
        w: 20,
        h: 10,
    };
    let mut f2 = f1.clone();
    paint(&mut f2, w, region_b, [0, 200, 0, 255]);
    chain.note_frame_damage(&tile_refined_diff_rects(&f2, &f1, w, h));
    assert_eq!(chain.pending(0), &[region_a, region_b]);
    assert_eq!(chain.pending(1), &[region_b]);

    // Writing buffer 0 with its accumulated set repairs it
    // to frame 2 byte-identically, copying less than full.
    let (b0_again, d2) = chain.acquire_next();
    assert_eq!(b0_again, 0);
    let copied = blit_damage(&mut buf0, &f2, w, h, &d2);
    assert_eq!(buf0, f2);
    assert!(copied < (w * h * 4) as u64, "copied {copied}");
    assert!(
        chain.pending(0).is_empty(),
        "written buffer clears only its own set"
    );
    assert_eq!(chain.pending(1), &[region_b], "buffer 1 keeps accumulating");
}

#[test]
fn epoch_bump_mid_diff_forces_full_copy() {
    let (w, h) = (64, 64);
    let mut canvas = PresentCanvas::default();
    let f1 = frame(w, h, [10, 20, 30, 255]);
    canvas.present(&f1, w, h, w, h, 0, 0, &[], false);

    // A 4x4 change, but the epoch moves while hashing: the
    // present repairs in full instead of trusting the diff.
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
    let copied_before = canvas.stats().copied_bytes;
    let out = canvas.present_with_hook(&f2, w, h, w, h, 0, 0, &[], false, &|epoch| epoch.bump());
    assert_eq!(out, present_full_copy(&f2, w, h, w, h, 0, 0));
    assert_eq!(canvas.stats().full_presents, 2);
    assert_eq!(
        canvas.stats().copied_bytes - copied_before,
        (w * h * 4 * 2) as u64
    );

    // The same change without the bump stays partial.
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
    let copied_before = canvas.stats().copied_bytes;
    let out = canvas.present(&f3, w, h, w, h, 0, 0, &[], false);
    assert_eq!(out, present_full_copy(&f3, w, h, w, h, 0, 0));
    assert_eq!(canvas.stats().full_presents, 2);
    assert_eq!(canvas.stats().copied_bytes - copied_before, 4 * 4 * 4 * 2);
}

#[test]
fn ninth_sparse_rect_keeps_eight_rects() {
    let mut set = DamageSet::new();
    for i in 0..8 {
        set.add(DamageRect {
            x: i * 100,
            y: 0,
            w: 10,
            h: 10,
        });
    }
    assert_eq!(set.len(), 8, "eight rects stay eight");
    let ninth = DamageRect {
        x: 50,
        y: 500,
        w: 10,
        h: 10,
    };
    set.add(ninth);
    // Only the least-inflating pair merges; the incoming
    // rect and the untouched sparse rects keep exact
    // bounds, and added area is the one pair's gap.
    assert_eq!(set.len(), 8, "cap stays 8: {:?}", set.rects());
    assert!(set.rects().contains(&ninth));
    for i in 2..8 {
        assert!(set.rects().contains(&DamageRect {
            x: i * 100,
            y: 0,
            w: 10,
            h: 10
        }));
    }
    let total: u64 = set.rects().iter().map(|r| r.area()).sum();
    assert_eq!(total, 9 * 100 + 900);
    assert!(total < 710 * 510 / 100, "not a bounding-box fold");

    // A present with nine sparse changed spots blits 8
    // rects, copies far less than a full frame, and stays
    // byte-identical to the full copy.
    let (w, h) = (1000, 100);
    let mut canvas = PresentCanvas::default();
    let f1 = frame(w, h, [0, 0, 0, 255]);
    canvas.present(&f1, w, h, w, h, 0, 0, &[], false);
    let mut f2 = f1.clone();
    for i in 0..9 {
        paint(
            &mut f2,
            w,
            DamageRect {
                x: i * 110 + 5,
                y: 10,
                w: 4,
                h: 4,
            },
            [255, 0, 0, 255],
        );
    }
    let rects_before = canvas.stats().rects;
    let copied_before = canvas.stats().copied_bytes;
    let out = canvas.present(&f2, w, h, w, h, 0, 0, &[], false);
    assert_eq!(out, present_full_copy(&f2, w, h, w, h, 0, 0));
    assert_eq!(canvas.stats().rects - rects_before, 8);
    assert_eq!(canvas.stats().full_presents, 1);
    let copied = canvas.stats().copied_bytes - copied_before;
    assert_eq!(copied, (114 * 4 + 7 * 16) * 4 * 2);
    assert!(copied < (w * h * 4 * 2) as u64 / 10, "no full-screen blit");

    // cap_rects caps a raw nine-rect list the same way.
    let nine: Vec<DamageRect> = (0..9)
        .map(|i| DamageRect {
            x: i * 100,
            y: 0,
            w: 10,
            h: 10,
        })
        .collect();
    let capped = cap_rects(nine);
    assert_eq!(capped.len(), 8);
    assert_eq!(capped.iter().map(|r| r.area()).sum::<u64>(), 9 * 100 + 900);
    assert!(capped.contains(&DamageRect {
        x: 800,
        y: 0,
        w: 10,
        h: 10
    }));
}

#[test]
fn corner_touch_and_l_shape_stay_two_rects() {
    // Exact joins only: a corner touch or L-shape would
    // copy clean pixels if merged, so both stay.
    let mut set = DamageSet::new();
    set.add(DamageRect { x: 0, y: 0, w: 10, h: 10 });
    set.add(DamageRect { x: 10, y: 10, w: 5, h: 5 });
    assert_eq!(set.len(), 2, "{:?}", set.rects());
    let mut set = DamageSet::new();
    set.add(DamageRect { x: 0, y: 0, w: 10, h: 10 });
    set.add(DamageRect { x: 10, y: 0, w: 5, h: 5 });
    assert_eq!(set.len(), 2, "{:?}", set.rects());
    // Same column, touching spans: exact join.
    let mut set = DamageSet::new();
    set.add(DamageRect { x: 10, y: 0, w: 8, h: 10 });
    set.add(DamageRect { x: 10, y: 10, w: 8, h: 6 });
    assert_eq!(
        set.rects(),
        &[DamageRect { x: 10, y: 0, w: 8, h: 16 }]
    );
}

#[test]
fn unchanged_frame_copies_zero_bytes() {
    let (w, h) = (130, 90);
    let mut canvas = PresentCanvas::default();
    let f = frame(w, h, [1, 2, 3, 255]);
    canvas.present(&f, w, h, w, h, 0, 0, &[], false);
    let before = canvas.stats();
    let out = canvas.present(&f, w, h, w, h, 0, 0, &[], false);
    assert_eq!(out, present_full_copy(&f, w, h, w, h, 0, 0));
    assert_eq!(
        canvas.stats().copied_bytes,
        before.copied_bytes,
        "zero bytes copied"
    );
    assert_eq!(canvas.stats().rects, before.rects, "zero rects blitted");
    assert_eq!(canvas.stats().full_presents, 1);
    // Tile level: identical hashes, no damage.
    assert_eq!(tile_hashes(&f, w, h), tile_hashes(&f, w, h));
    assert!(tile_diff_rects(&f, &f, w, h).is_empty());
    assert!(tile_refined_diff_rects(&f, &f, w, h).is_empty());
}

#[test]
fn tiles_clip_at_non_multiple_frame_edges() {
    // 100x70: tiles of 64, clipped to 36 wide / 6 tall at
    // the right and bottom edges.
    let (w, h) = (100, 70);
    assert_eq!(TILE_SIZE, 64);
    assert_eq!(tile_grid(w, h), (2, 2));
    let a = frame(w, h, [0, 0, 0, 255]);
    assert_eq!(tile_hashes(&a, w, h).len(), 4);

    // Last pixel of the frame: only the clipped
    // bottom-right tile changes.
    let mut b = a.clone();
    paint(
        &mut b,
        w,
        DamageRect {
            x: 99,
            y: 69,
            w: 1,
            h: 1,
        },
        [255, 0, 0, 255],
    );
    assert_eq!(
        tile_diff_rects(&b, &a, w, h),
        vec![DamageRect {
            x: 64,
            y: 64,
            w: 36,
            h: 6
        }]
    );
    assert_eq!(
        tile_refined_diff_rects(&b, &a, w, h),
        vec![DamageRect {
            x: 99,
            y: 69,
            w: 1,
            h: 1
        }]
    );

    // A change straddling the vertical tile boundary in
    // the clipped bottom row damages both bottom tiles,
    // coalesced into one clipped strip.
    let mut c = a.clone();
    paint(
        &mut c,
        w,
        DamageRect {
            x: 63,
            y: 69,
            w: 2,
            h: 1,
        },
        [0, 255, 0, 255],
    );
    assert_eq!(
        tile_diff_rects(&c, &a, w, h),
        vec![DamageRect {
            x: 0,
            y: 64,
            w: 100,
            h: 6
        }]
    );

    // Present level: byte-identical, partial copy.
    let mut canvas = PresentCanvas::default();
    canvas.present(&a, w, h, w, h, 0, 0, &[], false);
    let out = canvas.present(&b, w, h, w, h, 0, 0, &[], false);
    assert_eq!(out, present_full_copy(&b, w, h, w, h, 0, 0));
    assert_eq!(canvas.stats().full_presents, 1);
    assert!(canvas.stats().copied_bytes < canvas.stats().full_bytes);
}
