//! UIKit round 13: controls round 2, collection view round 2,
//! drag and drop round 2, focus round 2.
//!
//! Milestone 60. These build on the controls, collection view,
//! drag/drop interactions, and focus engine that already exist
//! in `lib.rs`: the harness drives the real controls and counts
//! their value-changed events, batch updates apply atomically to
//! a collection view's sections, the drop coordinator moves or
//! copies dragged items into a target list, and the focus grid
//! adds focus guides that redirect focus between regions.

use super::{
    FocusDirection, UIDatePicker, UIDatePickerMode, UIPickerView, UISegmentedControl,
    UISlider, UIStepper, UISwitch, UIKitError, ViewId,
};

// ---------------------------------------------------------------
// Controls round 2
// ---------------------------------------------------------------

/// A harness holding one of each control, driving them through
/// their real setters and recording every value-changed event
/// in order. The count is the proof a control round trip works.
#[derive(Debug)]
pub struct ControlHarness {
    pub slider: UISlider,
    pub switch: UISwitch,
    pub stepper: UIStepper,
    pub segmented: UISegmentedControl,
    pub picker: UIPickerView,
    pub date_picker: UIDatePicker,
    pub event_log: Vec<String>,
}

impl ControlHarness {
    pub fn new() -> Self {
        Self {
            slider: UISlider {
                view: ViewId(1),
                value: 0.0,
                minimum_value: 0.0,
                maximum_value: 1.0,
                continuous: true,
                value_changed_count: 0,
            },
            switch: UISwitch {
                view: ViewId(2),
                on: false,
                value_changed_count: 0,
            },
            stepper: UIStepper {
                view: ViewId(3),
                value: 0.0,
                minimum_value: 0.0,
                maximum_value: 10.0,
                step_value: 1.0,
                wraps: false,
                value_changed_count: 0,
            },
            segmented: UISegmentedControl {
                view: ViewId(4),
                segments: vec!["One".to_string(), "Two".to_string(), "Three".to_string()],
                selected_segment_index: 0,
                value_changed_count: 0,
            },
            picker: UIPickerView {
                view: ViewId(5),
                components: vec![vec![
                    "Red".to_string(),
                    "Green".to_string(),
                    "Blue".to_string(),
                ]],
                selected_rows: vec![0],
                delegate_events: Vec::new(),
            },
            date_picker: UIDatePicker {
                view: ViewId(6),
                date: 0,
                mode: UIDatePickerMode::Date,
                minimum_date: Some(0),
                maximum_date: Some(2_000_000_000),
                value_changed_count: 0,
            },
            event_log: Vec::new(),
        }
    }

    /// Drive one event on every control and log it. A slider set
    /// to the same value it already holds fires nothing, so the
    /// harness always moves each control to a new value.
    pub fn drive_all(&mut self, step: usize) {
        let slider_value = ((step % 10) as f32 + 1.0) / 10.0;
        self.slider.set_value(slider_value);
        self.event_log
            .push(format!("slider={slider_value:.1}"));
        self.switch.set_on(step % 2 == 0);
        self.event_log.push(format!("switch={}", step % 2 == 0));
        self.stepper.increment();
        self.event_log.push(format!("stepper={}", self.stepper.value));
        let segment = (step % 3) as i32;
        let _ = self.segmented.select_segment(segment);
        self.event_log.push(format!("segment={segment}"));
        let _ = self.picker.select_row((step % 3) as i32, 0);
        self.event_log.push(format!("picker={}", step % 3));
        self.date_picker.set_date((step as i64 + 1) * 86_400);
        self.event_log
            .push(format!("date={}", self.date_picker.date));
    }

    pub fn event_count(&self) -> usize {
        self.event_log.len()
    }

    /// Total value-changed events across the controls.
    pub fn value_changed_total(&self) -> u32 {
        self.slider.value_changed_count
            + self.switch.value_changed_count
            + self.stepper.value_changed_count
            + self.segmented.value_changed_count
            + self.date_picker.value_changed_count
            + self.picker.delegate_events.len() as u32
    }
}

