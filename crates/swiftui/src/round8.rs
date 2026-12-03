//! SwiftUI round 8: sheet detents, toolbar placement,
//! scroll snapping with safe-area insets, and sectioned
//! focus.
//!
//! Detents: `DetentSelector8` resolves `Detent8` values
//! against a container height (medium is half the
//! container, large is the container minus a top gap,
//! fractions clamp to `0.1..=1.0`, heights clamp to the
//! container), deduplicates detents whose resolved
//! heights land within `DETENT_EPSILON8`, and snaps a
//! drag to the nearest detent with a velocity bias: a
//! fast flick up steps to the next larger detent, a
//! fast flick down steps to the next smaller one, or
//! dismisses at the smallest detent unless interactive
//! dismissal is disabled. The background stays
//! interactive while the selected detent is at or below
//! the largest undimmed detent. Every successful
//! selection is counted; selection changes are recorded
//! in order.
//!
//! Toolbar: `resolve_toolbar8` lays out leading items
//! left to right, trailing items right to left, and a
//! principal item (or the title) centered. When the
//! three groups exceed the available width, the
//! lowest-priority trailing items move to the overflow
//! list first, then the lowest-priority leading items.
//! Bottom-bar items are spaced evenly, keyboard items
//! appear only while the keyboard is visible, and a
//! large title reserves no principal width in the bar
//! while an inline title reserves its width.
//!
//! Scroll snapping: `ScrollSnap8` snaps over variable
//! row heights with safe-area insets. The insets shrink
//! the effective viewport and shift every snap target:
//! view-aligned targets are row tops aligned to the
//! safe-area top, paging targets are multiples of the
//! effective viewport. `snap_offset8` projects the
//! offset by `velocity * SNAP_PROJECTION_SECONDS8`
//! (0.25 s of travel at the release velocity, a simple
//! constant-deceleration stand-in) and lands on the
//! nearest target inside the resting range, whose
//! minimum is `-safe_area_top` so content rests below
//! the top inset.
//!
//! Focus: `FocusSections8` is sectioned default-focus
//! traversal, distinct from round 5's flat document
//! order. Movement steps within a section, crossing a
//! section boundary lands on the next section's default
//! focus (or its first enabled id), disabled ids are
//! skipped, and wraparound is optional.

/// Two resolved detent heights within this many points
/// count as the same detent.
pub const DETENT_EPSILON8: f64 = 1.0;
/// Release velocity (points per second, positive =
/// flicking up / growing the sheet) at or beyond which
/// a drag steps one detent past the nearest one.
pub const FLICK_VELOCITY8: f64 = 500.0;
/// Horizontal gap between adjacent toolbar items and
/// between toolbar groups.
pub const TOOLBAR_SPACING8: f64 = 8.0;
/// Seconds of travel at release velocity used to
/// project a scroll offset before snapping.
pub const SNAP_PROJECTION_SECONDS8: f64 = 0.25;

fn finite_nonnegative(value: f64) -> f64 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

// ---------------------------------------------------------------------
// Sheet detents
// ---------------------------------------------------------------------

/// One presentation detent a sheet can rest at.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Detent8 {
    Medium,
    Large,
    Fraction(f64),
    Height(f64),
}

impl Detent8 {
    /// The height this detent resolves to in a container
    /// of `container_height`, where `Large` leaves
    /// `top_gap` points above the sheet. Fractions clamp
    /// to `0.1..=1.0` of the container; heights clamp to
    /// `0.0..=container_height`.
    pub fn resolved_height8(&self, container_height: f64, top_gap: f64) -> f64 {
        let container = finite_nonnegative(container_height);
        match *self {
            Detent8::Medium => 0.5 * container,
            Detent8::Large => (container - finite_nonnegative(top_gap)).max(0.0),
            Detent8::Fraction(fraction) => {
                let fraction = if fraction.is_finite() {
                    fraction.clamp(0.1, 1.0)
                } else {
                    0.1
                };
                fraction * container
            }
            Detent8::Height(height) => finite_nonnegative(height).min(container),
        }
    }
}

/// What a finished drag did to the sheet.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DragOutcome8 {
    /// The sheet rests at this detent.
    Selected(Detent8),
    /// The sheet dismissed.
    Dismissed,
    /// No detents are configured; nothing moved.
    NoDetents,
}

/// Detent selection state for one sheet.
#[derive(Debug, Clone, PartialEq)]
pub struct DetentSelector8 {
    /// (detent, resolved height) sorted by height,
    /// deduplicated within `DETENT_EPSILON8`.
    detents: Vec<(Detent8, f64)>,
    container_height: f64,
    top_gap: f64,
    selected: Option<usize>,
    largest_undimmed: Option<Detent8>,
    interactive_dismiss_disabled: bool,
    dismissed: bool,
    selection_history: Vec<Detent8>,
    successful_selections: usize,
}

impl DetentSelector8 {
    /// Build a selector from a detent set. Detents are
    /// resolved against the container, sorted by height,
    /// and deduplicated within `DETENT_EPSILON8` (the
    /// first of a duplicate run wins). The sheet starts
    /// presented at the smallest detent; that initial
    /// rest is not counted as a selection.
    pub fn new8(detents: Vec<Detent8>, container_height: f64, top_gap: f64) -> Self {
        let container = finite_nonnegative(container_height);
        let gap = finite_nonnegative(top_gap);
        let mut resolved: Vec<(Detent8, f64)> = detents
            .into_iter()
            .map(|detent| (detent, detent.resolved_height8(container, gap)))
            .collect();
        resolved.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        let mut deduped: Vec<(Detent8, f64)> = Vec::new();
        for entry in resolved {
            match deduped.last() {
                Some((_, last_height)) if (entry.1 - last_height).abs() <= DETENT_EPSILON8 => {}
                _ => deduped.push(entry),
            }
        }
        let selected = if deduped.is_empty() { None } else { Some(0) };
        Self {
            detents: deduped,
            container_height: container,
            top_gap: gap,
            selected,
            largest_undimmed: None,
            interactive_dismiss_disabled: false,
            dismissed: false,
            selection_history: Vec::new(),
            successful_selections: 0,
        }
    }

    /// The deduplicated detents with resolved heights,
    /// ascending.
    pub fn detents8(&self) -> &[(Detent8, f64)] {
        &self.detents
    }

    pub fn container_height8(&self) -> f64 {
        self.container_height
    }

