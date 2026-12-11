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
//! The diff runs on tile hashes first: the frame is hashed
//! in fixed 64x64 tiles (clipped at the edges) into u64
//! hashes, and only tiles whose hash moved are scanned
//! pixel by pixel for the exact changed bounds. An
//! unchanged frame hashes identically and copies zero
//! bytes. Tile hashing is a filter, never the damage
//! itself: refined rects are pixel-exact, so copied bytes
//! match the row-diff path this replaces as the primary
//! diff (`diff_rects` remains as the unfiltered form).
//!
//! Damage sets cap at 8 rects. Rects merge when they
//! overlap or touch (a diagonal corner counts); a 9th rect
//! folds the whole set into its single bounding box,
//! because the blit pays a fan-out per rect and a frame
//! changed in more places is cheaper as one box. Folding
//! only ever widens coverage, so byte-identity holds.
//!
//! Rotating buffers accumulate damage per buffer
//! (`BufferChain`): frame damage is added to every
//! buffer's set, and the buffer being written copies its
//! accumulated set — including damage from frames it
//! missed while other buffers were on screen — then
//! clears only its own set.
//!
//! A damage epoch guards the diff. The epoch bumps on any
//! noted damage, size change, or fallback event; a present
//! records it before hashing and rechecks after. If it
//! moved mid-diff, the diff result is discarded and the
//! present repairs with a full-frame copy instead of
//! trusting a comparison that may have raced a fallback.
//!
//! Completion-before-reuse: a present takes the pending
//! damage at its start and clears it only after the blit
//! finishes. Damage noted while a present runs stays
//! pending for the next one. Any uncertain state (size
//! change, missing retained frame) falls back to a
//! full-frame copy rather than reusing a stale region.
//!
//! Surface lifecycle is a present input. The zero-copy
//! skip for an unchanged frame is correct only while the
//! host surface holding the previous upload still exists;
//! Android destroys and recreates surfaces on rotation,
//! resize, background/foreground cycles, and multi-window
//! changes. A show-type surface event (created, shown,
//! exposed, restored, resized, scale changed) therefore
//! forces the next present to re-upload the full retained
//! frame regardless of the tile diff, and bumps the damage
//! epoch so a diff already hashing repairs in full.
//! Focus, touch, and key events never force a repaint.
//! Event batches read only their last show/hide outcome:
//! a surface hidden and shown again inside one batch
//! repaints, because it lost its pixels the same way
//! (reims-vgpu surface repaint semantics, oracle only:
//! `docs/reference/reims-vgpu.md`).
//!
//! Displayed-surface lifetime is keyed to the displayed
//! surface's backing block. A present of a known in-place
//! surface records its backing block identity under the
//! present's sequence number. A backing-block release
//! (the host freeing a guest memory block, possibly
//! stalled and arriving late) then clears the displayed
//! surface only when it releases the displayed surface's
//! own block, or when the displayed mapping is unknown;
//! releasing an unrelated block leaves the displayed
//! frame in place, because an idle guest may send no
//! replacement frame and the host window may not have
//! copied the surface yet. Explicit teardown always
//! clears. If the host refuses the latest replacement
//! present, the displayed mapping becomes unknown, so a
//! stalled release can clear it; a late refusal naming
//! an older sequence leaves the newer mapping intact
//! (iDroid displayed-surface lifetime semantics, oracle
//! only: `docs/reference/idroid.md`).

use std::cell::Cell;

/// Edge length of one hash tile, in frame pixels. Tiles
/// clip at the right and bottom frame edges.
pub const TILE_SIZE: u32 = 64;

/// Most rects a damage set keeps before folding into its
/// bounding box.
pub const MAX_DAMAGE_RECTS: usize = 8;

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
    /// merge for free: one blit covers both). A diagonal
    /// corner touch counts.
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

/// The single bounding box of a rect set, or `None` when
/// the set is empty.
pub fn bounding_box(rects: &[DamageRect]) -> Option<DamageRect> {
    rects.iter().copied().reduce(|a, b| a.union(&b))
}

/// Coalesce, then fold to one bounding box when more than
/// `MAX_DAMAGE_RECTS` rects remain.
pub fn cap_rects(rects: Vec<DamageRect>) -> Vec<DamageRect> {
    let rects = coalesce(rects);
    if rects.len() > MAX_DAMAGE_RECTS {
        bounding_box(&rects).into_iter().collect()
    } else {
        rects
    }
}

/// A set of damage rects with the merge and cap rules
/// applied on every addition: rects coalesce when they
/// overlap or touch, and a set that would keep a 9th rect
/// folds into its bounding box.
#[derive(Clone, Debug, Default)]
pub struct DamageSet {
    rects: Vec<DamageRect>,
}

impl DamageSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn rects(&self) -> &[DamageRect] {
        &self.rects
    }

    pub fn is_empty(&self) -> bool {
        self.rects.is_empty()
    }

    pub fn len(&self) -> usize {
        self.rects.len()
    }

    /// Add one rect (zero-area rects are dropped).
    pub fn add(&mut self, rect: DamageRect) {
        if rect.w == 0 || rect.h == 0 {
            return;
        }
        self.rects.push(rect);
        self.rects = cap_rects(std::mem::take(&mut self.rects));
    }

    /// Add one rect clipped to the frame; rects fully
    /// outside the frame are dropped.
    pub fn add_clipped(&mut self, rect: DamageRect, w: u32, h: u32) {
        if let Some(rect) = rect.clipped(w, h) {
            self.add(rect);
        }
    }

    pub fn add_all(&mut self, rects: &[DamageRect]) {
        for rect in rects {
            self.add(*rect);
        }
    }

    /// Take the accumulated rects, leaving the set empty.
    pub fn take(&mut self) -> Vec<DamageRect> {
        std::mem::take(&mut self.rects)
    }

    pub fn clear(&mut self) {
        self.rects.clear();
    }
}

/// Damage between two same-size RGBA frames: one rect per
/// run of changed rows, spanning the changed columns of
/// those rows. Rows are compared as whole slices first, so
/// unchanged rows cost one memcmp. This is the unfiltered
/// diff; presents run `tile_refined_diff_rects`, which
/// produces the same rects after a tile-hash filter.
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

/// Tile grid dimensions for a frame: (tiles across, tiles
/// down), each tile `TILE_SIZE` square except clipped edge
/// tiles.
pub fn tile_grid(w: u32, h: u32) -> (u32, u32) {
    (w.div_ceil(TILE_SIZE), h.div_ceil(TILE_SIZE))
}

fn tile_rect(tx: u32, ty: u32, w: u32, h: u32) -> DamageRect {
    let x = tx * TILE_SIZE;
    let y = ty * TILE_SIZE;
    DamageRect {
        x,
        y,
        w: TILE_SIZE.min(w - x),
        h: TILE_SIZE.min(h - y),
    }
}

/// Hash one tile of an RGBA frame. FNV-1a over 8-byte
/// chunks with a splitmix64 avalanche; the tile's clipped
/// dimensions seed the hash so edge tiles of different
/// shapes cannot alias. Deterministic across runs.
fn hash_tile(frame: &[u8], w: u32, rect: DamageRect) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash =
        FNV_OFFSET ^ ((rect.w as u64) << 32 | rect.h as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let row_bytes = (w * 4) as usize;
    let tile_row = (rect.w * 4) as usize;
    for row in 0..rect.h as usize {
        let start = (rect.y as usize + row) * row_bytes + rect.x as usize * 4;
        let bytes = &frame[start..start + tile_row];
        let mut chunks = bytes.chunks_exact(8);
        for chunk in &mut chunks {
            hash ^= u64::from_le_bytes(chunk.try_into().expect("8-byte chunk"));
            hash = hash.wrapping_mul(FNV_PRIME);
            hash ^= hash >> 29;
        }
        for byte in chunks.remainder() {
            hash ^= *byte as u64;
            hash = hash.wrapping_mul(FNV_PRIME);
        }
    }
    // splitmix64 finalizer.
    hash ^= hash >> 30;
    hash = hash.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    hash ^= hash >> 27;
    hash = hash.wrapping_mul(0x94d0_49bb_1331_11eb);
    hash ^ (hash >> 31)
}