// ---------------------------------------------------------------
// Collection view round 2
// ---------------------------------------------------------------

/// One operation in a batch update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchOp {
    InsertItem {
        section: usize,
        item: usize,
        value: String,
    },
    DeleteItem {
        section: usize,
        item: usize,
    },
    MoveItem {
        from_section: usize,
        from_item: usize,
        to_section: usize,
        to_item: usize,
    },
    InsertSection {
        section: usize,
    },
    DeleteSection {
        section: usize,
    },
}

/// A collection view's sections, with atomic batch updates.
/// The batch is validated against a copy first: any bad op
/// rejects the whole batch and the sections do not change.
#[derive(Debug, Clone, Default)]
pub struct CollectionData2 {
    pub sections: Vec<Vec<String>>,
    pub visible_start: usize,
    pub applied_batches: u32,
}

impl CollectionData2 {
    pub fn new(sections: Vec<Vec<String>>) -> Self {
        Self {
            sections,
            visible_start: 0,
            applied_batches: 0,
        }
    }

    pub fn total_items(&self) -> usize {
        self.sections.iter().map(Vec::len).sum()
    }

    pub fn item_at(&self, section: usize, item: usize) -> Option<&str> {
        self.sections
            .get(section)
            .and_then(|s| s.get(item))
            .map(String::as_str)
    }

    pub fn apply_batch(&mut self, ops: &[BatchOp]) -> Result<(), UIKitError> {
        let mut next = self.sections.clone();
        for op in ops {
            match op {
                BatchOp::InsertItem {
                    section,
                    item,
                    value,
                } => {
                    let section_items = next.get_mut(*section).ok_or_else(|| {
                        UIKitError::InvalidState(format!("no collection section {section}"))
                    })?;
                    if *item > section_items.len() {
                        return Err(UIKitError::InvalidState(format!(
                            "insert item {item} past end of section {section}"
                        )));
                    }
                    section_items.insert(*item, value.clone());
                }
                BatchOp::DeleteItem { section, item } => {
                    let section_items = next.get_mut(*section).ok_or_else(|| {
                        UIKitError::InvalidState(format!("no collection section {section}"))
                    })?;
                    if *item >= section_items.len() {
                        return Err(UIKitError::InvalidState(format!(
                            "delete item {item} past end of section {section}"
                        )));
                    }
                    section_items.remove(*item);
                }
                BatchOp::MoveItem {
                    from_section,
                    from_item,
                    to_section,
                    to_item,
                } => {
                    let value = next
                        .get_mut(*from_section)
                        .and_then(|s| {
                            if *from_item < s.len() {
                                Some(s.remove(*from_item))
                            } else {
                                None
                            }
                        })
                        .ok_or_else(|| {
                            UIKitError::InvalidState(format!(
                                "move from missing item {from_item} in section {from_section}"
                            ))
                        })?;
                    let dest = next.get_mut(*to_section).ok_or_else(|| {
                        UIKitError::InvalidState(format!("no collection section {to_section}"))
                    })?;
                    if *to_item > dest.len() {
                        return Err(UIKitError::InvalidState(format!(
                            "move to item {to_item} past end of section {to_section}"
                        )));
                    }
                    dest.insert(*to_item, value);
                }
                BatchOp::InsertSection { section } => {
                    if *section > next.len() {
                        return Err(UIKitError::InvalidState(format!(
                            "insert section {section} past end"
                        )));
                    }
                    next.insert(*section, Vec::new());
                }
                BatchOp::DeleteSection { section } => {
                    if *section >= next.len() {
                        return Err(UIKitError::InvalidState(format!(
                            "delete section {section} past end"
                        )));
                    }
                    next.remove(*section);
                }
            }
        }
        self.sections = next;
        self.applied_batches += 1;
        Ok(())
    }

