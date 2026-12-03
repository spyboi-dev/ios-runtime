//! SwiftUI round 7: gesture composition, list layout
//! with section indexing, and text-field focus binding.
//!
//! Gestures: `GestureArena7` runs tap, long-press,
//! drag, magnification, and rotation recognizers over
//! one touch stream and resolves the relations SwiftUI
//! declares between them. Recognizers are exclusive by
//! default: the first to begin fails the rest.
//! `SimultaneousWith` lets both proceed (pinch and
//! rotate together). `RequiresFailureOf` holds a
//! recognizer back until the one it depends on fails,
//! which is how a single tap waits out the double-tap
//! window. A high-priority recognizer wins a same-event
//! race against a normal one. Time-driven outcomes (the
//! long-press deadline, the tap interval expiring) fire
//! through `tick7`, so a test can advance the clock
//! without inventing touches.
//!
//! Lists: `ListLayout7` indexes sections with header
//! and footer heights and rows with estimated heights
//! that measurements replace. It answers row offsets,
//! the row at an offset, visible ranges, sticky header
//! positions, and scroll-to offsets by anchor, all from
//! prefix sums, and refuses negative or NaN heights.
//!
//! Focus: `TextFieldFocus7` binds the round-5 focus
//! chain to external `@FocusState` keys. Tapping a
//! field focuses it and writes the external state;
//! writing the external state focuses the matching
//! field; submitting moves or resigns by submit label;
//! and a tree update that removes or disables the
//! focused field moves focus onward or resigns and
//! clears the external state.

use crate::round4::ViewSpec5;
use crate::round5::{focus_order6, FocusChain6};

// ---------------------------------------------------------------------
// Gestures
// ---------------------------------------------------------------------

/// A tap must finish within this time to count.
pub const TAP_MAX_DURATION_MS: u64 = 500;
/// A tap must stay within this distance of its start.
pub const TAP_MAX_DISTANCE: f64 = 10.0;
/// Consecutive taps of a multi-tap must start within
/// this gap of the previous tap's end.
pub const TAP_INTERVAL_MS: u64 = 350;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchPhase7 {
    Began,
    Moved,
    Ended,
    Cancelled,
}

/// One touch sample. `scale` and `rotation` carry the
/// pinch/rotate recognizers' readings (1.0 and 0.0 when
/// unused).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TouchEvent7 {
    pub time_ms: u64,
    pub phase: TouchPhase7,
    pub x: f64,
    pub y: f64,
    pub touch_count: u32,
    pub scale: f64,
    pub rotation: f64,
}

