//! SwiftUI round 3 (Milestone 69): stack and grid layout math,
//! control state machines (toggle, slider, stepper, picker), a
//! navigation path with tab selection, and modifier-chain
//! resolution into a concrete style. The layout code computes
//! real frames from child sizes; the style resolver folds a
//! `Modifier` chain the way nested modifiers compose.

use coregraphics::{CGPoint, CGRect, CGSize};

use crate::Modifier;

// ---------------------------------------------------------------------
// Layout round 3
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alignment3 {
    Leading,
    Center,
    Trailing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StackAxis3 {
    Vertical,
    Horizontal,
}

/// Lays out children along one axis with fixed spacing. Children
/// keep their own sizes; the cross axis aligns each child inside
/// the widest (vertical stack) or tallest (horizontal stack)
/// child.
#[derive(Debug, Clone, Copy)]
pub struct StackLayout3 {
    pub axis: StackAxis3,
    pub spacing: f32,
    pub alignment: Alignment3,
}

impl StackLayout3 {
    pub fn vertical(spacing: f32, alignment: Alignment3) -> Self {
        Self {
            axis: StackAxis3::Vertical,
            spacing,
            alignment,
        }
    }

    pub fn horizontal(spacing: f32, alignment: Alignment3) -> Self {
        Self {
            axis: StackAxis3::Horizontal,
            spacing,
            alignment,
        }
    }

    /// The size the stack needs for these children.
    pub fn measure(&self, children: &[CGSize]) -> CGSize {
        if children.is_empty() {
            return CGSize {
                width: 0.0,
                height: 0.0,
            };
        }
        let gaps = self.spacing * (children.len() - 1) as f32;
        match self.axis {
            StackAxis3::Vertical => CGSize {
                width: children.iter().map(|c| c.width).fold(0.0, f32::max),
                height: children.iter().map(|c| c.height).sum::<f32>() + gaps,
            },
            StackAxis3::Horizontal => CGSize {
                width: children.iter().map(|c| c.width).sum::<f32>() + gaps,
                height: children.iter().map(|c| c.height).fold(0.0, f32::max),
            },
        }
    }

    /// One frame per child, laid out from `origin`.
    pub fn arrange(&self, children: &[CGSize], origin: CGPoint) -> Vec<CGRect> {
        let total = self.measure(children);
        let mut frames = Vec::with_capacity(children.len());
        let mut cursor = 0.0f32;
        for child in children {
            let frame = match self.axis {
                StackAxis3::Vertical => {
                    let x = origin.x
                        + match self.alignment {
                            Alignment3::Leading => 0.0,
                            Alignment3::Center => (total.width - child.width) / 2.0,
                            Alignment3::Trailing => total.width - child.width,
                        };
                    CGRect {
                        origin: CGPoint {
                            x,
                            y: origin.y + cursor,
                        },
                        size: *child,
                    }
                }
                StackAxis3::Horizontal => {
                    let y = origin.y
                        + match self.alignment {
                            Alignment3::Leading => 0.0,
                            Alignment3::Center => (total.height - child.height) / 2.0,
                            Alignment3::Trailing => total.height - child.height,
                        };
                    CGRect {
                        origin: CGPoint {
                            x: origin.x + cursor,
                            y,
                        },
                        size: *child,
                    }
                }
            };
            frames.push(frame);
            cursor += match self.axis {
                StackAxis3::Vertical => child.height,
                StackAxis3::Horizontal => child.width,
            } + self.spacing;
        }
        frames
    }
}

/// A fixed-column grid: every cell has the same size, items fill
/// row by row.
#[derive(Debug, Clone, Copy)]
pub struct GridLayout3 {
    pub columns: usize,
    pub cell_size: CGSize,
    pub spacing: f32,
}

impl GridLayout3 {
    pub fn new(columns: usize, cell_size: CGSize, spacing: f32) -> Self {
        Self {
            columns: columns.max(1),
            cell_size,
            spacing,
        }
    }

    pub fn row_count(&self, item_count: usize) -> usize {
        item_count.div_ceil(self.columns)
    }

    pub fn total_size(&self, item_count: usize) -> CGSize {
        if item_count == 0 {
            return CGSize {
                width: 0.0,
                height: 0.0,
            };
        }
        let rows = self.row_count(item_count);
        CGSize {
            width: self.columns as f32 * self.cell_size.width
                + (self.columns - 1) as f32 * self.spacing,
            height: rows as f32 * self.cell_size.height + (rows - 1) as f32 * self.spacing,
        }
    }

    pub fn frame_for(&self, index: usize, origin: CGPoint) -> CGRect {
        let column = index % self.columns;
        let row = index / self.columns;
        CGRect {
            origin: CGPoint {
                x: origin.x + column as f32 * (self.cell_size.width + self.spacing),
                y: origin.y + row as f32 * (self.cell_size.height + self.spacing),
            },
            size: self.cell_size,
        }
    }

    pub fn frames(&self, item_count: usize, origin: CGPoint) -> Vec<CGRect> {
        (0..item_count).map(|i| self.frame_for(i, origin)).collect()
    }
}

// ---------------------------------------------------------------------
// Controls round 3
// ---------------------------------------------------------------------

/// A toggle with a change counter. A disabled toggle ignores
/// changes, the way `.disabled(true)` does.
#[derive(Debug, Clone)]
pub struct ToggleState3 {
    pub is_on: bool,
    pub disabled: bool,
    changes: u32,
}

impl ToggleState3 {
    pub fn new(is_on: bool) -> Self {
        Self {
            is_on,
            disabled: false,
            changes: 0,
        }
    }

    /// Sets the value. Returns true when the value changed.
    pub fn set(&mut self, value: bool) -> bool {
        if self.disabled || self.is_on == value {
            return false;
        }
        self.is_on = value;
        self.changes += 1;
        true
    }

    pub fn toggle(&mut self) -> bool {
        let next = !self.is_on;
        self.set(next)
    }

    pub fn change_count(&self) -> u32 {
        self.changes
    }
}

/// A slider over a closed range with optional step snapping.
/// Values clamp to the range; snapping rounds to the nearest
/// step from the lower bound.
#[derive(Debug, Clone)]
pub struct SliderState3 {
    pub value: f64,
    pub range: (f64, f64),
    pub step: Option<f64>,
    changes: u32,
}

impl SliderState3 {
    pub fn new(value: f64, range: (f64, f64)) -> Self {
        let mut slider = Self {
            value: range.0,
            range,
            step: None,
            changes: 0,
        };
        slider.value = slider.clamped(value);
        slider
    }

    pub fn with_step(mut self, step: f64) -> Self {
        self.step = Some(step);
        self.value = self.snapped(self.value);
        self
    }

    fn clamped(&self, value: f64) -> f64 {
        value.clamp(self.range.0, self.range.1)
    }

    fn snapped(&self, value: f64) -> f64 {
        let value = self.clamped(value);
        match self.step {
            Some(step) if step > 0.0 => {
                let steps = ((value - self.range.0) / step).round();
                self.clamped(self.range.0 + steps * step)
            }
            _ => value,
        }
    }

    /// Sets the value. Returns true when the stored value moved.
    pub fn set(&mut self, value: f64) -> bool {
        let next = self.snapped(value);
        if (next - self.value).abs() < f64::EPSILON {
            return false;
        }
        self.value = next;
        self.changes += 1;
        true
    }

    /// Position in the range as 0.0 to 1.0.
    pub fn fraction(&self) -> f64 {
        let span = self.range.1 - self.range.0;
        if span <= 0.0 {
            return 0.0;
        }
        (self.value - self.range.0) / span
    }

    pub fn set_fraction(&mut self, fraction: f64) -> bool {
        let value = self.range.0 + fraction.clamp(0.0, 1.0) * (self.range.1 - self.range.0);
        self.set(value)
    }

    pub fn change_count(&self) -> u32 {
        self.changes
    }
}

/// A stepper over a closed range. Steps that would leave the
/// range clamp at the bound and report no change once there.
#[derive(Debug, Clone)]
pub struct StepperState3 {
    pub value: i64,
    pub range: (i64, i64),
    pub step: i64,
    changes: u32,
}

impl StepperState3 {
    pub fn new(value: i64, range: (i64, i64), step: i64) -> Self {
        Self {
            value: value.clamp(range.0, range.1),
            range,
            step: step.max(1),
            changes: 0,
        }
    }

    pub fn increment(&mut self) -> bool {
        self.set(self.value + self.step)
    }

    pub fn decrement(&mut self) -> bool {
        self.set(self.value - self.step)
    }

    pub fn set(&mut self, value: i64) -> bool {
        let next = value.clamp(self.range.0, self.range.1);
        if next == self.value {
            return false;
        }
        self.value = next;
        self.changes += 1;
        true
    }

    pub fn can_increment(&self) -> bool {
        self.value < self.range.1
    }

    pub fn can_decrement(&self) -> bool {
        self.value > self.range.0
    }

    pub fn change_count(&self) -> u32 {
        self.changes
    }
}

/// A picker over string options with a selected index.
#[derive(Debug, Clone)]
pub struct PickerState3 {
    pub options: Vec<String>,
    selected: usize,
    changes: u32,
}

impl PickerState3 {
    pub fn new(options: Vec<String>) -> Self {
        Self {
            options,
            selected: 0,
            changes: 0,
        }
    }

    pub fn selected_index(&self) -> usize {
        self.selected
    }

    pub fn selected_value(&self) -> Option<&str> {
        self.options.get(self.selected).map(|s| s.as_str())
    }

    pub fn select(&mut self, index: usize) -> bool {
        if index >= self.options.len() || index == self.selected {
            return false;
        }
        self.selected = index;
        self.changes += 1;
        true
    }

    pub fn select_value(&mut self, value: &str) -> bool {
        match self.options.iter().position(|option| option == value) {
            Some(index) => self.select(index),
            None => false,
        }
    }

    pub fn change_count(&self) -> u32 {
        self.changes
    }
}

// ---------------------------------------------------------------------
// Navigation round 3
// ---------------------------------------------------------------------

/// A navigation path: a root title plus pushed destinations.
/// Popping at the root is a no-op that returns `None`.
#[derive(Debug, Clone)]
pub struct NavigationPath3 {
    root: String,
    stack: Vec<String>,
}

impl NavigationPath3 {
    pub fn new(root: &str) -> Self {
        Self {
            root: root.to_string(),
            stack: Vec::new(),
        }
    }

    pub fn push(&mut self, title: &str) {
        self.stack.push(title.to_string());
    }

    pub fn pop(&mut self) -> Option<String> {
        self.stack.pop()
    }

    pub fn pop_to_root(&mut self) -> usize {
        let popped = self.stack.len();
        self.stack.clear();
        popped
    }

    /// Pops until `title` is on top. Returns false when the
    /// title is not in the stack (the stack is left unchanged).
    pub fn pop_to(&mut self, title: &str) -> bool {
        if title == self.root {
            self.pop_to_root();
            return true;
        }
        match self.stack.iter().rposition(|entry| entry == title) {
            Some(index) => {
                self.stack.truncate(index + 1);
                true
            }
            None => false,
        }
    }

    pub fn current_title(&self) -> &str {
        self.stack.last().unwrap_or(&self.root)
    }

    pub fn depth(&self) -> usize {
        self.stack.len()
    }

    pub fn can_pop(&self) -> bool {
        !self.stack.is_empty()
    }

    /// Root first, then each pushed destination.
    pub fn path_titles(&self) -> Vec<&str> {
        let mut titles = vec![self.root.as_str()];
        titles.extend(self.stack.iter().map(|s| s.as_str()));
        titles
    }
}

/// Tab selection with per-tab badge counts.
#[derive(Debug, Clone)]
pub struct TabSelection3 {
    pub tabs: Vec<String>,
    selected: usize,
    badges: Vec<u32>,
    selections: u32,
}

impl TabSelection3 {
    pub fn new(tabs: Vec<String>) -> Self {
        let badges = vec![0; tabs.len()];
        Self {
            tabs,
            selected: 0,
            badges,
            selections: 0,
        }
    }

    pub fn selected_index(&self) -> usize {
        self.selected
    }

    pub fn selected_tab(&self) -> Option<&str> {
        self.tabs.get(self.selected).map(|s| s.as_str())
    }

    pub fn select(&mut self, index: usize) -> bool {
        if index >= self.tabs.len() || index == self.selected {
            return false;
        }
        self.selected = index;
        self.selections += 1;
        true
    }

    pub fn select_tab(&mut self, name: &str) -> bool {
        match self.tabs.iter().position(|tab| tab == name) {
            Some(index) => self.select(index),
            None => false,
        }
    }

    pub fn set_badge(&mut self, index: usize, count: u32) -> bool {
        match self.badges.get_mut(index) {
            Some(badge) => {
                *badge = count;
                true
            }
            None => false,
        }
    }

    pub fn badge(&self, index: usize) -> u32 {
        self.badges.get(index).copied().unwrap_or(0)
    }

    pub fn total_badges(&self) -> u32 {
        self.badges.iter().sum()
    }

    pub fn selection_count(&self) -> u32 {
        self.selections
    }
}

// ---------------------------------------------------------------------
// Modifiers round 3: chain resolution
// ---------------------------------------------------------------------

/// The concrete style a modifier chain resolves to. Padding sums,
/// opacity multiplies, corner radius takes the largest, offsets
/// sum, frame size is last-wins per axis, and disabled is sticky.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedStyle3 {
    pub padding: f32,
    pub opacity: f32,
    pub corner_radius: f32,
    pub offset_x: f32,
    pub offset_y: f32,
    pub frame_width: Option<f32>,
    pub frame_height: Option<f32>,
    pub rotation_degrees: f32,
    pub scale: f32,
    pub blur_radius: f32,
    pub disabled: bool,
    pub clipped: bool,
    pub border_width: f32,
}

