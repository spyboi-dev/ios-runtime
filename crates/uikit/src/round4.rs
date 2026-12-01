//! UIKit round 15: controls round 3, collection view
//! round 3, focus round 3, gestures round 3.
//!
//! Milestone 67. These build on the controls, collection
//! view, focus engine, and gesture recognizers that already
//! exist: a named control panel driven by name with an event
//! log, a collection view with multi-selection and visible
//! index paths, a focus ring with preferred-focus restore,
//! and a gesture arena with simultaneous and require-failure
//! arbitration plus double-tap timing. The controls and
//! recognizers are the real ones from `lib.rs`; the panel,
//! selection, ring, and arena are host-side records.

use super::{
    FocusDirection, GestureId, GestureKind, GestureState, UICollectionView,
    UIGestureRecognizer, UISegmentedControl, UISlider, UIStepper, UISwitch, UIKitError,
    ViewId,
};
use coregraphics::CGSize;
use std::collections::HashMap;

// ---------------------------------------------------------------
// Controls round 3
// ---------------------------------------------------------------

/// One named control in the panel.
#[derive(Debug, Clone)]
pub enum PanelControl {
    Slider(UISlider),
    Switch(UISwitch),
    Stepper(UIStepper),
    Segmented(UISegmentedControl),
}

impl PanelControl {
    pub fn value_changed_count(&self) -> u32 {
        match self {
            Self::Slider(c) => c.value_changed_count,
            Self::Switch(c) => c.value_changed_count,
            Self::Stepper(c) => c.value_changed_count,
            Self::Segmented(c) => c.value_changed_count,
        }
    }

    fn describe(&self) -> String {
        match self {
            Self::Slider(c) => format!("{:.2}", c.value),
            Self::Switch(c) => format!("{}", c.on),
            Self::Stepper(c) => format!("{}", c.value),
            Self::Segmented(c) => format!("{}", c.selected_segment_index),
        }
    }
}

/// A panel of named controls, driven by name. Every drive
/// that changes a value appends one line to the event log;
/// driving a control to the value it already holds logs
/// nothing, the way a real control fires no event.
#[derive(Debug, Default)]
pub struct ControlPanel3 {
    controls: Vec<(String, PanelControl)>,
    next_view: u32,
    pub event_log: Vec<String>,
}

impl ControlPanel3 {
    pub fn new() -> Self {
        Self {
            controls: Vec::new(),
            next_view: 1,
            event_log: Vec::new(),
        }
    }

    fn view_id(&mut self) -> ViewId {
        let id = ViewId(self.next_view);
        self.next_view += 1;
        id
    }

    pub fn add_slider(&mut self, name: &str, min: f32, max: f32) {
        let view = self.view_id();
        self.controls.push((
            name.to_string(),
            PanelControl::Slider(UISlider {
                view,
                value: min,
                minimum_value: min,
                maximum_value: max,
                continuous: true,
                value_changed_count: 0,
            }),
        ));
    }

    pub fn add_switch(&mut self, name: &str) {
        let view = self.view_id();
        self.controls.push((
            name.to_string(),
            PanelControl::Switch(UISwitch {
                view,
                on: false,
                value_changed_count: 0,
            }),
        ));
    }

    pub fn add_stepper(&mut self, name: &str, min: f64, max: f64, step: f64) {
        let view = self.view_id();
        self.controls.push((
            name.to_string(),
            PanelControl::Stepper(UIStepper {
                view,
                value: min,
                minimum_value: min,
                maximum_value: max,
                step_value: step,
                wraps: false,
                value_changed_count: 0,
            }),
        ));
    }

    pub fn add_segmented(&mut self, name: &str, segments: &[&str]) {
        let view = self.view_id();
        self.controls.push((
            name.to_string(),
            PanelControl::Segmented(UISegmentedControl {
                view,
                segments: segments.iter().map(|s| s.to_string()).collect(),
                selected_segment_index: 0,
                value_changed_count: 0,
            }),
        ));
    }