    pub fn top_gap8(&self) -> f64 {
        self.top_gap
    }

    /// The detent the sheet rests at, or `None` while
    /// dismissed or when no detents exist.
    pub fn selected8(&self) -> Option<Detent8> {
        if self.dismissed {
            return None;
        }
        self.selected.and_then(|i| self.detents.get(i)).map(|(d, _)| *d)
    }

    pub fn selected_height8(&self) -> Option<f64> {
        if self.dismissed {
            return None;
        }
        self.selected.and_then(|i| self.detents.get(i)).map(|(_, h)| *h)
    }

    pub fn is_dismissed8(&self) -> bool {
        self.dismissed
    }

    /// Detents the selection moved to, in order. Only
    /// changes are recorded; re-selecting the current
    /// detent counts as a successful selection but adds
    /// no history entry.
    pub fn selection_history8(&self) -> &[Detent8] {
        &self.selection_history
    }

    /// How many selections have landed on a detent,
    /// including re-selections of the current detent.
    pub fn successful_selections8(&self) -> usize {
        self.successful_selections
    }

    pub fn set_largest_undimmed8(&mut self, detent: Option<Detent8>) {
        self.largest_undimmed = detent;
    }

    pub fn largest_undimmed8(&self) -> Option<Detent8> {
        self.largest_undimmed
    }

    /// True while the presenting view stays interactive:
    /// the sheet is dismissed, or the selected detent
    /// resolves at or below the largest undimmed detent.
    /// With no undimmed detent set, the background is
    /// dimmed and inert.
    pub fn background_interactive8(&self) -> bool {
        if self.dismissed {
            return true;
        }
        let (Some(selected_height), Some(undimmed)) =
            (self.selected_height8(), self.largest_undimmed)
        else {
            return false;
        };
        selected_height
            <= undimmed.resolved_height8(self.container_height, self.top_gap) + DETENT_EPSILON8
    }

    pub fn set_interactive_dismiss_disabled8(&mut self, disabled: bool) {
        self.interactive_dismiss_disabled = disabled;
    }

    pub fn interactive_dismiss_disabled8(&self) -> bool {
        self.interactive_dismiss_disabled
    }

    fn index_of8(&self, detent: Detent8) -> Option<usize> {
        let height = detent.resolved_height8(self.container_height, self.top_gap);
        self.detents
            .iter()
            .position(|(_, h)| (h - height).abs() <= DETENT_EPSILON8)
    }

    fn land_on8(&mut self, index: usize) -> Detent8 {
        let detent = self.detents[index].0;
        if self.dismissed || self.selected != Some(index) {
            self.selection_history.push(detent);
        }
        self.selected = Some(index);
        self.dismissed = false;
        self.successful_selections += 1;
        detent
    }

    /// Select a detent programmatically. Succeeds (and
    /// re-presents a dismissed sheet) when the detent
    /// resolves within `DETENT_EPSILON8` of a configured
    /// detent.
    pub fn select8(&mut self, detent: Detent8) -> bool {
        match self.index_of8(detent) {
            Some(index) => {
                self.land_on8(index);
                true
            }
            None => false,
        }
    }

    /// Finish a drag at sheet `height` with release
    /// `velocity` (positive = flicking up). The sheet
    /// snaps to the detent nearest `height`; a flick at
    /// or beyond `FLICK_VELOCITY8` steps one detent
    /// further in the flick direction. A downward flick
    /// whose nearest detent is the smallest dismisses
    /// the sheet, unless interactive dismissal is
    /// disabled, in which case it rests at the smallest
    /// detent.
    pub fn drag_to8(&mut self, height: f64, velocity: f64) -> DragOutcome8 {
        if self.detents.is_empty() {
            return DragOutcome8::NoDetents;
        }
        let height = finite_nonnegative(height);
        let velocity = if velocity.is_finite() { velocity } else { 0.0 };
        let nearest = self
            .detents
            .iter()
            .enumerate()
            .min_by(|(_, (_, a)), (_, (_, b))| {
                (a - height)
                    .abs()
                    .partial_cmp(&(b - height).abs())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(index, _)| index)
            .unwrap_or(0);
        let last = self.detents.len() - 1;
        if velocity <= -FLICK_VELOCITY8 && nearest == 0 {
            if self.interactive_dismiss_disabled {
                return DragOutcome8::Selected(self.land_on8(0));
            }
            self.dismissed = true;
            return DragOutcome8::Dismissed;
        }
        let target = if velocity >= FLICK_VELOCITY8 {
            (nearest + 1).min(last)
        } else if velocity <= -FLICK_VELOCITY8 {
            nearest.saturating_sub(1)
        } else {
            nearest
        };
        DragOutcome8::Selected(self.land_on8(target))
    }

    /// Dismiss programmatically. Programmatic dismissal
    /// is not an interactive dismissal, so the
    /// interactive-dismiss flag does not block it.
    /// Returns false when already dismissed.
    pub fn dismiss8(&mut self) -> bool {
        if self.dismissed {
            return false;
        }
        self.dismissed = true;
        true
    }

    /// Present the sheet at its smallest detent.
    /// Returns false when no detents exist.
    pub fn present8(&mut self) -> bool {
        if self.detents.is_empty() {
            return false;
        }
        self.land_on8(0);
        true
    }
}

// ---------------------------------------------------------------------
// Toolbar placement
// ---------------------------------------------------------------------

/// Where a toolbar item wants to sit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement8 {
    NavigationBarLeading,
    NavigationBarTrailing,
    Principal,
    BottomBar,
    Keyboard,
    /// Resolves to `NavigationBarTrailing`.
    Automatic,
}

impl Placement8 {
    pub fn resolved8(&self) -> Placement8 {
        match self {
            Placement8::Automatic => Placement8::NavigationBarTrailing,
            other => *other,
        }
    }
}

/// How the navigation title is displayed. An inline
/// title reserves its width in the bar; a large title
/// lives below the bar and reserves nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleDisplayMode8 {
    Inline,
    Large,
}

/// One toolbar item. Higher `priority` survives
/// overflow longer.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolbarItem8 {
    pub id: String,
    pub placement: Placement8,
    pub width: f64,
    pub priority: i32,
}

impl ToolbarItem8 {
    pub fn new8(id: &str, placement: Placement8, width: f64, priority: i32) -> Self {
        Self {
            id: id.to_string(),
            placement,
            width: finite_nonnegative(width),
            priority,
        }
    }
}