    /// Scroll so the flattened item index becomes the first
    /// visible item.
    pub fn scroll_to_item(&mut self, section: usize, item: usize) -> Result<(), UIKitError> {
        let mut flat = 0usize;
        for (s, items) in self.sections.iter().enumerate() {
            for (i, _) in items.iter().enumerate() {
                if s == section && i == item {
                    self.visible_start = flat;
                    return Ok(());
                }
                flat += 1;
            }
        }
        Err(UIKitError::InvalidState(format!(
            "no item {item} in section {section}"
        )))
    }

    /// The items in the visible window starting at
    /// `visible_start`, as (section, item, value).
    pub fn visible_window(&self, count: usize) -> Vec<(usize, usize, String)> {
        let mut out = Vec::new();
        let mut flat = 0usize;
        for (s, items) in self.sections.iter().enumerate() {
            for (i, value) in items.iter().enumerate() {
                if flat >= self.visible_start && out.len() < count {
                    out.push((s, i, value.clone()));
                }
                flat += 1;
            }
        }
        out
    }
}

// ---------------------------------------------------------------
// Drag and drop round 2
// ---------------------------------------------------------------

/// One dragged item: its UTI and its payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DragItem2 {
    pub uti: String,
    pub data: String,
}

impl DragItem2 {
    pub fn new(uti: &str, data: &str) -> Self {
        Self {
            uti: uti.to_string(),
            data: data.to_string(),
        }
    }
}

/// The drop operation the destination offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropOperation {
    Copy,
    Move,
    Forbidden,
}

/// Where in the target the drop lands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropIntent {
    InsertAtDestinationIndex,
    InsertIntoDestinationIndexPath,
}

/// One proposal: an operation and an intent. A forbidden
/// proposal performs nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DropProposal2 {
    pub operation: DropOperation,
    pub intent: DropIntent,
}

/// A drag session: the items being dragged and the source list
/// they came from. `can_drop` checks the item UTIs against the
/// destination's accepted set.
#[derive(Debug, Clone, Default)]
pub struct DragSession2 {
    pub items: Vec<DragItem2>,
    pub source: Vec<String>,
}

impl DragSession2 {
    pub fn new(items: Vec<DragItem2>, source: Vec<String>) -> Self {
        Self { items, source }
    }

    pub fn can_drop(&self, accepted_utis: &[&str]) -> bool {
        !self.items.is_empty()
            && self
                .items
                .iter()
                .all(|item| accepted_utis.contains(&item.uti.as_str()))
    }

    pub fn item_count(&self) -> usize {
        self.items.len()
    }
}

/// Applies a drop: Copy appends the dragged data to the target,
/// Move appends it and removes it from the source list,
/// Forbidden does nothing. Returns the number of items placed.
pub fn perform_drop(
    session: &mut DragSession2,
    proposal: DropProposal2,
    target: &mut Vec<String>,
) -> usize {
    if proposal.operation == DropOperation::Forbidden {
        return 0;
    }
    let placed = session.items.len();
    for item in &session.items {
        target.push(item.data.clone());
    }
    if proposal.operation == DropOperation::Move {
        let dragged: Vec<String> = session.items.iter().map(|i| i.data.clone()).collect();
        session.source.retain(|s| !dragged.contains(s));
    }
    placed
}

// ---------------------------------------------------------------
// Focus round 2
// ---------------------------------------------------------------

/// A focus guide: when focus would land on a flattened index
/// inside `from_range`, it is redirected to `to` instead. This
/// is the UIFocusGuide shape: an invisible region that steers
/// focus somewhere useful.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FocusGuide2 {
    pub from_range: (usize, usize),
    pub to: usize,
}

impl FocusGuide2 {
    pub fn new(from_start: usize, from_end: usize, to: usize) -> Self {
        Self {
            from_range: (from_start, from_end),
            to,
        }
    }

    pub fn redirects(&self, index: usize) -> Option<usize> {
        if index >= self.from_range.0 && index <= self.from_range.1 {
            Some(self.to)
        } else {
            None
        }
    }
}

