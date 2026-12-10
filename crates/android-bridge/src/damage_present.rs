//! Damage-aware present: retain the last presented frame and
//! copy only the regions that changed since.
//!
//! Damage comes from two sources, unioned per present:
//! guest layer mutations noted by the QuartzCore bridge
//! (layer frames in window points, converted by the caller),
//! and a frame diff against the retained frame. The diff is
//! the safety net: any change the mutation notes missed
//! still lands in the damage set, so the presented canvas
//! stays byte-identical to a full-frame copy.
//!
//! Completion-before-reuse: a present takes the pending
//! damage at its start and clears it only after the blit
//! finishes. Damage noted while a present runs stays
//! pending for the next one. Any uncertain state (size
//! change, missing retained frame) falls back to a
//! full-frame copy rather than reusing a stale region.

/// One damaged rectangle in frame pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DamageRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl DamageRect {
    pub fn full(w: u32, h: u32) -> Self {
        Self { x: 0, y: 0, w, h }
    }

    pub fn area(&self) -> u64 {
        self.w as u64 * self.h as u64
    }

    pub fn bytes(&self) -> u64 {
        self.area() * 4
    }

    fn right(&self) -> u32 {
        self.x + self.w
    }

    fn bottom(&self) -> u32 {
        self.y + self.h
    }

    /// True when the rects overlap or touch (touching rects
    /// merge for free: one blit covers both).
    fn touches(&self, other: &DamageRect) -> bool {
        self.x <= other.right()
            && other.x <= self.right()
            && self.y <= other.bottom()
            && other.y <= self.bottom()
    }

    fn union(&self, other: &DamageRect) -> DamageRect {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        DamageRect {
            x,
            y,
            w: self.right().max(other.right()) - x,
            h: self.bottom().max(other.bottom()) - y,
        }
    }

    fn clipped(&self, w: u32, h: u32) -> Option<DamageRect> {
        if self.x >= w || self.y >= h || self.w == 0 || self.h == 0 {
            return None;
        }
        Some(DamageRect {
            x: self.x,
            y: self.y,
            w: self.w.min(w - self.x),
            h: self.h.min(h - self.y),
        })
    }
}

/// Merge overlapping or touching rects until stable. The
/// result never covers less than the input union.
pub fn coalesce(mut rects: Vec<DamageRect>) -> Vec<DamageRect> {
    rects.retain(|r| r.w > 0 && r.h > 0);
    let mut merged = true;
    while merged {
        merged = false;
        let mut out: Vec<DamageRect> = Vec::with_capacity(rects.len());
        for rect in rects.drain(..) {
            if let Some(hit) = out.iter_mut().find(|r| r.touches(&rect)) {
                *hit = hit.union(&rect);
                merged = true;
            } else {
                out.push(rect);
            }
        }
        rects = out;
    }
    rects
}

/// Damage between two same-size RGBA frames: one rect per
/// run of changed rows, spanning the changed columns of
/// those rows. Rows are compared as whole slices first, so
/// unchanged rows cost one memcmp.
pub fn diff_rects(fresh: &[u8], retained: &[u8], w: u32, h: u32) -> Vec<DamageRect> {
    let row_bytes = (w * 4) as usize;
    if fresh.len() != retained.len() || fresh.len() != row_bytes * h as usize {
        return vec![DamageRect::full(w, h)];
    }
    let mut rects = Vec::new();
    let mut band: Option<DamageRect> = None;
    for y in 0..h as usize {
        let row = y * row_bytes;
        let f = &fresh[row..row + row_bytes];
        let r = &retained[row..row + row_bytes];
        if f == r {
            if let Some(done) = band.take() {
                rects.push(done);
            }
            continue;
        }
        // Changed columns in this row, pixel granularity.
        let mut min_x = w as usize;
        let mut max_x = 0usize;
        for x in 0..w as usize {
            if f[x * 4..x * 4 + 4] != r[x * 4..x * 4 + 4] {
                min_x = min_x.min(x);
                max_x = x;
            }
        }
        let row_rect = DamageRect {
            x: min_x as u32,
            y: y as u32,
            w: (max_x - min_x + 1) as u32,
            h: 1,
        };
        match &mut band {
            Some(b) if b.bottom() == y as u32 => {
                *b = b.union(&row_rect);
            }
            _ => {
                if let Some(done) = band.take() {
                    rects.push(done);
                }
                band = Some(row_rect);
            }
        }
    }
    if let Some(done) = band.take() {
        rects.push(done);
    }
    rects
}