/// Hash every tile of a frame, row-major over the tile
/// grid. Returns an empty vec when the frame length does
/// not match `w * h * 4`; callers treat that as full
/// damage.
pub fn tile_hashes(frame: &[u8], w: u32, h: u32) -> Vec<u64> {
    if frame.len() != (w * h * 4) as usize {
        return Vec::new();
    }
    let (tiles_x, tiles_y) = tile_grid(w, h);
    let mut hashes = Vec::with_capacity((tiles_x * tiles_y) as usize);
    for ty in 0..tiles_y {
        for tx in 0..tiles_x {
            hashes.push(hash_tile(frame, w, tile_rect(tx, ty, w, h)));
        }
    }
    hashes
}

/// Which tiles changed between two hash sets of the same
/// grid. A length mismatch marks every tile changed.
fn changed_tiles(fresh: &[u64], retained: &[u64]) -> Vec<bool> {
    if fresh.len() != retained.len() {
        return vec![true; fresh.len().max(retained.len())];
    }
    fresh
        .iter()
        .zip(retained.iter())
        .map(|(f, r)| f != r)
        .collect()
}

/// Tile-aligned damage: one rect per changed tile,
/// coalesced. Coarser than the refined diff (a changed
/// tile copies whole), exact in coverage: every changed
/// pixel lies inside a changed tile.
pub fn tile_diff_rects(fresh: &[u8], retained: &[u8], w: u32, h: u32) -> Vec<DamageRect> {
    if fresh.len() != (w * h * 4) as usize || retained.len() != fresh.len() {
        return vec![DamageRect::full(w, h)];
    }
    let changed = changed_tiles(&tile_hashes(fresh, w, h), &tile_hashes(retained, w, h));
    let (tiles_x, tiles_y) = tile_grid(w, h);
    let mut rects = Vec::new();
    for ty in 0..tiles_y {
        for tx in 0..tiles_x {
            if changed[(ty * tiles_x + tx) as usize] {
                rects.push(tile_rect(tx, ty, w, h));
            }
        }
    }
    coalesce(rects)
}

/// Pixel-exact damage with a tile-hash filter: tiles whose
/// hash is unchanged are skipped without a pixel scan, and
/// changed tiles are scanned for the exact changed bounds,
/// banded per run of changed rows exactly as `diff_rects`
/// bands them. The result equals `diff_rects` whenever
/// equal hashes mean equal tiles.
pub fn tile_refined_diff_rects(fresh: &[u8], retained: &[u8], w: u32, h: u32) -> Vec<DamageRect> {
    if fresh.len() != (w * h * 4) as usize || retained.len() != fresh.len() {
        return vec![DamageRect::full(w, h)];
    }
    let changed = changed_tiles(&tile_hashes(fresh, w, h), &tile_hashes(retained, w, h));
    refined_rects(fresh, retained, w, h, &changed)
}

/// Banded pixel scan restricted to changed tiles.
fn refined_rects(
    fresh: &[u8],
    retained: &[u8],
    w: u32,
    h: u32,
    changed: &[bool],
) -> Vec<DamageRect> {
    let (tiles_x, _) = tile_grid(w, h);
    let row_bytes = (w * 4) as usize;
    let mut rects = Vec::new();
    let mut band: Option<DamageRect> = None;
    for y in 0..h as usize {
        let ty = y as u32 / TILE_SIZE;
        let row = y * row_bytes;
        let f = &fresh[row..row + row_bytes];
        let r = &retained[row..row + row_bytes];
        let mut min_x = w as usize;
        let mut max_x = 0usize;
        let mut row_changed = false;
        for tx in 0..tiles_x {
            if !changed
                .get((ty * tiles_x + tx) as usize)
                .copied()
                .unwrap_or(true)
            {
                continue;
            }
            let x0 = (tx * TILE_SIZE) as usize;
            let x1 = ((tx + 1) * TILE_SIZE).min(w) as usize;
            for x in x0..x1 {
                if f[x * 4..x * 4 + 4] != r[x * 4..x * 4 + 4] {
                    min_x = min_x.min(x);
                    max_x = x;
                    row_changed = true;
                }
            }
        }
        if !row_changed {
            if let Some(done) = band.take() {
                rects.push(done);
            }
            continue;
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

/// Monotonic damage epoch. Bumped on any noted damage,
/// size change, or fallback event. A diff records the
/// epoch before hashing and rechecks after; a move means
/// the comparison raced an event and its result must not
/// be trusted to skip work.
#[derive(Debug, Default)]
pub struct DamageEpoch {
    value: Cell<u64>,
}

impl DamageEpoch {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self) -> u64 {
        self.value.get()
    }

    pub fn bump(&self) {
        self.value.set(self.value.get().wrapping_add(1));
    }
}

/// Copy the damaged rects of `src` into `dst`, two
/// same-size RGBA frames. Rects clip to the frame.
/// Returns the bytes copied.
pub fn blit_damage(dst: &mut [u8], src: &[u8], w: u32, h: u32, rects: &[DamageRect]) -> u64 {
    let row_bytes = (w * 4) as usize;
    let mut copied: u64 = 0;
    for rect in rects.iter().filter_map(|r| r.clipped(w, h)) {
        let rect_row = (rect.w * 4) as usize;
        for row in 0..rect.h as usize {
            let at = ((rect.y as usize + row) * row_bytes) + rect.x as usize * 4;
            dst[at..at + rect_row].copy_from_slice(&src[at..at + rect_row]);
        }
        copied += rect.bytes();
    }
    copied
}

/// A rotating chain of present buffers, each with its own
/// pending damage set. Frame damage is noted into every
/// buffer's set; acquiring a buffer hands back its
/// accumulated set (damage from every frame since that
/// buffer was last written, including frames other buffers
/// displayed) and clears only that buffer's set.
#[derive(Debug)]
pub struct BufferChain {
    sets: Vec<DamageSet>,
    frame_w: u32,
    frame_h: u32,
    next: usize,
    epoch: DamageEpoch,
}

impl BufferChain {
    /// A chain of `buffers` buffers (at least 1) for
    /// `w`x`h` frames. Every buffer starts with full-frame
    /// damage: nothing is on screen yet.
    pub fn new(buffers: usize, w: u32, h: u32) -> Self {
        let mut chain = Self {
            sets: vec![DamageSet::new(); buffers.max(1)],
            frame_w: w,
            frame_h: h,
            next: 0,
            epoch: DamageEpoch::new(),
        };
        chain.note_full_damage();
        chain
    }

    pub fn buffers(&self) -> usize {
        self.sets.len()
    }

    pub fn epoch(&self) -> u64 {
        self.epoch.get()
    }

    /// Note one frame's damage into every buffer's pending
    /// set. Bumps the epoch.
    pub fn note_frame_damage(&mut self, rects: &[DamageRect]) {
        self.epoch.bump();
        for set in &mut self.sets {
            for rect in rects {
                set.add_clipped(*rect, self.frame_w, self.frame_h);
            }
        }
    }

    /// Note full-frame damage into every buffer (size
    /// change, fallback, first frame).
    pub fn note_full_damage(&mut self) {
        self.note_frame_damage(&[DamageRect::full(self.frame_w, self.frame_h)]);
    }

    /// Change the frame size: every buffer's pending set
    /// becomes full-frame damage at the new size.
    pub fn resize(&mut self, w: u32, h: u32) {
        self.frame_w = w;
        self.frame_h = h;
        for set in &mut self.sets {
            set.clear();
        }
        self.note_full_damage();
    }

    /// Damage still pending for one buffer.
    pub fn pending(&self, buffer: usize) -> &[DamageRect] {
        self.sets[buffer].rects()
    }

    /// Acquire the next buffer in rotation with the damage
    /// it must copy. The acquired buffer's set clears; the
    /// others keep accumulating.
    pub fn acquire_next(&mut self) -> (usize, Vec<DamageRect>) {
        let buffer = self.next;
        self.next = (self.next + 1) % self.sets.len();
        let damage = self.sets[buffer].take();
        (buffer, damage)
    }
}

/// One host surface lifecycle event, as reported by the
/// Android surface callbacks (`surfaceCreated`,
/// `surfaceChanged`, `surfaceDestroyed`, visibility and
/// focus changes). Show-type events mean the pixels on
/// screen are gone or wrong even though the guest drew
/// nothing new; hide-type events mean there is nothing to
/// paint onto; the rest never trigger a draw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceEvent {
    /// A new surface exists (Android `surfaceCreated`).
    Created,
    /// The surface became visible.
    Shown,
    /// The surface was uncovered (exposed region needs
    /// repainting even with no preceding hide).
    Exposed,
    /// The surface was restored after being hidden or
    /// minimized.
    Restored,
    /// The surface changed size (Android
    /// `surfaceChanged` with new dimensions).
    Resized,
    /// The surface moved to a display of another scale
    /// or density.
    ScaleChanged,
    /// The surface was hidden.
    Hidden,
    /// The surface was destroyed (Android
    /// `surfaceDestroyed`).
    Destroyed,
    /// The window gained input focus.
    FocusGained,
    /// The window lost input focus.
    FocusLost,
    /// A touch or pointer event reached the surface.
    Touched,
    /// A key event reached the surface.
    KeyPressed,
}

impl SurfaceEvent {
    /// Show-type: the surface needs its pixels repainted
    /// from the retained frame on the next present.
    pub fn is_show(self) -> bool {
        matches!(
            self,
            SurfaceEvent::Created
                | SurfaceEvent::Shown
                | SurfaceEvent::Exposed
                | SurfaceEvent::Restored
                | SurfaceEvent::Resized
                | SurfaceEvent::ScaleChanged
        )
    }

    /// Hide-type: the surface is gone or not visible, so
    /// no repaint is owed for this event itself.
    pub fn is_hide(self) -> bool {
        matches!(self, SurfaceEvent::Hidden | SurfaceEvent::Destroyed)
    }

    /// True when this event, noted on its own, forces a
    /// full re-upload on the next present. Only show-type
    /// events do; hide, focus, touch, and key events never
    /// trigger a draw.
    pub fn forces_repaint(self) -> bool {
        self.is_show()
    }
}

/// Whether an event batch forces a repaint. Only the
/// batch's last show/hide outcome matters: focus, touch,
/// and key events are ignored, and intermediate show/hide
/// transitions are overridden by the final one. A surface
/// hidden and shown again inside one batch therefore
/// repaints (its last outcome is shown), while a batch
/// ending hidden owes no repaint for that batch. An empty
/// or non-show-only batch forces nothing.
pub fn surface_batch_forces_repaint(events: &[SurfaceEvent]) -> bool {
    events
        .iter()
        .rev()
        .find(|event| event.is_show() || event.is_hide())
        .is_some_and(|event| event.is_show())
}

/// The surface-event half of a `PresentCanvas`, borrowable
/// while a present runs: noting a show-type event here
/// sets the full-upload flag and bumps the damage epoch,
/// so a diff already hashing discards its result and the
/// present repairs in full. This is the handle a surface
/// callback (or the mid-diff test seam) notes events
/// through when it cannot take the canvas mutably.
#[derive(Debug)]
pub struct SurfaceEventSink<'a> {
    epoch: &'a DamageEpoch,
    needs_full_upload: &'a Cell<bool>,
}