/// A focus grid with guides: items in rows of `columns`,
/// moved with arrow directions, clamped at the edges, with a
/// log of (previous, current) focus updates.
#[derive(Debug, Clone, Default)]
pub struct FocusGrid2 {
    pub items: Vec<String>,
    pub columns: usize,
    pub focused: Option<usize>,
    pub guides: Vec<FocusGuide2>,
    pub update_log: Vec<(Option<usize>, Option<usize>)>,
}

impl FocusGrid2 {
    pub fn new(items: Vec<String>, columns: usize) -> Self {
        let focused = if items.is_empty() { None } else { Some(0) };
        Self {
            items,
            columns: columns.max(1),
            focused,
            guides: Vec::new(),
            update_log: Vec::new(),
        }
    }

    pub fn add_guide(&mut self, guide: FocusGuide2) {
        self.guides.push(guide);
    }

    pub fn focused_item(&self) -> Option<&str> {
        self.focused
            .and_then(|i| self.items.get(i))
            .map(String::as_str)
    }

    /// Move focus one step. Returns true when focus moved.
    /// A guide redirect applies after the step, and the log
    /// records the final position.
    pub fn move_focus(&mut self, direction: FocusDirection) -> bool {
        let Some(current) = self.focused else {
            return false;
        };
        let rows = (self.items.len() + self.columns - 1) / self.columns;
        let row = current / self.columns;
        let col = current % self.columns;
        let (next_row, next_col) = match direction {
            FocusDirection::Up => (row.saturating_sub(1), col),
            FocusDirection::Down => ((row + 1).min(rows.saturating_sub(1)), col),
            FocusDirection::Left => (row, col.saturating_sub(1)),
            FocusDirection::Right => {
                let max_col = self
                    .items
                    .get(row * self.columns..)
                    .map(|r| r.len())
                    .unwrap_or(1)
                    .saturating_sub(1);
                (row, (col + 1).min(max_col))
            }
        };
        let mut next = next_row * self.columns + next_col;
        if next >= self.items.len() {
            next = self.items.len() - 1;
        }
        for guide in &self.guides {
            if let Some(to) = guide.redirects(next) {
                next = to;
                break;
            }
        }
        if next != current {
            self.update_log.push((Some(current), Some(next)));
            self.focused = Some(next);
            true
        } else {
            false
        }
    }