/// The inputs a toolbar layout is resolved against.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToolbarContext8 {
    pub available_width: f64,
    pub title_width: f64,
    pub keyboard_visible: bool,
    pub title_mode: TitleDisplayMode8,
}

impl ToolbarContext8 {
    pub fn new8(available_width: f64, title_width: f64) -> Self {
        Self {
            available_width: finite_nonnegative(available_width),
            title_width: finite_nonnegative(title_width),
            keyboard_visible: false,
            title_mode: TitleDisplayMode8::Inline,
        }
    }
}

/// A toolbar item with its resolved x offset.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedToolbarItem8 {
    pub id: String,
    pub placement: Placement8,
    pub x: f64,
    pub width: f64,
}

/// A resolved toolbar layout.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolbarLayout8 {
    /// Leading items in input order, x ascending.
    pub leading: Vec<PlacedToolbarItem8>,
    /// Trailing items in input order; the first item is
    /// the rightmost.
    pub trailing: Vec<PlacedToolbarItem8>,
    /// The winning principal item, centered, when one
    /// was declared.
    pub principal: Option<PlacedToolbarItem8>,
    /// Width reserved in the center: the principal
    /// item's width, else the title width for an inline
    /// title, else 0 for a large title.
    pub principal_reserved_width: f64,
    /// X of the centered principal reservation.
    pub principal_x: f64,
    /// Bottom-bar items in input order, evenly spaced.
    pub bottom_bar: Vec<PlacedToolbarItem8>,
    /// Keyboard items in input order; empty unless the
    /// keyboard is visible.
    pub keyboard: Vec<PlacedToolbarItem8>,
    /// Items pushed out of the bar, lowest priority
    /// first (ties in input order).
    pub overflow: Vec<ToolbarItem8>,
}

impl ToolbarLayout8 {
    pub fn overflow_ids8(&self) -> Vec<&str> {
        self.overflow.iter().map(|item| item.id.as_str()).collect()
    }

    pub fn placed8(&self, id: &str) -> Option<&PlacedToolbarItem8> {
        self.leading
            .iter()
            .chain(self.trailing.iter())
            .chain(self.principal.iter())
            .chain(self.bottom_bar.iter())
            .chain(self.keyboard.iter())
            .find(|item| item.id == id)
    }
}

fn group_width8(items: &[(usize, &ToolbarItem8)]) -> f64 {
    if items.is_empty() {
        return 0.0;
    }
    items.iter().map(|(_, item)| item.width).sum::<f64>()
        + TOOLBAR_SPACING8 * (items.len() - 1) as f64
}

/// Resolve a toolbar layout against a full context.
/// Leading, trailing, and the principal reservation
/// share `available_width`; overflow removes the
/// lowest-priority trailing items first (the last
/// declared among ties), then leading items the same
/// way, until the bar fits. The principal item is the
/// highest-priority `Principal` item (earliest among
/// ties); other principal items go to overflow.
pub fn resolve_toolbar_ctx8(items: &[ToolbarItem8], ctx: &ToolbarContext8) -> ToolbarLayout8 {
    let available = finite_nonnegative(ctx.available_width);
    let indexed: Vec<(usize, &ToolbarItem8)> = items.iter().enumerate().collect();
    let mut leading: Vec<(usize, &ToolbarItem8)> = Vec::new();
    let mut trailing: Vec<(usize, &ToolbarItem8)> = Vec::new();
    let mut principals: Vec<(usize, &ToolbarItem8)> = Vec::new();
    let mut bottom: Vec<(usize, &ToolbarItem8)> = Vec::new();
    let mut keyboard: Vec<(usize, &ToolbarItem8)> = Vec::new();
    for entry in indexed {
        match entry.1.placement.resolved8() {
            Placement8::NavigationBarLeading => leading.push(entry),
            Placement8::NavigationBarTrailing => trailing.push(entry),
            Placement8::Principal => principals.push(entry),
            Placement8::BottomBar => bottom.push(entry),
            Placement8::Keyboard => {
                if ctx.keyboard_visible {
                    keyboard.push(entry);
                }
            }
            Placement8::Automatic => unreachable!("resolved above"),
        }
    }

    let mut overflow: Vec<(usize, &ToolbarItem8)> = Vec::new();
    let principal_entry = principals
        .iter()
        .max_by(|a, b| a.1.priority.cmp(&b.1.priority).then(b.0.cmp(&a.0)))
        .copied();
    for entry in principals {
        if Some(entry.0) != principal_entry.map(|(index, _)| index) {
            overflow.push(entry);
        }
    }
    let principal_reserved_width = match principal_entry {
        Some((_, item)) => item.width,
        None => match ctx.title_mode {
            TitleDisplayMode8::Inline => finite_nonnegative(ctx.title_width),
            TitleDisplayMode8::Large => 0.0,
        },
    };

    let bar_total = |leading: &[(usize, &ToolbarItem8)], trailing: &[(usize, &ToolbarItem8)]| {
        let groups = (!leading.is_empty()) as usize
            + (!trailing.is_empty()) as usize
            + (principal_reserved_width > 0.0) as usize;
        let gaps = if groups > 1 {
            TOOLBAR_SPACING8 * (groups - 1) as f64
        } else {
            0.0
        };
        group_width8(leading) + group_width8(trailing) + principal_reserved_width + gaps
    };
    while bar_total(&leading, &trailing) > available {
        let victim_group = if !trailing.is_empty() {
            &mut trailing
        } else if !leading.is_empty() {
            &mut leading
        } else {
            break;
        };
        let victim = victim_group
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                a.1.priority.cmp(&b.1.priority).then(b.0.cmp(&a.0))
            })
            .map(|(position, _)| position)
            .unwrap_or(0);
        overflow.push(victim_group.remove(victim));
    }
    overflow.sort_by(|a, b| a.1.priority.cmp(&b.1.priority).then(a.0.cmp(&b.0)));

    let mut placed_leading = Vec::new();
    let mut x = 0.0;
    for (_, item) in &leading {
        placed_leading.push(PlacedToolbarItem8 {
            id: item.id.clone(),
            placement: Placement8::NavigationBarLeading,
            x,
            width: item.width,
        });
        x += item.width + TOOLBAR_SPACING8;
    }

    let mut placed_trailing = Vec::new();
    let mut right = available;
    for (_, item) in &trailing {
        let item_x = right - item.width;
        placed_trailing.push(PlacedToolbarItem8 {
            id: item.id.clone(),
            placement: Placement8::NavigationBarTrailing,
            x: item_x,
            width: item.width,
        });
        right = item_x - TOOLBAR_SPACING8;
    }

    let principal_x = ((available - principal_reserved_width) / 2.0).max(0.0);
    let principal = principal_entry.map(|(_, item)| PlacedToolbarItem8 {
        id: item.id.clone(),
        placement: Placement8::Principal,
        x: principal_x,
        width: item.width,
    });

    let bottom_total: f64 = bottom.iter().map(|(_, item)| item.width).sum();
    let bottom_gap = if bottom.is_empty() {
        0.0
    } else {
        ((available - bottom_total) / (bottom.len() + 1) as f64).max(0.0)
    };
    let mut placed_bottom = Vec::new();
    let mut x = bottom_gap;
    for (_, item) in &bottom {
        placed_bottom.push(PlacedToolbarItem8 {
            id: item.id.clone(),
            placement: Placement8::BottomBar,
            x,
            width: item.width,
        });
        x += item.width + bottom_gap;
    }

    let mut placed_keyboard = Vec::new();
    let mut x = 0.0;
    for (_, item) in &keyboard {
        placed_keyboard.push(PlacedToolbarItem8 {
            id: item.id.clone(),
            placement: Placement8::Keyboard,
            x,
            width: item.width,
        });
        x += item.width + TOOLBAR_SPACING8;
    }

    ToolbarLayout8 {
        leading: placed_leading,
        trailing: placed_trailing,
        principal,
        principal_reserved_width,
        principal_x,
        bottom_bar: placed_bottom,
        keyboard: placed_keyboard,
        overflow: overflow.into_iter().map(|(_, item)| item.clone()).collect(),
    }
}