impl Default for ResolvedStyle3 {
    fn default() -> Self {
        Self {
            padding: 0.0,
            opacity: 1.0,
            corner_radius: 0.0,
            offset_x: 0.0,
            offset_y: 0.0,
            frame_width: None,
            frame_height: None,
            rotation_degrees: 0.0,
            scale: 1.0,
            blur_radius: 0.0,
            disabled: false,
            clipped: false,
            border_width: 0.0,
        }
    }
}

pub fn resolve_modifiers3(modifiers: &[Modifier]) -> ResolvedStyle3 {
    let mut style = ResolvedStyle3::default();
    for modifier in modifiers {
        match modifier {
            Modifier::Padding(amount) => style.padding += amount,
            Modifier::Opacity(alpha) => {
                style.opacity = (style.opacity * alpha).clamp(0.0, 1.0)
            }
            Modifier::CornerRadius(radius) => {
                style.corner_radius = style.corner_radius.max(*radius)
            }
            Modifier::Offset { x, y } => {
                style.offset_x += x;
                style.offset_y += y;
            }
            Modifier::Frame { width, height, .. } => {
                if width.is_some() {
                    style.frame_width = *width;
                }
                if height.is_some() {
                    style.frame_height = *height;
                }
            }
            Modifier::RotationEffect(degrees) => style.rotation_degrees += degrees,
            Modifier::ScaleEffect(scale) => style.scale *= scale,
            Modifier::Blur(radius) => style.blur_radius += radius,
            Modifier::Disabled(disabled) => style.disabled = style.disabled || *disabled,
            Modifier::Clipped(clipped) => style.clipped = style.clipped || *clipped,
            Modifier::Border { width, .. } => style.border_width = *width,
            _ => {}
        }
    }
    style
}