impl TouchEvent7 {
    pub fn new(time_ms: u64, phase: TouchPhase7, x: f64, y: f64) -> Self {
        Self {
            time_ms,
            phase,
            x,
            y,
            touch_count: 1,
            scale: 1.0,
            rotation: 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RecognizerKind7 {
    Tap { count: u8 },
    LongPress { min_duration_ms: u64, max_distance: f64 },
    Drag { min_distance: f64 },
    Magnification,
    Rotation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Priority7 {
    Normal,
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relation7 {
    SimultaneousWith,
    ExclusiveWith,
    RequiresFailureOf,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Recognizer7 {
    pub id: String,
    pub kind: RecognizerKind7,
    pub priority: Priority7,
    pub relations: Vec<(String, Relation7)>,
}

impl Recognizer7 {
    pub fn new(id: &str, kind: RecognizerKind7) -> Self {
        Self {
            id: id.to_string(),
            kind,
            priority: Priority7::Normal,
            relations: Vec::new(),
        }
    }

    pub fn high_priority(mut self) -> Self {
        self.priority = Priority7::High;
        self
    }

    pub fn relation(mut self, other: &str, relation: Relation7) -> Self {
        self.relations.push((other.to_string(), relation));
        self
    }

    fn relation_to(&self, other: &str) -> Option<Relation7> {
        self.relations
            .iter()
            .find(|(id, _)| id == other)
            .map(|(_, relation)| *relation)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GestureState7 {
    Possible,
    Began,
    Changed,
    Ended,
    Recognized,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GestureEvent7 {
    pub recognizer: String,
    pub state: GestureState7,
    pub time_ms: u64,
    pub translation: (f64, f64),
    pub scale: f64,
    pub rotation: f64,
}

#[derive(Debug, Clone)]
struct RecognizerRuntime7 {
    state: GestureState7,
    start_x: f64,
    start_y: f64,
    start_ms: u64,
    taps: u8,
    last_tap_end_ms: Option<u64>,
    /// Recognition earned but held by RequiresFailureOf.
    pending_recognition: bool,
    began: bool,
}

impl RecognizerRuntime7 {
    fn fresh() -> Self {
        Self {
            state: GestureState7::Possible,
            start_x: 0.0,
            start_y: 0.0,
            start_ms: 0,
            taps: 0,
            last_tap_end_ms: None,
            pending_recognition: false,
            began: false,
        }
    }

    fn terminal(&self) -> bool {
        matches!(
            self.state,
            GestureState7::Ended
                | GestureState7::Recognized
                | GestureState7::Failed
                | GestureState7::Cancelled
        )
    }
}

/// Runs a set of recognizers over one touch stream.
#[derive(Debug, Clone)]
pub struct GestureArena7 {
    recognizers: Vec<Recognizer7>,
    runtime: Vec<RecognizerRuntime7>,
    touching: bool,
}

impl GestureArena7 {
    pub fn new(recognizers: Vec<Recognizer7>) -> Self {
        let runtime = recognizers.iter().map(|_| RecognizerRuntime7::fresh()).collect();
        Self {
            recognizers,
            runtime,
            touching: false,
        }
    }

    pub fn state7(&self, id: &str) -> Option<GestureState7> {
        self.recognizers
            .iter()
            .position(|r| r.id == id)
            .map(|i| self.runtime[i].state)
    }

    fn emit(
        &self,
        events: &mut Vec<GestureEvent7>,
        index: usize,
        state: GestureState7,
        touch: &TouchEvent7,
    ) {
        let rt = &self.runtime[index];
        events.push(GestureEvent7 {
            recognizer: self.recognizers[index].id.clone(),
            state,
            time_ms: touch.time_ms,
            translation: (touch.x - rt.start_x, touch.y - rt.start_y),
            scale: touch.scale,
            rotation: touch.rotation,
        });
    }

    fn distance(&self, index: usize, touch: &TouchEvent7) -> f64 {
        let rt = &self.runtime[index];
        ((touch.x - rt.start_x).powi(2) + (touch.y - rt.start_y).powi(2)).sqrt()
    }

    /// Whether recognizer `index` may begin or recognize
    /// now: no conflicting recognizer is active, and no
    /// RequiresFailureOf dependency is still undecided.
    /// Returns Pending when a dependency must fail first.
    fn may_proceed(&self, index: usize) -> Proceed7 {
        let me = &self.recognizers[index];
        for (other_index, other) in self.recognizers.iter().enumerate() {
            if other_index == index {
                continue;
            }
            let other_state = self.runtime[other_index].state;
            let other_active = matches!(
                other_state,
                GestureState7::Began | GestureState7::Changed | GestureState7::Recognized
            );
            if other_active {
                let simultaneous = me.relation_to(&other.id) == Some(Relation7::SimultaneousWith)
                    || other.relation_to(&me.id) == Some(Relation7::SimultaneousWith);
                if !simultaneous {
                    return Proceed7::Blocked;
                }
            }
            if me.relation_to(&other.id) == Some(Relation7::RequiresFailureOf) {
                match other_state {
                    GestureState7::Failed | GestureState7::Cancelled => {}
                    GestureState7::Began
                    | GestureState7::Changed
                    | GestureState7::Recognized
                    | GestureState7::Ended => return Proceed7::Blocked,
                    GestureState7::Possible => return Proceed7::Pending,
                }
            }
        }
        Proceed7::Yes
    }

    /// Fail every Possible recognizer that conflicts with
    /// the one that just began or recognized.
    fn fail_conflicts(&mut self, winner: usize, events: &mut Vec<GestureEvent7>, touch: &TouchEvent7) {
        let winner_id = self.recognizers[winner].id.clone();
        for index in 0..self.recognizers.len() {
            if index == winner || self.runtime[index].terminal() {
                continue;
            }
            if self.runtime[index].began {
                continue;
            }
            let simultaneous = self.recognizers[index].relation_to(&winner_id)
                == Some(Relation7::SimultaneousWith)
                || self.recognizers[winner].relation_to(&self.recognizers[index].id)
                    == Some(Relation7::SimultaneousWith);
            if !simultaneous {
                self.runtime[index].state = GestureState7::Failed;
                self.runtime[index].pending_recognition = false;
                self.emit(events, index, GestureState7::Failed, touch);
            }
        }
    }

    /// Attempt to begin (continuous) or recognize
    /// (discrete) a recognizer, honoring relations.
    fn try_activate(
        &mut self,
        index: usize,
        discrete: bool,
        events: &mut Vec<GestureEvent7>,
        touch: &TouchEvent7,
    ) {
        match self.may_proceed(index) {
            Proceed7::Yes => {
                self.runtime[index].pending_recognition = false;
                if discrete {
                    self.runtime[index].state = GestureState7::Recognized;
                    self.emit(events, index, GestureState7::Recognized, touch);
                } else {
                    self.runtime[index].state = GestureState7::Began;
                    self.runtime[index].began = true;
                    self.emit(events, index, GestureState7::Began, touch);
                }
                self.fail_conflicts(index, events, touch);
                self.resolve_pending(events, touch);
            }
            Proceed7::Pending => {
                self.runtime[index].pending_recognition = true;
            }
            Proceed7::Blocked => {
                self.runtime[index].state = GestureState7::Failed;
                self.runtime[index].pending_recognition = false;
                self.emit(events, index, GestureState7::Failed, touch);
                self.resolve_pending(events, touch);
            }
        }
    }

    /// After a failure, pending recognizers whose
    /// dependencies have all failed may recognize.
    fn resolve_pending(&mut self, events: &mut Vec<GestureEvent7>, touch: &TouchEvent7) {
        loop {
            let mut progressed = false;
            for index in 0..self.recognizers.len() {
                if !self.runtime[index].pending_recognition || self.runtime[index].terminal() {
                    continue;
                }
                match self.may_proceed(index) {
                    Proceed7::Yes => {
                        self.runtime[index].pending_recognition = false;
                        self.runtime[index].state = GestureState7::Recognized;
                        self.emit(events, index, GestureState7::Recognized, touch);
                        self.fail_conflicts(index, events, touch);
                        progressed = true;
                    }
                    Proceed7::Blocked => {
                        self.runtime[index].pending_recognition = false;
                        self.runtime[index].state = GestureState7::Failed;
                        self.emit(events, index, GestureState7::Failed, touch);
                        progressed = true;
                    }
                    Proceed7::Pending => {}
                }
            }
            if !progressed {
                break;
            }
        }
    }

    fn fail(&mut self, index: usize, events: &mut Vec<GestureEvent7>, touch: &TouchEvent7) {
        if self.runtime[index].terminal() {
            return;
        }
        self.runtime[index].state = GestureState7::Failed;
        self.runtime[index].pending_recognition = false;
        self.emit(events, index, GestureState7::Failed, touch);
        self.resolve_pending(events, touch);
    }

    /// Time-driven outcomes at `now_ms`: long-press
    /// deadlines while touching, tap-interval expiry.
    pub fn tick7(&mut self, now_ms: u64) -> Vec<GestureEvent7> {
        let mut events = Vec::new();
        let touch = TouchEvent7::new(now_ms, TouchPhase7::Moved, 0.0, 0.0);
        for index in 0..self.recognizers.len() {
            if self.runtime[index].terminal() {
                continue;
            }
            match self.recognizers[index].kind {
                RecognizerKind7::LongPress { min_duration_ms, .. } => {
                    if self.touching
                        && !self.runtime[index].began
                        && now_ms >= self.runtime[index].start_ms + min_duration_ms
                    {
                        let mut at = touch;
                        at.x = self.runtime[index].start_x;
                        at.y = self.runtime[index].start_y;
                        self.try_activate(index, false, &mut events, &at);
                    }
                }
                RecognizerKind7::Tap { count } => {
                    // Expiry fails only recognizers still
                    // waiting for more taps; one holding a
                    // pending recognition is resolved by
                    // the failure it was waiting on.
                    if !self.touching && !self.runtime[index].pending_recognition {
                        if let Some(last_end) = self.runtime[index].last_tap_end_ms {
                            if now_ms > last_end + TAP_INTERVAL_MS
                                && self.runtime[index].taps > 0
                                && self.runtime[index].taps < count
                            {
                                self.fail(index, &mut events, &touch);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        events
    }

    /// Feed one touch event; returns the gesture events
    /// it produced, in order.
    pub fn process7(&mut self, touch: TouchEvent7) -> Vec<GestureEvent7> {
        let mut events = Vec::new();
        match touch.phase {
            TouchPhase7::Began => {
                self.touching = true;
                // Expire stale multi-taps before starting.
                let mut expired = self.tick7(touch.time_ms);
                events.append(&mut expired);
                for index in 0..self.recognizers.len() {
                    let rt = &mut self.runtime[index];
                    if rt.terminal() {
                        *rt = RecognizerRuntime7::fresh();
                    }
                    rt.start_x = touch.x;
                    rt.start_y = touch.y;
                    rt.start_ms = touch.time_ms;
                }
            }
            TouchPhase7::Moved => {
                // Long-press deadlines fire on time, even
                // on a move.
                let mut ticked = self.tick7(touch.time_ms);
                events.append(&mut ticked);
                // Candidates to begin, high priority first.
                let mut candidates: Vec<usize> = Vec::new();
                for index in 0..self.recognizers.len() {
                    if self.runtime[index].terminal() {
                        continue;
                    }
                    match self.recognizers[index].kind {
                        RecognizerKind7::Drag { min_distance } => {
                            if self.runtime[index].began {
                                self.runtime[index].state = GestureState7::Changed;
                                self.emit(&mut events, index, GestureState7::Changed, &touch);
                            } else if self.distance(index, &touch) >= min_distance {
                                candidates.push(index);
                            }
                        }
                        RecognizerKind7::LongPress { max_distance, .. } => {
                            if self.runtime[index].began {
                                self.runtime[index].state = GestureState7::Changed;
                                self.emit(&mut events, index, GestureState7::Changed, &touch);
                            } else if self.distance(index, &touch) > max_distance {
                                self.fail(index, &mut events, &touch);
                            }
                        }
                        RecognizerKind7::Magnification => {
                            if self.runtime[index].began {
                                self.runtime[index].state = GestureState7::Changed;
                                self.emit(&mut events, index, GestureState7::Changed, &touch);
                            } else if touch.touch_count >= 2 && (touch.scale - 1.0).abs() > 0.01 {
                                candidates.push(index);
                            }
                        }
                        RecognizerKind7::Rotation => {
                            if self.runtime[index].began {
                                self.runtime[index].state = GestureState7::Changed;
                                self.emit(&mut events, index, GestureState7::Changed, &touch);
                            } else if touch.touch_count >= 2 && touch.rotation.abs() > 0.01 {
                                candidates.push(index);
                            }
                        }
                        RecognizerKind7::Tap { .. } => {}
                    }
                }
                candidates.sort_by_key(|&index| match self.recognizers[index].priority {
                    Priority7::High => 0,
                    Priority7::Normal => 1,
                });
                for index in candidates {
                    if !self.runtime[index].terminal() && !self.runtime[index].began {
                        self.try_activate(index, false, &mut events, &touch);
                    }
                }
            }
            TouchPhase7::Ended => {
                self.touching = false;
                for index in 0..self.recognizers.len() {
                    if self.runtime[index].terminal() {
                        continue;
                    }
                    match self.recognizers[index].kind {
                        RecognizerKind7::Tap { count } => {
                            let duration = touch.time_ms - self.runtime[index].start_ms;
                            let within = duration <= TAP_MAX_DURATION_MS
                                && self.distance(index, &touch) <= TAP_MAX_DISTANCE;
                            if !within {
                                self.fail(index, &mut events, &touch);
                                continue;
                            }
                            self.runtime[index].taps += 1;
                            self.runtime[index].last_tap_end_ms = Some(touch.time_ms);
                            if self.runtime[index].taps >= count {
                                self.try_activate(index, true, &mut events, &touch);
                            }
                            // Fewer taps than required: stay
                            // Possible for the next tap, or
                            // expire via tick7.
                        }
                        RecognizerKind7::LongPress { min_duration_ms, max_distance } => {
                            if self.runtime[index].began {
                                self.runtime[index].state = GestureState7::Ended;
                                self.emit(&mut events, index, GestureState7::Ended, &touch);
                            } else if touch.time_ms >= self.runtime[index].start_ms + min_duration_ms
                                && self.distance(index, &touch) <= max_distance
                            {
                                // Deadline met exactly at
                                // release: began, then ended.
                                self.try_activate(index, false, &mut events, &touch);
                                if self.runtime[index].began {
                                    self.runtime[index].state = GestureState7::Ended;
                                    self.emit(&mut events, index, GestureState7::Ended, &touch);
                                }
                            } else {
                                self.fail(index, &mut events, &touch);
                            }
                        }
                        RecognizerKind7::Drag { .. }
                        | RecognizerKind7::Magnification
                        | RecognizerKind7::Rotation => {
                            if self.runtime[index].began {
                                self.runtime[index].state = GestureState7::Ended;
                                self.emit(&mut events, index, GestureState7::Ended, &touch);
                            } else {
                                self.fail(index, &mut events, &touch);
                            }
                        }
                    }
                }
            }
            TouchPhase7::Cancelled => {
                self.touching = false;
                for index in 0..self.recognizers.len() {
                    if self.runtime[index].terminal() {
                        continue;
                    }
                    if self.runtime[index].began {
                        self.runtime[index].state = GestureState7::Cancelled;
                        self.emit(&mut events, index, GestureState7::Cancelled, &touch);
                    } else {
                        self.fail(index, &mut events, &touch);
                    }
                }
            }
        }
        events
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Proceed7 {
    Yes,
    Pending,
    Blocked,
}

// ---------------------------------------------------------------------
// List layout
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RowHeight7 {
    pub estimated: f64,
    pub measured: Option<f64>,
}

impl RowHeight7 {
    pub fn estimated(estimated: f64) -> Self {
        Self {
            estimated,
            measured: None,
        }
    }

    pub fn height7(&self) -> f64 {
        self.measured.unwrap_or(self.estimated)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ListSection7 {
    pub header_height: f64,
    pub footer_height: f64,
    pub rows: Vec<RowHeight7>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollAnchor7 {
    Top,
    Middle,
    Bottom,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayoutError7 {
    InvalidHeight,
    IndexOutOfRange,
}

fn valid_height(height: f64) -> bool {
    height.is_finite() && height >= 0.0
}

/// Sectioned list geometry from prefix sums.
#[derive(Debug, Clone, PartialEq)]
pub struct ListLayout7 {
    sections: Vec<ListSection7>,
    viewport_height: f64,
}

impl ListLayout7 {
    pub fn new(sections: Vec<ListSection7>, viewport_height: f64) -> Result<Self, LayoutError7> {
        if !valid_height(viewport_height) {
            return Err(LayoutError7::InvalidHeight);
        }
        for section in &sections {
            if !valid_height(section.header_height) || !valid_height(section.footer_height) {
                return Err(LayoutError7::InvalidHeight);
            }
            for row in &section.rows {
                if !valid_height(row.estimated)
                    || row.measured.map(|m| !valid_height(m)).unwrap_or(false)
                {
                    return Err(LayoutError7::InvalidHeight);
                }
            }
        }
        Ok(Self {
            sections,
            viewport_height,
        })
    }

    fn section_height(&self, section: usize) -> f64 {
        let section = &self.sections[section];
        section.header_height
            + section.rows.iter().map(|r| r.height7()).sum::<f64>()
            + section.footer_height
    }

    pub fn content_height7(&self) -> f64 {
        (0..self.sections.len()).map(|s| self.section_height(s)).sum()
    }

    pub fn max_offset7(&self) -> f64 {
        (self.content_height7() - self.viewport_height).max(0.0)
    }

    pub fn section_count7(&self) -> usize {
        self.sections.len()
    }

    pub fn row_count7(&self, section: usize) -> Option<usize> {
        self.sections.get(section).map(|s| s.rows.len())
    }

    /// Y of a section's header top.
    pub fn section_top7(&self, section: usize) -> Option<f64> {
        if section >= self.sections.len() {
            return None;
        }
        Some((0..section).map(|s| self.section_height(s)).sum())
    }

    /// Y of a row's top edge.
    pub fn row_top7(&self, section: usize, row: usize) -> Option<f64> {
        let section_data = self.sections.get(section)?;
        if row >= section_data.rows.len() {
            return None;
        }
        let mut y = self.section_top7(section)? + section_data.header_height;
        for r in &section_data.rows[..row] {
            y += r.height7();
        }
        Some(y)
    }

    pub fn row_height7(&self, section: usize, row: usize) -> Option<f64> {
        self.sections
            .get(section)
            .and_then(|s| s.rows.get(row))
            .map(|r| r.height7())
    }

    /// Flat (section-major) index of an index path.
    pub fn flat_index7(&self, section: usize, row: usize) -> Option<usize> {
        self.row_top7(section, row)?;
        let before: usize = self.sections[..section].iter().map(|s| s.rows.len()).sum();
        Some(before + row)
    }

    /// Index path of a flat index.
    pub fn index_path7(&self, flat: usize) -> Option<(usize, usize)> {
        let mut remaining = flat;
        for (section, data) in self.sections.iter().enumerate() {
            if remaining < data.rows.len() {
                return Some((section, remaining));
            }
            remaining -= data.rows.len();
        }
        None
    }

    /// The row containing content offset `y`, or None in
    /// a header, footer, or past the content.
    pub fn row_at_offset7(&self, y: f64) -> Option<(usize, usize)> {
        if !(0.0..self.content_height7()).contains(&y) {
            return None;
        }
        for section in 0..self.sections.len() {
            let top = self.section_top7(section)?;
            let data = &self.sections[section];
            let rows_top = top + data.header_height;
            let rows_bottom =
                rows_top + data.rows.iter().map(|r| r.height7()).sum::<f64>();
            if y >= rows_top && y < rows_bottom {
                let mut cursor = rows_top;
                for (row, height) in data.rows.iter().enumerate() {
                    let bottom = cursor + height.height7();
                    if y < bottom {
                        return Some((section, row));
                    }
                    cursor = bottom;
                }
            }
        }
        None
    }

    /// Flat indexes of rows intersecting the viewport at
    /// `offset`, as (first, last) inclusive.
    pub fn visible_range7(&self, offset: f64) -> Option<(usize, usize)> {
        let offset = offset.clamp(0.0, self.max_offset7());
        let bottom = offset + self.viewport_height;
        let mut first: Option<usize> = None;
        let mut last: Option<usize> = None;
        for section in 0..self.sections.len() {
            for row in 0..self.sections[section].rows.len() {
                let top = self.row_top7(section, row)?;
                let row_bottom = top + self.row_height7(section, row)?;
                if row_bottom > offset && top < bottom {
                    let flat = self.flat_index7(section, row)?;
                    if first.is_none() {
                        first = Some(flat);
                    }
                    last = Some(flat);
                }
            }
        }
        match (first, last) {
            (Some(f), Some(l)) => Some((f, l)),
            _ => None,
        }
    }

    /// Where a section's sticky header sits at `offset`:
    /// pinned to the viewport top while its section
    /// scrolls under it, pushed up by the section's end.
    pub fn sticky_header_offset7(&self, section: usize, offset: f64) -> Option<f64> {
        let top = self.section_top7(section)?;
        let data = &self.sections[section];
        let section_bottom = top + self.section_height(section);
        let pinned = offset.clamp(top, (section_bottom - data.header_height).max(top));
        Some(pinned)
    }

    /// The scroll offset that brings a row to `anchor`,
    /// clamped to the scrollable range.
    pub fn scroll_to7(&self, section: usize, row: usize, anchor: ScrollAnchor7) -> Option<f64> {
        let top = self.row_top7(section, row)?;
        let height = self.row_height7(section, row)?;
        let offset = match anchor {
            ScrollAnchor7::Top => top,
            ScrollAnchor7::Middle => top + height / 2.0 - self.viewport_height / 2.0,
            ScrollAnchor7::Bottom => top + height - self.viewport_height,
        };
        Some(offset.clamp(0.0, self.max_offset7()))
    }

    /// Record a measured row height, replacing the
    /// estimate; later rows shift by the difference.
    pub fn measure7(
        &mut self,
        section: usize,
        row: usize,
        height: f64,
    ) -> Result<(), LayoutError7> {
        if !valid_height(height) {
            return Err(LayoutError7::InvalidHeight);
        }
        let row_data = self
            .sections
            .get_mut(section)
            .and_then(|s| s.rows.get_mut(row))
            .ok_or(LayoutError7::IndexOutOfRange)?;
        row_data.measured = Some(height);
        Ok(())
    }
}

// ---------------------------------------------------------------------
// Text-field focus binding
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmitLabel7 {
    Next,
    Go,
    Done,
    Search,
    Return,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmitOutcome7 {
    MovedTo(String),
    Resigned,
}

/// Binds the focus chain to external `@FocusState` keys:
/// each focusable path may carry the key its
/// `.focused($state, equals:)` declares.
#[derive(Debug, Clone)]
pub struct TextFieldFocus7 {
    chain: FocusChain6,
    keys: Vec<(String, String)>,
    external: Option<String>,
}

impl TextFieldFocus7 {
    /// Build from a tree; `keys` maps view paths to
    /// FocusState keys.
    pub fn from_tree7(root: &ViewSpec5, keys: Vec<(String, String)>) -> Self {
        Self {
            chain: FocusChain6::from_tree(root),
            keys,
            external: None,
        }
    }

    pub fn focused_path7(&self) -> Option<&str> {
        self.chain.focused()
    }

    /// The external FocusState value: the focused
    /// field's key, or None.
    pub fn external7(&self) -> Option<&str> {
        self.external.as_deref()
    }

    fn key_for(&self, path: &str) -> Option<&str> {
        self.keys
            .iter()
            .find(|(p, _)| p == path)
            .map(|(_, key)| key.as_str())
    }

    fn sync_external(&mut self) {
        self.external = self
            .chain
            .focused()
            .and_then(|path| self.key_for(path).map(str::to_string));
    }

    /// A tap on a field: focuses it when focusable and
    /// enabled, writing the external state.
    pub fn tap7(&mut self, path: &str) -> bool {
        if self.chain.focus_path(path) {
            self.sync_external();
            true
        } else {
            false
        }
    }

    /// Writing the external state: focuses the field
    /// with that key, or resigns on None. Returns false
    /// when no field carries the key (focus unchanged).
    pub fn set_external7(&mut self, key: Option<&str>) -> bool {
        match key {
            None => {
                self.chain.resign();
                self.external = None;
                true
            }
            Some(key) => {
                let path = self
                    .keys
                    .iter()
                    .find(|(_, k)| k == key)
                    .map(|(p, _)| p.clone());
                match path {
                    Some(path) if self.chain.focus_path(&path) => {
                        self.external = Some(key.to_string());
                        true
                    }
                    _ => false,
                }
            }
        }
    }

    /// Submit from the focused field: Next and Go move
    /// to the following field (resigning at the end);
    /// Done, Search, and Return resign.
    pub fn submit7(&mut self, label: SubmitLabel7) -> SubmitOutcome7 {
        match label {
            SubmitLabel7::Next | SubmitLabel7::Go => {
                let current = self.chain.current;
                match current {
                    Some(index) if index + 1 < self.chain.order.len() => {
                        self.chain.current = Some(index + 1);
                        self.sync_external();
                        SubmitOutcome7::MovedTo(
                            self.chain.focused().unwrap_or_default().to_string(),
                        )
                    }
                    _ => {
                        self.chain.resign();
                        self.external = None;
                        SubmitOutcome7::Resigned
                    }
                }
            }
            SubmitLabel7::Done | SubmitLabel7::Search | SubmitLabel7::Return => {
                self.chain.resign();
                self.external = None;
                SubmitOutcome7::Resigned
            }
        }
    }

    /// Fold a new tree in. Focus survives when its field
    /// does; when the focused field is removed or
    /// disabled, focus moves to the next surviving field
    /// in the old order, else resigns and clears the
    /// external state.
    pub fn update_tree7(&mut self, root: &ViewSpec5, keys: Vec<(String, String)>) {
        let old_order = self.chain.order.clone();
        let old_focus = self.chain.focused().map(str::to_string);
        self.chain = FocusChain6 {
            order: focus_order6(root),
            current: None,
        };
        self.keys = keys;
        if let Some(focused) = old_focus {
            if self.chain.focus_path(&focused) {
                self.sync_external();
                return;
            }
            // The field after the removed one, in old
            // order, that still exists.
            if let Some(position) = old_order.iter().position(|p| *p == focused) {
                for candidate in &old_order[position + 1..] {
                    if self.chain.focus_path(candidate) {
                        self.sync_external();
                        return;
                    }
                }
            }
            self.external = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(time_ms: u64, phase: TouchPhase7, x: f64, y: f64) -> TouchEvent7 {
        TouchEvent7::new(time_ms, phase, x, y)
    }

    fn states(events: &[GestureEvent7], id: &str) -> Vec<GestureState7> {
        events
            .iter()
            .filter(|e| e.recognizer == id)
            .map(|e| e.state)
            .collect()
    }

    #[test]
    fn drag_begins_changes_and_ends() {
        let mut arena = GestureArena7::new(vec![Recognizer7::new(
            "drag",
            RecognizerKind7::Drag { min_distance: 10.0 },
        )]);
        let mut all = Vec::new();
        all.extend(arena.process7(touch(0, TouchPhase7::Began, 0.0, 0.0)));
        all.extend(arena.process7(touch(16, TouchPhase7::Moved, 5.0, 0.0)));
        all.extend(arena.process7(touch(32, TouchPhase7::Moved, 20.0, 0.0)));
        all.extend(arena.process7(touch(48, TouchPhase7::Moved, 30.0, 5.0)));
        all.extend(arena.process7(touch(64, TouchPhase7::Ended, 30.0, 5.0)));
        assert_eq!(
            states(&all, "drag"),
            vec![
                GestureState7::Began,
                GestureState7::Changed,
                GestureState7::Ended
            ]
        );
        assert_eq!(all[0].translation, (20.0, 0.0));
    }

    #[test]
    fn drag_fails_without_distance_and_cancels() {
        let mut arena = GestureArena7::new(vec![Recognizer7::new(
            "drag",
            RecognizerKind7::Drag { min_distance: 10.0 },
        )]);
        arena.process7(touch(0, TouchPhase7::Began, 0.0, 0.0));
        let events = arena.process7(touch(50, TouchPhase7::Ended, 3.0, 0.0));
        assert_eq!(states(&events, "drag"), vec![GestureState7::Failed]);

        let mut arena = GestureArena7::new(vec![Recognizer7::new(
            "drag",
            RecognizerKind7::Drag { min_distance: 10.0 },
        )]);
        arena.process7(touch(0, TouchPhase7::Began, 0.0, 0.0));
        arena.process7(touch(16, TouchPhase7::Moved, 20.0, 0.0));
        let events = arena.process7(touch(32, TouchPhase7::Cancelled, 20.0, 0.0));
        assert_eq!(states(&events, "drag"), vec![GestureState7::Cancelled]);
    }

    #[test]
    fn long_press_wins_when_held_and_drag_fails() {
        let mut arena = GestureArena7::new(vec![
            Recognizer7::new(
                "press",
                RecognizerKind7::LongPress {
                    min_duration_ms: 500,
                    max_distance: 10.0,
                },
            ),
            Recognizer7::new("drag", RecognizerKind7::Drag { min_distance: 10.0 }),
        ]);
        arena.process7(touch(0, TouchPhase7::Began, 0.0, 0.0));
        let events = arena.tick7(600);
        assert_eq!(states(&events, "press"), vec![GestureState7::Began]);
        assert_eq!(states(&events, "drag"), vec![GestureState7::Failed]);
        let events = arena.process7(touch(700, TouchPhase7::Ended, 0.0, 0.0));
        assert_eq!(states(&events, "press"), vec![GestureState7::Ended]);

        // Moving early: the drag wins, the press fails.
        let mut arena = GestureArena7::new(vec![
            Recognizer7::new(
                "press",
                RecognizerKind7::LongPress {
                    min_duration_ms: 500,
                    max_distance: 10.0,
                },
            ),
            Recognizer7::new("drag", RecognizerKind7::Drag { min_distance: 10.0 }),
        ]);
        arena.process7(touch(0, TouchPhase7::Began, 0.0, 0.0));
        let events = arena.process7(touch(100, TouchPhase7::Moved, 30.0, 0.0));
        assert_eq!(states(&events, "drag"), vec![GestureState7::Began]);
        assert_eq!(states(&events, "press"), vec![GestureState7::Failed]);
    }

    #[test]
    fn single_tap_waits_for_double_tap_failure() {
        let make = || {
            GestureArena7::new(vec![
                Recognizer7::new("single", RecognizerKind7::Tap { count: 1 })
                    .relation("double", Relation7::RequiresFailureOf),
                Recognizer7::new("double", RecognizerKind7::Tap { count: 2 }),
            ])
        };
        // One tap: nothing until the window expires.
        let mut arena = make();
        arena.process7(touch(0, TouchPhase7::Began, 0.0, 0.0));
        let events = arena.process7(touch(100, TouchPhase7::Ended, 0.0, 0.0));
        assert!(events.is_empty(), "{events:?}");
        let events = arena.tick7(100 + TAP_INTERVAL_MS + 1);
        assert_eq!(states(&events, "double"), vec![GestureState7::Failed]);
        assert_eq!(states(&events, "single"), vec![GestureState7::Recognized]);

        // Two quick taps: double wins, single fails.
        let mut arena = make();
        arena.process7(touch(0, TouchPhase7::Began, 0.0, 0.0));
        arena.process7(touch(100, TouchPhase7::Ended, 0.0, 0.0));
        arena.process7(touch(200, TouchPhase7::Began, 0.0, 0.0));
        let events = arena.process7(touch(300, TouchPhase7::Ended, 0.0, 0.0));
        assert_eq!(states(&events, "double"), vec![GestureState7::Recognized]);
        assert_eq!(states(&events, "single"), vec![GestureState7::Failed]);
    }

    #[test]
    fn simultaneous_pinch_and_rotate_both_run() {
        let mut arena = GestureArena7::new(vec![
            Recognizer7::new("pinch", RecognizerKind7::Magnification)
                .relation("rotate", Relation7::SimultaneousWith),
            Recognizer7::new("rotate", RecognizerKind7::Rotation),
        ]);
        let mut began = touch(0, TouchPhase7::Began, 0.0, 0.0);
        began.touch_count = 2;
        arena.process7(began);
        let mut moved = touch(16, TouchPhase7::Moved, 0.0, 0.0);
        moved.touch_count = 2;
        moved.scale = 1.5;
        moved.rotation = 0.4;
        let events = arena.process7(moved);
        assert_eq!(states(&events, "pinch"), vec![GestureState7::Began]);
        assert_eq!(states(&events, "rotate"), vec![GestureState7::Began]);
        let mut ended = touch(32, TouchPhase7::Ended, 0.0, 0.0);
        ended.touch_count = 2;
        let events = arena.process7(ended);
        assert_eq!(states(&events, "pinch"), vec![GestureState7::Ended]);
        assert_eq!(states(&events, "rotate"), vec![GestureState7::Ended]);
    }

    #[test]
    fn high_priority_wins_the_race() {
        let mut arena = GestureArena7::new(vec![
            Recognizer7::new("normal", RecognizerKind7::Drag { min_distance: 10.0 }),
            Recognizer7::new("high", RecognizerKind7::Drag { min_distance: 10.0 })
                .high_priority(),
        ]);
        arena.process7(touch(0, TouchPhase7::Began, 0.0, 0.0));
        let events = arena.process7(touch(16, TouchPhase7::Moved, 20.0, 0.0));
        assert_eq!(states(&events, "high"), vec![GestureState7::Began]);
        assert_eq!(states(&events, "normal"), vec![GestureState7::Failed]);
    }

    #[test]
    fn list_layout_indexes_sections_and_rows() {
        let layout = ListLayout7::new(
            vec![
                ListSection7 {
                    header_height: 20.0,
                    footer_height: 10.0,
                    rows: vec![RowHeight7::estimated(44.0), RowHeight7::estimated(44.0)],
                },
                ListSection7 {
                    header_height: 20.0,
                    footer_height: 0.0,
                    rows: vec![RowHeight7::estimated(60.0)],
                },
            ],
            100.0,
        )
        .unwrap();
        assert_eq!(layout.content_height7(), 198.0);
        assert_eq!(layout.section_top7(1), Some(118.0));
        assert_eq!(layout.row_top7(0, 1), Some(64.0));
        assert_eq!(layout.row_top7(1, 0), Some(138.0));
        assert_eq!(layout.flat_index7(1, 0), Some(2));
        assert_eq!(layout.index_path7(2), Some((1, 0)));
        assert_eq!(layout.row_at_offset7(30.0), Some((0, 0)));
        assert_eq!(layout.row_at_offset7(10.0), None); // header
        assert_eq!(layout.row_at_offset7(140.0), Some((1, 0)));
        assert_eq!(layout.visible_range7(0.0), Some((0, 1)));
        assert_eq!(layout.visible_range7(98.0), Some((1, 2)));
    }

    #[test]
    fn sticky_headers_and_scroll_anchors_clamp() {
        let mut layout = ListLayout7::new(
            vec![
                ListSection7 {
                    header_height: 20.0,
                    footer_height: 0.0,
                    rows: vec![RowHeight7::estimated(100.0), RowHeight7::estimated(100.0)],
                },
                ListSection7 {
                    header_height: 20.0,
                    footer_height: 0.0,
                    rows: vec![RowHeight7::estimated(100.0)],
                },
            ],
            100.0,
        )
        .unwrap();
        // Section 0 spans 0..220; its header pins at the
        // offset until the section end pushes it up.
        assert_eq!(layout.sticky_header_offset7(0, 50.0), Some(50.0));
        assert_eq!(layout.sticky_header_offset7(0, 210.0), Some(200.0));
        assert_eq!(layout.sticky_header_offset7(1, 50.0), Some(220.0));
        assert_eq!(layout.scroll_to7(1, 0, ScrollAnchor7::Top), Some(240.0));
        assert_eq!(layout.scroll_to7(1, 0, ScrollAnchor7::Bottom), Some(240.0));
        assert_eq!(layout.scroll_to7(0, 0, ScrollAnchor7::Bottom), Some(20.0));
        // Measuring a row shifts everything below it.
        layout.measure7(0, 0, 150.0).unwrap();
        assert_eq!(layout.row_top7(0, 1), Some(170.0));
        assert_eq!(layout.section_top7(1), Some(270.0));
        assert_eq!(layout.measure7(0, 0, -1.0), Err(LayoutError7::InvalidHeight));
        assert_eq!(layout.measure7(9, 0, 10.0), Err(LayoutError7::IndexOutOfRange));
        assert!(ListLayout7::new(
            vec![ListSection7 {
                header_height: f64::NAN,
                footer_height: 0.0,
                rows: vec![],
            }],
            100.0
        )
        .is_err());
    }

    fn field_tree(disabled_middle: bool, include_last: bool) -> (ViewSpec5, Vec<(String, String)>) {
        let mut root = ViewSpec5::new("VStack");
        let mut keys = Vec::new();
        let names = ["name", "email", "password"];
        for (index, name) in names.iter().enumerate() {
            if index == 2 && !include_last {
                break;
            }
            let mut field = ViewSpec5::new("TextField");
            field.props.push(("focusable".to_string(), "true".to_string()));
            if index == 1 && disabled_middle {
                field.props.push(("disabled".to_string(), "true".to_string()));
            }
            root.children.push(field);
            keys.push((format!("root/{index}"), name.to_string()));
        }
        (root, keys)
    }

    #[test]
    fn focus_binding_syncs_both_ways() {
        let (tree, keys) = field_tree(false, true);
        let mut focus = TextFieldFocus7::from_tree7(&tree, keys);
        assert_eq!(focus.focused_path7(), None);
        assert!(focus.tap7("root/1"));
        assert_eq!(focus.focused_path7(), Some("root/1"));
        assert_eq!(focus.external7(), Some("email"));
        // Writing the external state focuses by key.
        assert!(focus.set_external7(Some("password")));
        assert_eq!(focus.focused_path7(), Some("root/2"));
        assert!(focus.set_external7(None));
        assert_eq!(focus.focused_path7(), None);
        assert!(!focus.set_external7(Some("missing")));
    }

    #[test]
    fn submit_moves_or_resigns_by_label() {
        let (tree, keys) = field_tree(false, true);
        let mut focus = TextFieldFocus7::from_tree7(&tree, keys);
        focus.tap7("root/0");
        assert_eq!(
            focus.submit7(SubmitLabel7::Next),
            SubmitOutcome7::MovedTo("root/1".to_string())
        );
        assert_eq!(focus.external7(), Some("email"));
        assert_eq!(
            focus.submit7(SubmitLabel7::Go),
            SubmitOutcome7::MovedTo("root/2".to_string())
        );
        // Next at the end resigns.
        assert_eq!(focus.submit7(SubmitLabel7::Next), SubmitOutcome7::Resigned);
        assert_eq!(focus.external7(), None);
        focus.tap7("root/0");
        assert_eq!(focus.submit7(SubmitLabel7::Done), SubmitOutcome7::Resigned);
    }

    #[test]
    fn removing_the_focused_field_moves_focus_on() {
        let (tree, keys) = field_tree(false, true);
        let mut focus = TextFieldFocus7::from_tree7(&tree, keys);
        focus.tap7("root/1");
        // Email becomes disabled: focus moves to password.
        let (tree, keys) = field_tree(true, true);
        focus.update_tree7(&tree, keys);
        assert_eq!(focus.focused_path7(), Some("root/2"));
        assert_eq!(focus.external7(), Some("password"));
        // Password removed: nothing after it, resign.
        let (tree, keys) = field_tree(true, false);
        focus.update_tree7(&tree, keys);
        assert_eq!(focus.focused_path7(), None);
        assert_eq!(focus.external7(), None);
    }
}