/// Resolve a toolbar layout with an inline title and
/// no keyboard: the common navigation-bar case.
pub fn resolve_toolbar8(
    items: &[ToolbarItem8],
    available_width: f64,
    title_width: f64,
) -> ToolbarLayout8 {
    resolve_toolbar_ctx8(items, &ToolbarContext8::new8(available_width, title_width))
}

// ---------------------------------------------------------------------
// Scroll snapping with safe-area insets
// ---------------------------------------------------------------------

/// How snap targets are derived.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapMode8 {
    /// Targets are row tops aligned to the safe-area top.
    ViewAligned,
    /// Targets are multiples of the effective viewport.
    Paging,
}

/// Where a scrolled-to row lands in the safe viewport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollAnchor8 {
    Top,
    Center,
    Bottom,
}

/// Scroll snapping over variable-height rows. Offsets
/// are content coordinates at the viewport's top edge,
/// as in round 5's `ScrollTracker6`. The safe-visible
/// content interval at offset `o` is
/// `[o + safe_area_top, o + viewport - safe_area_bottom]`.
#[derive(Debug, Clone, PartialEq)]
pub struct ScrollSnap8 {
    row_heights: Vec<f64>,
    viewport_height: f64,
    safe_area_top: f64,
    safe_area_bottom: f64,
    mode: SnapMode8,
}

impl ScrollSnap8 {
    /// Heights and insets are sanitized: negative or
    /// non-finite values become 0.
    pub fn new8(
        row_heights: Vec<f64>,
        viewport_height: f64,
        safe_area_top: f64,
        safe_area_bottom: f64,
        mode: SnapMode8,
    ) -> Self {
        Self {
            row_heights: row_heights.into_iter().map(finite_nonnegative).collect(),
            viewport_height: finite_nonnegative(viewport_height),
            safe_area_top: finite_nonnegative(safe_area_top),
            safe_area_bottom: finite_nonnegative(safe_area_bottom),
            mode,
        }
    }

    pub fn content_height8(&self) -> f64 {
        self.row_heights.iter().sum()
    }

    /// Viewport height inside the safe area.
    pub fn effective_viewport8(&self) -> f64 {
        (self.viewport_height - self.safe_area_top - self.safe_area_bottom).max(0.0)
    }

    /// Smallest resting offset: content rests below the
    /// top inset.
    pub fn min_offset8(&self) -> f64 {
        -self.safe_area_top
    }

    /// Largest resting offset: the content bottom
    /// aligns with the safe-area bottom.
    pub fn max_offset8(&self) -> f64 {
        (self.content_height8() - self.viewport_height + self.safe_area_bottom)
            .max(self.min_offset8())
    }

    pub fn row_top8(&self, row: usize) -> Option<f64> {
        if row >= self.row_heights.len() {
            return None;
        }
        Some(self.row_heights[..row].iter().sum())
    }

    /// Every snap target, ascending, deduplicated, and
    /// inside the resting range. View-aligned targets
    /// are row tops shifted by the top inset, plus the
    /// maximum offset so the end of the content is
    /// reachable; paging targets step by the effective
    /// viewport from the minimum offset.
    pub fn snap_targets8(&self) -> Vec<f64> {
        let min = self.min_offset8();
        let max = self.max_offset8();
        let mut targets: Vec<f64> = Vec::new();
        match self.mode {
            SnapMode8::ViewAligned => {
                for row in 0..self.row_heights.len() {
                    if let Some(top) = self.row_top8(row) {
                        targets.push((top - self.safe_area_top).clamp(min, max));
                    }
                }
                targets.push(max);
            }
            SnapMode8::Paging => {
                let page = self.effective_viewport8();
                if page <= 0.0 {
                    targets.push(min);
                } else {
                    let mut target = min;
                    while target < max {
                        targets.push(target);
                        target += page;
                    }
                    targets.push(max);
                }
            }
        }
        targets.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        targets.dedup_by(|a, b| (*a - *b).abs() <= DETENT_EPSILON8);
        if targets.is_empty() {
            targets.push(min);
        }
        targets
    }

    /// The offset the scroll view rests at after a
    /// release at `offset` with `velocity` (positive =
    /// scrolling toward the content end). The offset is
    /// projected by `velocity * SNAP_PROJECTION_SECONDS8`
    /// and snapped to the nearest target; ties break
    /// toward the velocity direction.
    pub fn snap_offset8(&self, offset: f64, velocity: f64) -> f64 {
        let offset = if offset.is_finite() { offset } else { self.min_offset8() };
        let velocity = if velocity.is_finite() { velocity } else { 0.0 };
        let projected = offset + velocity * SNAP_PROJECTION_SECONDS8;
        let targets = self.snap_targets8();
        let mut best = targets[0];
        let mut best_distance = (best - projected).abs();
        for target in &targets[1..] {
            let distance = (target - projected).abs();
            let closer = distance < best_distance - DETENT_EPSILON8;
            let tie_toward_velocity = (distance - best_distance).abs() <= DETENT_EPSILON8
                && ((velocity > 0.0 && *target > best) || (velocity < 0.0 && *target < best));
            if closer || tie_toward_velocity {
                best = *target;
                best_distance = distance;
            }
        }
        best.clamp(self.min_offset8(), self.max_offset8())
    }