/// Applies a resolved style to a frame: frame size overrides
/// first, then padding insets, then the offset shifts the origin.
/// Padding never makes the size negative.
pub fn apply_style_to_frame3(frame: CGRect, style: &ResolvedStyle3) -> CGRect {
    let width = style.frame_width.unwrap_or(frame.size.width);
    let height = style.frame_height.unwrap_or(frame.size.height);
    let inset_width = (width - 2.0 * style.padding).max(0.0);
    let inset_height = (height - 2.0 * style.padding).max(0.0);
    CGRect {
        origin: CGPoint {
            x: frame.origin.x + style.padding + style.offset_x,
            y: frame.origin.y + style.padding + style.offset_y,
        },
        size: CGSize {
            width: inset_width,
            height: inset_height,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use coregraphics::CGColor;

    fn size(width: f32, height: f32) -> CGSize {
        CGSize { width, height }
    }

    #[test]
    fn vertical_stack_layout() {
        let layout = StackLayout3::vertical(10.0, Alignment3::Center);
        let children = vec![size(100.0, 20.0), size(60.0, 30.0), size(80.0, 10.0)];
        assert_eq!(layout.measure(&children), size(100.0, 80.0));
        let frames = layout.arrange(&children, CGPoint { x: 0.0, y: 0.0 });
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0].origin, CGPoint { x: 0.0, y: 0.0 });
        assert_eq!(frames[1].origin, CGPoint { x: 20.0, y: 30.0 });
        assert_eq!(frames[2].origin, CGPoint { x: 10.0, y: 70.0 });
        let leading = StackLayout3::vertical(10.0, Alignment3::Leading);
        assert_eq!(leading.arrange(&children, CGPoint { x: 5.0, y: 5.0 })[1].origin.x, 5.0);
        let trailing = StackLayout3::vertical(10.0, Alignment3::Trailing);
        assert_eq!(trailing.arrange(&children, CGPoint { x: 0.0, y: 0.0 })[1].origin.x, 40.0);
        assert_eq!(layout.measure(&[]), size(0.0, 0.0));
    }

    #[test]
    fn horizontal_stack_and_grid_layout() {
        let layout = StackLayout3::horizontal(5.0, Alignment3::Trailing);
        let children = vec![size(10.0, 40.0), size(20.0, 10.0)];
        assert_eq!(layout.measure(&children), size(35.0, 40.0));
        let frames = layout.arrange(&children, CGPoint { x: 0.0, y: 0.0 });
        assert_eq!(frames[1].origin, CGPoint { x: 15.0, y: 30.0 });

        let grid = GridLayout3::new(3, size(10.0, 10.0), 2.0);
        assert_eq!(grid.row_count(7), 3);
        assert_eq!(grid.total_size(7), size(34.0, 34.0));
        assert_eq!(grid.total_size(0), size(0.0, 0.0));
        assert_eq!(
            grid.frame_for(4, CGPoint { x: 0.0, y: 0.0 }).origin,
            CGPoint { x: 12.0, y: 12.0 }
        );
        assert_eq!(grid.frames(7, CGPoint { x: 0.0, y: 0.0 }).len(), 7);
    }

    #[test]
    fn toggle_and_stepper_controls() {
        let mut toggle = ToggleState3::new(false);
        assert!(toggle.toggle());
        assert!(toggle.is_on);
        assert!(!toggle.set(true));
        assert_eq!(toggle.change_count(), 1);
        toggle.disabled = true;
        assert!(!toggle.toggle());
        assert!(toggle.is_on);

        let mut stepper = StepperState3::new(5, (0, 10), 2);
        assert!(stepper.increment());
        assert_eq!(stepper.value, 7);
        assert!(stepper.increment());
        assert_eq!(stepper.value, 9);
        assert!(stepper.increment());
        assert_eq!(stepper.value, 10);
        assert!(!stepper.can_increment());
        assert!(!stepper.increment());
        assert!(stepper.decrement());
        assert_eq!(stepper.value, 8);
        assert_eq!(stepper.change_count(), 4);
    }

    #[test]
    fn slider_and_picker_controls() {
        let mut slider = SliderState3::new(0.5, (0.0, 1.0)).with_step(0.25);
        assert_eq!(slider.value, 0.5);
        assert!(slider.set(0.68));
        assert_eq!(slider.value, 0.5 + 0.25);
        assert!(!slider.set(0.74));
        assert!(slider.set(2.0));
        assert_eq!(slider.value, 1.0);
        assert_eq!(slider.fraction(), 1.0);
        assert!(slider.set_fraction(0.0));
        assert_eq!(slider.value, 0.0);

        let mut picker = PickerState3::new(vec!["red".into(), "green".into(), "blue".into()]);
        assert_eq!(picker.selected_value(), Some("red"));
        assert!(picker.select_value("blue"));
        assert_eq!(picker.selected_index(), 2);
        assert!(!picker.select_value("purple"));
        assert!(!picker.select(2));
        assert!(!picker.select(9));
        assert_eq!(picker.change_count(), 1);
    }

    #[test]
    fn navigation_path_push_pop() {
        let mut path = NavigationPath3::new("Home");
        assert_eq!(path.current_title(), "Home");
        assert!(!path.can_pop());
        assert_eq!(path.pop(), None);
        path.push("Detail");
        path.push("Settings");
        path.push("About");
        assert_eq!(path.depth(), 3);
        assert_eq!(path.path_titles(), vec!["Home", "Detail", "Settings", "About"]);
        assert!(path.pop_to("Detail"));
        assert_eq!(path.current_title(), "Detail");
        assert_eq!(path.depth(), 1);
        assert!(!path.pop_to("Missing"));
        assert_eq!(path.depth(), 1);
        assert_eq!(path.pop(), Some("Detail".to_string()));
        path.push("Profile");
        assert_eq!(path.pop_to_root(), 1);
        assert_eq!(path.current_title(), "Home");
    }

    #[test]
    fn tab_selection_and_badges() {
        let mut tabs = TabSelection3::new(vec!["Home".into(), "Search".into(), "Profile".into()]);
        assert_eq!(tabs.selected_tab(), Some("Home"));
        assert!(tabs.select_tab("Profile"));
        assert_eq!(tabs.selected_index(), 2);
        assert!(!tabs.select_tab("Missing"));
        assert!(!tabs.select(2));
        assert!(tabs.set_badge(0, 3));
        assert!(tabs.set_badge(2, 1));
        assert!(!tabs.set_badge(9, 1));
        assert_eq!(tabs.badge(0), 3);
        assert_eq!(tabs.total_badges(), 4);
        assert_eq!(tabs.selection_count(), 1);
    }

    #[test]
    fn modifier_chain_resolution() {
        let modifiers = vec![
            Modifier::Padding(8.0),
            Modifier::Opacity(0.5),
            Modifier::Padding(4.0),
            Modifier::Opacity(0.5),
            Modifier::CornerRadius(6.0),
            Modifier::CornerRadius(12.0),
            Modifier::Offset { x: 3.0, y: -2.0 },
            Modifier::Frame {
                width: Some(100.0),
                height: None,
                alignment: crate::FrameAlignment::Center,
            },
            Modifier::Frame {
                width: None,
                height: Some(50.0),
                alignment: crate::FrameAlignment::Center,
            },
            Modifier::Disabled(true),
            Modifier::Background(CGColor::new(1.0, 0.0, 0.0, 1.0)),
        ];
        let style = resolve_modifiers3(&modifiers);
        assert_eq!(style.padding, 12.0);
        assert_eq!(style.opacity, 0.25);
        assert_eq!(style.corner_radius, 12.0);
        assert_eq!(style.offset_x, 3.0);
        assert_eq!(style.offset_y, -2.0);
        assert_eq!(style.frame_width, Some(100.0));
        assert_eq!(style.frame_height, Some(50.0));
        assert!(style.disabled);
        let frame = apply_style_to_frame3(
            CGRect {
                origin: CGPoint { x: 0.0, y: 0.0 },
                size: size(200.0, 200.0),
            },
            &style,
        );
        assert_eq!(frame.origin, CGPoint { x: 15.0, y: 10.0 });
        assert_eq!(frame.size, size(76.0, 26.0));
    }

    #[test]
    fn modifier_chain_defaults_and_clamps() {
        let style = resolve_modifiers3(&[]);
        assert_eq!(style, ResolvedStyle3::default());
        let style = resolve_modifiers3(&[Modifier::Opacity(2.0), Modifier::ScaleEffect(2.0), Modifier::ScaleEffect(0.5)]);
        assert_eq!(style.opacity, 1.0);
        assert_eq!(style.scale, 1.0);
        let frame = apply_style_to_frame3(
            CGRect {
                origin: CGPoint { x: 0.0, y: 0.0 },
                size: size(10.0, 10.0),
            },
            &ResolvedStyle3 {
                padding: 20.0,
                ..ResolvedStyle3::default()
            },
        );
        assert_eq!(frame.size, size(0.0, 0.0));
    }
}