    pub fn update_count(&self) -> usize {
        self.update_log.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_harness_drives_all_controls() {
        let mut harness = ControlHarness::new();
        for step in 0..7 {
            harness.drive_all(step);
        }
        assert_eq!(harness.event_count(), 42);
        assert!(harness.value_changed_total() >= 35);
        assert_eq!(harness.slider.value, 0.7);
        assert!(harness.switch.on);
        assert_eq!(harness.stepper.value, 7.0);
        assert_eq!(harness.segmented.selected_segment_index, 0);
        assert_eq!(harness.picker.selected_row(0), Some(0));
        assert_eq!(harness.date_picker.date, 7 * 86_400);
    }

    #[test]
    fn control_harness_events_are_in_order() {
        let mut harness = ControlHarness::new();
        harness.drive_all(0);
        harness.drive_all(1);
        assert_eq!(harness.event_log[0], "slider=0.1");
        assert_eq!(harness.event_log[1], "switch=true");
        assert_eq!(harness.event_log[6], "slider=0.2");
        assert_eq!(harness.event_log[7], "switch=false");
    }

    #[test]
    fn collection_batch_applies_atomically() {
        let mut data = CollectionData2::new(vec![
            vec!["a".to_string(), "b".to_string()],
            vec!["c".to_string()],
        ]);
        data.apply_batch(&[
            BatchOp::InsertItem {
                section: 0,
                item: 2,
                value: "d".to_string(),
            },
            BatchOp::MoveItem {
                from_section: 1,
                from_item: 0,
                to_section: 0,
                to_item: 0,
            },
            BatchOp::InsertSection { section: 2 },
        ])
        .unwrap();
        assert_eq!(data.total_items(), 4);
        assert_eq!(data.item_at(0, 0), Some("c"));
        assert_eq!(data.item_at(0, 3), Some("d"));
        assert_eq!(data.sections.len(), 3);
        assert_eq!(data.applied_batches, 1);

        // A bad op rejects the whole batch; nothing changes.
        let before = data.sections.clone();
        assert!(data
            .apply_batch(&[
                BatchOp::InsertItem {
                    section: 0,
                    item: 0,
                    value: "x".to_string(),
                },
                BatchOp::DeleteItem {
                    section: 5,
                    item: 0,
                },
            ])
            .is_err());
        assert_eq!(data.sections, before);
        assert_eq!(data.applied_batches, 1);
    }

    #[test]
    fn collection_scroll_and_visible_window() {
        let mut data = CollectionData2::new(vec![
            vec!["a".to_string(), "b".to_string(), "c".to_string()],
            vec!["d".to_string(), "e".to_string()],
        ]);
        data.scroll_to_item(1, 1).unwrap();
        assert_eq!(data.visible_start, 4);
        let window = data.visible_window(2);
        assert_eq!(window.len(), 1);
        assert_eq!(window[0], (1, 1, "e".to_string()));
        assert!(data.scroll_to_item(3, 0).is_err());
    }

    #[test]
    fn drag_session_drop_copy_and_move() {
        let items = vec![
            DragItem2::new("public.text", "hello"),
            DragItem2::new("public.image", "photo"),
        ];
        let mut session = DragSession2::new(items, vec!["hello".to_string(), "photo".to_string()]);
        assert!(session.can_drop(&["public.text", "public.image"]));
        assert!(!session.can_drop(&["public.text"]));
        let mut target = Vec::new();
        let placed = perform_drop(
            &mut session,
            DropProposal2 {
                operation: DropOperation::Copy,
                intent: DropIntent::InsertAtDestinationIndex,
            },
            &mut target,
        );
        assert_eq!(placed, 2);
        assert_eq!(target, vec!["hello".to_string(), "photo".to_string()]);
        assert_eq!(session.source.len(), 2);

        let placed = perform_drop(
            &mut session,
            DropProposal2 {
                operation: DropOperation::Move,
                intent: DropIntent::InsertIntoDestinationIndexPath,
            },
            &mut target,
        );
        assert_eq!(placed, 2);
        assert_eq!(target.len(), 4);
        assert!(session.source.is_empty());

        let placed = perform_drop(
            &mut session,
            DropProposal2 {
                operation: DropOperation::Forbidden,
                intent: DropIntent::InsertAtDestinationIndex,
            },
            &mut target,
        );
        assert_eq!(placed, 0);
        assert_eq!(target.len(), 4);
    }

    #[test]
    fn focus_grid_moves_and_guides_redirect() {
        let mut grid = FocusGrid2::new(
            (0..9).map(|i| format!("item{i}")).collect(),
            3,
        );
        assert_eq!(grid.focused_item(), Some("item0"));
        assert!(grid.move_focus(FocusDirection::Right));
        assert!(grid.move_focus(FocusDirection::Down));
        assert_eq!(grid.focused_item(), Some("item4"));
        // Left edge clamps: two lefts from column 1 stop at 0.
        assert!(grid.move_focus(FocusDirection::Left));
        assert!(!grid.move_focus(FocusDirection::Left));
        assert_eq!(grid.focused_item(), Some("item3"));
        // A guide steers focus away from the last row.
        grid.add_guide(FocusGuide2::new(6, 8, 2));
        assert!(grid.move_focus(FocusDirection::Down));
        assert_eq!(grid.focused_item(), Some("item2"));
        assert_eq!(grid.update_count(), 4);
        assert_eq!(grid.update_log[3], (Some(3), Some(2)));
    }
}