    pub fn control_count(&self) -> usize {
        self.controls.len()
    }

    fn find_mut(&mut self, name: &str) -> Option<&mut PanelControl> {
        self.controls
            .iter_mut()
            .find(|(n, _)| n == name)
            .map(|(_, c)| c)
    }

    fn log_if_changed(&mut self, name: &str, before: u32) {
        let after = self
            .controls
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, c)| c.value_changed_count())
            .unwrap_or(before);
        if after != before {
            let value = self
                .controls
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, c)| c.describe())
                .unwrap_or_default();
            self.event_log.push(format!("{name}={value}"));
        }
    }

    fn count_of(&self, name: &str) -> Option<u32> {
        self.controls
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, c)| c.value_changed_count())
    }

    pub fn set_slider(&mut self, name: &str, value: f32) -> bool {
        let Some(before) = self.count_of(name) else {
            return false;
        };
        match self.find_mut(name) {
            Some(PanelControl::Slider(slider)) => slider.set_value(value),
            _ => return false,
        }
        self.log_if_changed(name, before);
        true
    }

    pub fn set_switch(&mut self, name: &str, on: bool) -> bool {
        let Some(before) = self.count_of(name) else {
            return false;
        };
        match self.find_mut(name) {
            Some(PanelControl::Switch(switch)) => switch.set_on(on),
            _ => return false,
        }
        self.log_if_changed(name, before);
        true
    }

    pub fn step_stepper(&mut self, name: &str, up: bool) -> bool {
        let Some(before) = self.count_of(name) else {
            return false;
        };
        match self.find_mut(name) {
            Some(PanelControl::Stepper(stepper)) => {
                if up {
                    stepper.increment();
                } else {
                    stepper.decrement();
                }
            }
            _ => return false,
        }
        self.log_if_changed(name, before);
        true
    }

    pub fn select_segment(&mut self, name: &str, index: i32) -> Result<bool, UIKitError> {
        let Some(before) = self.count_of(name) else {
            return Ok(false);
        };
        match self.find_mut(name) {
            Some(PanelControl::Segmented(segmented)) => segmented.select_segment(index)?,
            _ => return Ok(false),
        }
        self.log_if_changed(name, before);
        Ok(true)
    }

    /// Drive every control one step: sliders to the middle,
    /// switches flipped, steppers up one, segmented controls
    /// to the next segment. Returns the number of events
    /// fired.
    pub fn drive_all(&mut self) -> usize {
        let before = self.event_log.len();
        let names: Vec<String> = self.controls.iter().map(|(n, _)| n.clone()).collect();
        for name in names {
            let kind = self
                .controls
                .iter()
                .find(|(n, _)| n == &name)
                .map(|(_, c)| match c {
                    PanelControl::Slider(_) => 0,
                    PanelControl::Switch(_) => 1,
                    PanelControl::Stepper(_) => 2,
                    PanelControl::Segmented(_) => 3,
                });
            match kind {
                Some(0) => {
                    let mid = self
                        .controls
                        .iter()
                        .find(|(n, _)| n == &name)
                        .map(|(_, c)| match c {
                            PanelControl::Slider(s) => {
                                (s.minimum_value + s.maximum_value) / 2.0
                            }
                            _ => 0.0,
                        })
                        .unwrap_or(0.0);
                    self.set_slider(&name, mid);
                }
                Some(1) => {
                    let on = self
                        .controls
                        .iter()
                        .find(|(n, _)| n == &name)
                        .map(|(_, c)| matches!(c, PanelControl::Switch(s) if s.on))
                        .unwrap_or(false);
                    self.set_switch(&name, !on);
                }
                Some(2) => {
                    self.step_stepper(&name, true);
                }
                Some(3) => {
                    let next = self
                        .controls
                        .iter()
                        .find(|(n, _)| n == &name)
                        .map(|(_, c)| match c {
                            PanelControl::Segmented(s) => {
                                if s.segments.is_empty() {
                                    0
                                } else {
                                    (s.selected_segment_index + 1) % s.segments.len() as i32
                                }
                            }
                            _ => 0,
                        })
                        .unwrap_or(0);
                    let _ = self.select_segment(&name, next);
                }
                _ => {}
            }
        }
        self.event_log.len() - before
    }

    pub fn value_changed_total(&self) -> u32 {
        self.controls
            .iter()
            .map(|(_, c)| c.value_changed_count())
            .sum()
    }

    /// One line per control: `name=value`.
    pub fn summary(&self) -> Vec<String> {
        self.controls
            .iter()
            .map(|(name, control)| format!("{name}={}", control.describe()))
            .collect()
    }
}