    /// Rows intersecting the safe-visible interval at
    /// `offset` (clamped to the resting range), as
    /// (first, last) inclusive indices.
    pub fn visible_rows8(&self, offset: f64) -> Option<(usize, usize)> {
        if self.row_heights.is_empty() {
            return None;
        }
        let offset = if offset.is_finite() {
            offset.clamp(self.min_offset8(), self.max_offset8())
        } else {
            self.min_offset8()
        };
        let view_top = offset + self.safe_area_top;
        let view_bottom = offset + self.viewport_height - self.safe_area_bottom;
        let mut first = None;
        let mut last = None;
        let mut top = 0.0;
        for (row, height) in self.row_heights.iter().enumerate() {
            let bottom = top + height;
            if bottom > view_top && top < view_bottom {
                if first.is_none() {
                    first = Some(row);
                }
                last = Some(row);
            }
            top = bottom;
        }
        match (first, last) {
            (Some(f), Some(l)) => Some((f, l)),
            _ => None,
        }
    }

    /// The resting offset that places `row` at `anchor`
    /// inside the safe viewport, clamped to the resting
    /// range.
    pub fn scroll_to_row8(&self, row: usize, anchor: ScrollAnchor8) -> Option<f64> {
        let top = self.row_top8(row)?;
        let height = self.row_heights[row];
        let effective = self.effective_viewport8();
        let target = match anchor {
            ScrollAnchor8::Top => top - self.safe_area_top,
            ScrollAnchor8::Center => top + height / 2.0 - self.safe_area_top - effective / 2.0,
            ScrollAnchor8::Bottom => top + height - self.safe_area_top - effective,
        };
        Some(target.clamp(self.min_offset8(), self.max_offset8()))
    }
}

// ---------------------------------------------------------------------
// Focus sections
// ---------------------------------------------------------------------

/// One focus section: ordered focusable ids and the id
/// focus lands on when the section is entered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FocusSection8 {
    pub id: String,
    pub focusable_ids: Vec<String>,
    pub default_focus: Option<String>,
}

impl FocusSection8 {
    pub fn new8(id: &str, focusable_ids: Vec<&str>, default_focus: Option<&str>) -> Self {
        Self {
            id: id.to_string(),
            focusable_ids: focusable_ids.into_iter().map(str::to_string).collect(),
            default_focus: default_focus.map(str::to_string),
        }
    }
}

/// Sectioned focus traversal. Stepping past a
/// section's last enabled id lands on the next
/// section's default focus (or its first enabled id);
/// stepping before a section's first enabled id lands
/// on the previous section's default focus (or its
/// last enabled id). Sections with no enabled ids are
/// skipped. Without wraparound, movement at either end
/// stays put.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FocusSections8 {
    sections: Vec<FocusSection8>,
    disabled: Vec<String>,
    current: Option<(usize, usize)>,
    wraparound: bool,
}

impl FocusSections8 {
    pub fn new8(sections: Vec<FocusSection8>, wraparound: bool) -> Self {
        Self {
            sections,
            disabled: Vec::new(),
            current: None,
            wraparound,
        }
    }

    pub fn sections8(&self) -> &[FocusSection8] {
        &self.sections
    }

    pub fn wraparound8(&self) -> bool {
        self.wraparound
    }

    pub fn is_disabled8(&self, id: &str) -> bool {
        self.disabled.iter().any(|d| d == id)
    }

    /// The focused id, when focus is held.
    pub fn focused8(&self) -> Option<&str> {
        self.current
            .and_then(|(section, index)| self.sections.get(section)?.focusable_ids.get(index))
            .map(String::as_str)
    }

    pub fn focused_section8(&self) -> Option<&str> {
        self.current
            .and_then(|(section, _)| self.sections.get(section))
            .map(|section| section.id.as_str())
    }

    /// The (section, index) focus lands on when entering
    /// a section forward: its default focus when that id
    /// is present and enabled, else its first enabled
    /// id.
    fn entry_forward8(&self, section: usize) -> Option<(usize, usize)> {
        let data = self.sections.get(section)?;
        if let Some(default) = &data.default_focus {
            if let Some(index) = data
                .focusable_ids
                .iter()
                .position(|id| id == default && !self.is_disabled8(id))
            {
                return Some((section, index));
            }
        }
        data.focusable_ids
            .iter()
            .position(|id| !self.is_disabled8(id))
            .map(|index| (section, index))
    }

    /// The (section, index) focus lands on when entering
    /// a section backward: its default focus when
    /// usable, else its last enabled id.
    fn entry_backward8(&self, section: usize) -> Option<(usize, usize)> {
        let data = self.sections.get(section)?;
        if let Some(default) = &data.default_focus {
            if let Some(index) = data
                .focusable_ids
                .iter()
                .position(|id| id == default && !self.is_disabled8(id))
            {
                return Some((section, index));
            }
        }
        data.focusable_ids
            .iter()
            .rposition(|id| !self.is_disabled8(id))
            .map(|index| (section, index))
    }

    fn land8(&mut self, target: Option<(usize, usize)>) -> Option<&str> {
        if let Some(target) = target {
            self.current = Some(target);
        }
        self.focused8()
    }

    /// Jump focus to a section's default focus (or its
    /// first enabled id). Returns `None` and leaves
    /// focus unchanged when the section is unknown or
    /// has no enabled ids.
    pub fn focus_section8(&mut self, section_id: &str) -> Option<&str> {
        let section = self.sections.iter().position(|s| s.id == section_id)?;
        let target = self.entry_forward8(section)?;
        self.land8(Some(target))
    }

    /// Focus a specific id. False when the id is unknown
    /// or disabled.
    pub fn focus_id8(&mut self, id: &str) -> bool {
        if self.is_disabled8(id) {
            return false;
        }
        for (section, data) in self.sections.iter().enumerate() {
            if let Some(index) = data.focusable_ids.iter().position(|f| f == id) {
                self.current = Some((section, index));
                return true;
            }
        }
        false
    }