impl SurfaceEventSink<'_> {
    /// Note one surface event. Show-type events set the
    /// full-upload flag and bump the epoch; every other
    /// event is a no-op (in particular, a hide never
    /// clears a repaint an earlier show already owes).
    pub fn note_surface_event(&self, event: SurfaceEvent) {
        if event.forces_repaint() {
            self.needs_full_upload.set(true);
            self.epoch.bump();
        }
    }

    /// Note one event batch under the batch rule
    /// (`surface_batch_forces_repaint`): only the last
    /// show/hide outcome counts, so hide+show inside one
    /// batch repaints and a batch ending hidden adds no
    /// repaint. A repaint owed from before the batch is
    /// left owed; the batch governs its own contribution,
    /// never cancels unpresented work.
    pub fn note_surface_event_batch(&self, events: &[SurfaceEvent]) {
        if surface_batch_forces_repaint(events) {
            self.needs_full_upload.set(true);
            self.epoch.bump();
        }
    }

    /// The damage epoch this sink bumps.
    pub fn epoch(&self) -> &DamageEpoch {
        self.epoch
    }

    /// True while a surface repaint is owed to the next
    /// present.
    pub fn needs_full_upload(&self) -> bool {
        self.needs_full_upload.get()
    }
}

/// What the canvas knows about the surface currently
/// displayed: nothing, a displayed surface whose backing
/// block is unknown, or a displayed in-place surface
/// with a known backing block. The sequence is the
/// present that put the surface on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayedMapping {
    /// No surface is displayed (never presented, or
    /// cleared by a release or teardown).
    NotDisplayed,
    /// A surface is displayed but its backing block is
    /// not known (a legacy present recorded no backing),
    /// or the displayed state is unknown because the
    /// latest present was refused. A refusal-marked
    /// unknown forces the next present to repaint in
    /// full; a legacy unknown only means a release
    /// cannot be proven unrelated.
    Unknown { sequence: u64 },
    /// A known in-place surface is displayed, backed by
    /// `block`. Only a release of `block` itself (or a
    /// teardown) affects it.
    Known { block: u64, sequence: u64 },
    /// The displayed backing block was released, but
    /// the displayed pixels are retained as a copy and
    /// stay valid until the next successful present
    /// replaces them (deferred free).
    Retained {
        block: Option<u64>,
        sequence: u64,
    },
}

/// Outcome of a backing-block release or an explicit
/// teardown against the displayed surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReleaseOutcome {
    /// The release named an unrelated block: the
    /// displayed surface stays in place.
    KeptDisplayed,
    /// The displayed backing block was released (or a
    /// release could not be proven unrelated): the
    /// displayed pixels are retained as a copy and
    /// stay valid until the next successful present.
    RetainedDisplayed,
    /// The displayed surface was cleared by an
    /// explicit teardown. The next present is a
    /// full present.
    ClearedDisplayed,
    /// Nothing was displayed; the release or teardown
    /// had nothing to clear.
    NoDisplayedSurface,
}

/// The displayed surface's recorded identity: its
/// backing block when known (`None` = unknown mapping)
/// and the sequence of the present that displayed it.
#[derive(Clone, Copy, Debug)]
struct DisplayedSurface {
    block: Option<u64>,
    sequence: u64,
    /// The latest present was refused: what is on
    /// screen can no longer be trusted against the
    /// retained frame, so the next present repaints
    /// in full instead of trusting damage rects.
    state_unknown: bool,
    /// The backing block was released; the displayed
    /// pixels survive as the retained copy until the
    /// next successful present.
    backing_released: bool,
}