// ---------------------------------------------------------------
// Collection view round 3
// ---------------------------------------------------------------

/// A collection view with multi-selection and visible index
/// paths. Selection is a set of (section, item) pairs kept
/// in sorted order; the visible range comes from the flow
/// layout's row math over the real item size and spacing.
#[derive(Debug, Clone)]
pub struct CollectionView3 {
    pub view: UICollectionView,
    selected: Vec<(usize, usize)>,
    pub allows_multiple_selection: bool,
}

impl CollectionView3 {
    pub fn new(sections: Vec<Vec<String>>, item_size: CGSize, spacing: f32) -> Self {
        Self {
            view: UICollectionView {
                view: ViewId(1),
                sections,
                item_size,
                spacing,
                line_spacing: spacing,
                selected: None,
                reload_count: 0,
                reuse_pool: HashMap::new(),
                next_cell_id: 1,
            },
            selected: Vec::new(),
            allows_multiple_selection: false,
        }
    }

    fn exists(&self, section: usize, item: usize) -> bool {
        self.view.cell_for_item(section, item).is_some()
    }

    /// Select an item. Without multiple selection the new
    /// selection replaces the old one.
    pub fn select(&mut self, section: usize, item: usize) -> bool {
        if !self.exists(section, item) {
            return false;
        }
        if !self.allows_multiple_selection {
            self.selected.clear();
        }
        if !self.selected.contains(&(section, item)) {
            self.selected.push((section, item));
            self.selected.sort();
        }
        self.view.selected = Some((section, item));
        true
    }

    pub fn deselect(&mut self, section: usize, item: usize) -> bool {
        let before = self.selected.len();
        self.selected.retain(|p| *p != (section, item));
        self.selected.len() != before
    }

    pub fn toggle(&mut self, section: usize, item: usize) -> bool {
        if self.is_selected(section, item) {
            self.deselect(section, item)
        } else {
            self.select(section, item)
        }
    }

    pub fn is_selected(&self, section: usize, item: usize) -> bool {
        self.selected.contains(&(section, item))
    }

    pub fn selected_index_paths(&self) -> &[(usize, usize)] {
        &self.selected
    }

    pub fn clear_selection(&mut self) {
        self.selected.clear();
        self.view.selected = None;
    }

    /// Index paths visible in a viewport of `viewport_width`
    /// by `viewport_height` scrolled to `offset_y`. Rows
    /// come from the flow layout: items per row from the
    /// width, row height from the item height plus line
    /// spacing, sections stacked in order.
    pub fn visible_index_paths(
        &self,
        viewport_width: f32,
        viewport_height: f32,
        offset_y: f32,
    ) -> Vec<(usize, usize)> {
        let per_row = (((viewport_width + self.view.spacing)
            / (self.view.item_size.width + self.view.spacing))
            .floor()
            .max(1.0)) as usize;
        let row_height = self.view.item_size.height + self.view.line_spacing;
        let mut out = Vec::new();
        let mut section_top = 0.0f32;
        for (section, items) in self.view.sections.iter().enumerate() {
            let rows = items.len().div_ceil(per_row);
            for (item, _) in items.iter().enumerate() {
                let row = item / per_row;
                let top = section_top + row as f32 * row_height;
                let bottom = top + self.view.item_size.height;
                if bottom > offset_y && top < offset_y + viewport_height {
                    out.push((section, item));
                }
            }
            section_top += rows as f32 * row_height;
        }
        out
    }