    /// Move focus forward: next enabled id in the
    /// section, else the next section's entry. From no
    /// focus, enters the first section that has an
    /// enabled id. At the very end, wraps when
    /// wraparound is on and stays otherwise.
    pub fn focus_next8(&mut self) -> Option<&str> {
        let target = match self.current {
            None => (0..self.sections.len()).find_map(|s| self.entry_forward8(s)),
            Some((section, index)) => {
                let data = &self.sections[section];
                let within = data.focusable_ids[index + 1..]
                    .iter()
                    .position(|id| !self.is_disabled8(id))
                    .map(|offset| (section, index + 1 + offset));
                match within {
                    Some(target) => Some(target),
                    None => {
                        let next = (section + 1..self.sections.len())
                            .find_map(|s| self.entry_forward8(s));
                        match next {
                            Some(target) => Some(target),
                            None if self.wraparound => {
                                (0..=section).find_map(|s| self.entry_forward8(s))
                            }
                            None => None,
                        }
                    }
                }
            }
        };
        self.land8(target)
    }

    /// Move focus backward: previous enabled id in the
    /// section, else the previous section's entry. From
    /// no focus, enters the last section that has an
    /// enabled id. At the very start, wraps when
    /// wraparound is on and stays otherwise.
    pub fn focus_previous8(&mut self) -> Option<&str> {
        let target = match self.current {
            None => (0..self.sections.len())
                .rev()
                .find_map(|s| self.entry_backward8(s)),
            Some((section, index)) => {
                let data = &self.sections[section];
                let within = data.focusable_ids[..index]
                    .iter()
                    .rposition(|id| !self.is_disabled8(id))
                    .map(|found| (section, found));
                match within {
                    Some(target) => Some(target),
                    None => {
                        let previous = (0..section)
                            .rev()
                            .find_map(|s| self.entry_backward8(s));
                        match previous {
                            Some(target) => Some(target),
                            None if self.wraparound => (section..self.sections.len())
                                .rev()
                                .find_map(|s| self.entry_backward8(s)),
                            None => None,
                        }
                    }
                }
            }
        };
        self.land8(target)
    }

    /// Enable or disable an id. Disabling the focused id
    /// moves focus forward to the next enabled id
    /// (crossing sections, honoring wraparound), or
    /// resigns when nothing enabled remains.
    pub fn set_disabled8(&mut self, id: &str, disabled: bool) {
        if disabled {
            if !self.is_disabled8(id) {
                self.disabled.push(id.to_string());
            }
            if self.focused8() == Some(id) {
                let before = self.current;
                self.focus_next8();
                if self.current == before {
                    self.current = None;
                }
            }
        } else {
            self.disabled.retain(|d| d != id);
        }
    }