/// Present statistics, cumulative over a canvas lifetime.
#[derive(Clone, Copy, Debug, Default)]
pub struct PresentStats {
    pub presents: u64,
    pub full_presents: u64,
    /// Bytes blitted from fresh frames into the retained
    /// frame + canvas (the present copy this slice cuts).
    pub copied_bytes: u64,
    /// Bytes a full-frame copy would have moved for the
    /// same presents (window frame + letterbox canvas).
    pub full_bytes: u64,
    /// Damage rects blitted, after coalescing.
    pub rects: u64,
}

/// A retained frame + letterboxed canvas pair. The window
/// frame is retained so the next present can diff against
/// it; the canvas is retained so undamaged regions are
/// never re-blitted.
#[derive(Default)]
pub struct PresentCanvas {
    frame: Vec<u8>,
    frame_w: u32,
    frame_h: u32,
    canvas: Vec<u8>,
    canvas_w: u32,
    canvas_h: u32,
    /// Present generation: bumped per completed present.
    /// Damage taken by a present is cleared only when that
    /// present completes (completion-before-reuse).
    generation: u64,
    stats: PresentStats,
}

impl PresentCanvas {
    pub fn stats(&self) -> PresentStats {
        self.stats
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Present one fresh window frame into the retained
    /// canvas at (offset_x, offset_y). `noted` carries
    /// guest-mutation damage in frame pixels; `noted_full`
    /// forces a full-frame copy. Returns the canvas bytes
    /// (a clone for hand-off; the retained canvas stays).
    pub fn present(
        &mut self,
        fresh: &[u8],
        frame_w: u32,
        frame_h: u32,
        canvas_w: u32,
        canvas_h: u32,
        offset_x: u32,
        offset_y: u32,
        noted: &[DamageRect],
        noted_full: bool,
    ) -> Vec<u8> {
        let frame_bytes = (frame_w * frame_h * 4) as usize;
        let full_copy_bytes = frame_bytes as u64 * 2;
        self.stats.presents += 1;
        self.stats.full_bytes += full_copy_bytes;

        let size_ok = self.frame_w == frame_w
            && self.frame_h == frame_h
            && self.canvas_w == canvas_w
            && self.canvas_h == canvas_h
            && self.frame.len() == frame_bytes
            && fresh.len() == frame_bytes;
        if !size_ok || noted_full {
            return self.present_full(
                fresh, frame_w, frame_h, canvas_w, canvas_h, offset_x, offset_y,
            );
        }

        // Damage = guest-noted rects union frame diff.
        let mut damage: Vec<DamageRect> = noted
            .iter()
            .filter_map(|r| r.clipped(frame_w, frame_h))
            .collect();
        damage.extend(diff_rects(fresh, &self.frame, frame_w, frame_h));
        let damage = coalesce(damage);

        // Blit only the damaged rects: fresh -> retained
        // frame, and fresh -> canvas at the letterbox
        // offset. The damage set is consumed only after
        // both blits complete.
        let row_bytes = (frame_w * 4) as usize;
        let canvas_row = (canvas_w * 4) as usize;
        let mut copied: u64 = 0;
        for rect in &damage {
            let rect_row = (rect.w * 4) as usize;
            for row in 0..rect.h as usize {
                let src = ((rect.y as usize + row) * row_bytes) + rect.x as usize * 4;
                self.frame[src..src + rect_row].copy_from_slice(&fresh[src..src + rect_row]);
                let dst = ((offset_y + rect.y) as usize + row) * canvas_row
                    + (offset_x + rect.x) as usize * 4;
                self.canvas[dst..dst + rect_row].copy_from_slice(&fresh[src..src + rect_row]);
            }
            copied += rect.bytes() * 2;
        }
        self.stats.copied_bytes += copied;
        self.stats.rects += damage.len() as u64;
        self.generation += 1;
        self.canvas.clone()
    }

    fn present_full(
        &mut self,
        fresh: &[u8],
        frame_w: u32,
        frame_h: u32,
        canvas_w: u32,
        canvas_h: u32,
        offset_x: u32,
        offset_y: u32,
    ) -> Vec<u8> {
        self.frame_w = frame_w;
        self.frame_h = frame_h;
        self.canvas_w = canvas_w;
        self.canvas_h = canvas_h;
        self.frame = fresh.to_vec();
        self.canvas = vec![0u8; (canvas_w * canvas_h * 4) as usize];
        for pixel in self.canvas.chunks_exact_mut(4) {
            pixel[3] = 255;
        }
        let row_bytes = (frame_w * 4) as usize;
        let canvas_row = (canvas_w * 4) as usize;
        for y in 0..frame_h as usize {
            let src = y * row_bytes;
            let dst = (offset_y as usize + y) * canvas_row + offset_x as usize * 4;
            self.canvas[dst..dst + row_bytes].copy_from_slice(&fresh[src..src + row_bytes]);
        }
        self.stats.full_presents += 1;
        self.stats.copied_bytes += (frame_w * frame_h * 4) as u64 * 2;
        self.stats.rects += 1;
        self.generation += 1;
        self.canvas.clone()
    }
}

/// The legacy full-copy present, kept for
/// IOS_RUNTIME_DAMAGE_PRESENT=0 and as the byte-identity
/// reference in tests.
pub fn present_full_copy(
    fresh: &[u8],
    frame_w: u32,
    frame_h: u32,
    canvas_w: u32,
    canvas_h: u32,
    offset_x: u32,
    offset_y: u32,
) -> Vec<u8> {
    let mut canvas = vec![0u8; (canvas_w * canvas_h * 4) as usize];
    for pixel in canvas.chunks_exact_mut(4) {
        pixel[3] = 255;
    }
    let row_bytes = (frame_w * 4) as usize;
    let canvas_row = (canvas_w * 4) as usize;
    for y in 0..frame_h as usize {
        let src = y * row_bytes;
        let dst = (offset_y as usize + y) * canvas_row + offset_x as usize * 4;
        canvas[dst..dst + row_bytes].copy_from_slice(&fresh[src..src + row_bytes]);
    }
    canvas
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn coalesce_merges_touching_rects() {
        let out = coalesce(vec![
            DamageRect {
                x: 0,
                y: 0,
                w: 10,
                h: 10,
            },
            DamageRect {
                x: 10,
                y: 0,
                w: 5,
                h: 10,
            },
            DamageRect {
                x: 100,
                y: 100,
                w: 4,
                h: 4,
            },
        ]);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].w, 15);
    }

    #[test]
    fn diff_finds_changed_band() {
        let a = frame(20, 20, [0, 0, 0, 255]);
        let mut b = a.clone();
        paint(
            &mut b,
            20,
            DamageRect {
                x: 5,
                y: 7,
                w: 4,
                h: 3,
            },
            [255, 0, 0, 255],
        );
        let rects = diff_rects(&b, &a, 20, 20);
        assert_eq!(
            rects,
            vec![DamageRect {
                x: 5,
                y: 7,
                w: 4,
                h: 3
            }]
        );
    }

    #[test]
    fn present_matches_full_copy_and_copies_less() {
        let (w, h) = (40, 30);
        let mut canvas = PresentCanvas::default();
        let f1 = frame(w, h, [10, 20, 30, 255]);
        let out1 = canvas.present(&f1, w, h, 40, 30, 0, 0, &[], false);
        assert_eq!(out1, present_full_copy(&f1, w, h, 40, 30, 0, 0));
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
        let out2 = canvas.present(&f2, w, h, 40, 30, 0, 0, &[], false);
        assert_eq!(out2, present_full_copy(&f2, w, h, 40, 30, 0, 0));
        let s = canvas.stats();
        assert_eq!(s.presents, 2);
        assert_eq!(s.full_presents, 1);
        assert!(s.copied_bytes < s.full_bytes, "{s:?}");
        // Second present copied exactly the 6x5 rect, twice
        // (retained frame + canvas).
        assert_eq!(s.copied_bytes, 40 * 30 * 4 * 2 + 6 * 5 * 4 * 2);
    }

    #[test]
    fn unchanged_frame_copies_nothing() {
        let mut canvas = PresentCanvas::default();
        let f = frame(16, 16, [1, 2, 3, 255]);
        canvas.present(&f, 16, 16, 16, 16, 0, 0, &[], false);
        let before = canvas.stats().copied_bytes;
        let out = canvas.present(&f, 16, 16, 16, 16, 0, 0, &[], false);
        assert_eq!(out, present_full_copy(&f, 16, 16, 16, 16, 0, 0));
        assert_eq!(canvas.stats().copied_bytes, before);
    }

    #[test]
    fn noted_damage_and_size_change_fall_back() {
        let mut canvas = PresentCanvas::default();
        let f = frame(16, 16, [9, 9, 9, 255]);
        canvas.present(&f, 16, 16, 16, 16, 0, 0, &[], false);
        // Noted rect with no pixel change still blits it.
        canvas.present(
            &f,
            16,
            16,
            16,
            16,
            0,
            0,
            &[DamageRect {
                x: 0,
                y: 0,
                w: 2,
                h: 2,
            }],
            false,
        );
        assert_eq!(canvas.stats().rects, 2);
        // Size change forces full present.
        let g = frame(8, 8, [5, 5, 5, 255]);
        let out = canvas.present(&g, 8, 8, 8, 8, 0, 0, &[], false);
        assert_eq!(out, present_full_copy(&g, 8, 8, 8, 8, 0, 0));
        assert_eq!(canvas.stats().full_presents, 2);
    }
}