    /// Index paths to prefetch: the `count` items after the
    /// last visible one, in order.
    pub fn prefetch_index_paths(
        &self,
        viewport_width: f32,
        viewport_height: f32,
        offset_y: f32,
        count: usize,
    ) -> Vec<(usize, usize)> {
        let visible = self.visible_index_paths(viewport_width, viewport_height, offset_y);
        let flat: Vec<(usize, usize)> = self
            .view
            .sections
            .iter()
            .enumerate()
            .flat_map(|(s, items)| (0..items.len()).map(move |i| (s, i)))
            .collect();
        let start = match visible.last() {
            Some(last) => flat.iter().position(|p| p == last).map(|i| i + 1),
            None => Some(0),
        };
        match start {
            Some(start) => flat.into_iter().skip(start).take(count).collect(),
            None => Vec::new(),
        }
    }
}

// ---------------------------------------------------------------
// Focus round 3
// ---------------------------------------------------------------

/// A focus ring: tab-order focus over named items with
/// wraparound, preferred-focus restore per group, and a
/// focus history. Directional moves delegate to row math
/// over `columns`, like the focus engine.
#[derive(Debug, Default)]
pub struct FocusRing3 {
    items: Vec<String>,
    columns: usize,
    focused: Option<usize>,
    preferred: HashMap<String, String>,
    pub history: Vec<String>,
}

impl FocusRing3 {
    pub fn new(items: &[&str], columns: usize) -> Self {
        Self {
            items: items.iter().map(|s| s.to_string()).collect(),
            columns: columns.max(1),
            focused: if items.is_empty() { None } else { Some(0) },
            preferred: HashMap::new(),
            history: Vec::new(),
        }
    }

    pub fn focused_item(&self) -> Option<&str> {
        self.focused
            .and_then(|i| self.items.get(i))
            .map(|s| s.as_str())
    }

    fn set_focus(&mut self, index: usize) -> bool {
        if index >= self.items.len() || self.focused == Some(index) {
            return false;
        }
        self.focused = Some(index);
        self.history.push(self.items[index].clone());
        true
    }

    /// Move to the next item, wrapping at the end.
    pub fn focus_next(&mut self) -> bool {
        if self.items.is_empty() {
            return false;
        }
        let next = match self.focused {
            Some(i) => (i + 1) % self.items.len(),
            None => 0,
        };
        self.set_focus(next)
    }

    /// Move to the previous item, wrapping at the start.
    pub fn focus_previous(&mut self) -> bool {
        if self.items.is_empty() {
            return false;
        }
        let prev = match self.focused {
            Some(0) => self.items.len() - 1,
            Some(i) => i - 1,
            None => 0,
        };
        self.set_focus(prev)
    }

    /// Directional move on the grid, clamped at the edges.
    pub fn move_focus(&mut self, direction: FocusDirection) -> bool {
        let Some(current) = self.focused else {
            return false;
        };
        let cols = self.columns;
        let rows = self.items.len().div_ceil(cols);
        let row = current / cols;
        let col = current % cols;
        let (nrow, ncol) = match direction {
            FocusDirection::Up => (row.saturating_sub(1), col),
            FocusDirection::Down => ((row + 1).min(rows - 1), col),
            FocusDirection::Left => (row, col.saturating_sub(1)),
            FocusDirection::Right => (row, (col + 1).min(cols - 1)),
        };
        let next = nrow * cols + ncol;
        if next >= self.items.len() {
            return false;
        }
        self.set_focus(next)
    }

    pub fn focus_item(&mut self, name: &str) -> bool {
        match self.items.iter().position(|i| i == name) {
            Some(index) => self.set_focus(index),
            None => false,
        }
    }

    /// Remember the preferred focused item for a group, the
    /// way a focus environment restores focus on return.
    pub fn set_preferred(&mut self, group: &str, item: &str) -> bool {
        if !self.items.iter().any(|i| i == item) {
            return false;
        }
        self.preferred.insert(group.to_string(), item.to_string());
        true
    }