    pub fn resign8(&mut self) {
        self.current = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detent_heights_resolve_and_clamp() {
        assert_eq!(Detent8::Medium.resolved_height8(800.0, 40.0), 400.0);
        assert_eq!(Detent8::Large.resolved_height8(800.0, 40.0), 760.0);
        assert_eq!(Detent8::Fraction(0.25).resolved_height8(800.0, 40.0), 200.0);
        // Fractions clamp to 0.1..=1.0, heights to the container.
        assert_eq!(Detent8::Fraction(0.01).resolved_height8(800.0, 40.0), 80.0);
        assert_eq!(Detent8::Fraction(2.0).resolved_height8(800.0, 40.0), 800.0);
        assert_eq!(Detent8::Height(900.0).resolved_height8(800.0, 40.0), 800.0);
        assert_eq!(Detent8::Height(-5.0).resolved_height8(800.0, 40.0), 0.0);
    }

    #[test]
    fn detents_dedupe_sort_and_gate_background() {
        let mut selector = DetentSelector8::new8(
            vec![
                Detent8::Large,
                Detent8::Height(400.5), // within epsilon of Medium
                Detent8::Medium,
                Detent8::Fraction(0.25),
            ],
            800.0,
            40.0,
        );
        let heights: Vec<f64> = selector.detents8().iter().map(|(_, h)| *h).collect();
        assert_eq!(heights, vec![200.0, 400.0, 760.0]);
        assert_eq!(selector.selected8(), Some(Detent8::Fraction(0.25)));
        assert_eq!(selector.successful_selections8(), 0);

        selector.set_largest_undimmed8(Some(Detent8::Medium));
        assert!(selector.background_interactive8());
        assert!(selector.select8(Detent8::Large));
        assert!(!selector.background_interactive8());
        assert!(selector.select8(Detent8::Height(400.0)));
        assert!(selector.background_interactive8());
        assert_eq!(
            selector.selection_history8(),
            &[Detent8::Large, Detent8::Medium]
        );
        // A detent outside the set is refused.
        assert!(!selector.select8(Detent8::Fraction(0.75)));
        assert_eq!(selector.selected8(), Some(Detent8::Medium));
    }

    #[test]
    fn drag_snaps_nearest_with_velocity_bias() {
        let mut selector = DetentSelector8::new8(
            vec![Detent8::Fraction(0.25), Detent8::Medium, Detent8::Large],
            800.0,
            40.0,
        );
        // Slow drag rests at the nearest detent.
        assert_eq!(
            selector.drag_to8(430.0, 0.0),
            DragOutcome8::Selected(Detent8::Medium)
        );
        // Fast flick up steps past the nearest detent.
        assert_eq!(
            selector.drag_to8(430.0, 900.0),
            DragOutcome8::Selected(Detent8::Large)
        );
        // Fast flick down steps below the nearest detent.
        assert_eq!(
            selector.drag_to8(430.0, -900.0),
            DragOutcome8::Selected(Detent8::Fraction(0.25))
        );
        // Flicking up at the top stays at the top.
        selector.select8(Detent8::Large);
        assert_eq!(
            selector.drag_to8(770.0, 900.0),
            DragOutcome8::Selected(Detent8::Large)
        );
    }

    #[test]
    fn flick_down_at_smallest_dismisses_unless_disabled() {
        let mut selector = DetentSelector8::new8(
            vec![Detent8::Fraction(0.25), Detent8::Medium],
            800.0,
            40.0,
        );
        assert_eq!(selector.drag_to8(210.0, -900.0), DragOutcome8::Dismissed);
        assert!(selector.is_dismissed8());
        assert_eq!(selector.selected8(), None);
        assert!(selector.background_interactive8());

        assert!(selector.present8());
        selector.set_interactive_dismiss_disabled8(true);
        assert_eq!(
            selector.drag_to8(210.0, -900.0),
            DragOutcome8::Selected(Detent8::Fraction(0.25))
        );
        assert!(!selector.is_dismissed8());
        // Programmatic dismissal still works.
        assert!(selector.dismiss8());
        assert!(!selector.dismiss8());
        // Selecting re-presents.
        assert!(selector.select8(Detent8::Medium));
        assert_eq!(selector.selected8(), Some(Detent8::Medium));
    }

    #[test]
    fn twenty_one_selections_all_land() {
        let mut selector = DetentSelector8::new8(
            vec![Detent8::Fraction(0.25), Detent8::Medium, Detent8::Large],
            800.0,
            40.0,
        );
        let cycle = [Detent8::Medium, Detent8::Large, Detent8::Fraction(0.25)];
        for step in 0..21 {
            let expected = cycle[step % 3];
            match step % 2 {
                0 => assert!(selector.select8(expected)),
                _ => {
                    let height = expected.resolved_height8(800.0, 40.0);
                    assert_eq!(
                        selector.drag_to8(height, 0.0),
                        DragOutcome8::Selected(expected)
                    );
                }
            }
            assert_eq!(selector.selected8(), Some(expected));
        }
        assert_eq!(selector.successful_selections8(), 21);
        assert_eq!(selector.selection_history8().len(), 21);
    }

    fn item(id: &str, placement: Placement8, width: f64, priority: i32) -> ToolbarItem8 {
        ToolbarItem8::new8(id, placement, width, priority)
    }

    #[test]
    fn toolbar_places_leading_trailing_and_principal() {
        let items = vec![
            item("back", Placement8::NavigationBarLeading, 40.0, 10),
            item("menu", Placement8::NavigationBarLeading, 40.0, 5),
            item("share", Placement8::NavigationBarTrailing, 40.0, 10),
            item("edit", Placement8::Automatic, 40.0, 5),
            item("logo", Placement8::Principal, 100.0, 1),
        ];
        let layout = resolve_toolbar8(&items, 400.0, 120.0);
        assert_eq!(layout.placed8("back").unwrap().x, 0.0);
        assert_eq!(layout.placed8("menu").unwrap().x, 48.0);
        // Trailing runs right to left: share is rightmost.
        assert_eq!(layout.placed8("share").unwrap().x, 360.0);
        assert_eq!(layout.placed8("edit").unwrap().x, 312.0);
        assert_eq!(
            layout.placed8("edit").unwrap().placement,
            Placement8::NavigationBarTrailing
        );
        // The principal item centers and overrides the title width.
        assert_eq!(layout.principal_reserved_width, 100.0);
        assert_eq!(layout.principal.unwrap().x, 150.0);
        assert!(layout.overflow.is_empty());
    }

    #[test]
    fn toolbar_overflow_removes_lowest_priority_first() {
        let items = vec![
            item("back", Placement8::NavigationBarLeading, 100.0, 10),
            item("menu", Placement8::NavigationBarLeading, 100.0, 1),
            item("share", Placement8::NavigationBarTrailing, 100.0, 10),
            item("edit", Placement8::NavigationBarTrailing, 100.0, 2),
            item("more", Placement8::NavigationBarTrailing, 100.0, 3),
        ];
        // Groups need 208 + 316 + 80 title + gaps > 400.
        // Trailing overflows first, lowest priority
        // first: edit (2), more (3), then share (10)
        // before leading is touched.
        let layout = resolve_toolbar8(&items, 400.0, 80.0);
        assert_eq!(layout.overflow_ids8(), vec!["edit", "more", "share"]);
        assert_eq!(layout.placed8("back").unwrap().x, 0.0);
        assert_eq!(layout.placed8("menu").unwrap().x, 108.0);
        assert_eq!(layout.principal_reserved_width, 80.0);
        assert_eq!(layout.principal_x, 160.0);
        assert!(layout.placed8("edit").is_none());

        // With no trailing items left to shed, leading
        // overflows lowest-priority first.
        let items = vec![
            item("back", Placement8::NavigationBarLeading, 100.0, 10),
            item("menu", Placement8::NavigationBarLeading, 100.0, 1),
            item("filter", Placement8::NavigationBarLeading, 100.0, 5),
        ];
        let layout = resolve_toolbar8(&items, 250.0, 80.0);
        assert_eq!(layout.overflow_ids8(), vec!["menu", "filter"]);
        assert_eq!(layout.placed8("back").unwrap().x, 0.0);
    }

    #[test]
    fn toolbar_bottom_bar_keyboard_and_large_title() {
        let items = vec![
            item("a", Placement8::BottomBar, 40.0, 1),
            item("b", Placement8::BottomBar, 40.0, 1),
            item("c", Placement8::BottomBar, 40.0, 1),
            item("done", Placement8::Keyboard, 60.0, 1),
            item("back", Placement8::NavigationBarLeading, 100.0, 1),
        ];
        let mut ctx = ToolbarContext8::new8(400.0, 200.0);
        ctx.title_mode = TitleDisplayMode8::Large;
        let layout = resolve_toolbar_ctx8(&items, &ctx);
        // Large title reserves nothing; keyboard hidden.
        assert_eq!(layout.principal_reserved_width, 0.0);
        assert!(layout.keyboard.is_empty());
        // Bottom bar: (400 - 120) / 4 = 70 gaps.
        assert_eq!(layout.placed8("a").unwrap().x, 70.0);
        assert_eq!(layout.placed8("b").unwrap().x, 180.0);
        assert_eq!(layout.placed8("c").unwrap().x, 290.0);

        ctx.keyboard_visible = true;
        ctx.title_mode = TitleDisplayMode8::Inline;
        let layout = resolve_toolbar_ctx8(&items, &ctx);
        assert_eq!(layout.principal_reserved_width, 200.0);
        assert_eq!(layout.placed8("done").unwrap().x, 0.0);
    }

    #[test]
    fn scroll_snap_view_aligned_targets_shift_with_insets() {
        let snap = ScrollSnap8::new8(
            vec![100.0, 50.0, 200.0, 100.0],
            200.0,
            20.0,
            10.0,
            SnapMode8::ViewAligned,
        );
        assert_eq!(snap.content_height8(), 450.0);
        assert_eq!(snap.effective_viewport8(), 170.0);
        assert_eq!(snap.min_offset8(), -20.0);
        assert_eq!(snap.max_offset8(), 260.0);
        // Row tops 0,100,150,350 shifted by the top
        // inset, clamped, plus the max offset.
        assert_eq!(snap.snap_targets8(), vec![-20.0, 80.0, 130.0, 260.0]);
        // Slow release snaps to the nearest target.
        assert_eq!(snap.snap_offset8(100.0, 0.0), 80.0);
        // Projection: 100 + 400*0.25 = 200 -> nearest 260.
        assert_eq!(snap.snap_offset8(100.0, 400.0), 260.0);
        // Projection down: 100 - 400*0.25 = 0 -> -20.
        assert_eq!(snap.snap_offset8(100.0, -400.0), -20.0);
        // Far past the end clamps to the last target.
        assert_eq!(snap.snap_offset8(10_000.0, 0.0), 260.0);
    }

    #[test]
    fn scroll_snap_paging_and_visible_rows() {
        let snap = ScrollSnap8::new8(
            vec![100.0, 50.0, 200.0, 100.0],
            200.0,
            20.0,
            10.0,
            SnapMode8::Paging,
        );
        // Pages step by the 170pt effective viewport
        // from -20, ending at the 260 max offset.
        assert_eq!(snap.snap_targets8(), vec![-20.0, 150.0, 260.0]);
        assert_eq!(snap.snap_offset8(60.0, 0.0), -20.0);
        assert_eq!(snap.snap_offset8(70.0, 0.0), 150.0);
        // At rest, safe-visible content is [0, 170):
        // rows 0, 1, and part of 2.
        assert_eq!(snap.visible_rows8(-20.0), Some((0, 2)));
        // At max offset the safe interval is [280, 450).
        assert_eq!(snap.visible_rows8(260.0), Some((2, 3)));
        // Offsets clamp into the resting range.
        assert_eq!(snap.visible_rows8(10_000.0), Some((2, 3)));
    }

    #[test]
    fn scroll_to_row_anchors_account_for_insets() {
        let snap = ScrollSnap8::new8(
            vec![100.0, 50.0, 200.0, 100.0],
            200.0,
            20.0,
            10.0,
            SnapMode8::ViewAligned,
        );
        // Row 2 spans 150..350.
        assert_eq!(snap.scroll_to_row8(2, ScrollAnchor8::Top), Some(130.0));
        assert_eq!(snap.scroll_to_row8(2, ScrollAnchor8::Center), Some(145.0));
        assert_eq!(snap.scroll_to_row8(2, ScrollAnchor8::Bottom), Some(160.0));
        // Row 0 top rests at the minimum offset.
        assert_eq!(snap.scroll_to_row8(0, ScrollAnchor8::Top), Some(-20.0));
        // Row 3 bottom clamps to the max offset.
        assert_eq!(snap.scroll_to_row8(3, ScrollAnchor8::Bottom), Some(260.0));
        assert_eq!(snap.scroll_to_row8(9, ScrollAnchor8::Top), None);
    }

    fn focus_tree8(wraparound: bool) -> FocusSections8 {
        FocusSections8::new8(
            vec![
                FocusSection8::new8("form", vec!["name", "email", "password"], Some("email")),
                FocusSection8::new8("actions", vec!["save", "cancel"], None),
                FocusSection8::new8("footer", vec!["help"], Some("help")),
            ],
            wraparound,
        )
    }

    #[test]
    fn focus_crosses_sections_at_the_default() {
        let mut focus = focus_tree8(false);
        // From nothing, next enters the first section at
        // its default, not its first id.
        assert_eq!(focus.focus_next8(), Some("email"));
        assert_eq!(focus.focused_section8(), Some("form"));
        assert_eq!(focus.focus_next8(), Some("password"));
        // Past the section end: next section's entry.
        assert_eq!(focus.focus_next8(), Some("save"));
        assert_eq!(focus.focus_next8(), Some("cancel"));
        assert_eq!(focus.focus_next8(), Some("help"));
        // No wraparound: stays at the end.
        assert_eq!(focus.focus_next8(), Some("help"));
        // Backward re-enters sections at their defaults.
        assert_eq!(focus.focus_previous8(), Some("cancel"));
        assert_eq!(focus.focus_previous8(), Some("save"));
        assert_eq!(focus.focus_previous8(), Some("email"));
        assert_eq!(focus.focus_previous8(), Some("name"));
        assert_eq!(focus.focus_previous8(), Some("name"));
    }

    #[test]
    fn focus_section_jump_disabled_and_wraparound() {
        let mut focus = focus_tree8(true);
        assert_eq!(focus.focus_section8("actions"), Some("save"));
        assert_eq!(focus.focus_section8("missing"), None);
        assert_eq!(focus.focused8(), Some("save"));

        // Disabled ids are skipped; a disabled default
        // falls back to the first enabled id.
        focus.set_disabled8("email", true);
        assert_eq!(focus.focus_section8("form"), Some("name"));
        assert_eq!(focus.focus_next8(), Some("password"));
        assert!(!focus.focus_id8("email"));

        // Wraparound crosses from the end back to the
        // first section's entry.
        assert!(focus.focus_id8("help"));
        assert_eq!(focus.focus_next8(), Some("name"));
        assert_eq!(focus.focus_previous8(), Some("help"));

        // Disabling the focused id moves focus onward.
        focus.set_disabled8("help", true);
        assert_eq!(focus.focused8(), Some("name"));
        focus.set_disabled8("help", false);
        assert!(focus.focus_id8("help"));
    }

    #[test]
    fn focus_resigns_when_everything_is_disabled() {
        let mut focus = focus_tree8(false);
        assert_eq!(focus.focus_next8(), Some("email"));
        for id in ["name", "email", "password", "save", "cancel", "help"] {
            focus.set_disabled8(id, true);
        }
        assert_eq!(focus.focused8(), None);
        assert_eq!(focus.focus_next8(), None);
        assert_eq!(focus.focus_section8("form"), None);
        focus.set_disabled8("save", false);
        assert_eq!(focus.focus_next8(), Some("save"));
        focus.resign8();
        assert_eq!(focus.focused8(), None);
        // From nothing, previous enters at the last
        // section with an enabled id.
        assert_eq!(focus.focus_previous8(), Some("save"));
    }
}