/// Present statistics, cumulative over a canvas lifetime.
#[derive(Clone, Copy, Debug, Default)]
pub struct PresentStats {
    pub presents: u64,
    pub full_presents: u64,
    /// Presents forced to a full re-upload by a surface
    /// event (flag set before the present, or a show-type
    /// event landing mid-diff).
    pub surface_repaints: u64,
    /// Bytes blitted from fresh frames into the retained
    /// frame + canvas (the present copy this slice cuts).
    pub copied_bytes: u64,
    /// Bytes a full-frame copy would have moved for the
    /// same presents (window frame + letterbox canvas).
    pub full_bytes: u64,
    /// Damage rects blitted, after coalescing and capping.
    pub rects: u64,
    /// Backing-block releases that named an unrelated
    /// block and left the displayed surface in place.
    pub kept_releases: u64,
    /// Backing-block releases that cleared the displayed
    /// surface (kept for compatibility; releases now
    /// retain, teardowns clear).
    pub cleared_releases: u64,
    /// Backing-block releases of the displayed backing
    /// (or unprovably unrelated) that retained the
    /// displayed pixels as a copy.
    pub retained_releases: u64,
    /// Presents forced to a full repaint because a
    /// refused latest present marked the displayed
    /// state unknown.
    pub unknown_full_presents: u64,
    /// Explicit teardowns that cleared a displayed
    /// surface.
    pub teardowns: u64,
    /// Refused presents at the latest sequence, each
    /// marking the displayed mapping unknown. Late
    /// refusals for older sequences are not counted.
    pub refused_presents: u64,
}

/// A retained frame + letterboxed canvas pair. The window
/// frame is retained so the next present can diff against
/// it; the canvas is retained so undamaged regions are
/// never re-blitted. The retained frame's tile hashes are
/// kept alongside it, so the diff hashes only the fresh
/// frame.
#[derive(Default)]
pub struct PresentCanvas {
    frame: Vec<u8>,
    frame_w: u32,
    frame_h: u32,
    tile_hashes: Vec<u64>,
    canvas: Vec<u8>,
    canvas_w: u32,
    canvas_h: u32,
    /// Present generation: bumped per completed present.
    /// Damage taken by a present is cleared only when that
    /// present completes (completion-before-reuse).
    generation: u64,
    /// Damage epoch: bumped on noted damage, size change,
    /// surface show events, and fallback presents;
    /// rechecked after hashing.
    epoch: DamageEpoch,
    /// A show-type surface event landed since the last
    /// completed present: the next present re-uploads the
    /// full retained frame regardless of the tile diff,
    /// then clears this. Cell so a `SurfaceEventSink` can
    /// set it while a present holds the canvas.
    needs_full_upload: Cell<bool>,
    /// The surface currently displayed and its backing
    /// identity, recorded per present. `None` until the
    /// first present completes, and after a release or
    /// teardown clears it.
    displayed: Option<DisplayedSurface>,
    /// Highest present sequence issued. Every present
    /// (including refused replacement attempts reported
    /// through `note_present_refused`) advances it, so a
    /// refusal can be told apart as latest or late.
    latest_sequence: u64,
    stats: PresentStats,
}

impl PresentCanvas {
    pub fn stats(&self) -> PresentStats {
        self.stats
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn epoch(&self) -> u64 {
        self.epoch.get()
    }

    /// Note damage arriving outside a present (a mutation
    /// note, a fallback event elsewhere). Bumps the epoch,
    /// so a diff already hashing repairs in full instead
    /// of trusting its comparison.
    pub fn note_damage(&self) {
        self.epoch.bump();
    }

    /// True while a surface repaint is owed: the next
    /// present re-uploads the full frame regardless of
    /// the tile diff.
    pub fn needs_full_upload(&self) -> bool {
        self.needs_full_upload.get()
    }

    /// Borrow the surface-event sink: the handle surface
    /// callbacks note events through when a present may
    /// be running.
    pub fn surface_event_sink(&self) -> SurfaceEventSink<'_> {
        SurfaceEventSink {
            epoch: &self.epoch,
            needs_full_upload: &self.needs_full_upload,
        }
    }

    /// Note one host surface lifecycle event. Show-type
    /// events (created, shown, exposed, restored,
    /// resized, scale changed) set the full-upload flag
    /// and bump the damage epoch, so the next present
    /// repaints from the retained frame even when the
    /// guest drew nothing, and a diff already hashing
    /// repairs in full. Hide, focus, touch, and key
    /// events are no-ops: they never trigger a draw, and
    /// a hide never cancels a repaint already owed.
    pub fn note_surface_event(&mut self, event: SurfaceEvent) {
        self.surface_event_sink().note_surface_event(event);
    }

    /// Note a batch of surface events delivered together
    /// (one callback drain). Only the batch's last
    /// show/hide outcome matters: hide+show inside one
    /// batch repaints, a batch ending hidden adds no
    /// repaint, and focus/touch/key events in the batch
    /// are ignored. See `surface_batch_forces_repaint`.
    pub fn note_surface_event_batch(&mut self, events: &[SurfaceEvent]) {
        self.surface_event_sink().note_surface_event_batch(events);
    }

    /// True while a surface is displayed: a present has
    /// completed and no release or teardown has cleared
    /// it since.
    pub fn is_displayed(&self) -> bool {
        self.displayed.is_some()
    }

    /// The displayed surface's backing mapping: not
    /// displayed, displayed with an unknown backing, or
    /// displayed in place with a known backing block.
    pub fn displayed_mapping(&self) -> DisplayedMapping {
        match self.displayed {
            None => DisplayedMapping::NotDisplayed,
            Some(d) if d.state_unknown => DisplayedMapping::Unknown {
                sequence: d.sequence,
            },
            Some(d) if d.backing_released => DisplayedMapping::Retained {
                block: d.block,
                sequence: d.sequence,
            },
            Some(DisplayedSurface {
                block: Some(block),
                sequence,
                ..
            }) => DisplayedMapping::Known { block, sequence },
            Some(DisplayedSurface { sequence, .. }) => {
                DisplayedMapping::Unknown { sequence }
            }
        }
    }

    /// The pixels currently displayed (the retained
    /// canvas), or `None` when nothing is displayed.
    /// After a backing-block release these stay valid
    /// until the next successful present replaces them.
    pub fn displayed_pixels(&self) -> Option<&[u8]> {
        self.displayed.map(|_| self.canvas.as_slice())
    }

    /// True when a refused latest present marked the
    /// displayed state unknown: the next present
    /// repaints in full.
    pub fn displayed_state_unknown(&self) -> bool {
        self.displayed.map(|d| d.state_unknown).unwrap_or(false)
    }

    /// The sequence of the present that displayed the
    /// current surface, or `None` when nothing is
    /// displayed.
    pub fn displayed_sequence(&self) -> Option<u64> {
        self.displayed.map(|d| d.sequence)
    }

    /// The highest present sequence issued so far. A
    /// refusal naming this sequence is the latest
    /// replacement present; a lower sequence is a late
    /// refusal for an older present.
    pub fn latest_sequence(&self) -> u64 {
        self.latest_sequence
    }

    /// Release one backing block (the host freeing a
    /// guest memory block; the release may be stalled
    /// and arrive after newer presents). An unrelated
    /// block's release leaves the displayed surface in
    /// place, retained frame and all, so an idle
    /// guest's last frame survives until the host
    /// window copies it. Releasing the displayed
    /// backing itself (or a block that cannot be
    /// proven unrelated) keeps the displayed pixels
    /// valid as the retained copy until the next
    /// successful present replaces them: the free is
    /// deferred, the pixels are never dropped early.
    /// Only an explicit teardown clears.
    pub fn release_backing_block(&mut self, block: u64) -> ReleaseOutcome {
        match self.displayed {
            None => ReleaseOutcome::NoDisplayedSurface,
            Some(DisplayedSurface {
                block: Some(known),
                state_unknown: false,
                ..
            }) if known != block => {
                self.stats.kept_releases += 1;
                ReleaseOutcome::KeptDisplayed
            }
            Some(d) => {
                if !d.backing_released {
                    self.stats.retained_releases += 1;
                }
                if let Some(displayed) = &mut self.displayed {
                    displayed.backing_released = true;
                }
                ReleaseOutcome::RetainedDisplayed
            }
        }
    }