    /// Focus the group's preferred item. False when the
    /// group has none.
    pub fn restore_preferred(&mut self, group: &str) -> bool {
        match self.preferred.get(group).cloned() {
            Some(item) => self.focus_item(&item),
            None => false,
        }
    }

    pub fn history_count(&self) -> usize {
        self.history.len()
    }
}

// ---------------------------------------------------------------
// Gestures round 3
// ---------------------------------------------------------------

/// A gesture arena over real recognizers: simultaneous
/// pairs may recognize together, a recognizer that requires
/// another to fail waits, and `handle_tap` runs the
/// arbitration for one tap on a view, returning the
/// recognizers that recognized.
#[derive(Debug, Default)]
pub struct GestureArena3 {
    recognizers: Vec<UIGestureRecognizer>,
    simultaneous: Vec<(u32, u32)>,
    require_failure: Vec<(u32, u32)>,
    next_id: u32,
}

impl GestureArena3 {
    pub fn new() -> Self {
        Self {
            recognizers: Vec::new(),
            simultaneous: Vec::new(),
            require_failure: Vec::new(),
            next_id: 1,
        }
    }

    pub fn add_recognizer(&mut self, view: ViewId, kind: GestureKind) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        self.recognizers.push(UIGestureRecognizer {
            id: GestureId(id),
            view,
            kind,
            state: GestureState::Possible,
            taps_required: 1,
            scale: 1.0,
            rotation: 0.0,
            translation_x: 0.0,
            translation_y: 0.0,
            velocity_x: 0.0,
            velocity_y: 0.0,
        });
        id
    }

    pub fn allow_simultaneous(&mut self, a: u32, b: u32) {
        if !self.simultaneous.contains(&(a, b)) && !self.simultaneous.contains(&(b, a)) {
            self.simultaneous.push((a, b));
        }
    }

    /// `waiter` recognizes only when `other` fails.
    pub fn require_failure(&mut self, waiter: u32, other: u32) {
        if !self.require_failure.contains(&(waiter, other)) {
            self.require_failure.push((waiter, other));
        }
    }

    fn state_of(&self, id: u32) -> Option<GestureState> {
        self.recognizers
            .iter()
            .find(|r| r.id.0 == id)
            .map(|r| r.state)
    }

    pub fn recognizer_count(&self) -> usize {
        self.recognizers.len()
    }

    /// Run one tap on `view` through the arena. Tap
    /// recognizers on the view recognize, except a waiter
    /// whose required-failure partner also recognized; the
    /// waiter fails instead. A recognizer that is not
    /// simultaneous with an earlier winner fails. Returns
    /// the ids that recognized, in add order.
    pub fn handle_tap(&mut self, view: ViewId) -> Vec<u32> {
        // First pass: which tap recognizers would recognize.
        let candidates: Vec<u32> = self
            .recognizers
            .iter()
            .filter(|r| r.view == view && r.kind == GestureKind::Tap)
            .map(|r| r.id.0)
            .collect();
        let mut winners: Vec<u32> = Vec::new();
        for id in &candidates {
            let blocked_by_winner = winners.iter().any(|winner| {
                !self.simultaneous.contains(&(*winner, *id))
                    && !self.simultaneous.contains(&(*id, *winner))
            });
            let blocked_by_require = self
                .require_failure
                .iter()
                .any(|(waiter, other)| waiter == id && candidates.contains(other));
            if !blocked_by_winner && !blocked_by_require {
                winners.push(*id);
            }
        }
        // Second pass: drive the real state machines.
        for recognizer in self.recognizers.iter_mut() {
            if !candidates.contains(&recognizer.id.0) {
                continue;
            }
            if winners.contains(&recognizer.id.0) {
                let _ = recognizer.recognize_tap();
            } else {
                let _ = recognizer.fail();
            }
        }
        winners
    }

    pub fn recognized(&self, id: u32) -> bool {
        self.state_of(id) == Some(GestureState::Ended)
    }

    pub fn failed(&self, id: u32) -> bool {
        self.state_of(id) == Some(GestureState::Failed)
    }
}

/// Double-tap timing: two taps within the interval count as
/// a double tap; a slower pair counts as two singles. The
/// clock is caller-driven.
#[derive(Debug, Clone)]
pub struct DoubleTapTracker {
    pub interval: f64,
    last_tap: Option<f64>,
    pub singles: u32,
    pub doubles: u32,
}

impl DoubleTapTracker {
    pub fn new(interval: f64) -> Self {
        Self {
            interval,
            last_tap: None,
            singles: 0,
            doubles: 0,
        }
    }

    /// Record a tap at time `t`. Returns true when this tap
    /// completes a double tap.
    pub fn tap(&mut self, t: f64) -> bool {
        match self.last_tap {
            Some(last) if t - last <= self.interval => {
                self.doubles += 1;
                self.last_tap = None;
                true
            }
            _ => {
                self.singles += 1;
                self.last_tap = Some(t);
                false
            }
        }
    }

    pub fn total_taps(&self) -> u32 {
        self.singles + self.doubles * 2
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_panel3_drives_by_name() {
        let mut panel = ControlPanel3::new();
        panel.add_slider("volume", 0.0, 1.0);
        panel.add_switch("wifi");
        panel.add_stepper("count", 0.0, 10.0, 1.0);
        panel.add_segmented("mode", &["A", "B", "C"]);
        assert_eq!(panel.control_count(), 4);
        assert!(panel.set_slider("volume", 0.5));
        assert!(panel.set_slider("volume", 0.5)); // no change, no event
        assert!(panel.set_switch("wifi", true));
        assert!(panel.step_stepper("count", true));
        assert!(panel.select_segment("mode", 2).unwrap());
        assert!(!panel.set_slider("missing", 0.5));
        assert_eq!(
            panel.event_log,
            vec!["volume=0.50", "wifi=true", "count=1", "mode=2"]
        );
        assert_eq!(panel.value_changed_total(), 4);
    }

    #[test]
    fn control_panel3_drive_all() {
        let mut panel = ControlPanel3::new();
        panel.add_slider("volume", 0.0, 1.0);
        panel.add_switch("wifi");
        panel.add_stepper("count", 0.0, 10.0, 2.0);
        panel.add_segmented("mode", &["A", "B"]);
        let fired = panel.drive_all();
        assert_eq!(fired, 4);
        assert_eq!(
            panel.summary(),
            vec!["volume=0.50", "wifi=true", "count=2", "mode=1"]
        );
        // Segment selection out of range is an error.
        assert!(panel.select_segment("mode", 5).is_err());
    }

    #[test]
    fn collection_view3_selection() {
        let mut collection = CollectionView3::new(
            vec![
                vec!["a".to_string(), "b".to_string()],
                vec!["c".to_string()],
            ],
            CGSize::new(50.0, 50.0),
            10.0,
        );
        assert!(collection.select(0, 0));
        assert!(collection.select(0, 1));
        // Single selection replaces.
        assert_eq!(collection.selected_index_paths(), &[(0, 1)]);
        collection.allows_multiple_selection = true;
        assert!(collection.select(1, 0));
        assert_eq!(collection.selected_index_paths(), &[(0, 1), (1, 0)]);
        assert!(collection.toggle(0, 1));
        assert!(!collection.is_selected(0, 1));
        assert!(!collection.select(9, 9));
        collection.clear_selection();
        assert!(collection.selected_index_paths().is_empty());
    }

    #[test]
    fn collection_view3_visible_and_prefetch() {
        // 4 items of 50pt with 10pt spacing: 2 per row in a
        // 120pt viewport, rows 60pt apart.
        let items: Vec<String> = (0..4).map(|i| format!("item{i}")).collect();
        let collection = CollectionView3::new(vec![items], CGSize::new(50.0, 50.0), 10.0);
        let visible = collection.visible_index_paths(120.0, 60.0, 0.0);
        assert_eq!(visible, vec![(0, 0), (0, 1)]);
        let scrolled = collection.visible_index_paths(120.0, 60.0, 60.0);
        assert_eq!(scrolled, vec![(0, 2), (0, 3)]);
        let prefetch = collection.prefetch_index_paths(120.0, 60.0, 0.0, 2);
        assert_eq!(prefetch, vec![(0, 2), (0, 3)]);
        assert!(collection
            .prefetch_index_paths(120.0, 60.0, 60.0, 2)
            .is_empty());
    }

    #[test]
    fn focus_ring3_wraps_and_restores() {
        let mut ring = FocusRing3::new(&["a", "b", "c", "d"], 2);
        assert_eq!(ring.focused_item(), Some("a"));
        assert!(ring.focus_next());
        assert_eq!(ring.focused_item(), Some("b"));
        assert!(ring.focus_previous());
        assert!(ring.focus_previous()); // wraps to d
        assert_eq!(ring.focused_item(), Some("d"));
        assert!(ring.set_preferred("main", "c"));
        assert!(!ring.set_preferred("main", "missing"));
        assert!(ring.focus_item("a"));
        assert!(ring.restore_preferred("main"));
        assert_eq!(ring.focused_item(), Some("c"));
        assert!(!ring.restore_preferred("other"));
        assert_eq!(ring.history_count(), 5);
    }

    #[test]
    fn focus_ring3_directional() {
        let mut ring = FocusRing3::new(&["a", "b", "c", "d", "e", "f"], 3);
        assert!(ring.move_focus(FocusDirection::Down));
        assert_eq!(ring.focused_item(), Some("d"));
        assert!(ring.move_focus(FocusDirection::Right));
        assert_eq!(ring.focused_item(), Some("e"));
        assert!(ring.move_focus(FocusDirection::Up));
        assert_eq!(ring.focused_item(), Some("b"));
        assert!(!ring.move_focus(FocusDirection::Up)); // clamped
        assert!(ring.move_focus(FocusDirection::Left));
        assert!(!ring.move_focus(FocusDirection::Left)); // clamped
    }

    #[test]
    fn gesture_arena3_single_winner() {
        let mut arena = GestureArena3::new();
        let view = ViewId(1);
        let first = arena.add_recognizer(view, GestureKind::Tap);
        let second = arena.add_recognizer(view, GestureKind::Tap);
        let winners = arena.handle_tap(view);
        assert_eq!(winners, vec![first]);
        assert!(arena.recognized(first));
        assert!(arena.failed(second));
    }

    #[test]
    fn gesture_arena3_simultaneous_and_require_failure() {
        let mut arena = GestureArena3::new();
        let view = ViewId(1);
        let a = arena.add_recognizer(view, GestureKind::Tap);
        let b = arena.add_recognizer(view, GestureKind::Tap);
        arena.allow_simultaneous(a, b);
        let winners = arena.handle_tap(view);
        assert_eq!(winners, vec![a, b]);

        let mut arena = GestureArena3::new();
        let single = arena.add_recognizer(view, GestureKind::Tap);
        let double = arena.add_recognizer(view, GestureKind::Tap);
        // The single-tap recognizer waits for the double-tap
        // one to fail; here both are candidates, so the
        // waiter fails.
        arena.require_failure(single, double);
        arena.allow_simultaneous(single, double);
        let winners = arena.handle_tap(view);
        assert_eq!(winners, vec![double]);
        assert!(arena.failed(single));
        assert_eq!(arena.recognizer_count(), 2);
    }

    #[test]
    fn double_tap_tracker_timing() {
        let mut tracker = DoubleTapTracker::new(0.3);
        assert!(!tracker.tap(0.0));
        assert!(tracker.tap(0.2)); // double
        assert!(!tracker.tap(1.0));
        assert!(!tracker.tap(2.0)); // too slow: another single
        assert_eq!(tracker.singles, 3);
        assert_eq!(tracker.doubles, 1);
        assert_eq!(tracker.total_taps(), 5);
    }
}