    /// Explicit teardown of the displayed surface (host
    /// window going away, guest exit): always clears,
    /// whatever the backing mapping. The next present
    /// is a full present.
    pub fn teardown_displayed(&mut self) -> ReleaseOutcome {
        if self.displayed.is_none() {
            return ReleaseOutcome::NoDisplayedSurface;
        }
        self.stats.teardowns += 1;
        self.clear_displayed();
        ReleaseOutcome::ClearedDisplayed
    }

    /// Note that the host refused the present with
    /// `sequence` (a replacement present the host would
    /// not display, or a validation failure). When the
    /// refused present is the latest one, the displayed
    /// state becomes unknown: what is on screen can no
    /// longer be trusted against the retained frame,
    /// so the next present repaints in full instead of
    /// trusting damage rects, and a stalled release
    /// retains rather than trusts the mapping. A late
    /// refusal for an older sequence leaves the newer
    /// mapping intact. Returns true when the refusal
    /// was the latest present and marked the state
    /// unknown.
    pub fn note_present_refused(&mut self, sequence: u64) -> bool {
        if sequence < self.latest_sequence {
            return false;
        }
        self.latest_sequence = sequence;
        self.stats.refused_presents += 1;
        if let Some(displayed) = &mut self.displayed {
            displayed.state_unknown = true;
        }
        self.epoch.bump();
        true
    }

    /// Drop the displayed surface and everything
    /// retained for it. The epoch bump makes any diff
    /// already hashing repair in full; the zeroed
    /// geometry makes the next present a full present.
    fn clear_displayed(&mut self) {
        self.displayed = None;
        self.frame.clear();
        self.tile_hashes.clear();
        self.canvas.clear();
        self.frame_w = 0;
        self.frame_h = 0;
        self.canvas_w = 0;
        self.canvas_h = 0;
        self.needs_full_upload.set(false);
        self.epoch.bump();
    }

    /// Present one fresh window frame into the retained
    /// canvas at (offset_x, offset_y). `noted` carries
    /// guest-mutation damage in frame pixels; `noted_full`
    /// forces a full-frame copy. Returns the canvas bytes
    /// (a clone for hand-off; the retained canvas stays).
    /// The displayed mapping is recorded as unknown: no
    /// backing block is keyed to this present, so any
    /// backing-block release clears the surface, as
    /// before displayed-surface lifetime tracking.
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
        self.present_with_backing(
            fresh, frame_w, frame_h, canvas_w, canvas_h, offset_x, offset_y, noted, noted_full,
            None,
        )
        .1
    }

    /// `present` for a surface whose backing block is
    /// known (or explicitly unknown with `None`): the
    /// completed present records the displayed mapping
    /// under its sequence, so later backing-block
    /// releases and refusals can be keyed to it.
    /// Returns the present's sequence and the canvas
    /// bytes. The sequence is what a later
    /// `note_present_refused` names if the host refuses
    /// this present.
    pub fn present_with_backing(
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
        backing: Option<u64>,
    ) -> (u64, Vec<u8>) {
        self.present_inner(
            fresh,
            frame_w,
            frame_h,
            canvas_w,
            canvas_h,
            offset_x,
            offset_y,
            noted,
            noted_full,
            backing,
            &|_| {},
        )
    }

    /// `present_with_backing` for a known in-place
    /// surface: the frame is displayed in place from
    /// backing block `block`, whose identity is
    /// remembered while the surface is displayed. A
    /// release of any other block leaves it in place.
    pub fn present_in_place(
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
        block: u64,
    ) -> (u64, Vec<u8>) {
        self.present_with_backing(
            fresh,
            frame_w,
            frame_h,
            canvas_w,
            canvas_h,
            offset_x,
            offset_y,
            noted,
            noted_full,
            Some(block),
        )
    }

    /// `present` with a seam between hashing and the epoch
    /// recheck: `mid_diff` runs after the fresh frame is
    /// hashed and before the epoch is rechecked, standing
    /// in for damage or a fallback landing concurrently.
    /// If the hook bumps the epoch, the present repairs
    /// with a full-frame copy.
    pub fn present_with_hook(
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
        mid_diff: &dyn Fn(&DamageEpoch),
    ) -> Vec<u8> {
        self.present_inner(
            fresh,
            frame_w,
            frame_h,
            canvas_w,
            canvas_h,
            offset_x,
            offset_y,
            noted,
            noted_full,
            None,
            &|sink| mid_diff(sink.epoch()),
        )
        .1
    }

    /// `present` with a surface-event seam between hashing
    /// and the epoch recheck: `mid_diff` receives the
    /// canvas's `SurfaceEventSink`, standing in for a
    /// surface callback landing while the diff hashes. A
    /// show-type event noted there bumps the epoch, so
    /// the present discards the diff and repairs with a
    /// full-frame copy; non-show events leave the diff
    /// (and its zero-copy skip) untouched.
    pub fn present_with_surface_hook(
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
        mid_diff: &dyn Fn(&SurfaceEventSink),
    ) -> Vec<u8> {
        self.present_inner(
            fresh, frame_w, frame_h, canvas_w, canvas_h, offset_x, offset_y, noted, noted_full,
            None, mid_diff,
        )
        .1
    }

    fn present_inner(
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
        backing: Option<u64>,
        mid_diff: &dyn Fn(&SurfaceEventSink),
    ) -> (u64, Vec<u8>) {
        let frame_bytes = (frame_w * frame_h * 4) as usize;
        let full_copy_bytes = frame_bytes as u64 * 2;
        self.stats.presents += 1;
        self.stats.full_bytes += full_copy_bytes;
        // Every present takes the next sequence; the
        // completed present records it as the displayed
        // surface's sequence, keyed to `backing`.
        self.latest_sequence += 1;
        let sequence = self.latest_sequence;

        // A refused latest present marked the displayed
        // state unknown: repaint in full instead of
        // trusting damage rects against a retained
        // frame that may not match what is on screen.
        if self.displayed_state_unknown() {
            self.stats.unknown_full_presents += 1;
            return (
                sequence,
                self.present_full(
                    fresh, frame_w, frame_h, canvas_w, canvas_h, offset_x, offset_y, backing,
                    sequence,
                ),
            );
        }

        // A surface repaint is owed: the host surface lost
        // the previous upload, so re-upload the full frame
        // regardless of the tile diff (a byte-identical
        // fresh frame still copies in full). The full
        // present clears the flag.
        if self.needs_full_upload.get() {
            self.stats.surface_repaints += 1;
            return (
                sequence,
                self.present_full(
                    fresh, frame_w, frame_h, canvas_w, canvas_h, offset_x, offset_y, backing,
                    sequence,
                ),
            );
        }

        let size_ok = self.frame_w == frame_w
            && self.frame_h == frame_h
            && self.canvas_w == canvas_w
            && self.canvas_h == canvas_h
            && self.frame.len() == frame_bytes
            && fresh.len() == frame_bytes;
        if !size_ok || noted_full {
            return (
                sequence,
                self.present_full(
                    fresh, frame_w, frame_h, canvas_w, canvas_h, offset_x, offset_y, backing,
                    sequence,
                ),
            );
        }

        // Noted damage is an epoch event; it is included in
        // this present's set, so the epoch is recorded
        // after the bump and the recheck guards only what
        // lands during hashing.
        if !noted.is_empty() {
            self.epoch.bump();
        }
        let epoch_before = self.epoch.get();
        let fresh_hashes = tile_hashes(fresh, frame_w, frame_h);
        {
            let sink = self.surface_event_sink();
            mid_diff(&sink);
        }
        if self.epoch.get() != epoch_before {
            // The diff raced a damage, fallback, or surface
            // event: discard it and repair in full, never
            // skip. A show-type surface event also set the
            // full-upload flag; this repair is its repaint.
            if self.needs_full_upload.get() {
                self.stats.surface_repaints += 1;
            }
            return (
                sequence,
                self.present_full(
                    fresh, frame_w, frame_h, canvas_w, canvas_h, offset_x, offset_y, backing,
                    sequence,
                ),
            );
        }

        // Damage = guest-noted rects union the tile-filtered
        // frame diff, coalesced and capped.
        let changed = changed_tiles(&fresh_hashes, &self.tile_hashes);
        let mut damage = DamageSet::new();
        for rect in noted {
            damage.add_clipped(*rect, frame_w, frame_h);
        }
        if changed.iter().any(|c| *c) {
            let refined = refined_rects(fresh, &self.frame, frame_w, frame_h, &changed);
            damage.add_all(&refined);
        }
        let damage = damage.take();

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
        // The retained frame now equals the fresh frame
        // (damage covered every changed pixel), so its
        // hashes are the fresh hashes. No surface repaint
        // can be owed here: the flag forces the full path
        // at entry, and a show-type event mid-diff moves
        // the epoch into the repair path.
        debug_assert!(!self.needs_full_upload.get());
        self.tile_hashes = fresh_hashes;
        self.stats.copied_bytes += copied;
        self.stats.rects += damage.len() as u64;
        self.generation += 1;
        self.displayed = Some(DisplayedSurface {
            block: backing,
            sequence,
            state_unknown: false,
            backing_released: false,
        });
        (sequence, self.canvas.clone())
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
        backing: Option<u64>,
        sequence: u64,
    ) -> Vec<u8> {
        // A full present is a fallback event (first frame,
        // size change, forced full, epoch repair). It
        // re-uploads every pixel, so it also satisfies any
        // surface repaint owed.
        self.epoch.bump();
        self.needs_full_upload.set(false);
        self.frame_w = frame_w;
        self.frame_h = frame_h;
        self.canvas_w = canvas_w;
        self.canvas_h = canvas_h;
        self.frame = fresh.to_vec();
        self.tile_hashes = tile_hashes(fresh, frame_w, frame_h);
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
        self.displayed = Some(DisplayedSurface {
            block: backing,
            sequence,
            state_unknown: false,
            backing_released: false,
        });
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
    fn coalesce_merges_diagonal_corner_touch() {
        let out = coalesce(vec![
            DamageRect {
                x: 0,
                y: 0,
                w: 10,
                h: 10,
            },
            DamageRect {
                x: 10,
                y: 10,
                w: 5,
                h: 5,
            },
        ]);
        assert_eq!(
            out,
            vec![DamageRect {
                x: 0,
                y: 0,
                w: 15,
                h: 15
            }]
        );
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
        // (retained frame + canvas). The tile filter finds
        // the changed tile; refinement keeps the copy
        // pixel-exact.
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

    #[test]
    fn tile_hashes_clip_at_frame_edges() {
        // 100x70 is not a multiple of 64: grid 2x2, edge
        // tiles 36 wide and 6 tall.
        let (w, h) = (100, 70);
        assert_eq!(tile_grid(w, h), (2, 2));
        let a = frame(w, h, [0, 0, 0, 255]);
        assert_eq!(tile_hashes(&a, w, h).len(), 4);
        // One pixel in the bottom-right clipped tile.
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
        // Refinement inside the clipped tile is exact.
        assert_eq!(
            tile_refined_diff_rects(&b, &a, w, h),
            vec![DamageRect {
                x: 99,
                y: 69,
                w: 1,
                h: 1
            }]
        );
        // One pixel in the top-left full tile.
        let mut c = a.clone();
        paint(
            &mut c,
            w,
            DamageRect {
                x: 0,
                y: 0,
                w: 1,
                h: 1,
            },
            [0, 255, 0, 255],
        );
        assert_eq!(
            tile_diff_rects(&c, &a, w, h),
            vec![DamageRect {
                x: 0,
                y: 0,
                w: 64,
                h: 64
            }]
        );
        // Unchanged frame: no tile damage.
        assert!(tile_diff_rects(&a, &a, w, h).is_empty());
        assert!(tile_refined_diff_rects(&a, &a, w, h).is_empty());
    }

    #[test]
    fn refined_diff_matches_row_diff_across_tiles() {
        let (w, h) = (200, 150);
        let a = frame(w, h, [10, 10, 10, 255]);
        let mut b = a.clone();
        // Crosses the x=64 tile boundary.
        paint(
            &mut b,
            w,
            DamageRect {
                x: 60,
                y: 10,
                w: 12,
                h: 8,
            },
            [200, 0, 0, 255],
        );
        // Two changes in one tile, separated by unchanged
        // rows: banding keeps them apart.
        paint(
            &mut b,
            w,
            DamageRect {
                x: 130,
                y: 70,
                w: 5,
                h: 3,
            },
            [0, 200, 0, 255],
        );
        paint(
            &mut b,
            w,
            DamageRect {
                x: 140,
                y: 90,
                w: 5,
                h: 3,
            },
            [0, 0, 200, 255],
        );
        // Change in the clipped bottom-right tile.
        paint(
            &mut b,
            w,
            DamageRect {
                x: 195,
                y: 145,
                w: 5,
                h: 5,
            },
            [200, 200, 0, 255],
        );
        assert_eq!(
            tile_refined_diff_rects(&b, &a, w, h),
            diff_rects(&b, &a, w, h)
        );
        // Tile rects cover every refined rect.
        let tiles = tile_diff_rects(&b, &a, w, h);
        for rect in tile_refined_diff_rects(&b, &a, w, h) {
            assert!(
                tiles.iter().any(|t| t.x <= rect.x
                    && t.y <= rect.y
                    && t.right() >= rect.right()
                    && t.bottom() >= rect.bottom()),
                "{rect:?} inside {tiles:?}"
            );
        }
    }

    #[test]
    fn present_across_tiles_stays_byte_identical() {
        let (w, h) = (200, 150);
        let mut canvas = PresentCanvas::default();
        let f1 = frame(w, h, [10, 20, 30, 255]);
        canvas.present(&f1, w, h, w, h, 0, 0, &[], false);
        let mut f2 = f1.clone();
        paint(
            &mut f2,
            w,
            DamageRect {
                x: 60,
                y: 60,
                w: 12,
                h: 12,
            },
            [200, 0, 0, 255],
        );
        paint(
            &mut f2,
            w,
            DamageRect {
                x: 190,
                y: 140,
                w: 10,
                h: 10,
            },
            [0, 200, 0, 255],
        );
        let out = canvas.present(&f2, w, h, w, h, 0, 0, &[], false);
        assert_eq!(out, present_full_copy(&f2, w, h, w, h, 0, 0));
        let s = canvas.stats();
        assert_eq!(s.full_presents, 1);
        assert!(s.copied_bytes < s.full_bytes, "{s:?}");
    }

    #[test]
    fn ninth_rect_folds_set_to_bounding_box() {
        let mut set = DamageSet::new();
        // Eight disjoint rects stay eight.
        for i in 0..8 {
            set.add(DamageRect {
                x: i * 100,
                y: 0,
                w: 10,
                h: 10,
            });
        }
        assert_eq!(set.len(), 8);
        // The ninth folds the set into one bounding box.
        set.add(DamageRect {
            x: 50,
            y: 500,
            w: 10,
            h: 10,
        });
        assert_eq!(
            set.rects(),
            &[DamageRect {
                x: 0,
                y: 0,
                w: 710,
                h: 510
            }]
        );
        // cap_rects applies the same fold directly.
        let nine: Vec<DamageRect> = (0..9)
            .map(|i| DamageRect {
                x: i * 100,
                y: 0,
                w: 10,
                h: 10,
            })
            .collect();
        assert_eq!(
            cap_rects(nine),
            vec![DamageRect {
                x: 0,
                y: 0,
                w: 810,
                h: 10
            }]
        );
    }

    #[test]
    fn present_caps_damage_at_eight_rects() {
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
        let out = canvas.present(&f2, w, h, w, h, 0, 0, &[], false);
        assert_eq!(out, present_full_copy(&f2, w, h, w, h, 0, 0));
        // Nine changed spots fold into one bounding-box blit.
        assert_eq!(canvas.stats().rects - rects_before, 1);
        assert_eq!(canvas.stats().full_presents, 1);
    }

    #[test]
    fn buffer_chain_accumulates_per_buffer() {
        let (w, h) = (200, 100);
        let mut chain = BufferChain::new(2, w, h);
        // Both buffers start with full damage.
        assert_eq!(chain.pending(0), &[DamageRect::full(w, h)]);
        assert_eq!(chain.pending(1), &[DamageRect::full(w, h)]);

        // Frame 0 lands in buffer 0.
        let f0 = frame(w, h, [10, 10, 10, 255]);
        let (b0, d0) = chain.acquire_next();
        assert_eq!(b0, 0);
        let mut buf0 = vec![0u8; f0.len()];
        blit_damage(&mut buf0, &f0, w, h, &d0);
        assert_eq!(buf0, f0);
        assert!(chain.pending(0).is_empty(), "written buffer clears");
        assert_eq!(
            chain.pending(1),
            &[DamageRect::full(w, h)],
            "other buffer keeps its set"
        );

        // Frame 1 changes region A; buffer 1 takes it.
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

        // Frame 2 changes region B only. Buffer 0 missed
        // frame 1, so its set must carry A (from frame 1)
        // plus B (from frame 2).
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
        let (b0_again, d2) = chain.acquire_next();
        assert_eq!(b0_again, 0);
        // Blitting buffer 0's accumulated set from frame 2
        // repairs it to frame 2 exactly.
        blit_damage(&mut buf0, &f2, w, h, &d2);
        assert_eq!(buf0, f2);
        assert!(chain.pending(0).is_empty());
    }

    #[test]
    fn buffer_chain_resize_restores_full_damage() {
        let mut chain = BufferChain::new(3, 100, 50);
        let _ = chain.acquire_next();
        let epoch_before = chain.epoch();
        chain.resize(80, 40);
        assert!(chain.epoch() > epoch_before);
        for buffer in 0..3 {
            assert_eq!(chain.pending(buffer), &[DamageRect::full(80, 40)]);
        }
    }

    #[test]
    fn epoch_bump_mid_diff_forces_full_repair() {
        let (w, h) = (64, 64);
        let mut canvas = PresentCanvas::default();
        let f1 = frame(w, h, [10, 20, 30, 255]);
        canvas.present(&f1, w, h, w, h, 0, 0, &[], false);
        // A small change, but damage lands mid-diff: the
        // present must repair in full, not trust the diff.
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
        let out =
            canvas.present_with_hook(&f2, w, h, w, h, 0, 0, &[], false, &|epoch| epoch.bump());
        assert_eq!(out, present_full_copy(&f2, w, h, w, h, 0, 0));
        assert_eq!(canvas.stats().full_presents, 2);
        assert_eq!(
            canvas.stats().copied_bytes - copied_before,
            (w * h * 4 * 2) as u64,
            "repair copies the full frame"
        );
        // Without the mid-diff bump the same shape of change
        // stays partial.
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
        canvas.present_with_hook(&f3, w, h, w, h, 0, 0, &[], false, &|_| {});
        assert_eq!(canvas.stats().full_presents, 2);
        assert_eq!(canvas.stats().copied_bytes - copied_before, 4 * 4 * 4 * 2);
    }

    #[test]
    fn epoch_bumps_on_noted_damage_and_size_change() {
        let mut canvas = PresentCanvas::default();
        let f = frame(16, 16, [9, 9, 9, 255]);
        canvas.present(&f, 16, 16, 16, 16, 0, 0, &[], false);
        let e1 = canvas.epoch();
        assert!(e1 > 0, "first (fallback) present bumps the epoch");
        // Unchanged, unnoted present: no bump.
        canvas.present(&f, 16, 16, 16, 16, 0, 0, &[], false);
        assert_eq!(canvas.epoch(), e1);
        // Noted damage bumps.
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
        assert!(canvas.epoch() > e1);
        let e2 = canvas.epoch();
        // Size change bumps (through the fallback present).
        let g = frame(8, 8, [5, 5, 5, 255]);
        canvas.present(&g, 8, 8, 8, 8, 0, 0, &[], false);
        assert!(canvas.epoch() > e2);
        // External note bumps.
        let e3 = canvas.epoch();
        canvas.note_damage();
        assert_eq!(canvas.epoch(), e3 + 1);
    }

    #[test]
    fn surface_event_classification() {
        use SurfaceEvent::*;
        for event in [Created, Shown, Exposed, Restored, Resized, ScaleChanged] {
            assert!(event.is_show(), "{event:?} is show-type");
            assert!(event.forces_repaint(), "{event:?} forces a repaint");
            assert!(!event.is_hide(), "{event:?} is not hide-type");
        }
        for event in [Hidden, Destroyed] {
            assert!(event.is_hide(), "{event:?} is hide-type");
            assert!(!event.forces_repaint(), "{event:?} never draws");
        }
        for event in [FocusGained, FocusLost, Touched, KeyPressed] {
            assert!(!event.is_show() && !event.is_hide(), "{event:?} is neutral");
            assert!(!event.forces_repaint(), "{event:?} never draws");
        }
    }

    #[test]
    fn surface_batch_reads_last_show_hide_outcome() {
        use SurfaceEvent::*;
        // Hide+show inside one batch repaints.
        assert!(surface_batch_forces_repaint(&[Hidden, Shown]));
        assert!(surface_batch_forces_repaint(&[Hidden, Exposed]));
        assert!(surface_batch_forces_repaint(&[Destroyed, Created]));
        assert!(surface_batch_forces_repaint(&[
            Touched, Hidden, Restored, KeyPressed
        ]));
        assert!(surface_batch_forces_repaint(&[Shown, Hidden, Shown]));
        assert!(surface_batch_forces_repaint(&[Hidden, Resized]));
        // A batch ending hidden owes no repaint.
        assert!(!surface_batch_forces_repaint(&[Shown, Hidden]));
        assert!(!surface_batch_forces_repaint(&[Resized, Destroyed]));
        assert!(!surface_batch_forces_repaint(&[Hidden]));
        // No show/hide outcome at all: nothing.
        assert!(!surface_batch_forces_repaint(&[]));
        assert!(!surface_batch_forces_repaint(&[
            FocusGained,
            Touched,
            KeyPressed
        ]));
    }

    #[test]
    fn show_event_sets_flag_and_bumps_epoch_once_present_clears() {
        let (w, h) = (32, 24);
        let mut canvas = PresentCanvas::default();
        let f = frame(w, h, [7, 8, 9, 255]);
        canvas.present(&f, w, h, w, h, 0, 0, &[], false);
        assert!(!canvas.needs_full_upload());
        let epoch_before = canvas.epoch();
        canvas.note_surface_event(SurfaceEvent::Exposed);
        assert!(canvas.needs_full_upload());
        assert_eq!(canvas.epoch(), epoch_before + 1);
        // Non-show events neither clear the flag nor bump.
        canvas.note_surface_event(SurfaceEvent::Touched);
        canvas.note_surface_event(SurfaceEvent::Hidden);
        assert!(canvas.needs_full_upload());
        assert_eq!(canvas.epoch(), epoch_before + 1);
        // The next present re-uploads in full and clears.
        let copied_before = canvas.stats().copied_bytes;
        let out = canvas.present(&f, w, h, w, h, 0, 0, &[], false);
        assert_eq!(out, present_full_copy(&f, w, h, w, h, 0, 0));
        assert_eq!(
            canvas.stats().copied_bytes - copied_before,
            (w * h * 4 * 2) as u64
        );
        assert_eq!(canvas.stats().surface_repaints, 1);
        assert!(!canvas.needs_full_upload());
        // Cleared: the following unchanged present is free.
        let copied_before = canvas.stats().copied_bytes;
        canvas.present(&f, w, h, w, h, 0, 0, &[], false);
        assert_eq!(canvas.stats().copied_bytes, copied_before);
    }

    #[test]
    fn surface_event_mid_diff_forces_full_repair_and_clears() {
        let (w, h) = (32, 24);
        let mut canvas = PresentCanvas::default();
        let f = frame(w, h, [7, 8, 9, 255]);
        canvas.present(&f, w, h, w, h, 0, 0, &[], false);
        // Unchanged frame, but Exposed lands mid-diff.
        let copied_before = canvas.stats().copied_bytes;
        let out = canvas.present_with_surface_hook(&f, w, h, w, h, 0, 0, &[], false, &|sink| {
            sink.note_surface_event(SurfaceEvent::Exposed)
        });
        assert_eq!(out, present_full_copy(&f, w, h, w, h, 0, 0));
        assert_eq!(
            canvas.stats().copied_bytes - copied_before,
            (w * h * 4 * 2) as u64
        );
        assert_eq!(canvas.stats().surface_repaints, 1);
        assert!(!canvas.needs_full_upload(), "repair satisfies the repaint");
        // A non-show event mid-diff leaves the skip intact.
        let copied_before = canvas.stats().copied_bytes;
        canvas.present_with_surface_hook(&f, w, h, w, h, 0, 0, &[], false, &|sink| {
            sink.note_surface_event(SurfaceEvent::KeyPressed)
        });
        assert_eq!(canvas.stats().copied_bytes, copied_before);
        assert_eq!(canvas.stats().surface_repaints, 1);
    }

    #[test]
    fn unrelated_release_keeps_displayed_surface() {
        let (w, h) = (32, 24);
        let mut canvas = PresentCanvas::default();
        let f = frame(w, h, [7, 8, 9, 255]);
        let (seq, out) = canvas.present_in_place(&f, w, h, w, h, 0, 0, &[], false, 41);
        assert_eq!(out, present_full_copy(&f, w, h, w, h, 0, 0));
        assert_eq!(
            canvas.displayed_mapping(),
            DisplayedMapping::Known {
                block: 41,
                sequence: seq
            }
        );
        // A stalled release of some other block lands:
        // the displayed frame stays, retained frame too.
        assert_eq!(
            canvas.release_backing_block(99),
            ReleaseOutcome::KeptDisplayed
        );
        assert!(canvas.is_displayed());
        assert_eq!(canvas.stats().kept_releases, 1);
        let copied_before = canvas.stats().copied_bytes;
        let out = canvas.present(&f, w, h, w, h, 0, 0, &[], false);
        assert_eq!(out, present_full_copy(&f, w, h, w, h, 0, 0));
        assert_eq!(
            canvas.stats().copied_bytes,
            copied_before,
            "retained frame survived the unrelated release"
        );
    }

    #[test]
    fn own_block_release_retains_and_teardown_clears() {
        let (w, h) = (32, 24);
        let mut canvas = PresentCanvas::default();
        let f = frame(w, h, [7, 8, 9, 255]);
        let (_, shown) = canvas.present_in_place(&f, w, h, w, h, 0, 0, &[], false, 41);
        assert_eq!(
            canvas.release_backing_block(41),
            ReleaseOutcome::RetainedDisplayed
        );
        // Deferred free: the displayed pixels stay valid.
        assert!(canvas.is_displayed());
        assert_eq!(canvas.displayed_pixels(), Some(shown.as_slice()));
        assert!(matches!(
            canvas.displayed_mapping(),
            DisplayedMapping::Retained { block: Some(41), .. }
        ));
        assert_eq!(canvas.stats().retained_releases, 1);
        // A repeat release of the same block retains again.
        assert_eq!(
            canvas.release_backing_block(41),
            ReleaseOutcome::RetainedDisplayed
        );
        assert_eq!(canvas.stats().retained_releases, 1);
        // The next successful present replaces them and
        // is byte-identical to the full-copy reference.
        let out = canvas.present(&f, w, h, w, h, 0, 0, &[], false);
        assert_eq!(out, present_full_copy(&f, w, h, w, h, 0, 0));
        // Explicit teardown clears whatever is displayed.
        canvas.present_in_place(&f, w, h, w, h, 0, 0, &[], false, 7);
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
    }

    #[test]
    fn unknown_mapping_release_retains() {
        let (w, h) = (32, 24);
        let mut canvas = PresentCanvas::default();
        let f = frame(w, h, [7, 8, 9, 255]);
        // Legacy present: no backing keyed, mapping unknown.
        canvas.present(&f, w, h, w, h, 0, 0, &[], false);
        assert!(matches!(
            canvas.displayed_mapping(),
            DisplayedMapping::Unknown { .. }
        ));
        assert_eq!(
            canvas.release_backing_block(1234),
            ReleaseOutcome::RetainedDisplayed,
            "an unprovably-unrelated release retains the pixels"
        );
        assert!(canvas.is_displayed());
        assert_eq!(
            canvas.displayed_pixels(),
            Some(present_full_copy(&f, w, h, w, h, 0, 0).as_slice())
        );
    }

    #[test]
    fn refused_latest_present_forces_full_repaint() {
        let (w, h) = (32, 24);
        let mut canvas = PresentCanvas::default();
        let f = frame(w, h, [7, 8, 9, 255]);
        let (seq, _) = canvas.present_in_place(&f, w, h, w, h, 0, 0, &[], false, 41);
        // The host refuses that (latest) present: the
        // displayed state goes unknown.
        assert!(canvas.note_present_refused(seq));
        assert_eq!(
            canvas.displayed_mapping(),
            DisplayedMapping::Unknown { sequence: seq }
        );
        assert!(canvas.displayed_state_unknown());
        assert_eq!(canvas.stats().refused_presents, 1);
        // A stalled release retains the pixels meanwhile.
        assert_eq!(
            canvas.release_backing_block(99),
            ReleaseOutcome::RetainedDisplayed
        );
        assert!(canvas.is_displayed());
        // The next present repaints in full (even for an
        // identical frame) and is byte-identical to the
        // full-copy reference.
        let before = canvas.stats();
        let out = canvas.present(&f, w, h, w, h, 0, 0, &[], false);
        assert_eq!(out, present_full_copy(&f, w, h, w, h, 0, 0));
        assert_eq!(canvas.stats().full_presents, before.full_presents + 1);
        assert_eq!(canvas.stats().unknown_full_presents, 1);
        assert!(!canvas.displayed_state_unknown());
    }

    #[test]
    fn late_refusal_leaves_newer_mapping_intact() {
        let (w, h) = (32, 24);
        let mut canvas = PresentCanvas::default();
        let f1 = frame(w, h, [7, 8, 9, 255]);
        let (seq1, _) = canvas.present_in_place(&f1, w, h, w, h, 0, 0, &[], false, 41);
        let mut f2 = f1.clone();
        paint(
            &mut f2,
            w,
            DamageRect {
                x: 2,
                y: 2,
                w: 3,
                h: 3,
            },
            [200, 0, 0, 255],
        );
        let (seq2, _) = canvas.present_in_place(&f2, w, h, w, h, 0, 0, &[], false, 42);
        assert!(seq2 > seq1);
        // A refusal for the older present arrives late:
        // the newer mapping is untouched.
        assert!(!canvas.note_present_refused(seq1));
        assert_eq!(
            canvas.displayed_mapping(),
            DisplayedMapping::Known {
                block: 42,
                sequence: seq2
            }
        );
        assert_eq!(canvas.stats().refused_presents, 0);
        // The old block's release is now unrelated.
        assert_eq!(
            canvas.release_backing_block(41),
            ReleaseOutcome::KeptDisplayed
        );
        assert_eq!(
            canvas.release_backing_block(42),
            ReleaseOutcome::RetainedDisplayed
        );
        assert!(canvas.is_displayed());
    }
}
