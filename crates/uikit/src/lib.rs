//! UIKit-compatible windows, views, controls, and view controllers.
//! Milestone 6. Views are backed by real Rust storage and a real
//! layer tree; message dispatch routes through the Objective-C
//! runtime registry (class and selector lookup), and the framework
//! implementation runs in Rust. There is no Android UI here.

use coreanimation::{CABasicAnimation, CALayer, LayerId};
use coregraphics::{CGColor, CGContext, CGFont, CGPoint, CGRect, CGSize};
use objc_runtime::{ClassId, ObjCClass, ObjCMethod, ObjCRuntime};
use std::collections::HashMap;
use std::fmt;

pub mod activity;
pub mod haptics;
pub mod round2;
pub mod round3;
pub mod round4;
pub mod wave2;

pub use activity::{
    ActionSheetButton, ActionSheetButtonStyle, DragSessionState, DropSessionState, UIActionSheet,
    UIActivity, UIActivityItemProvider, UIActivityItemSource, UIContextMenuActionProvider,
    UIDragItem, UIDragSession, UIDropSession, UIPasteboardItemProvider,
};

#[derive(Debug)]
pub enum UIKitError {
    UnknownView(u32),
    UnknownController(u32),
    UnknownWindow(u32),
    UnknownNavigationController(u32),
    UnknownGesture(u32),
    UnknownAlert(u32),
    UnknownTabBarController(u32),
    UnknownSearchController(u32),
    UnknownActivityController(u32),
    UnknownDocumentPicker(u32),
    UnknownSegmentedControl(u32),
    UnknownSlider(u32),
    UnknownSwitch(u32),
    UnknownStepper(u32),
    UnknownPicker(u32),
    UnknownDatePicker(u32),
    UnknownRefreshControl(u32),
    UnknownContextMenu(u32),
    UnknownDragInteraction(u32),
    UnknownDropInteraction(u32),
    UnknownTextView(u32),
    UnknownActivityIndicator(u32),
    UnknownProgressView(u32),
    UnknownPageControl(u32),
    UnknownSearchBar(u32),
    UnknownSplitViewController(u32),
    UnknownPageViewController(u32),
    UnknownPopover(u32),
    UnknownDocumentInteraction(u32),
    UnknownPrintInteraction(u32),
    UnknownToolbar(u32),
    UnknownNavigationBar(u32),
    UnknownTabBar(u32),
    UnknownCloudSharing(u32),
    UnknownReferenceLibrary(u32),
    UnknownDocumentBrowser(u32),
    InvalidState(String),
    RenderError(String),
    UnknownClass(String),
    UnknownSelector(String),
    UnknownObject(u64),
    NoMethod { class: String, selector: String },
    InvalidFrame,
    InvalidGestureTransition(String),
    UnsupportedDispatch { selector: String },
}

impl fmt::Display for UIKitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownView(id) => write!(f, "unknown view {id}"),
            Self::UnknownController(id) => write!(f, "unknown view controller {id}"),
            Self::UnknownWindow(id) => write!(f, "unknown window {id}"),
            Self::UnknownNavigationController(id) => {
                write!(f, "unknown navigation controller {id}")
            }
            Self::UnknownGesture(id) => write!(f, "unknown gesture recognizer {id}"),
            Self::UnknownAlert(id) => write!(f, "unknown alert controller {id}"),
            Self::UnknownTabBarController(id) => {
                write!(f, "unknown tab bar controller {id}")
            }
            Self::UnknownSearchController(id) => {
                write!(f, "unknown search controller {id}")
            }
            Self::UnknownActivityController(id) => {
                write!(f, "unknown activity view controller {id}")
            }
            Self::UnknownDocumentPicker(id) => {
                write!(f, "unknown document picker {id}")
            }
            Self::UnknownSegmentedControl(id) => {
                write!(f, "unknown segmented control {id}")
            }
            Self::UnknownSlider(id) => write!(f, "unknown slider {id}"),
            Self::UnknownSwitch(id) => write!(f, "unknown switch {id}"),
            Self::UnknownStepper(id) => write!(f, "unknown stepper {id}"),
            Self::UnknownPicker(id) => write!(f, "unknown picker {id}"),
            Self::UnknownDatePicker(id) => write!(f, "unknown date picker {id}"),
            Self::UnknownRefreshControl(id) => {
                write!(f, "unknown refresh control {id}")
            }
            Self::UnknownContextMenu(id) => write!(f, "unknown context menu {id}"),
            Self::UnknownDragInteraction(id) => {
                write!(f, "unknown drag interaction {id}")
            }
            Self::UnknownDropInteraction(id) => {
                write!(f, "unknown drop interaction {id}")
            }
            Self::UnknownTextView(id) => write!(f, "unknown text view {id}"),
            Self::UnknownActivityIndicator(id) => {
                write!(f, "unknown activity indicator {id}")
            }
            Self::UnknownProgressView(id) => {
                write!(f, "unknown progress view {id}")
            }
            Self::UnknownPageControl(id) => {
                write!(f, "unknown page control {id}")
            }
            Self::UnknownSearchBar(id) => write!(f, "unknown search bar {id}"),
            Self::UnknownSplitViewController(id) => {
                write!(f, "unknown split view controller {id}")
            }
            Self::UnknownPageViewController(id) => {
                write!(f, "unknown page view controller {id}")
            }
            Self::UnknownPopover(id) => {
                write!(f, "unknown popover presentation controller {id}")
            }
            Self::UnknownDocumentInteraction(id) => {
                write!(f, "unknown document interaction controller {id}")
            }
            Self::UnknownPrintInteraction(id) => {
                write!(f, "unknown print interaction controller {id}")
            }
            Self::UnknownToolbar(id) => write!(f, "unknown toolbar {id}"),
            Self::UnknownNavigationBar(id) => {
                write!(f, "unknown navigation bar {id}")
            }
            Self::UnknownTabBar(id) => write!(f, "unknown tab bar {id}"),
            Self::UnknownCloudSharing(id) => {
                write!(f, "unknown cloud sharing controller {id}")
            }
            Self::UnknownReferenceLibrary(id) => {
                write!(f, "unknown reference library view controller {id}")
            }
            Self::UnknownDocumentBrowser(id) => {
                write!(f, "unknown document browser view controller {id}")
            }
            Self::InvalidState(m) => write!(f, "invalid state: {m}"),
            Self::RenderError(m) => write!(f, "render failed: {m}"),
            Self::UnknownClass(n) => write!(f, "unknown class {n}"),
            Self::UnknownSelector(n) => write!(f, "unknown selector {n}"),
            Self::UnknownObject(id) => write!(f, "unknown object handle {id:#x}"),
            Self::NoMethod { class, selector } => {
                write!(f, "class {class} has no method {selector}")
            }
            Self::InvalidFrame => write!(f, "frame width and height must be positive"),
            Self::InvalidGestureTransition(m) => {
                write!(f, "invalid gesture transition: {m}")
            }
            Self::UnsupportedDispatch { selector } => {
                write!(f, "dispatch does not support selector {selector}")
            }
        }
    }
}

impl std::error::Error for UIKitError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ViewId(pub u32);

impl Default for ViewId {
    fn default() -> Self {
        ViewId(0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ControllerId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WindowId(pub u32);

/// One rendered frame: raw RGBA bytes, row-major, top to bottom.
/// `stride` is the byte distance between rows (`width * 4`).
#[derive(Debug, Clone)]
pub struct RenderedFrame {
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    pub rgba: Vec<u8>,
}

impl RenderedFrame {
    pub fn pixel(&self, x: usize, y: usize) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let at = y * self.stride + x * 4;
        Some([
            self.rgba[at],
            self.rgba[at + 1],
            self.rgba[at + 2],
            self.rgba[at + 3],
        ])
    }
}

/// Tag marking a `UIStackView` created by the SwiftUI
/// renderer. SwiftUI stack placement is computed by the
/// SwiftUI layout engine, so the UIKit layout pass must not
/// re-lay these stacks out with `UIStackView` distribution
/// rules; their arranged frames are already final.
pub const SWIFTUI_MANAGED_STACK_TAG: i32 = 0x5357_4654;

/// A view: frame, color, visibility, hierarchy, and its layer.
#[derive(Debug, Clone)]
pub struct UIView {
    pub id: ViewId,
    pub class_name: String,
    pub frame: CGRect,
    pub background_color: Option<CGColor>,
    pub hidden: bool,
    pub alpha: f32,
    pub tag: i32,
    pub subviews: Vec<ViewId>,
    pub superview: Option<ViewId>,
    pub layer: CALayer,
    pub user_interaction_enabled: bool,
    pub border_width: f32,
    pub border_color: Option<CGColor>,
}

impl UIView {
    pub fn bounds(&self) -> CGRect {
        CGRect::new(0.0, 0.0, self.frame.width(), self.frame.height())
    }

    pub fn center(&self) -> coregraphics::CGPoint {
        self.frame.center()
    }

    pub fn set_frame(&mut self, frame: CGRect) {
        self.frame = frame;
        self.layer.frame = frame;
    }
}

/// Find a layer by id in a layer tree (the root included).
fn find_layer(layer: &CALayer, id: u32) -> Option<&CALayer> {
    if layer.id.0 == id {
        return Some(layer);
    }
    for sub in &layer.sublayers {
        if let Some(found) = find_layer(sub, id) {
            return Some(found);
        }
    }
    None
}

/// Find a layer by id in a layer tree (the root included).
fn find_layer_mut(layer: &mut CALayer, id: u32) -> Option<&mut CALayer> {
    if layer.id.0 == id {
        return Some(layer);
    }
    for sub in &mut layer.sublayers {
        if let Some(found) = find_layer_mut(sub, id) {
            return Some(found);
        }
    }
    None
}

/// Remove a layer by id from a layer tree's sublayers.
fn remove_layer(layer: &mut CALayer, id: u32) -> Option<CALayer> {
    if let Some(at) = layer.sublayers.iter().position(|sub| sub.id.0 == id) {
        return Some(layer.sublayers.remove(at));
    }
    for sub in &mut layer.sublayers {
        if let Some(found) = remove_layer(sub, id) {
            return Some(found);
        }
    }
    None
}

#[derive(Debug, Clone)]
pub struct UILabel {
    pub view: ViewId,
    pub text: String,
    pub font: CGFont,
    pub text_color: CGColor,
    pub number_of_lines: i32,
    /// NSTextAlignment: 0 left, 1 center, 2 right.
    pub text_alignment: i32,
}

/// One UIControl target/action registration: the target is a host
/// object handle, the action is the selector name to invoke on it.
#[derive(Debug, Clone)]
pub struct ButtonTarget {
    pub target: u64,
    pub action: String,
    pub events: u64,
}

/// A button press that fired a registered target/action, recorded
/// so the caller can invoke the guest action method.
#[derive(Debug, Clone)]
pub struct FiredAction {
    pub button: ViewId,
    pub target: u64,
    pub action: String,
    pub events: u64,
}

impl UILabel {
    pub fn text_width(&self) -> f32 {
        self.font.measure_text(&self.text)
    }
}

#[derive(Debug, Clone)]
pub struct UIButton {
    pub view: ViewId,
    pub title: String,
    pub title_color: CGColor,
    pub tap_count: u32,
    pub enabled: bool,
    pub targets: Vec<ButtonTarget>,
}

impl UIButton {
    pub fn press(&mut self) {
        if self.enabled {
            self.tap_count += 1;
        }
    }
}

/// UITableView. `sections` is the data source: one row list
/// per section. The delegate is recorded, not executed: selection
/// and display events land in `delegate_events` in order.
#[derive(Debug, Clone)]
pub struct UITableView {
    pub view: ViewId,
    pub sections: Vec<Vec<String>>,
    pub selected: Option<(usize, usize)>,
    pub reload_count: u32,
    /// Section header titles, one per section when set.
    pub header_titles: Vec<Option<String>>,
    /// Section footer titles, one per section when set.
    pub footer_titles: Vec<Option<String>>,
    /// Delegate callbacks, in order, as
    /// `tableView:didSelectRowAtIndexPath: <section> <row>` and
    /// `tableView:willDisplayCell:forRowAtIndexPath: <section> <row>`.
    pub delegate_events: Vec<String>,
    /// Reusable cells by reuse identifier.
    pub reuse_pool: HashMap<String, Vec<u64>>,
    pub next_cell_id: u64,
    /// Editing mode: rows can be deleted or moved.
    pub editing: bool,
    /// Row height in points; drives `visible_rows`.
    pub row_height: f32,
}

impl UITableView {
    pub fn number_of_sections(&self) -> usize {
        self.sections.len()
    }

    pub fn number_of_rows(&self, section: usize) -> Option<usize> {
        self.sections.get(section).map(|s| s.len())
    }

    pub fn cell_for_row(&self, section: usize, row: usize) -> Option<&str> {
        self.sections
            .get(section)
            .and_then(|s| s.get(row))
            .map(|s| s.as_str())
    }

    pub fn header_title(&self, section: usize) -> Option<&str> {
        self.header_titles
            .get(section)
            .and_then(|t| t.as_deref())
    }

    pub fn footer_title(&self, section: usize) -> Option<&str> {
        self.footer_titles
            .get(section)
            .and_then(|t| t.as_deref())
    }

    pub fn set_header_title(&mut self, section: usize, title: &str) -> bool {
        if section >= self.sections.len() {
            return false;
        }
        while self.header_titles.len() <= section {
            self.header_titles.push(None);
        }
        self.header_titles[section] = Some(title.to_string());
        true
    }

    pub fn set_footer_title(&mut self, section: usize, title: &str) -> bool {
        if section >= self.sections.len() {
            return false;
        }
        while self.footer_titles.len() <= section {
            self.footer_titles.push(None);
        }
        self.footer_titles[section] = Some(title.to_string());
        true
    }

    pub fn select_row(&mut self, section: usize, row: usize) -> bool {
        if self.cell_for_row(section, row).is_some() {
            self.selected = Some((section, row));
            self.delegate_events.push(format!(
                "tableView:didSelectRowAtIndexPath: {section} {row}"
            ));
            true
        } else {
            false
        }
    }

    /// Record that a cell is about to appear on screen.
    pub fn will_display_cell(&mut self, section: usize, row: usize) -> bool {
        if self.cell_for_row(section, row).is_some() {
            self.delegate_events.push(format!(
                "tableView:willDisplayCell:forRowAtIndexPath: {section} {row}"
            ));
            true
        } else {
            false
        }
    }

    pub fn reload_data(&mut self) {
        self.reload_count += 1;
    }

    /// Replace the data source and reload, like a data source
    /// change followed by `reloadData`.
    pub fn reload_with(&mut self, sections: Vec<Vec<String>>) {
        self.sections = sections;
        self.header_titles.clear();
        self.footer_titles.clear();
        self.selected = None;
        self.reload_count += 1;
    }

    /// Delete a row. Only in editing mode, and only for a row
    /// that exists.
    pub fn delete_row(&mut self, section: usize, row: usize) -> bool {
        if !self.editing {
            return false;
        }
        let Some(rows) = self.sections.get_mut(section) else {
            return false;
        };
        if row >= rows.len() {
            return false;
        }
        rows.remove(row);
        if self.selected == Some((section, row)) {
            self.selected = None;
        }
        true
    }

    /// Insert a row. Only in editing mode.
    pub fn insert_row(&mut self, section: usize, row: usize, title: &str) -> bool {
        if !self.editing {
            return false;
        }
        let Some(rows) = self.sections.get_mut(section) else {
            return false;
        };
        if row > rows.len() {
            return false;
        }
        rows.insert(row, title.to_string());
        true
    }

    /// Move a row within its section. Only in editing mode.
    pub fn move_row(&mut self, section: usize, from: usize, to: usize) -> bool {
        if !self.editing {
            return false;
        }
        let Some(rows) = self.sections.get_mut(section) else {
            return false;
        };
        if from >= rows.len() || to >= rows.len() {
            return false;
        }
        let cell = rows.remove(from);
        rows.insert(to, cell);
        if self.selected == Some((section, from)) {
            self.selected = Some((section, to));
        }
        true
    }

    /// Take a reusable cell for `identifier`, or mint a new one.
    pub fn dequeue_reusable_cell(&mut self, identifier: &str) -> u64 {
        if let Some(pool) = self.reuse_pool.get_mut(identifier) {
            if let Some(cell) = pool.pop() {
                return cell;
            }
        }
        let cell = self.next_cell_id;
        self.next_cell_id += 1;
        cell
    }

    /// Return a cell to the reuse pool.
    pub fn recycle_cell(&mut self, identifier: &str, cell: u64) {
        self.reuse_pool
            .entry(identifier.to_string())
            .or_default()
            .push(cell);
    }

    /// Rows intersecting the viewport `[offset_y, offset_y +
    /// viewport_height)` at `row_height` per row, as
    /// (section, row) pairs.
    pub fn visible_rows(&self, viewport_height: f32, offset_y: f32) -> Vec<(usize, usize)> {
        if self.row_height <= 0.0 || viewport_height <= 0.0 {
            return Vec::new();
        }
        let first = (offset_y / self.row_height).floor().max(0.0) as usize;
        let last = ((offset_y + viewport_height) / self.row_height).ceil() as usize;
        let mut out = Vec::new();
        let mut index = 0usize;
        for (section, rows) in self.sections.iter().enumerate() {
            for row in 0..rows.len() {
                if index >= first && index < last {
                    out.push((section, row));
                }
                index += 1;
            }
        }
        out
    }
}

#[derive(Debug, Clone)]
pub struct UIViewController {
    pub id: ControllerId,
    pub class_name: String,
    pub view: Option<ViewId>,
    pub lifecycle: Vec<String>,
    pub loaded: bool,
    pub memory_warnings: u32,
}

impl UIViewController {
    pub fn load_view(&mut self, view: ViewId) {
        self.view = Some(view);
        if !self.loaded {
            self.loaded = true;
            self.lifecycle.push("viewDidLoad".to_string());
        }
    }

    pub fn view_will_appear(&mut self) {
        self.lifecycle.push("viewWillAppear".to_string());
    }

    pub fn view_did_appear(&mut self) {
        self.lifecycle.push("viewDidAppear".to_string());
    }

    pub fn view_will_disappear(&mut self) {
        self.lifecycle.push("viewWillDisappear".to_string());
    }

    pub fn view_did_disappear(&mut self) {
        self.lifecycle.push("viewDidDisappear".to_string());
    }
}

#[derive(Debug, Clone)]
pub struct UIWindow {
    pub id: WindowId,
    pub root_view_controller: Option<ControllerId>,
    pub visible: bool,
    pub level: f32,
    /// The window's frame, set by `initWithFrame:`.
    pub frame: CGRect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NavigationControllerId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GestureId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AlertId(pub u32);

/// A navigation controller: a stack of view controllers. The top
/// controller is the visible one; pushing runs the outgoing
/// controller's disappear lifecycle and the incoming controller's
/// appear lifecycle.
#[derive(Debug, Clone)]
pub struct UINavigationController {
    pub id: NavigationControllerId,
    pub stack: Vec<ControllerId>,
}

impl UINavigationController {
    pub fn top(&self) -> Option<ControllerId> {
        self.stack.last().copied()
    }

    pub fn depth(&self) -> usize {
        self.stack.len()
    }
}

/// A scroll view: a viewport over a larger content area. The
/// offset is clamped to the content size minus the viewport size,
/// never negative, never past the end.
#[derive(Debug, Clone)]
pub struct UIScrollView {
    pub view: ViewId,
    pub content_size: CGSize,
    pub content_offset: CGPoint,
}

impl UIScrollView {
    fn max_offset(&self, viewport: CGSize) -> CGPoint {
        CGPoint::new(
            (self.content_size.width - viewport.width).max(0.0),
            (self.content_size.height - viewport.height).max(0.0),
        )
    }

    pub fn set_content_offset(&mut self, offset: CGPoint, viewport: CGSize) {
        let max = self.max_offset(viewport);
        self.content_offset = CGPoint::new(
            offset.x.clamp(0.0, max.x),
            offset.y.clamp(0.0, max.y),
        );
    }

    /// Move the offset just enough that `rect` is fully visible.
    pub fn scroll_rect_to_visible(&mut self, rect: CGRect, viewport: CGSize) {
        let mut offset = self.content_offset;
        if rect.x() < offset.x {
            offset.x = rect.x();
        } else if rect.x() + rect.width() > offset.x + viewport.width {
            offset.x = rect.x() + rect.width() - viewport.width;
        }
        if rect.y() < offset.y {
            offset.y = rect.y();
        } else if rect.y() + rect.height() > offset.y + viewport.height {
            offset.y = rect.y() + rect.height() - viewport.height;
        }
        self.set_content_offset(offset, viewport);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GestureKind {
    Tap,
    Swipe,
    LongPress,
    Pinch,
    Rotation,
    Pan,
    ScreenEdgePan,
    Hover,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GestureState {
    Possible,
    Began,
    Changed,
    Ended,
    Cancelled,
    Failed,
}

/// A gesture recognizer with a real state machine. A tap goes
/// Possible to Ended in one step; a swipe goes through Began and
/// Changed; a long press must begin before it can change or end.
/// Continuous gestures (pinch, rotation, pan, edge pan, hover)
/// go Possible to Began, then Changed as the fingers move, then
/// Ended. Any other transition is an error, not a silent no-op.
/// Continuous gestures carry their current value: pinch scale,
/// rotation in radians, pan translation and velocity.
#[derive(Debug, Clone)]
pub struct UIGestureRecognizer {
    pub id: GestureId,
    pub view: ViewId,
    pub kind: GestureKind,
    pub state: GestureState,
    pub taps_required: u32,
    pub scale: f64,
    pub rotation: f64,
    pub translation_x: f32,
    pub translation_y: f32,
    pub velocity_x: f32,
    pub velocity_y: f32,
}

impl UIGestureRecognizer {
    fn transition(&mut self, next: GestureState) -> Result<(), UIKitError> {
        let allowed = match (self.kind, self.state, next) {
            (_, GestureState::Possible, GestureState::Ended)
                if self.kind == GestureKind::Tap =>
            {
                true
            }
            (_, GestureState::Possible, GestureState::Began) => true,
            (_, GestureState::Began, GestureState::Changed) => true,
            (_, GestureState::Began, GestureState::Ended) => true,
            (_, GestureState::Changed, GestureState::Changed) => true,
            (_, GestureState::Changed, GestureState::Ended) => true,
            (_, _, GestureState::Cancelled) => true,
            (_, _, GestureState::Failed) => true,
            _ => false,
        };
        if !allowed {
            return Err(UIKitError::InvalidGestureTransition(format!(
                "{:?} cannot go from {:?} to {:?}",
                self.kind, self.state, next
            )));
        }
        self.state = next;
        Ok(())
    }

    pub fn begin(&mut self) -> Result<(), UIKitError> {
        self.transition(GestureState::Began)
    }

    pub fn change(&mut self) -> Result<(), UIKitError> {
        self.transition(GestureState::Changed)
    }

    pub fn end(&mut self) -> Result<(), UIKitError> {
        self.transition(GestureState::Ended)
    }

    /// A tap recognizes in one step.
    pub fn recognize_tap(&mut self) -> Result<(), UIKitError> {
        if self.kind != GestureKind::Tap {
            return Err(UIKitError::InvalidGestureTransition(
                "recognize_tap is only for tap recognizers".to_string(),
            ));
        }
        self.transition(GestureState::Ended)
    }

    pub fn cancel(&mut self) -> Result<(), UIKitError> {
        self.transition(GestureState::Cancelled)
    }

    pub fn fail(&mut self) -> Result<(), UIKitError> {
        self.transition(GestureState::Failed)
    }

    fn require_kind(&self, kind: GestureKind, what: &str) -> Result<(), UIKitError> {
        if self.kind != kind {
            return Err(UIKitError::InvalidGestureTransition(format!(
                "{what} is only for {kind:?} recognizers"
            )));
        }
        Ok(())
    }

    /// Current pinch scale. Pinch only; the scale must be positive.
    pub fn set_pinch_scale(&mut self, scale: f64) -> Result<(), UIKitError> {
        self.require_kind(GestureKind::Pinch, "set_pinch_scale")?;
        if !(scale > 0.0) {
            return Err(UIKitError::InvalidGestureTransition(format!(
                "pinch scale must be positive, got {scale}"
            )));
        }
        self.scale = scale;
        Ok(())
    }

    /// Current rotation in radians. Rotation only.
    pub fn set_rotation(&mut self, rotation: f64) -> Result<(), UIKitError> {
        self.require_kind(GestureKind::Rotation, "set_rotation")?;
        self.rotation = rotation;
        Ok(())
    }

    /// Current pan translation in points. Pan and edge pan only.
    pub fn set_translation(&mut self, x: f32, y: f32) -> Result<(), UIKitError> {
        if self.kind != GestureKind::Pan && self.kind != GestureKind::ScreenEdgePan {
            return Err(UIKitError::InvalidGestureTransition(
                "set_translation is only for pan recognizers".to_string(),
            ));
        }
        self.translation_x = x;
        self.translation_y = y;
        Ok(())
    }

    /// Current pan velocity in points per second. Pan and edge pan only.
    pub fn set_velocity(&mut self, x: f32, y: f32) -> Result<(), UIKitError> {
        if self.kind != GestureKind::Pan && self.kind != GestureKind::ScreenEdgePan {
            return Err(UIKitError::InvalidGestureTransition(
                "set_velocity is only for pan recognizers".to_string(),
            ));
        }
        self.velocity_x = x;
        self.velocity_y = y;
        Ok(())
    }
}

/// An edit menu: the actions offered for selected text, and the
/// one the user picked. Presenting twice or picking an action on
/// a dismissed menu is an error.
#[derive(Debug, Clone)]
pub struct UIEditMenuInteraction {
    pub view: ViewId,
    pub items: Vec<String>,
    pub presented: bool,
    pub chosen: Option<String>,
}

impl UIEditMenuInteraction {
    pub fn new(view: ViewId, items: Vec<String>) -> Self {
        Self {
            view,
            items,
            presented: false,
            chosen: None,
        }
    }

    pub fn present(&mut self) -> Result<(), UIKitError> {
        if self.presented {
            return Err(UIKitError::InvalidGestureTransition(
                "edit menu is already presented".to_string(),
            ));
        }
        if self.items.is_empty() {
            return Err(UIKitError::InvalidGestureTransition(
                "edit menu has no items".to_string(),
            ));
        }
        self.presented = true;
        Ok(())
    }

    pub fn dismiss(&mut self) {
        self.presented = false;
    }

    pub fn choose(&mut self, index: usize) -> Result<String, UIKitError> {
        if !self.presented {
            return Err(UIKitError::InvalidGestureTransition(
                "cannot choose from a dismissed edit menu".to_string(),
            ));
        }
        let item = self
            .items
            .get(index)
            .ok_or_else(|| UIKitError::InvalidGestureTransition(format!("no menu item {index}")))?;
        let item = item.clone();
        self.chosen = Some(item.clone());
        self.presented = false;
        Ok(item)
    }
}

/// Find interaction: search text in a document, step through the
/// matches. The match list is supplied by the caller; the
/// interaction only tracks where the search is.
#[derive(Debug, Clone)]
pub struct UIFindInteraction {
    pub view: ViewId,
    pub query: String,
    pub match_count: usize,
    pub current_match: Option<usize>,
}

impl UIFindInteraction {
    pub fn new(view: ViewId) -> Self {
        Self {
            view,
            query: String::new(),
            match_count: 0,
            current_match: None,
        }
    }

    /// A new query resets the match list and the position.
    pub fn set_query(&mut self, query: &str, match_count: usize) {
        self.query = query.to_string();
        self.match_count = match_count;
        self.current_match = None;
    }

    /// Step to the next match, wrapping to the first.
    pub fn find_next(&mut self) -> Option<usize> {
        if self.match_count == 0 {
            return None;
        }
        let next = match self.current_match {
            None => 0,
            Some(i) => (i + 1) % self.match_count,
        };
        self.current_match = Some(next);
        Some(next)
    }

    /// Step to the previous match, wrapping to the last.
    pub fn find_previous(&mut self) -> Option<usize> {
        if self.match_count == 0 {
            return None;
        }
        let prev = match self.current_match {
            None => self.match_count - 1,
            Some(0) => self.match_count - 1,
            Some(i) => i - 1,
        };
        self.current_match = Some(prev);
        Some(prev)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StackAxis {
    Horizontal,
    Vertical,
}

/// A stack view: lays its arranged subviews out in order along one
/// axis with fixed spacing. Each child keeps its own size.
#[derive(Debug, Clone)]
pub struct UIStackView {
    pub view: ViewId,
    pub axis: StackAxis,
    pub spacing: f32,
    pub arranged_subviews: Vec<ViewId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertStyle {
    Alert,
    ActionSheet,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertActionStyle {
    Default,
    Cancel,
    Destructive,
}

#[derive(Debug, Clone)]
pub struct AlertAction {
    pub title: String,
    pub style: AlertActionStyle,
}

/// An alert controller: title, message, actions, and the action
/// the user picked, if any. Presenting twice or tapping an action
/// on a dismissed alert is an error.
#[derive(Debug, Clone)]
pub struct UIAlertController {
    pub id: AlertId,
    pub title: String,
    pub message: String,
    pub style: AlertStyle,
    pub actions: Vec<AlertAction>,
    pub presented: bool,
    pub chosen: Option<String>,
}

impl UIAlertController {
    pub fn present(&mut self) -> Result<(), UIKitError> {
        if self.presented {
            return Err(UIKitError::InvalidGestureTransition(
                "alert is already presented".to_string(),
            ));
        }
        self.presented = true;
        Ok(())
    }

    pub fn dismiss(&mut self) {
        self.presented = false;
    }

    pub fn tap_action(&mut self, index: usize) -> Result<String, UIKitError> {
        if !self.presented {
            return Err(UIKitError::InvalidGestureTransition(
                "cannot tap an action on a dismissed alert".to_string(),
            ));
        }
        let action = self
            .actions
            .get(index)
            .ok_or_else(|| UIKitError::InvalidGestureTransition(format!("no action {index}")))?;
        let title = action.title.clone();
        self.chosen = Some(title.clone());
        self.presented = false;
        Ok(title)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TabBarControllerId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SearchControllerId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ActivityId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DocumentPickerId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SplitViewControllerId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PageViewControllerId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PopoverId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DocumentInteractionId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PrintInteractionId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CloudSharingId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReferenceLibraryId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DocumentBrowserId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RefreshControlId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ContextMenuId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DragInteractionId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DropInteractionId(pub u32);

/// A search controller: typing filters the item list by a
/// case-insensitive substring match. An empty query shows every
/// item, and the controller is active while a query is set.
#[derive(Debug, Clone)]
pub struct UISearchController {
    pub id: SearchControllerId,
    pub items: Vec<String>,
    pub search_text: String,
    pub active: bool,
    pub filtered: Vec<String>,
}

impl UISearchController {
    pub fn update_search_text(&mut self, text: &str) {
        self.search_text = text.to_string();
        self.active = !text.is_empty();
        let needle = text.to_lowercase();
        self.filtered = if needle.is_empty() {
            self.items.clone()
        } else {
            self.items
                .iter()
                .filter(|item| item.to_lowercase().contains(&needle))
                .cloned()
                .collect()
        };
    }

    pub fn results(&self) -> &[String] {
        &self.filtered
    }
}

/// A share sheet: the activity items are the things being
/// shared. Presenting shows the sheet; completing it records
/// the chosen activity, cancelling records a cancelled
/// completion. No real share target is contacted.
#[derive(Debug, Clone)]
pub struct UIActivityViewController {
    pub id: ActivityId,
    pub activity_items: Vec<String>,
    pub presented: bool,
    pub completed: Option<bool>,
    pub completed_activity: Option<String>,
}

impl UIActivityViewController {
    pub fn complete(&mut self, activity: &str) {
        self.presented = false;
        self.completed = Some(true);
        self.completed_activity = Some(activity.to_string());
    }

    pub fn cancel(&mut self) {
        self.presented = false;
        self.completed = Some(false);
        self.completed_activity = None;
    }
}

/// A document picker: presenting shows the picker, and picking
/// returns the canned file URL the test configured. No real
/// file browser opens.
#[derive(Debug, Clone)]
pub struct UIDocumentPickerViewController {
    pub id: DocumentPickerId,
    pub presented: bool,
    pub picked: Option<String>,
    pub canned_url: String,
}

// ---------------------------------------------------------------
// Round 5 controls (Milestone 28). All are backed by real Rust
// state; value-changed events are counted and recorded so a
// test can assert the control actually fired.
// ---------------------------------------------------------------

/// A segmented control: one segment selected at a time, or none
/// (`selected_segment_index` is -1). Changing the selection
/// records a value-changed event.
#[derive(Debug, Clone)]
pub struct UISegmentedControl {
    pub view: ViewId,
    pub segments: Vec<String>,
    pub selected_segment_index: i32,
    pub value_changed_count: u32,
}

impl UISegmentedControl {
    pub fn select_segment(&mut self, index: i32) -> Result<(), UIKitError> {
        if index < -1 || index >= self.segments.len() as i32 {
            return Err(UIKitError::InvalidState(format!(
                "segment index {index} is out of range for {} segments",
                self.segments.len()
            )));
        }
        if index != self.selected_segment_index {
            self.selected_segment_index = index;
            self.value_changed_count += 1;
        }
        Ok(())
    }

    pub fn selected_title(&self) -> Option<&str> {
        if self.selected_segment_index < 0 {
            None
        } else {
            self.segments
                .get(self.selected_segment_index as usize)
                .map(String::as_str)
        }
    }
}

/// A slider: a continuous value between `minimum_value` and
/// `maximum_value`. Setting the value clamps it and records a
/// value-changed event when it moves.
#[derive(Debug, Clone)]
pub struct UISlider {
    pub view: ViewId,
    pub value: f32,
    pub minimum_value: f32,
    pub maximum_value: f32,
    pub continuous: bool,
    pub value_changed_count: u32,
}

impl UISlider {
    pub fn set_value(&mut self, value: f32) {
        let clamped = value.clamp(self.minimum_value, self.maximum_value);
        if clamped != self.value {
            self.value = clamped;
            self.value_changed_count += 1;
        }
    }
}

/// A switch: on or off, with a value-changed event on flip.
#[derive(Debug, Clone)]
pub struct UISwitch {
    pub view: ViewId,
    pub on: bool,
    pub value_changed_count: u32,
}

impl UISwitch {
    pub fn set_on(&mut self, on: bool) {
        if on != self.on {
            self.on = on;
            self.value_changed_count += 1;
        }
    }
}

/// A stepper: increments and decrements by `step_value`,
/// clamped to the range, or wrapping around it when `wraps`.
#[derive(Debug, Clone)]
pub struct UIStepper {
    pub view: ViewId,
    pub value: f64,
    pub minimum_value: f64,
    pub maximum_value: f64,
    pub step_value: f64,
    pub wraps: bool,
    pub value_changed_count: u32,
}

impl UIStepper {
    pub fn increment(&mut self) {
        self.step_by(self.step_value);
    }

    pub fn decrement(&mut self) {
        self.step_by(-self.step_value);
    }

    fn step_by(&mut self, delta: f64) {
        let mut next = self.value + delta;
        if self.wraps {
            // Wrap around the stepped range: past the maximum
            // returns to the minimum, past the minimum to the
            // maximum.
            let cycle = self.maximum_value - self.minimum_value + self.step_value;
            if cycle > 0.0 {
                next = self.minimum_value
                    + (next - self.minimum_value).rem_euclid(cycle);
            }
        } else {
            next = next.clamp(self.minimum_value, self.maximum_value);
        }
        if next != self.value {
            self.value = next;
            self.value_changed_count += 1;
        }
    }
}

/// A picker view: components (columns) of rows. The delegate
/// events record each selection, in order.
#[derive(Debug, Clone)]
pub struct UIPickerView {
    pub view: ViewId,
    pub components: Vec<Vec<String>>,
    pub selected_rows: Vec<i32>,
    pub delegate_events: Vec<String>,
}

impl UIPickerView {
    pub fn number_of_components(&self) -> usize {
        self.components.len()
    }

    pub fn number_of_rows(&self, component: usize) -> usize {
        self.components.get(component).map(Vec::len).unwrap_or(0)
    }

    pub fn select_row(
        &mut self,
        row: i32,
        component: usize,
    ) -> Result<(), UIKitError> {
        let rows = self.components.get(component).ok_or_else(|| {
            UIKitError::InvalidState(format!("no picker component {component}"))
        })?;
        if row < 0 || row as usize >= rows.len() {
            return Err(UIKitError::InvalidState(format!(
                "picker row {row} is out of range for component {component}"
            )));
        }
        self.selected_rows[component] = row;
        let title = rows[row as usize].clone();
        self.delegate_events.push(format!(
            "didSelectRow {row} inComponent {component}: {title}"
        ));
        Ok(())
    }

    pub fn selected_row(&self, component: usize) -> Option<i32> {
        self.selected_rows.get(component).copied()
    }
}

/// A date picker mode, matching UIDatePickerMode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UIDatePickerMode {
    Time,
    Date,
    DateAndTime,
    CountDownTimer,
}

/// A date picker: a date (unix seconds) within optional
/// bounds, in one mode. Setting the date clamps it to the
/// bounds and records a value-changed event when it moves.
#[derive(Debug, Clone)]
pub struct UIDatePicker {
    pub view: ViewId,
    pub date: i64,
    pub mode: UIDatePickerMode,
    pub minimum_date: Option<i64>,
    pub maximum_date: Option<i64>,
    pub value_changed_count: u32,
}

impl UIDatePicker {
    pub fn set_date(&mut self, date: i64) {
        let mut clamped = date;
        if let Some(min) = self.minimum_date {
            clamped = clamped.max(min);
        }
        if let Some(max) = self.maximum_date {
            clamped = clamped.min(max);
        }
        if clamped != self.date {
            self.date = clamped;
            self.value_changed_count += 1;
        }
    }
}

/// A refresh control: attached to a scroll view, it spins while
/// refreshing and records a value-changed event when it starts.
#[derive(Debug, Clone)]
pub struct UIRefreshControl {
    pub id: RefreshControlId,
    pub refreshing: bool,
    pub value_changed_count: u32,
}

impl UIRefreshControl {
    pub fn begin_refreshing(&mut self) {
        if !self.refreshing {
            self.refreshing = true;
            self.value_changed_count += 1;
        }
    }

    pub fn end_refreshing(&mut self) {
        self.refreshing = false;
    }
}

/// A multi-line editable text view. Delegate events record
/// editing and text changes, in order.
#[derive(Debug, Clone)]
pub struct UITextView {
    pub view: ViewId,
    pub text: String,
    pub editable: bool,
    /// Selected range as (location, length) in characters.
    pub selected_range: (usize, usize),
    pub delegate_events: Vec<String>,
}

impl UITextView {
    /// Replace the text. Records a `textViewDidChange` event
    /// when the text actually changes.
    pub fn set_text(&mut self, text: &str) {
        if self.text != text {
            self.text = text.to_string();
            // A programmatic set keeps the caret at the end.
            self.selected_range = (self.text.chars().count(), 0);
            self.delegate_events.push("textViewDidChange".to_string());
        }
    }

    /// Move the caret/selection. Clamped to the text length.
    pub fn set_selected_range(&mut self, location: usize, length: usize) {
        let len = self.text.chars().count();
        let loc = location.min(len);
        self.selected_range = (loc, length.min(len - loc));
    }

    pub fn begin_editing(&mut self) {
        self.delegate_events
            .push("textViewDidBeginEditing".to_string());
    }

    pub fn end_editing(&mut self) {
        self.delegate_events
            .push("textViewDidEndEditing".to_string());
    }
}

/// Activity indicator style, matching
/// UIActivityIndicatorView.Style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityIndicatorStyle {
    Medium,
    Large,
}

/// A spinner. It animates until stopped; when
/// `hides_when_stopped` is set it is hidden while idle.
#[derive(Debug, Clone)]
pub struct UIActivityIndicatorView {
    pub view: ViewId,
    pub animating: bool,
    pub style: ActivityIndicatorStyle,
    pub hides_when_stopped: bool,
}

impl UIActivityIndicatorView {
    pub fn start_animating(&mut self) {
        self.animating = true;
    }

    pub fn stop_animating(&mut self) {
        self.animating = false;
    }

    pub fn is_hidden(&self) -> bool {
        self.hides_when_stopped && !self.animating
    }
}

/// A progress bar: `progress` in [0, 1]. Setting it clamps;
/// the animated flag is recorded, not rendered over time.
#[derive(Debug, Clone)]
pub struct UIProgressView {
    pub view: ViewId,
    pub progress: f32,
    pub animated_sets: u32,
}

impl UIProgressView {
    pub fn set_progress(&mut self, progress: f32, animated: bool) {
        self.progress = progress.clamp(0.0, 1.0);
        if animated {
            self.animated_sets += 1;
        }
    }
}

/// A page control: dots for `number_of_pages`, one current.
/// Tapping a dot moves the current page and records an event.
#[derive(Debug, Clone)]
pub struct UIPageControl {
    pub view: ViewId,
    pub number_of_pages: u32,
    pub current_page: u32,
    pub hides_for_single_page: bool,
    pub value_changed_count: u32,
}

impl UIPageControl {
    pub fn set_current_page(&mut self, page: u32) -> bool {
        if page >= self.number_of_pages {
            return false;
        }
        if page != self.current_page {
            self.current_page = page;
            self.value_changed_count += 1;
        }
        true
    }

    pub fn is_hidden(&self) -> bool {
        self.hides_for_single_page && self.number_of_pages <= 1
    }
}

/// A search bar: text, placeholder, and scope buttons. The
/// delegate events record text changes, search-button taps,
/// and cancel taps, in order.
#[derive(Debug, Clone)]
pub struct UISearchBar {
    pub view: ViewId,
    pub text: String,
    pub placeholder: String,
    pub scope_titles: Vec<String>,
    pub selected_scope: usize,
    pub delegate_events: Vec<String>,
}

impl UISearchBar {
    pub fn set_text(&mut self, text: &str) {
        if self.text != text {
            self.text = text.to_string();
            self.delegate_events
                .push(format!("searchBar:textDidChange: {text}"));
        }
    }

    pub fn select_scope(&mut self, scope: usize) -> bool {
        if scope >= self.scope_titles.len() {
            return false;
        }
        self.selected_scope = scope;
        self.delegate_events.push(format!(
            "searchBar:selectedScopeButtonIndexDidChange: {scope}"
        ));
        true
    }

    pub fn tap_search_button(&mut self) {
        self.delegate_events
            .push("searchBarSearchButtonClicked:".to_string());
    }

    pub fn tap_cancel_button(&mut self) {
        self.text.clear();
        self.delegate_events
            .push("searchBarCancelButtonClicked:".to_string());
    }
}

/// One menu action in a context menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UIAction {
    pub title: String,
    pub identifier: String,
}

/// A context menu: a list of actions with an optional preview.
/// Presenting shows it; choosing an action records the commit.
#[derive(Debug, Clone)]
pub struct UIContextMenuConfiguration {
    pub id: ContextMenuId,
    pub actions: Vec<UIAction>,
    pub preview: Option<String>,
    pub presented: bool,
    pub committed: Option<String>,
}

impl UIContextMenuConfiguration {
    pub fn present(&mut self) {
        self.presented = true;
    }

    pub fn dismiss(&mut self) {
        self.presented = false;
    }

    pub fn commit(&mut self, identifier: &str) -> Result<(), UIKitError> {
        if !self.actions.iter().any(|a| a.identifier == identifier) {
            return Err(UIKitError::InvalidState(format!(
                "no menu action {identifier}"
            )));
        }
        self.committed = Some(identifier.to_string());
        self.presented = false;
        Ok(())
    }
}

/// What a drop target offers for a drag item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UIDropProposal {
    Copy,
    Move,
    Forbidden,
    Cancel,
}

/// A drag interaction: sessions start on a view and carry item
/// providers (here, plain strings).
#[derive(Debug, Clone)]
pub struct UIDragInteraction {
    pub id: DragInteractionId,
    pub view: ViewId,
    pub sessions: Vec<Vec<String>>,
}

/// A drop interaction: sessions receive items, and each drop
/// records the proposal that was offered.
#[derive(Debug, Clone)]
pub struct UIDropInteraction {
    pub id: DropInteractionId,
    pub view: ViewId,
    pub received: Vec<String>,
    pub proposals: Vec<UIDropProposal>,
}

/// Horizontal or vertical size class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeClass {
    Compact,
    Regular,
    Unspecified,
}

/// Light or dark appearance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserInterfaceStyle {
    Unspecified,
    Light,
    Dark,
}

/// The trait collection of the current environment: size
/// classes, appearance, and the Dynamic Type size category.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UITraitCollection {
    pub horizontal_size_class: SizeClass,
    pub vertical_size_class: SizeClass,
    pub user_interface_style: UserInterfaceStyle,
    pub preferred_content_size_category: String,
}

impl Default for UITraitCollection {
    fn default() -> Self {
        Self {
            // An iPhone in portrait.
            horizontal_size_class: SizeClass::Compact,
            vertical_size_class: SizeClass::Regular,
            user_interface_style: UserInterfaceStyle::Light,
            preferred_content_size_category: "large".to_string(),
        }
    }
}

/// Accessibility trait bits, matching UIAccessibilityTrait
/// values.
pub mod accessibility_traits {
    pub const NONE: u64 = 0;
    pub const BUTTON: u64 = 1;
    pub const LINK: u64 = 2;
    pub const IMAGE: u64 = 4;
    pub const SELECTED: u64 = 8;
    pub const PLAYS_SOUND: u64 = 16;
    pub const KEYBOARD_KEY: u64 = 32;
    pub const STATIC_TEXT: u64 = 64;
    pub const SUMMARY_ELEMENT: u64 = 128;
    pub const NOT_ENABLED: u64 = 256;
    pub const UPDATES_FREQUENTLY: u64 = 512;
    pub const SEARCH_FIELD: u64 = 1024;
    pub const STARTS_MEDIA_SESSION: u64 = 2048;
    pub const ADJUSTABLE: u64 = 4096;
    pub const ALLOWS_DIRECT_INTERACTION: u64 = 8192;
    pub const CAUSES_PAGE_TURN: u64 = 16384;
    pub const HEADER: u64 = 32768;
}

/// A collection view: sections of items laid out by a flow
/// layout. Cells are recycled through a reuse pool keyed by reuse
/// identifier: dequeue hands back a pooled cell id when one is
/// available, otherwise a fresh id.
#[derive(Debug, Clone)]
pub struct UICollectionView {
    pub view: ViewId,
    pub sections: Vec<Vec<String>>,
    pub item_size: CGSize,
    pub spacing: f32,
    pub line_spacing: f32,
    pub selected: Option<(usize, usize)>,
    pub reload_count: u32,
    pub reuse_pool: HashMap<String, Vec<u64>>,
    pub next_cell_id: u64,
}

impl UICollectionView {
    pub fn number_of_sections(&self) -> usize {
        self.sections.len()
    }

    pub fn number_of_items(&self, section: usize) -> Option<usize> {
        self.sections.get(section).map(|s| s.len())
    }

    pub fn cell_for_item(&self, section: usize, item: usize) -> Option<&str> {
        self.sections
            .get(section)
            .and_then(|s| s.get(item))
            .map(|s| s.as_str())
    }

    /// Flow layout positions for one section: items fill rows
    /// left to right, wrapping when the next item would pass the
    /// viewport width. At least one item fits per row.
    pub fn layout_positions(&self, section: usize, viewport_width: f32) -> Vec<CGRect> {
        let Some(items) = self.sections.get(section) else {
            return Vec::new();
        };
        let per_row = ((viewport_width + self.spacing)
            / (self.item_size.width + self.spacing))
            .floor()
            .max(1.0) as usize;
        items
            .iter()
            .enumerate()
            .map(|(i, _)| {
                let row = i / per_row;
                let col = i % per_row;
                CGRect::new(
                    col as f32 * (self.item_size.width + self.spacing),
                    row as f32 * (self.item_size.height + self.line_spacing),
                    self.item_size.width,
                    self.item_size.height,
                )
            })
            .collect()
    }

    pub fn dequeue_reusable_cell(&mut self, identifier: &str) -> u64 {
        if let Some(pool) = self.reuse_pool.get_mut(identifier) {
            if let Some(id) = pool.pop() {
                return id;
            }
        }
        let id = self.next_cell_id;
        self.next_cell_id += 1;
        id
    }

    pub fn recycle_cell(&mut self, identifier: &str, cell: u64) {
        self.reuse_pool.entry(identifier.to_string()).or_default().push(cell);
    }

    pub fn select_item(&mut self, section: usize, item: usize) -> bool {
        if self.cell_for_item(section, item).is_some() {
            self.selected = Some((section, item));
            true
        } else {
            false
        }
    }

    pub fn reload_data(&mut self) {
        self.reload_count += 1;
    }
}

/// One dimension of a compositional layout size: a fraction of
/// the container, an absolute number of points, or an estimate
/// the layout treats as absolute.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum NSCollectionLayoutDimension {
    FractionalWidth(f32),
    FractionalHeight(f32),
    Absolute(f32),
    Estimated(f32),
}

impl NSCollectionLayoutDimension {
    /// Resolve against the container size in this axis.
    pub fn resolve(&self, container: f32) -> f32 {
        match self {
            Self::FractionalWidth(f) | Self::FractionalHeight(f) => container * f,
            Self::Absolute(v) | Self::Estimated(v) => *v,
        }
    }
}

/// A compositional layout item size: width and height dims.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NSCollectionLayoutSize {
    pub width: NSCollectionLayoutDimension,
    pub height: NSCollectionLayoutDimension,
}

impl NSCollectionLayoutSize {
    pub fn new(width: NSCollectionLayoutDimension, height: NSCollectionLayoutDimension) -> Self {
        Self { width, height }
    }
}

/// How a group arranges its items.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NSCollectionLayoutGroupDirection {
    Horizontal,
    Vertical,
}

/// A group of items in a compositional layout: `count` items of
/// one size, laid along `direction` with `inter_item_spacing`
/// between them. A horizontal group splits the container width
/// between its items; a vertical group stacks them full width.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NSCollectionLayoutGroup {
    pub direction: NSCollectionLayoutGroupDirection,
    pub count: usize,
    pub item_size: NSCollectionLayoutSize,
    pub inter_item_spacing: f32,
}

impl NSCollectionLayoutGroup {
    /// Frames for one full group starting at `origin`, inside
    /// `container_width`. The group height is the item height
    /// for a horizontal group, and the stacked item heights for
    /// a vertical group.
    pub fn frames(&self, origin: CGPoint, container_width: f32) -> Vec<CGRect> {
        if self.count == 0 {
            return Vec::new();
        }
        let item_w = self.item_size.width.resolve(container_width);
        let item_h = self.item_size.height.resolve(container_width);
        match self.direction {
            NSCollectionLayoutGroupDirection::Horizontal => {
                let width = (container_width
                    - self.inter_item_spacing * (self.count.saturating_sub(1) as f32))
                    / self.count as f32;
                (0..self.count)
                    .map(|i| {
                        CGRect::new(
                            origin.x + i as f32 * (width + self.inter_item_spacing),
                            origin.y,
                            width,
                            item_h,
                        )
                    })
                    .collect()
            }
            NSCollectionLayoutGroupDirection::Vertical => (0..self.count)
                .map(|i| {
                    CGRect::new(
                        origin.x,
                        origin.y + i as f32 * (item_h + self.inter_item_spacing),
                        item_w,
                        item_h,
                    )
                })
                .collect(),
        }
    }

    pub fn height(&self, container_width: f32) -> f32 {
        let item_h = self.item_size.height.resolve(container_width);
        match self.direction {
            NSCollectionLayoutGroupDirection::Horizontal => item_h,
            NSCollectionLayoutGroupDirection::Vertical => {
                item_h * self.count as f32
                    + self.inter_item_spacing * self.count.saturating_sub(1) as f32
            }
        }
    }
}

/// One section of a compositional layout: a repeating group,
/// spacing between groups, content insets, and optional header
/// and footer heights.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NSCollectionLayoutSection {
    pub group: NSCollectionLayoutGroup,
    pub inter_group_spacing: f32,
    pub content_top: f32,
    pub content_bottom: f32,
    pub header_height: f32,
    pub footer_height: f32,
}

impl NSCollectionLayoutSection {
    pub fn new(group: NSCollectionLayoutGroup) -> Self {
        Self {
            group,
            inter_group_spacing: 0.0,
            content_top: 0.0,
            content_bottom: 0.0,
            header_height: 0.0,
            footer_height: 0.0,
        }
    }
}

/// A compositional layout: sections of repeating groups.
/// `layout_frames` lays out each section's items in order and
/// returns one frame list per section, plus the total content
/// height.
#[derive(Debug, Clone, PartialEq)]
pub struct UICollectionViewCompositionalLayout {
    pub sections: Vec<NSCollectionLayoutSection>,
}

impl UICollectionViewCompositionalLayout {
    pub fn new(sections: Vec<NSCollectionLayoutSection>) -> Self {
        Self { sections }
    }

    pub fn layout_frames(
        &self,
        items_per_section: &[usize],
        container_width: f32,
    ) -> (Vec<Vec<CGRect>>, f32) {
        let mut all = Vec::new();
        let mut y = 0.0f32;
        for (si, section) in self.sections.iter().enumerate() {
            let count = items_per_section.get(si).copied().unwrap_or(0);
            y += section.content_top + section.header_height;
            let mut frames = Vec::new();
            let mut remaining = count;
            while remaining > 0 {
                let take = remaining.min(section.group.count.max(1));
                let group = NSCollectionLayoutGroup {
                    count: take,
                    ..section.group
                };
                let mut group_frames = group.frames(CGPoint::new(0.0, y), container_width);
                frames.append(&mut group_frames);
                y += group.height(container_width) + section.inter_group_spacing;
                remaining -= take;
            }
            if count > 0 {
                y -= section.inter_group_spacing;
            }
            y += section.footer_height + section.content_bottom;
            all.push(frames);
        }
        (all, y)
    }
}

/// A snapshot for a diffable data source: ordered sections,
/// each with ordered item ids.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiffableSnapshot {
    pub sections: Vec<String>,
    pub items: HashMap<String, Vec<String>>,
}

impl DiffableSnapshot {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn append_sections(&mut self, sections: &[&str]) {
        for s in sections {
            if !self.sections.contains(&s.to_string()) {
                self.sections.push(s.to_string());
                self.items.entry(s.to_string()).or_default();
            }
        }
    }

    pub fn append_items(&mut self, section: &str, items: &[&str]) {
        self.items
            .entry(section.to_string())
            .or_default()
            .extend(items.iter().map(|s| s.to_string()));
        if !self.sections.contains(&section.to_string()) {
            self.sections.push(section.to_string());
        }
    }

    fn position(&self, item: &str) -> Option<(usize, usize)> {
        for (si, section) in self.sections.iter().enumerate() {
            if let Some(items) = self.items.get(section) {
                if let Some(ii) = items.iter().position(|i| i == item) {
                    return Some((si, ii));
                }
            }
        }
        None
    }

    fn all_items(&self) -> Vec<String> {
        self.sections
            .iter()
            .flat_map(|s| self.items.get(s).cloned().unwrap_or_default())
            .collect()
    }
}

/// What changed between two snapshots.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiffableDiff {
    pub inserted_sections: Vec<String>,
    pub deleted_sections: Vec<String>,
    pub inserted_items: Vec<String>,
    pub deleted_items: Vec<String>,
    /// Items present in both snapshots at a different position.
    pub moved_items: Vec<String>,
}

/// A diffable data source: applying a snapshot computes the
/// diff against the current one and makes it current.
#[derive(Debug, Clone, Default)]
pub struct UIDiffableDataSource {
    pub current: DiffableSnapshot,
}

impl UIDiffableDataSource {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apply(&mut self, snapshot: DiffableSnapshot) -> DiffableDiff {
        let mut diff = DiffableDiff::default();
        for s in &snapshot.sections {
            if !self.current.sections.contains(s) {
                diff.inserted_sections.push(s.clone());
            }
        }
        for s in &self.current.sections {
            if !snapshot.sections.contains(s) {
                diff.deleted_sections.push(s.clone());
            }
        }
        let old_items = self.current.all_items();
        let new_items = snapshot.all_items();
        for item in &new_items {
            if !old_items.contains(item) {
                diff.inserted_items.push(item.clone());
            } else if self.current.position(item) != snapshot.position(item) {
                diff.moved_items.push(item.clone());
            }
        }
        for item in &old_items {
            if !new_items.contains(item) {
                diff.deleted_items.push(item.clone());
            }
        }
        self.current = snapshot;
        diff
    }
}

/// Focus direction for the focus engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusDirection {
    Up,
    Down,
    Left,
    Right,
}

/// A mock focus engine: focusable items in a grid of
/// `columns` columns, moved with arrow directions. Movement
/// clamps at the edges instead of wrapping; moving off the
/// grid is a no-op that returns false.
#[derive(Debug, Clone, Default)]
pub struct UIFocusEngine {
    pub items: Vec<String>,
    pub columns: usize,
    pub focused: Option<usize>,
    pub focus_log: Vec<String>,
}

impl UIFocusEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_items(&mut self, items: &[&str], columns: usize) {
        self.items = items.iter().map(|s| s.to_string()).collect();
        self.columns = columns.max(1);
        self.focused = if self.items.is_empty() {
            None
        } else {
            Some(0)
        };
        self.focus_log.clear();
    }

    pub fn focused_item(&self) -> Option<&str> {
        self.focused
            .and_then(|i| self.items.get(i))
            .map(|s| s.as_str())
    }

    pub fn move_focus(&mut self, direction: FocusDirection) -> bool {
        let Some(current) = self.focused else {
            return false;
        };
        let cols = self.columns;
        let rows = (self.items.len() + cols - 1) / cols;
        let row = current / cols;
        let col = current % cols;
        let (nrow, ncol) = match direction {
            FocusDirection::Up => (row.saturating_sub(1), col),
            FocusDirection::Down => ((row + 1).min(rows - 1), col),
            FocusDirection::Left => (row, col.saturating_sub(1)),
            FocusDirection::Right => (row, (col + 1).min(cols - 1)),
        };
        let next = nrow * cols + ncol;
        if next >= self.items.len() || next == current {
            return false;
        }
        self.focused = Some(next);
        self.focus_log
            .push(format!("focus: {} -> {}", self.items[current], self.items[next]));
        true
    }
}

/// Pointer hover style for a pointer interaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerStyle {
    Hover,
    Lift,
}

/// A mock pointer interaction: hovering an item records it as
/// hovered with a style; leaving clears it. The log records
/// every hover and exit.
#[derive(Debug, Clone, Default)]
pub struct UIPointerInteraction {
    pub hovered: Option<String>,
    pub style: Option<PointerStyle>,
    pub hover_log: Vec<String>,
}

impl UIPointerInteraction {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn hover(&mut self, item: &str, style: PointerStyle) {
        self.hovered = Some(item.to_string());
        self.style = Some(style);
        self.hover_log.push(format!("hover: {item}"));
    }

    pub fn leave(&mut self) {
        if let Some(item) = self.hovered.take() {
            self.hover_log.push(format!("leave: {item}"));
        }
        self.style = None;
    }

    pub fn hovered_item(&self) -> Option<&str> {
        self.hovered.as_deref()
    }
}

/// A tab bar controller: an ordered set of view controllers with
/// one selected. Selecting a tab runs the outgoing controller's
/// disappear lifecycle and the incoming controller's appear
/// lifecycle, the same as a navigation push.
#[derive(Debug, Clone)]
pub struct UITabBarController {
    pub id: TabBarControllerId,
    pub controllers: Vec<ControllerId>,
    pub selected_index: usize,
    /// Tab bar items: titles and badges shown under each tab.
    pub tab_items: Vec<UITabBarItem>,
}

impl UITabBarController {
    pub fn selected_controller(&self) -> Option<ControllerId> {
        self.controllers.get(self.selected_index).copied()
    }
}

/// How a split view shows its two panes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitDisplayMode {
    Automatic,
    PrimaryHidden,
    AllVisible,
    PrimaryOverlay,
}

/// A split view controller: a master pane and a detail pane. In a
/// regular-width window both show; in a compact window (width
/// under 600 points, an iPhone in portrait) the split collapses
/// and only the detail shows, the master reachable by a back
/// button. `show_detail` replaces the detail and, when collapsed,
/// hides the master.
#[derive(Debug, Clone)]
pub struct UISplitViewController {
    pub id: SplitViewControllerId,
    pub master: Option<ControllerId>,
    pub detail: Option<ControllerId>,
    pub display_mode: SplitDisplayMode,
    pub collapsed: bool,
    pub width: f64,
}

/// Width under which the split collapses to one pane.
pub const SPLIT_COLLAPSE_WIDTH: f64 = 600.0;

impl UISplitViewController {
    pub fn new(id: SplitViewControllerId, master: Option<ControllerId>, detail: Option<ControllerId>) -> Self {
        Self {
            id,
            master,
            detail,
            display_mode: SplitDisplayMode::Automatic,
            collapsed: false,
            width: 1024.0,
        }
    }

    /// Record the window width; collapsing follows it.
    pub fn update_width(&mut self, width: f64) {
        self.width = width;
        self.collapsed = width < SPLIT_COLLAPSE_WIDTH;
    }

    /// Controllers currently on screen, master first.
    pub fn visible_controllers(&self) -> Vec<ControllerId> {
        match (self.master, self.detail) {
            (Some(master), Some(detail)) => {
                if self.collapsed {
                    vec![detail]
                } else {
                    vec![master, detail]
                }
            }
            (Some(master), None) => vec![master],
            (None, Some(detail)) => vec![detail],
            (None, None) => Vec::new(),
        }
    }

    pub fn show_detail(&mut self, detail: ControllerId) {
        self.detail = Some(detail);
    }

    pub fn show_master(&mut self, master: ControllerId) {
        self.master = Some(master);
    }
}

/// Page transition style for a page view controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageTransitionStyle {
    PageCurl,
    Scroll,
}

/// Page navigation direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageNavigationOrientation {
    Horizontal,
    Vertical,
}

/// A page view controller: an ordered set of pages with one
/// current. Turning a page runs the outgoing page's disappear
/// lifecycle and the incoming page's appear lifecycle. Going past
/// either end is ignored and returns false, not an error.
#[derive(Debug, Clone)]
pub struct UIPageViewController {
    pub id: PageViewControllerId,
    pub pages: Vec<ControllerId>,
    pub current: usize,
    pub transition_style: PageTransitionStyle,
    pub orientation: PageNavigationOrientation,
}

impl UIPageViewController {
    pub fn new(
        id: PageViewControllerId,
        pages: Vec<ControllerId>,
        transition_style: PageTransitionStyle,
        orientation: PageNavigationOrientation,
    ) -> Self {
        Self {
            id,
            pages,
            current: 0,
            transition_style,
            orientation,
        }
    }

    pub fn current_controller(&self) -> Option<ControllerId> {
        self.pages.get(self.current).copied()
    }

    pub fn page_before(&self) -> Option<ControllerId> {
        self.current
            .checked_sub(1)
            .and_then(|i| self.pages.get(i).copied())
    }

    pub fn page_after(&self) -> Option<ControllerId> {
        self.pages.get(self.current + 1).copied()
    }

    pub fn set_current(&mut self, index: usize) -> bool {
        if index >= self.pages.len() {
            return false;
        }
        self.current = index;
        true
    }

    pub fn next(&mut self) -> bool {
        self.set_current(self.current + 1)
    }

    pub fn previous(&mut self) -> bool {
        match self.current.checked_sub(1) {
            Some(index) => self.set_current(index),
            None => false,
        }
    }
}

/// Arrow directions a popover may point. Bit values match
/// UIPopoverArrowDirection.
pub mod popover_arrow {
    pub const UP: u64 = 1;
    pub const DOWN: u64 = 2;
    pub const LEFT: u64 = 4;
    pub const RIGHT: u64 = 8;
    pub const ANY: u64 = UP | DOWN | LEFT | RIGHT;
}

/// A popover presentation controller: a view controller shown in
/// a floating box anchored to a rect in a source view. Presenting
/// records the anchor and the arrow directions the popover may
/// use; dismissing records that it went away.
#[derive(Debug, Clone)]
pub struct UIPopoverPresentationController {
    pub id: PopoverId,
    pub presented_controller: Option<ControllerId>,
    pub source_view: Option<ViewId>,
    pub source_rect: CGRect,
    pub permitted_arrow_directions: u64,
    pub presented: bool,
    /// Arrows actually used for the last presentation.
    pub arrow_direction: u64,
}

impl UIPopoverPresentationController {
    pub fn new(id: PopoverId) -> Self {
        Self {
            id,
            presented_controller: None,
            source_view: None,
            source_rect: CGRect::new(0.0, 0.0, 0.0, 0.0),
            permitted_arrow_directions: popover_arrow::ANY,
            presented: false,
            arrow_direction: 0,
        }
    }

    /// Present over `controller`, anchored to `rect` in
    /// `source_view`. The arrow picks the first permitted
    /// direction, preferring down, then up, then left, then right.
    pub fn present(
        &mut self,
        controller: ControllerId,
        source_view: ViewId,
        rect: CGRect,
    ) {
        self.presented_controller = Some(controller);
        self.source_view = Some(source_view);
        self.source_rect = rect;
        self.presented = true;
        for dir in [
            popover_arrow::DOWN,
            popover_arrow::UP,
            popover_arrow::LEFT,
            popover_arrow::RIGHT,
        ] {
            if self.permitted_arrow_directions & dir != 0 {
                self.arrow_direction = dir;
                break;
            }
        }
    }

    pub fn dismiss(&mut self) {
        self.presented = false;
        self.presented_controller = None;
        self.arrow_direction = 0;
    }
}

/// A document interaction controller: preview a file and offer
/// to open it in another app. The open-in list is a fixed mock
/// set of apps; a real device asks the system for apps that
/// handle the file's type.
#[derive(Debug, Clone)]
pub struct UIDocumentInteractionController {
    pub id: DocumentInteractionId,
    pub url: String,
    pub name: String,
    pub preview_shown: bool,
    pub open_in_shown: bool,
}

impl UIDocumentInteractionController {
    pub fn new(id: DocumentInteractionId, url: impl Into<String>) -> Self {
        let url = url.into();
        let name = url
            .rsplit('/')
            .next()
            .unwrap_or("")
            .to_string();
        Self {
            id,
            url,
            name,
            preview_shown: false,
            open_in_shown: false,
        }
    }

    /// Show a Quick Look preview. False when there is no file.
    pub fn present_preview(&mut self) -> bool {
        if self.url.is_empty() {
            return false;
        }
        self.preview_shown = true;
        true
    }

    /// Show the Open In menu and return the apps that would be
    /// offered. Files and Mail always appear; Books appears for
    /// PDFs and EPUBs.
    pub fn present_open_in_menu(&mut self) -> Vec<String> {
        self.open_in_shown = true;
        let mut apps = vec!["Files".to_string(), "Mail".to_string()];
        let lower = self.url.to_lowercase();
        if lower.ends_with(".pdf") || lower.ends_with(".epub") {
            apps.push("Books".to_string());
        }
        apps
    }
}

/// What a print job produces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrintOutputType {
    General,
    Photo,
    Grayscale,
}

/// Outcome of a mock print job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrintJobStatus {
    Completed,
    Cancelled,
    Failed,
}

#[derive(Debug, Clone)]
pub struct PrintJob {
    pub job_name: String,
    pub pages_printed: u32,
    pub status: PrintJobStatus,
}

/// A print interaction controller: a job name, items to print,
/// and a mock print run. Presenting prints every item as one
/// page each and reports the job completed; there is no printer
/// here, so the job is the record of what would have printed.
#[derive(Debug, Clone)]
pub struct UIPrintInteractionController {
    pub id: PrintInteractionId,
    pub job_name: String,
    pub output_type: PrintOutputType,
    pub items: Vec<String>,
    pub shows_page_range: bool,
}

impl UIPrintInteractionController {
    pub fn new(id: PrintInteractionId, job_name: impl Into<String>) -> Self {
        Self {
            id,
            job_name: job_name.into(),
            output_type: PrintOutputType::General,
            items: Vec::new(),
            shows_page_range: false,
        }
    }

    pub fn add_item(&mut self, item: impl Into<String>) {
        self.items.push(item.into());
    }

    /// Run the job: one page per item.
    pub fn present(&self) -> PrintJob {
        PrintJob {
            job_name: self.job_name.clone(),
            pages_printed: self.items.len() as u32,
            status: PrintJobStatus::Completed,
        }
    }

    /// Cancel before printing: no pages, status cancelled.
    pub fn cancel(&self) -> PrintJob {
        PrintJob {
            job_name: self.job_name.clone(),
            pages_printed: 0,
            status: PrintJobStatus::Cancelled,
        }
    }
}

/// Bar button item styles. Values match UIBarButtonItemStyle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UIBarButtonItemStyle {
    Plain,
    Done,
}

/// System items. Values match UIBarButtonSystemItem.
pub mod bar_button_system_item {
    pub const DONE: u64 = 0;
    pub const CANCEL: u64 = 1;
    pub const EDIT: u64 = 2;
    pub const SAVE: u64 = 3;
    pub const ADD: u64 = 4;
    pub const FLEXIBLE_SPACE: u64 = 5;
    pub const FIXED_SPACE: u64 = 6;
    pub const COMPOSE: u64 = 7;
    pub const REPLY: u64 = 8;
    pub const ACTION: u64 = 9;
    pub const SEARCH: u64 = 12;
}

/// A bar button item: a title or a system item, a style, and
/// whether it is enabled. Disabled items do not fire when tapped.
#[derive(Debug, Clone, PartialEq)]
pub struct UIBarButtonItem {
    pub title: String,
    pub style: UIBarButtonItemStyle,
    pub system_item: Option<u64>,
    pub enabled: bool,
    pub tag: i32,
    /// Fixed-space width; only meaningful for FIXED_SPACE items.
    pub width: f64,
}

impl UIBarButtonItem {
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            style: UIBarButtonItemStyle::Plain,
            system_item: None,
            enabled: true,
            tag: 0,
            width: 0.0,
        }
    }

    pub fn new_system(system_item: u64) -> Self {
        let title = match system_item {
            bar_button_system_item::DONE => "Done",
            bar_button_system_item::CANCEL => "Cancel",
            bar_button_system_item::EDIT => "Edit",
            bar_button_system_item::SAVE => "Save",
            bar_button_system_item::ADD => "Add",
            bar_button_system_item::COMPOSE => "Compose",
            bar_button_system_item::REPLY => "Reply",
            bar_button_system_item::ACTION => "Action",
            bar_button_system_item::SEARCH => "Search",
            _ => "",
        };
        Self {
            title: title.to_string(),
            style: UIBarButtonItemStyle::Plain,
            system_item: Some(system_item),
            enabled: true,
            tag: 0,
            width: 0.0,
        }
    }

    /// A flexible space: pushes the items around it apart. It has
    /// no title and never fires.
    pub fn flexible_space() -> Self {
        Self {
            title: String::new(),
            style: UIBarButtonItemStyle::Plain,
            system_item: Some(bar_button_system_item::FLEXIBLE_SPACE),
            enabled: false,
            tag: 0,
            width: 0.0,
        }
    }

    pub fn fixed_space(width: f64) -> Self {
        Self {
            title: String::new(),
            style: UIBarButtonItemStyle::Plain,
            system_item: Some(bar_button_system_item::FIXED_SPACE),
            enabled: false,
            tag: 0,
            width,
        }
    }
}

/// A toolbar: a row of bar button items. Tapping an enabled item
/// records its title; tapping a disabled item or an out-of-range
/// index records nothing and returns None.
#[derive(Debug, Clone)]
pub struct UIToolbar {
    pub view: ViewId,
    pub items: Vec<UIBarButtonItem>,
    pub translucent: bool,
    pub bar_style: i32,
    /// Titles tapped, in order.
    pub tapped: Vec<String>,
}

impl UIToolbar {
    pub fn new(view: ViewId, items: Vec<UIBarButtonItem>) -> Self {
        Self {
            view,
            items,
            translucent: true,
            bar_style: 0,
            tapped: Vec::new(),
        }
    }

    pub fn set_items(&mut self, items: Vec<UIBarButtonItem>) {
        self.items = items;
    }

    pub fn item_titles(&self) -> Vec<String> {
        self.items.iter().map(|i| i.title.clone()).collect()
    }

    pub fn tap_item(&mut self, index: usize) -> Option<String> {
        let item = self.items.get(index)?;
        if !item.enabled {
            return None;
        }
        let title = item.title.clone();
        self.tapped.push(title.clone());
        Some(title)
    }
}

/// A blur style: the material `UIBlurEffect` applies. The
/// `radius` is the nominal blur radius in points for the style,
/// recorded here so a test can read back what the effect does
/// without a GPU.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UIBlurEffectStyle {
    ExtraLight,
    Light,
    Dark,
    Regular,
    Prominent,
    SystemUltraThinMaterial,
    SystemThinMaterial,
    SystemMaterial,
    SystemThickMaterial,
    SystemChromeMaterial,
}

impl UIBlurEffectStyle {
    /// The nominal blur radius in points for this style.
    pub fn radius(&self) -> f32 {
        match self {
            Self::ExtraLight => 30.0,
            Self::Light => 30.0,
            Self::Dark => 30.0,
            Self::Regular => 20.0,
            Self::Prominent => 20.0,
            Self::SystemUltraThinMaterial => 10.0,
            Self::SystemThinMaterial => 15.0,
            Self::SystemMaterial => 20.0,
            Self::SystemThickMaterial => 30.0,
            Self::SystemChromeMaterial => 25.0,
        }
    }
}

/// `UIBlurEffect`: a blur of one style.
#[derive(Debug, Clone, PartialEq)]
pub struct UIBlurEffect {
    pub style: UIBlurEffectStyle,
}

impl UIBlurEffect {
    pub fn new(style: UIBlurEffectStyle) -> Self {
        Self { style }
    }

    /// The nominal blur radius for this effect's style.
    pub fn radius(&self) -> f32 {
        self.style.radius()
    }
}

/// `UIVibrancyEffect`: a vibrancy effect over a blur effect,
/// which brightens content drawn under it.
#[derive(Debug, Clone, PartialEq)]
pub struct UIVibrancyEffect {
    pub blur_effect: UIBlurEffect,
}

impl UIVibrancyEffect {
    pub fn new(blur_effect: UIBlurEffect) -> Self {
        Self { blur_effect }
    }
}

/// `UIVisualEffect`: either a blur or a vibrancy effect.
#[derive(Debug, Clone, PartialEq)]
pub enum UIVisualEffect {
    Blur(UIBlurEffect),
    Vibrancy(UIVibrancyEffect),
}

impl UIVisualEffect {
    /// The blur style underneath this effect, if any.
    pub fn blur_style(&self) -> Option<UIBlurEffectStyle> {
        match self {
            Self::Blur(effect) => Some(effect.style),
            Self::Vibrancy(effect) => Some(effect.blur_effect.style),
        }
    }
}

/// `UIVisualEffectView`: a view that blurs what is behind it and
/// hosts `content_view` on top of the blur. The content view is a
/// plain view created with the effect view, the way the real
/// `contentView` exists from the start.
#[derive(Debug, Clone)]
pub struct UIVisualEffectView {
    pub view: ViewId,
    pub effect: Option<UIVisualEffect>,
    pub content_view: ViewId,
}

impl UIVisualEffectView {
    pub fn new(view: ViewId, effect: Option<UIVisualEffect>, content_view: ViewId) -> Self {
        Self {
            view,
            effect,
            content_view,
        }
    }

    /// The blur radius of the current effect, or 0 with no
    /// effect.
    pub fn blur_radius(&self) -> f32 {
        match &self.effect {
            Some(UIVisualEffect::Blur(effect)) => effect.radius(),
            Some(UIVisualEffect::Vibrancy(effect)) => effect.blur_effect.radius(),
            None => 0.0,
        }
    }
}

/// A navigation bar: a title, an optional back button title, a
/// stack of navigation item titles, and large-title preference.
/// The tint color is the bar's background tint.
#[derive(Debug, Clone)]
pub struct UINavigationBar {
    pub view: ViewId,
    pub title: String,
    pub back_button_title: Option<String>,
    pub prefers_large_titles: bool,
    pub bar_tint_color: Option<CGColor>,
    /// Navigation item titles, bottom to top.
    pub items: Vec<String>,
}

impl UINavigationBar {
    pub fn new(view: ViewId) -> Self {
        Self {
            view,
            title: String::new(),
            back_button_title: None,
            prefers_large_titles: false,
            bar_tint_color: None,
            items: Vec::new(),
        }
    }

    pub fn set_title(&mut self, title: impl Into<String>) {
        self.title = title.into();
    }

    pub fn push_item(&mut self, title: impl Into<String>) {
        self.items.push(title.into());
    }

    pub fn pop_item(&mut self) -> Option<String> {
        self.items.pop()
    }

    pub fn top_item(&self) -> Option<&str> {
        self.items.last().map(|s| s.as_str())
    }
}

/// One tab bar item: a title, an optional image name, and an
/// optional badge string (a count, or "!" for attention).
#[derive(Debug, Clone, PartialEq)]
pub struct UITabBarItem {
    pub title: String,
    pub image: Option<String>,
    pub badge: Option<String>,
}

impl UITabBarItem {
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            image: None,
            badge: None,
        }
    }

    pub fn with_badge(mut self, badge: impl Into<String>) -> Self {
        self.badge = Some(badge.into());
        self
    }
}

/// A tab bar: items with titles and badges, and the selected
/// item. Selecting out of range is ignored and returns false.
#[derive(Debug, Clone)]
pub struct UITabBar {
    pub view: ViewId,
    pub items: Vec<UITabBarItem>,
    pub selected_item: Option<usize>,
}

impl UITabBar {
    pub fn new(view: ViewId, items: Vec<UITabBarItem>) -> Self {
        Self {
            view,
            items,
            selected_item: None,
        }
    }

    pub fn set_items(&mut self, items: Vec<UITabBarItem>) {
        self.items = items;
        self.selected_item = None;
    }

    pub fn select_item(&mut self, index: usize) -> bool {
        if index >= self.items.len() {
            return false;
        }
        self.selected_item = Some(index);
        true
    }

    pub fn set_badge(&mut self, index: usize, badge: Option<String>) -> bool {
        match self.items.get_mut(index) {
            Some(item) => {
                item.badge = badge;
                true
            }
            None => false,
        }
    }

    pub fn selected_title(&self) -> Option<&str> {
        self.selected_item
            .and_then(|i| self.items.get(i))
            .map(|item| item.title.as_str())
    }
}

/// A cloud sharing controller: a mock share sheet for a
/// CloudKit share. Presenting records that the sheet showed;
/// without a container (`available` false) it refuses. There is
/// no CloudKit here, so participants are names only.
#[derive(Debug, Clone)]
pub struct UICloudSharingController {
    pub id: CloudSharingId,
    pub share_title: String,
    pub participants: Vec<String>,
    pub presented: bool,
    pub available: bool,
}

impl UICloudSharingController {
    pub fn new(id: CloudSharingId, share_title: impl Into<String>) -> Self {
        Self {
            id,
            share_title: share_title.into(),
            participants: Vec::new(),
            presented: false,
            available: true,
        }
    }

    pub fn add_participant(&mut self, name: impl Into<String>) {
        self.participants.push(name.into());
    }

    /// Show the share sheet. False when there is no container.
    pub fn present(&mut self) -> bool {
        if !self.available {
            return false;
        }
        self.presented = true;
        true
    }

    pub fn dismiss(&mut self) {
        self.presented = false;
    }
}

/// The built-in dictionary for reference lookups. Real iOS asks
/// the system dictionary; this one holds a few entries and says
/// so for anything else.
fn reference_definition(term: &str) -> Option<&'static str> {
    match term.to_lowercase().as_str() {
        "apple" => Some("A fruit; also the company behind iOS."),
        "swift" => Some("Apple's programming language for iOS, macOS, and more."),
        "kernel" => Some("The core of an operating system."),
        "metal" => Some("Apple's low-level GPU API."),
        "dyld" => Some("The dynamic linker that loads Mach-O images."),
        "runtime" => Some("The environment in which code runs."),
        _ => None,
    }
}

/// A reference library view controller: a dictionary lookup for
/// one term. Unknown terms have no definition.
#[derive(Debug, Clone)]
pub struct UIReferenceLibraryViewController {
    pub id: ReferenceLibraryId,
    pub term: String,
    pub definition: Option<String>,
}

impl UIReferenceLibraryViewController {
    pub fn for_term(id: ReferenceLibraryId, term: impl Into<String>) -> Self {
        let term = term.into();
        let definition = reference_definition(&term).map(|d| d.to_string());
        Self {
            id,
            term,
            definition,
        }
    }

    pub fn has_definition(&self) -> bool {
        self.definition.is_some()
    }
}

/// One document in a document browser: name, URL, and size.
#[derive(Debug, Clone, PartialEq)]
pub struct DocumentEntry {
    pub name: String,
    pub url: String,
    pub size: u64,
}

/// A document browser view controller: a list of documents the
/// user can open, create, and delete. Opening records the
/// selection and the name; creating fails when the browser does
/// not allow it.
#[derive(Debug, Clone)]
pub struct UIDocumentBrowserViewController {
    pub id: DocumentBrowserId,
    pub documents: Vec<DocumentEntry>,
    pub selected: Option<usize>,
    pub allows_create: bool,
    pub allowed_types: Vec<String>,
    /// Names opened, in order.
    pub opened: Vec<String>,
}

impl UIDocumentBrowserViewController {
    pub fn new(id: DocumentBrowserId) -> Self {
        Self {
            id,
            documents: Vec::new(),
            selected: None,
            allows_create: true,
            allowed_types: Vec::new(),
            opened: Vec::new(),
        }
    }

    pub fn add_document(&mut self, name: impl Into<String>, url: impl Into<String>, size: u64) {
        self.documents.push(DocumentEntry {
            name: name.into(),
            url: url.into(),
            size,
        });
    }

    /// Open a document: records the selection and the name.
    /// Out of range returns None.
    pub fn open_document(&mut self, index: usize) -> Option<DocumentEntry> {
        let entry = self.documents.get(index)?.clone();
        self.selected = Some(index);
        self.opened.push(entry.name.clone());
        Some(entry)
    }

    /// Create a document in the browser's Documents folder. None
    /// when creation is not allowed.
    pub fn create_document(&mut self, name: impl Into<String>) -> Option<DocumentEntry> {
        if !self.allows_create {
            return None;
        }
        let name = name.into();
        let entry = DocumentEntry {
            url: format!("Documents/{name}"),
            name,
            size: 0,
        };
        self.documents.push(entry.clone());
        Some(entry)
    }

    pub fn delete_document(&mut self, index: usize) -> bool {
        if index >= self.documents.len() {
            return false;
        }
        self.documents.remove(index);
        if self.selected == Some(index) {
            self.selected = None;
        } else if let Some(selected) = self.selected {
            if selected > index {
                self.selected = Some(selected - 1);
            }
        }
        true
    }

    pub fn document_count(&self) -> usize {
        self.documents.len()
    }
}

/// A text field: text, placeholder, and the delegate callbacks it
/// fired, in order. Editing begins when it becomes first
/// responder and ends when it resigns; text set while editing
/// fires `didChange:`.
#[derive(Debug, Clone)]
pub struct UITextField {
    pub view: ViewId,
    pub text: String,
    pub placeholder: String,
    pub is_first_responder: bool,
    pub editing: bool,
    pub delegate_events: Vec<String>,
}

impl UITextField {
    pub fn set_text(&mut self, text: &str) {
        self.text = text.to_string();
        if self.editing {
            self.delegate_events.push(format!("didChange:{text}"));
        }
    }

    pub fn begin_editing(&mut self) {
        self.editing = true;
        self.delegate_events.push("didBeginEditing".to_string());
    }

    pub fn end_editing(&mut self) {
        self.editing = false;
        self.delegate_events.push("didEndEditing".to_string());
    }

    pub fn press_return(&mut self) {
        self.delegate_events.push("shouldReturn".to_string());
    }
}

/// One posted notification: its name, the keyboard frame when it
/// is a keyboard notification, and the string user info.
#[derive(Debug, Clone)]
pub struct PostedNotification {
    pub name: String,
    pub frame: Option<CGRect>,
    pub user_info: HashMap<String, String>,
}

/// A notification center: observers by name, and every posted
/// notification in order. Posting returns the observers that were
/// notified, so delivery is observable in tests.
#[derive(Debug, Default, Clone)]
pub struct NotificationCenter {
    pub observers: Vec<(String, u64)>,
    pub posted: Vec<PostedNotification>,
}

impl NotificationCenter {
    pub fn add_observer(&mut self, name: &str, observer: u64) {
        if !self
            .observers
            .iter()
            .any(|(n, o)| n == name && *o == observer)
        {
            self.observers.push((name.to_string(), observer));
        }
    }

    pub fn post(&mut self, name: &str, frame: Option<CGRect>) -> Vec<u64> {
        let mut user_info = HashMap::new();
        if let Some(f) = frame {
            user_info.insert(
                "frame".to_string(),
                format!("{},{},{},{}", f.x(), f.y(), f.width(), f.height()),
            );
        }
        self.posted.push(PostedNotification {
            name: name.to_string(),
            frame,
            user_info,
        });
        self.observers
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, o)| *o)
            .collect()
    }

    pub fn posted(&self, name: &str) -> Vec<&PostedNotification> {
        self.posted.iter().filter(|p| p.name == name).collect()
    }
}

/// The main screen's object handle, fixed: there is one screen.
pub const MAIN_SCREEN_HANDLE: u64 = 0x5ca1_0000;

/// The main screen bounds: iPhone 15 point size.
pub fn main_screen_bounds() -> CGRect {
    CGRect::new(0.0, 0.0, 390.0, 844.0)
}

/// One run of attributed text: the text plus the font and
/// color that apply to it, when set.
#[derive(Debug, Clone, PartialEq)]
pub struct AttrRun {
    pub text: String,
    pub font: Option<CGFont>,
    pub color: Option<CGColor>,
}

/// One value in an attribute dictionary (title text
/// attributes, typing attributes, font descriptor attributes).
#[derive(Debug, Clone, PartialEq)]
pub enum AttrValue {
    Font(CGFont),
    Color(CGColor),
    Text(String),
    Number(f64),
    /// A host object handle.
    Object(u64),
    /// A raw guest address.
    Guest(u64),
}

/// One dispatch argument for `dispatch`.
#[derive(Debug, Clone)]
pub enum DispatchArg {
    None,
    Bool(bool),
    Number(f64),
    Int(i64),
    Text(String),
    Rect(CGRect),
    Point(CGPoint),
    Size(CGSize),
    /// UIEdgeInsets: top, left, bottom, right.
    Insets(f32, f32, f32, f32),
    /// NSRange: location, length.
    Range(u64, u64),
    /// CGAffineTransform: a, b, c, d, tx, ty.
    Transform([f64; 6]),
    /// NSData bytes.
    Data(Vec<u8>),
    /// An NSArray of host object handles.
    Objects(Vec<u64>),
    /// An NSArray of strings.
    Texts(Vec<String>),
    /// An NSIndexPath: section, row (or item).
    IndexPath(i64, i64),
    /// A raw guest address: a target, delegate, block, or
    /// class the host side cannot model as a handle.
    Guest(u64),
    /// An NSAttributedString as runs.
    Attributed(Vec<AttrRun>),
    /// An NSDictionary of attributes.
    Attrs(Vec<(String, AttrValue)>),
    /// An NSDate as seconds since 1970.
    Date(f64),
    /// A host object handle: view, controller, color, font, screen.
    Object(u64),
}

/// One dispatch result. `dispatch` flattens this to a u64; the
/// bridge uses the full value (rects ride in v0-v3).
#[derive(Debug, Clone, PartialEq)]
pub enum DispatchValue {
    Void,
    Int(u64),
    Double(f64),
    Object(u64),
    Rect(CGRect),
    Point(CGPoint),
    Size(CGSize),
    /// UIEdgeInsets: top, left, bottom, right.
    Insets(f32, f32, f32, f32),
    /// NSRange: location, length.
    Range(u64, u64),
    /// CGAffineTransform: a, b, c, d, tx, ty.
    Transform([f64; 6]),
    /// NSData bytes.
    Data(Vec<u8>),
    /// An NSArray of host object handles.
    Objects(Vec<u64>),
    /// An NSArray of strings.
    Texts(Vec<String>),
    /// An NSIndexPath: section, row (or item).
    IndexPath(i64, i64),
    /// A raw guest address.
    Guest(u64),
    /// An NSAttributedString as runs.
    Attributed(Vec<AttrRun>),
    /// An NSDictionary of attributes.
    Attrs(Vec<(String, AttrValue)>),
    /// An NSDate as seconds since 1970.
    Date(f64),
    Text(String),
}

/// The UIKit runtime: views, controls, controllers, windows, and
/// the Objective-C registry they dispatch through.
#[derive(Debug)]
pub struct UIKitRuntime {
    pub objc: ObjCRuntime,
    pub views: HashMap<ViewId, UIView>,
    pub labels: HashMap<ViewId, UILabel>,
    pub buttons: HashMap<ViewId, UIButton>,
    pub tables: HashMap<ViewId, UITableView>,
    pub collections: HashMap<ViewId, UICollectionView>,
    pub tab_controllers: HashMap<TabBarControllerId, UITabBarController>,
    pub split_controllers: HashMap<SplitViewControllerId, UISplitViewController>,
    pub page_controllers: HashMap<PageViewControllerId, UIPageViewController>,
    pub popovers: HashMap<PopoverId, UIPopoverPresentationController>,
    pub document_interactions: HashMap<DocumentInteractionId, UIDocumentInteractionController>,
    pub print_interactions: HashMap<PrintInteractionId, UIPrintInteractionController>,
    pub toolbars: HashMap<ViewId, UIToolbar>,
    pub visual_effect_views: HashMap<ViewId, UIVisualEffectView>,
    pub nav_bars: HashMap<ViewId, UINavigationBar>,
    pub tab_bars: HashMap<ViewId, UITabBar>,
    pub bar_button_items: HashMap<u64, UIBarButtonItem>,
    pub tab_bar_items: HashMap<u64, UITabBarItem>,
    pub cloud_sharing: HashMap<CloudSharingId, UICloudSharingController>,
    pub reference_libraries: HashMap<ReferenceLibraryId, UIReferenceLibraryViewController>,
    pub document_browsers: HashMap<DocumentBrowserId, UIDocumentBrowserViewController>,
    pub text_fields: HashMap<ViewId, UITextField>,
    pub search_controllers: HashMap<SearchControllerId, UISearchController>,
    pub activities: HashMap<ActivityId, UIActivityViewController>,
    pub document_pickers: HashMap<DocumentPickerId, UIDocumentPickerViewController>,
    pub segmented_controls: HashMap<ViewId, UISegmentedControl>,
    pub sliders: HashMap<ViewId, UISlider>,
    pub switches: HashMap<ViewId, UISwitch>,
    pub steppers: HashMap<ViewId, UIStepper>,
    pub pickers: HashMap<ViewId, UIPickerView>,
    pub date_pickers: HashMap<ViewId, UIDatePicker>,
    pub refresh_controls: HashMap<RefreshControlId, UIRefreshControl>,
    pub context_menus: HashMap<ContextMenuId, UIContextMenuConfiguration>,
    pub drag_interactions: HashMap<DragInteractionId, UIDragInteraction>,
    pub drop_interactions: HashMap<DropInteractionId, UIDropInteraction>,
    pub text_views: HashMap<ViewId, UITextView>,
    pub activity_indicators: HashMap<ViewId, UIActivityIndicatorView>,
    pub progress_views: HashMap<ViewId, UIProgressView>,
    pub page_controls: HashMap<ViewId, UIPageControl>,
    pub search_bars: HashMap<ViewId, UISearchBar>,
    /// Accessibility label per view.
    pub accessibility_labels: HashMap<ViewId, String>,
    /// Accessibility trait bits per view.
    pub accessibility_traits: HashMap<ViewId, u64>,
    /// VoiceOver announcements, in order.
    pub announcements: Vec<String>,
    pub trait_collection: UITraitCollection,
    pub notifications: NotificationCenter,
    pub controllers: HashMap<ControllerId, UIViewController>,
    pub windows: HashMap<WindowId, UIWindow>,
    pub nav_controllers: HashMap<NavigationControllerId, UINavigationController>,
    pub scroll_views: HashMap<ViewId, UIScrollView>,
    pub gestures: HashMap<GestureId, UIGestureRecognizer>,
    pub stacks: HashMap<ViewId, UIStackView>,
    pub alerts: HashMap<AlertId, UIAlertController>,
    pub colors: HashMap<u64, CGColor>,
    pub fonts: HashMap<u64, CGFont>,
    pub fired_actions: Vec<FiredAction>,
    pub first_responder: Option<ViewId>,
    pub touch_log: Vec<String>,
    /// Wave 2 state: extended per-object properties, images,
    /// constraints, appearances, and the pending event queue
    /// the bridge drains into guest callbacks.
    pub wave2: wave2::Wave2State,
    next_id: u32,
    next_aux: u64,
}

/// Every method declared for a class: the base set plus the
/// Wave 2 declarations. A declared selector must dispatch to
/// real behavior; the honesty audit test enforces that.
fn hle_methods(class: &str) -> Vec<(&'static str, &'static str)> {
    let mut methods = base_hle_methods(class);
    for method in wave2::declared_methods(class) {
        if !methods.iter().any(|(name, _)| *name == method.0) {
            methods.push(method);
        }
    }
    methods
}

fn base_hle_methods(class: &str) -> Vec<(&'static str, &'static str)> {
    match class {
        "NSObject" => vec![("alloc", "@@:"), ("init", "@@:")],
        "UIView" => vec![
            ("addSubview:", "v@:@"),
            ("setFrame:", "v@:{CGRect}"),
            ("frame", "{CGRect}@:"),
            ("bounds", "{CGRect}@:"),
            ("setBackgroundColor:", "v@:@"),
            ("backgroundColor", "@@:"),
            ("setHidden:", "v@:B"),
            ("setAlpha:", "v@:d"),
            ("alpha", "d@:"),
            ("tag", "q@:"),
            ("setTag:", "v@:q"),
            ("initWithFrame:", "@@:{CGRect}"),
        ],
        "UILabel" => vec![
            ("setText:", "v@:@"),
            ("text", "@@:"),
            ("setTextColor:", "v@:@"),
            ("setFont:", "v@:@"),
            ("setTextAlignment:", "v@:q"),
            ("textAlignment", "q@:"),
        ],
        "UIButton" => vec![
            ("setTitle:forState:", "v@:@Q"),
            ("titleForState:", "@@:Q"),
            ("press", "v@:"),
            ("buttonWithType:", "@@:q"),
            ("addTarget:action:forControlEvents:", "v@:@:Q"),
        ],
        "UITableView" => vec![
            ("reloadData", "v@:"),
            ("numberOfSections", "q@:"),
            ("numberOfRowsInSection:", "q@:q"),
            ("cellForRowAtIndexPath:", "@@:@"),
        ],
        "UICollectionView" => vec![
            ("reloadData", "v@:"),
            ("numberOfSections", "q@:"),
            ("numberOfItemsInSection:", "q@:q"),
            ("cellForItemAtIndexPath:", "@@:@"),
        ],
        "UITabBarController" => vec![
            ("setSelectedIndex:", "v@:q"),
            ("selectedIndex", "q@:"),
        ],
        "UISplitViewController" => vec![
            ("isCollapsed", "B@:"),
            ("displayMode", "q@:"),
            ("showDetailViewController:sender:", "v@:@@"),
        ],
        "UIPageViewController" => vec![
            ("currentPage", "q@:"),
            ("setViewControllers:direction:animated:completion:", "v@:@qB@"),
            ("goToNextPage", "B@:"),
            ("goToPreviousPage", "B@:"),
        ],
        "UIPopoverPresentationController" => vec![
            ("presentPopover", "v@:"),
            ("dismissPopover", "v@:"),
            ("isPresented", "B@:"),
            ("arrowDirection", "q@:"),
        ],
        "UIDocumentInteractionController" => vec![
            ("presentPreviewAnimated:", "B@:B"),
            ("presentOpenInMenu", "@@:"),
            ("name", "@@:"),
        ],
        "UIPrintInteractionController" => vec![
            ("presentAnimated:completionHandler:", "v@:B@"),
            ("printJobName", "@@:"),
        ],
        "UIToolbar" => vec![
            ("setItems:animated:", "v@:@B"),
            ("items", "@@:"),
            ("setTranslucent:", "v@:B"),
            ("isTranslucent", "B@:"),
        ],
        "UIVisualEffectView" => vec![
            ("effect", "@@:"),
            ("setEffect:", "v@:@"),
            ("contentView", "@@:"),
        ],
        "UIBarButtonItem" => vec![
            ("title", "@@:"),
            ("isEnabled", "B@:"),
            ("setEnabled:", "v@:B"),
        ],
        "UINavigationBar" => vec![
            ("setTitle:", "v@:@"),
            ("topItem", "@@:"),
            ("setPrefersLargeTitles:", "v@:B"),
            ("prefersLargeTitles", "B@:"),
        ],
        "UITabBar" => vec![
            ("selectedItem", "@@:"),
            ("setSelectedItem:", "v@:@"),
            ("items", "@@:"),
        ],
        "UITabBarItem" => vec![
            ("title", "@@:"),
            ("badgeValue", "@@:"),
            ("setBadgeValue:", "v@:@"),
        ],
        "UICloudSharingController" => vec![
            ("presentViewController:animated:completion:", "v@:@B@"),
            ("shareTitle", "@@:"),
        ],
        "UIReferenceLibraryViewController" => vec![
            ("term", "@@:"),
            ("hasDefinition", "B@:"),
        ],
        "UIDocumentBrowserViewController" => vec![
            ("documentCount", "q@:"),
            ("allowsDocumentCreation", "B@:"),
        ],
        "UITextField" => vec![
            ("setText:", "v@:@"),
            ("text", "@@:"),
            ("becomeFirstResponder", "B@:"),
            ("resignFirstResponder", "B@:"),
        ],
        "UISearchController" => vec![("isActive", "B@:")],
        "UIActivityViewController" => vec![
            ("activityItems", "@@:"),
            ("presentViewController:animated:completion:", "v@:@B@"),
        ],
        "UIDocumentPickerViewController" => vec![
            ("presentViewController:animated:completion:", "v@:@B@"),
        ],
        "UISegmentedControl" => vec![
            ("selectedSegmentIndex", "q@:"),
            ("setSelectedSegmentIndex:", "v@:q"),
            ("titleForSegmentAtIndex:", "@@:q"),
        ],
        "UISlider" => vec![
            ("value", "f@:"),
            ("setValue:animated:", "v@:fB"),
            ("minimumValue", "f@:"),
            ("maximumValue", "f@:"),
        ],
        "UISwitch" => vec![
            ("isOn", "B@:"),
            ("setOn:animated:", "v@:BB"),
        ],
        "UIStepper" => vec![
            ("value", "d@:"),
            ("setValue:", "v@:d"),
            ("stepValue", "d@:"),
        ],
        "UIPickerView" => vec![
            ("numberOfComponents", "q@:"),
            ("numberOfRowsInComponent:", "q@:q"),
            ("selectRow:inComponent:animated:", "v@:qqB"),
            ("selectedRowInComponent:", "q@:q"),
        ],
        "UIDatePicker" => vec![
            ("date", "@@:"),
            ("setDate:animated:", "v@:@B"),
            ("datePickerMode", "q@:"),
        ],
        "UIRefreshControl" => vec![
            ("beginRefreshing", "v@:"),
            ("endRefreshing", "v@:"),
            ("isRefreshing", "B@:"),
        ],
        "UIContextMenuConfiguration" => vec![
            ("actionProvider", "@@:"),
            ("identifier", "@@:"),
        ],
        "UIDragInteraction" => vec![("isEnabled", "B@:")],
        "UIDropInteraction" => vec![("allowsMoveOperation", "B@:")],
        "UITextView" => vec![
            ("setText:", "v@:@"),
            ("text", "@@:"),
            ("setEditable:", "v@:B"),
            ("isEditable", "B@:"),
        ],
        "UIActivityIndicatorView" => vec![
            ("startAnimating", "v@:"),
            ("stopAnimating", "v@:"),
            ("isAnimating", "B@:"),
        ],
        "UIProgressView" => vec![
            ("setProgress:animated:", "v@:fB"),
            ("progress", "f@:"),
        ],
        "UIPageControl" => vec![
            ("numberOfPages", "q@:"),
            ("setNumberOfPages:", "v@:q"),
            ("currentPage", "q@:"),
            ("setCurrentPage:", "v@:q"),
        ],
        "UISearchBar" => vec![
            ("setText:", "v@:@"),
            ("text", "@@:"),
            ("setPlaceholder:", "v@:@"),
            ("placeholder", "@@:"),
        ],
        "UIViewController" => vec![
            ("viewDidLoad", "v@:"),
            ("viewWillAppear:", "v@:B"),
            ("viewDidAppear:", "v@:B"),
            ("didReceiveMemoryWarning", "v@:"),
            ("view", "@@:"),
            ("setView:", "v@:@"),
        ],
        "UIWindow" => vec![
            ("makeKeyAndVisible", "v@:"),
            ("setRootViewController:", "v@:@"),
            ("rootViewController", "@@:"),
        ],
        "UINavigationController" => vec![
            ("pushViewController:animated:", "v@:@B"),
            ("popViewControllerAnimated:", "@@:B"),
        ],
        "UIScrollView" => vec![
            ("setContentOffset:", "v@:{CGPoint}"),
            ("contentOffset", "{CGPoint}@:"),
        ],
        "UIGestureRecognizer" => vec![("state", "q@:")],
        "UIStackView" => vec![("addArrangedSubview:", "v@:@")],
        "UIAlertController" => vec![("presentViewController:animated:completion:", "v@:@B@")],
        "UIColor" => vec![
            ("lightGrayColor", "@@:"),
            ("blackColor", "@@:"),
            ("whiteColor", "@@:"),
            ("clearColor", "@@:"),
        ],
        "UIFont" => vec![("systemFontOfSize:", "@@:d")],
        "UIScreen" => vec![("mainScreen", "@@:"), ("bounds", "{CGRect}@:")],
        _ => vec![],
    }
}

impl UIKitRuntime {
    pub fn new() -> Self {
        let mut objc = ObjCRuntime::new();
        let classes = [
            ("NSObject", None),
            ("UIResponder", Some("NSObject")),
            ("UIView", Some("UIResponder")),
            ("UIControl", Some("UIView")),
            ("UILabel", Some("UIView")),
            ("UIButton", Some("UIControl")),
            ("UIImageView", Some("UIView")),
            ("UIScrollView", Some("UIView")),
            ("UITableView", Some("UIScrollView")),
            ("UICollectionView", Some("UIScrollView")),
            ("UITextView", Some("UIScrollView")),
            ("UITextField", Some("UIControl")),
            ("UISegmentedControl", Some("UIControl")),
            ("UISlider", Some("UIControl")),
            ("UISwitch", Some("UIControl")),
            ("UIStepper", Some("UIControl")),
            ("UIPageControl", Some("UIControl")),
            ("UIDatePicker", Some("UIControl")),
            ("UIRefreshControl", Some("UIControl")),
            ("UIPickerView", Some("UIView")),
            ("UIActivityIndicatorView", Some("UIView")),
            ("UIProgressView", Some("UIView")),
            ("UISearchBar", Some("UIView")),
            ("UIStackView", Some("UIView")),
            ("UIVisualEffectView", Some("UIView")),
            ("UIToolbar", Some("UIView")),
            ("UINavigationBar", Some("UIView")),
            ("UITabBar", Some("UIView")),
            ("UIWindow", Some("UIView")),
            ("UITableViewCell", Some("UIView")),
            ("UICollectionReusableView", Some("UIView")),
            ("UICollectionViewCell", Some("UICollectionReusableView")),
            ("UIViewController", Some("UIResponder")),
            ("UINavigationController", Some("UIViewController")),
            ("UITabBarController", Some("UIViewController")),
            ("UISplitViewController", Some("UIViewController")),
            ("UIPageViewController", Some("UIViewController")),
            ("UIAlertController", Some("UIViewController")),
            ("UISearchController", Some("UIViewController")),
            ("UIActivityViewController", Some("UIViewController")),
            ("UIDocumentPickerViewController", Some("UIViewController")),
            ("UIImagePickerController", Some("UINavigationController")),
            ("UICloudSharingController", Some("UIViewController")),
            ("UIReferenceLibraryViewController", Some("UIViewController")),
            ("UIDocumentBrowserViewController", Some("UIViewController")),
            ("UIPresentationController", Some("NSObject")),
            ("UIPopoverPresentationController", Some("UIPresentationController")),
            ("UIDocumentInteractionController", Some("NSObject")),
            ("UIPrintInteractionController", Some("NSObject")),
            ("UIPrintInfo", Some("NSObject")),
            ("UIBarItem", Some("NSObject")),
            ("UIBarButtonItem", Some("UIBarItem")),
            ("UITabBarItem", Some("UIBarItem")),
            ("UINavigationItem", Some("NSObject")),
            ("UIAlertAction", Some("NSObject")),
            ("UIFeedbackGenerator", Some("NSObject")),
            ("UIImpactFeedbackGenerator", Some("UIFeedbackGenerator")),
            ("UISelectionFeedbackGenerator", Some("UIFeedbackGenerator")),
            ("UINotificationFeedbackGenerator", Some("UIFeedbackGenerator")),
            ("UIGestureRecognizer", Some("NSObject")),
            ("UITapGestureRecognizer", Some("UIGestureRecognizer")),
            ("UIPanGestureRecognizer", Some("UIGestureRecognizer")),
            ("UISwipeGestureRecognizer", Some("UIGestureRecognizer")),
            ("UILongPressGestureRecognizer", Some("UIGestureRecognizer")),
            ("UIPinchGestureRecognizer", Some("UIGestureRecognizer")),
            ("UIRotationGestureRecognizer", Some("UIGestureRecognizer")),
            ("UIScreenEdgePanGestureRecognizer", Some("UIPanGestureRecognizer")),
            ("UIHoverGestureRecognizer", Some("UIGestureRecognizer")),
            ("UIColor", Some("NSObject")),
            ("UIFont", Some("NSObject")),
            ("UIFontDescriptor", Some("NSObject")),
            ("UIImage", Some("NSObject")),
            ("UIImageConfiguration", Some("NSObject")),
            ("UIImageSymbolConfiguration", Some("UIImageConfiguration")),
            ("UIScreen", Some("NSObject")),
            ("UIDevice", Some("NSObject")),
            ("UIApplication", Some("UIResponder")),
            ("UITraitCollection", Some("NSObject")),
            ("UIPasteboard", Some("NSObject")),
            ("NSLayoutConstraint", Some("NSObject")),
            ("NSLayoutAnchor", Some("NSObject")),
            ("NSLayoutDimension", Some("NSLayoutAnchor")),
            ("NSLayoutXAxisAnchor", Some("NSLayoutAnchor")),
            ("NSLayoutYAxisAnchor", Some("NSLayoutAnchor")),
            ("UILayoutGuide", Some("NSObject")),
            ("UIFocusGuide", Some("UILayoutGuide")),
            ("UIBarAppearance", Some("NSObject")),
            ("UINavigationBarAppearance", Some("UIBarAppearance")),
            ("UITabBarAppearance", Some("UIBarAppearance")),
            ("UIToolbarAppearance", Some("UIBarAppearance")),
            ("UIButtonConfiguration", Some("NSObject")),
            ("UIListContentConfiguration", Some("NSObject")),
            ("UIBackgroundConfiguration", Some("NSObject")),
            ("UICollectionViewLayout", Some("NSObject")),
            ("UICollectionViewFlowLayout", Some("UICollectionViewLayout")),
            ("UICollectionViewCompositionalLayout", Some("UICollectionViewLayout")),
            ("UICollectionViewLayoutAttributes", Some("NSObject")),
            ("NSCollectionLayoutDimension", Some("NSObject")),
            ("NSCollectionLayoutSize", Some("NSObject")),
            ("NSCollectionLayoutItem", Some("NSObject")),
            ("NSCollectionLayoutGroup", Some("NSCollectionLayoutItem")),
            ("NSCollectionLayoutSection", Some("NSObject")),
            ("NSCollectionLayoutSupplementaryItem", Some("NSCollectionLayoutItem")),
            ("NSCollectionLayoutBoundarySupplementaryItem", Some("NSCollectionLayoutSupplementaryItem")),
            ("NSCollectionLayoutDecorationItem", Some("NSCollectionLayoutItem")),
            ("NSCollectionLayoutAnchor", Some("NSObject")),
            ("NSCollectionLayoutSpacing", Some("NSObject")),
            ("NSCollectionLayoutEdgeSpacing", Some("NSObject")),
            ("NSCollectionLayoutContainer", Some("NSObject")),
            ("NSCollectionLayoutEnvironment", Some("NSObject")),
            ("UIMenuElement", Some("NSObject")),
            ("UIMenu", Some("UIMenuElement")),
            ("UIAction", Some("UIMenuElement")),
            ("UIDeferredMenuElement", Some("UIMenuElement")),
            ("UICommand", Some("UIMenuElement")),
            ("UIKeyCommand", Some("UICommand")),
            ("UIContextMenuConfiguration", Some("NSObject")),
            ("UIDragInteraction", Some("NSObject")),
            ("UIDropInteraction", Some("NSObject")),
            ("UIBezierPath", Some("NSObject")),
            ("NSShadow", Some("NSObject")),
            ("NSTextAttachment", Some("NSObject")),
            ("UIEvent", Some("NSObject")),
            ("UITouch", Some("NSObject")),
            ("UIPress", Some("NSObject")),
            ("UIScene", Some("UIResponder")),
            ("UIWindowScene", Some("UIScene")),
            ("UISceneSession", Some("NSObject")),
            ("UISceneConfiguration", Some("NSObject")),
            ("UIAppearanceProxy", Some("NSObject")),
            ("UIMotionEffect", Some("NSObject")),
            ("UIInterpolatingMotionEffect", Some("UIMotionEffect")),
            ("UIMotionEffectGroup", Some("UIMotionEffect")),
            ("UIAccessibilityElement", Some("UIResponder")),
            ("UIAccessibilityCustomAction", Some("NSObject")),
            ("NSTextStorage", Some("NSMutableAttributedString")),
            ("NSLayoutManager", Some("NSObject")),
            ("NSTextContainer", Some("NSObject")),
            ("NSTextLayoutManager", Some("NSObject")),
            ("NSTextContentStorage", Some("NSObject")),
            ("NSTextContentManager", Some("NSObject")),
            ("NSTextElement", Some("NSObject")),
            ("NSTextParagraph", Some("NSTextElement")),
            ("NSTextListElement", Some("NSTextParagraph")),
            ("NSTextLayoutFragment", Some("NSObject")),
            ("NSTextLineFragment", Some("NSObject")),
            ("NSTextRange", Some("NSObject")),
            ("NSTextLocation", Some("NSObject")),
            ("NSTextSelection", Some("NSObject")),
            ("NSTextTab", Some("NSObject")),
            ("NSTextList", Some("NSObject")),
            ("NSTextBlock", Some("NSObject")),
            ("NSTextTable", Some("NSTextBlock")),
            ("NSTextTableBlock", Some("NSTextBlock")),
            ("NSTextViewportLayoutController", Some("NSObject")),
            ("ChartView", Some("UIView")),
            ("MKMapView", Some("UIView")),
            ("ContentUnavailableView", Some("UIView")),
        ];
        for (index, (name, superclass)) in classes.iter().enumerate() {
            let id = ClassId((index + 1) as u32);
            let mut methods = Vec::new();
            for (m_index, (sel, types)) in hle_methods(name).iter().enumerate() {
                let sel_id = objc.register_selector(sel);
                let _ = sel_id;
                methods.push(ObjCMethod {
                    name: sel.to_string(),
                    types: types.to_string(),
                    // HLE entry: a registry key, not guest code.
                    // Dispatch routes by selector name; nothing jumps
                    // to this address.
                    imp: 0x1000_0000 + (index as u64) * 0x1000 + (m_index as u64) * 0x10,
                    sel_ptr: 0,
                });
            }
            objc.classes.push(ObjCClass {
                id,
                name: name.to_string(),
                superclass: superclass.map(|s| s.to_string()),
                class_vmaddr: 0x1000_0000 + (index as u64) * 0x1000,
                methods,
                ivars: Vec::new(),
                properties: Vec::new(),
            });
        }
        Self {
            objc,
            views: HashMap::new(),
            labels: HashMap::new(),
            buttons: HashMap::new(),
            tables: HashMap::new(),
            collections: HashMap::new(),
            tab_controllers: HashMap::new(),
            split_controllers: HashMap::new(),
            page_controllers: HashMap::new(),
            popovers: HashMap::new(),
            document_interactions: HashMap::new(),
            print_interactions: HashMap::new(),
            toolbars: HashMap::new(),
            visual_effect_views: HashMap::new(),
            nav_bars: HashMap::new(),
            tab_bars: HashMap::new(),
            bar_button_items: HashMap::new(),
            tab_bar_items: HashMap::new(),
            cloud_sharing: HashMap::new(),
            reference_libraries: HashMap::new(),
            document_browsers: HashMap::new(),
            text_fields: HashMap::new(),
            search_controllers: HashMap::new(),
            activities: HashMap::new(),
            document_pickers: HashMap::new(),
            segmented_controls: HashMap::new(),
            sliders: HashMap::new(),
            switches: HashMap::new(),
            steppers: HashMap::new(),
            pickers: HashMap::new(),
            date_pickers: HashMap::new(),
            refresh_controls: HashMap::new(),
            context_menus: HashMap::new(),
            drag_interactions: HashMap::new(),
            drop_interactions: HashMap::new(),
            text_views: HashMap::new(),
            activity_indicators: HashMap::new(),
            progress_views: HashMap::new(),
            page_controls: HashMap::new(),
            search_bars: HashMap::new(),
            accessibility_labels: HashMap::new(),
            accessibility_traits: HashMap::new(),
            announcements: Vec::new(),
            trait_collection: UITraitCollection::default(),
            notifications: NotificationCenter::default(),
            controllers: HashMap::new(),
            windows: HashMap::new(),
            nav_controllers: HashMap::new(),
            scroll_views: HashMap::new(),
            gestures: HashMap::new(),
            stacks: HashMap::new(),
            alerts: HashMap::new(),
            colors: HashMap::new(),
            fonts: HashMap::new(),
            fired_actions: Vec::new(),
            first_responder: None,
            touch_log: Vec::new(),
            wave2: wave2::Wave2State::new(),
            next_id: 1,
            next_aux: 0xc010_0000,
        }
    }

    fn alloc_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn create_view(
        &mut self,
        class_name: &str,
        frame: CGRect,
    ) -> Result<ViewId, UIKitError> {
        if self.objc.class_id(class_name).is_none() {
            return Err(UIKitError::UnknownClass(class_name.to_string()));
        }
        if frame.width() <= 0.0 || frame.height() <= 0.0 {
            return Err(UIKitError::InvalidFrame);
        }
        let id = ViewId(self.alloc_id());
        let layer = CALayer::new(LayerId(id.0), class_name, frame);
        self.views.insert(
            id,
            UIView {
                id,
                class_name: class_name.to_string(),
                frame,
                background_color: None,
                hidden: false,
                alpha: 1.0,
                tag: 0,
                subviews: Vec::new(),
                superview: None,
                layer,
                user_interaction_enabled: true,
                border_width: 0.0,
                border_color: None,
            },
        );
        Ok(id)
    }

    pub fn create_label(
        &mut self,
        frame: CGRect,
        text: &str,
        font_size: f32,
    ) -> Result<ViewId, UIKitError> {
        let id = self.create_view("UILabel", frame)?;
        self.labels.insert(
            id,
            UILabel {
                view: id,
                text: text.to_string(),
                font: CGFont::test_font(font_size),
                text_color: CGColor::black(),
                number_of_lines: 1,
                text_alignment: 0,
            },
        );
        Ok(id)
    }

    pub fn create_button(&mut self, frame: CGRect, title: &str) -> Result<ViewId, UIKitError> {
        let id = self.create_view("UIButton", frame)?;
        self.buttons.insert(
            id,
            UIButton {
                view: id,
                title: title.to_string(),
                title_color: CGColor::blue(),
                tap_count: 0,
                enabled: true,
                targets: Vec::new(),
            },
        );
        Ok(id)
    }

    pub fn create_table(
        &mut self,
        frame: CGRect,
        sections: Vec<Vec<String>>,
    ) -> Result<ViewId, UIKitError> {
        let id = self.create_view("UITableView", frame)?;
        self.tables.insert(
            id,
            UITableView {
                view: id,
                sections,
                selected: None,
                reload_count: 0,
                header_titles: Vec::new(),
                footer_titles: Vec::new(),
                delegate_events: Vec::new(),
                reuse_pool: HashMap::new(),
                next_cell_id: 1,
                editing: false,
                row_height: 44.0,
            },
        );
        Ok(id)
    }

    /// Set a table's section header and footer titles.
    pub fn set_table_header_title(
        &mut self,
        id: ViewId,
        section: usize,
        title: &str,
    ) -> Result<bool, UIKitError> {
        let table = self
            .tables
            .get_mut(&id)
            .ok_or(UIKitError::UnknownView(id.0))?;
        Ok(table.set_header_title(section, title))
    }

    pub fn set_table_footer_title(
        &mut self,
        id: ViewId,
        section: usize,
        title: &str,
    ) -> Result<bool, UIKitError> {
        let table = self
            .tables
            .get_mut(&id)
            .ok_or(UIKitError::UnknownView(id.0))?;
        Ok(table.set_footer_title(section, title))
    }

    /// Toggle a table's editing mode.
    pub fn set_table_editing(&mut self, id: ViewId, editing: bool) -> Result<(), UIKitError> {
        let table = self
            .tables
            .get_mut(&id)
            .ok_or(UIKitError::UnknownView(id.0))?;
        table.editing = editing;
        Ok(())
    }

    pub fn create_collection_view(
        &mut self,
        frame: CGRect,
        sections: Vec<Vec<String>>,
        item_size: CGSize,
        spacing: f32,
    ) -> Result<ViewId, UIKitError> {
        let id = self.create_view("UICollectionView", frame)?;
        self.collections.insert(
            id,
            UICollectionView {
                view: id,
                sections,
                item_size,
                spacing,
                line_spacing: spacing,
                selected: None,
                reload_count: 0,
                reuse_pool: HashMap::new(),
                next_cell_id: 1,
            },
        );
        Ok(id)
    }

    pub fn create_tab_bar_controller(
        &mut self,
        controllers: Vec<ControllerId>,
    ) -> Result<TabBarControllerId, UIKitError> {
        if self.objc.class_id("UITabBarController").is_none() {
            return Err(UIKitError::UnknownClass(
                "UITabBarController".to_string(),
            ));
        }
        for c in &controllers {
            if !self.controllers.contains_key(c) {
                return Err(UIKitError::UnknownController(c.0));
            }
        }
        let id = TabBarControllerId(self.alloc_id());
        self.tab_controllers.insert(
            id,
            UITabBarController {
                id,
                controllers,
                selected_index: 0,
                tab_items: Vec::new(),
            },
        );
        Ok(id)
    }

    /// Select a tab: the outgoing controller disappears, the new
    /// one appears. An out-of-range index is ignored and returns
    /// false; it is not an error.
    pub fn select_tab(
        &mut self,
        tab: TabBarControllerId,
        index: usize,
    ) -> Result<bool, UIKitError> {
        let (old, new) = {
            let tab_ctrl = self
                .tab_controllers
                .get_mut(&tab)
                .ok_or(UIKitError::UnknownTabBarController(tab.0))?;
            if index >= tab_ctrl.controllers.len() {
                return Ok(false);
            }
            let old = tab_ctrl.selected_controller();
            tab_ctrl.selected_index = index;
            (old, tab_ctrl.controllers[index])
        };
        if let Some(old) = old.filter(|o| *o != new) {
            self.controller_mut(old)?.view_will_disappear();
            self.controller_mut(old)?.view_did_disappear();
        }
        self.controller_mut(new)?.view_will_appear();
        self.controller_mut(new)?.view_did_appear();
        Ok(true)
    }

    pub fn create_split_view_controller(
        &mut self,
        master: Option<ControllerId>,
        detail: Option<ControllerId>,
    ) -> Result<SplitViewControllerId, UIKitError> {
        if self.objc.class_id("UISplitViewController").is_none() {
            return Err(UIKitError::UnknownClass(
                "UISplitViewController".to_string(),
            ));
        }
        for c in [master, detail].into_iter().flatten() {
            if !self.controllers.contains_key(&c) {
                return Err(UIKitError::UnknownController(c.0));
            }
        }
        let id = SplitViewControllerId(self.alloc_id());
        self.split_controllers
            .insert(id, UISplitViewController::new(id, master, detail));
        Ok(id)
    }

    /// Change the split's width; collapsing follows it.
    pub fn set_split_width(
        &mut self,
        id: SplitViewControllerId,
        width: f64,
    ) -> Result<bool, UIKitError> {
        let split = self
            .split_controllers
            .get_mut(&id)
            .ok_or(UIKitError::UnknownSplitViewController(id.0))?;
        split.update_width(width);
        Ok(split.collapsed)
    }

    pub fn show_split_detail(
        &mut self,
        id: SplitViewControllerId,
        detail: ControllerId,
    ) -> Result<(), UIKitError> {
        if !self.controllers.contains_key(&detail) {
            return Err(UIKitError::UnknownController(detail.0));
        }
        let split = self
            .split_controllers
            .get_mut(&id)
            .ok_or(UIKitError::UnknownSplitViewController(id.0))?;
        split.show_detail(detail);
        Ok(())
    }

    pub fn create_page_view_controller(
        &mut self,
        pages: Vec<ControllerId>,
        transition_style: PageTransitionStyle,
        orientation: PageNavigationOrientation,
    ) -> Result<PageViewControllerId, UIKitError> {
        if self.objc.class_id("UIPageViewController").is_none() {
            return Err(UIKitError::UnknownClass(
                "UIPageViewController".to_string(),
            ));
        }
        for c in &pages {
            if !self.controllers.contains_key(c) {
                return Err(UIKitError::UnknownController(c.0));
            }
        }
        let id = PageViewControllerId(self.alloc_id());
        self.page_controllers.insert(
            id,
            UIPageViewController::new(id, pages, transition_style, orientation),
        );
        Ok(id)
    }

    /// Turn to a page: the outgoing page disappears, the incoming
    /// page appears. Out of range is ignored, returns false.
    pub fn turn_page(
        &mut self,
        id: PageViewControllerId,
        index: usize,
    ) -> Result<bool, UIKitError> {
        let (old, new) = {
            let pager = self
                .page_controllers
                .get_mut(&id)
                .ok_or(UIKitError::UnknownPageViewController(id.0))?;
            if index >= pager.pages.len() {
                return Ok(false);
            }
            let old = pager.current_controller();
            pager.set_current(index);
            (old, pager.pages[index])
        };
        if let Some(old) = old.filter(|o| *o != new) {
            self.controller_mut(old)?.view_will_disappear();
            self.controller_mut(old)?.view_did_disappear();
        }
        self.controller_mut(new)?.view_will_appear();
        self.controller_mut(new)?.view_did_appear();
        Ok(true)
    }

    pub fn turn_page_next(
        &mut self,
        id: PageViewControllerId,
    ) -> Result<bool, UIKitError> {
        let next = {
            let pager = self
                .page_controllers
                .get(&id)
                .ok_or(UIKitError::UnknownPageViewController(id.0))?;
            pager.current + 1
        };
        self.turn_page(id, next)
    }

    pub fn turn_page_previous(
        &mut self,
        id: PageViewControllerId,
    ) -> Result<bool, UIKitError> {
        let prev = {
            let pager = self
                .page_controllers
                .get(&id)
                .ok_or(UIKitError::UnknownPageViewController(id.0))?;
            match pager.current.checked_sub(1) {
                Some(i) => i,
                None => return Ok(false),
            }
        };
        self.turn_page(id, prev)
    }

    pub fn create_popover(
        &mut self,
    ) -> Result<PopoverId, UIKitError> {
        if self
            .objc
            .class_id("UIPopoverPresentationController")
            .is_none()
        {
            return Err(UIKitError::UnknownClass(
                "UIPopoverPresentationController".to_string(),
            ));
        }
        let id = PopoverId(self.alloc_id());
        self.popovers
            .insert(id, UIPopoverPresentationController::new(id));
        Ok(id)
    }

    /// Create a toolbar with `items` at `frame`.
    pub fn create_toolbar(
        &mut self,
        frame: CGRect,
        items: Vec<UIBarButtonItem>,
    ) -> Result<ViewId, UIKitError> {
        if self.objc.class_id("UIToolbar").is_none() {
            return Err(UIKitError::UnknownClass("UIToolbar".to_string()));
        }
        let id = self.alloc_view("UIToolbar")?;
        self.view_mut(id)?.set_frame(frame);
        self.toolbars.insert(id, UIToolbar::new(id, items));
        Ok(id)
    }

    /// Create a visual effect view with `effect` at `frame`.
    /// A plain content view is created with it, the way the
    /// real `contentView` exists from the start.
    pub fn create_visual_effect_view(
        &mut self,
        frame: CGRect,
        effect: Option<UIVisualEffect>,
    ) -> Result<ViewId, UIKitError> {
        if self.objc.class_id("UIVisualEffectView").is_none() {
            return Err(UIKitError::UnknownClass(
                "UIVisualEffectView".to_string(),
            ));
        }
        let id = self.alloc_view("UIVisualEffectView")?;
        self.view_mut(id)?.set_frame(frame);
        let content_view = self.alloc_view("UIView")?;
        self.view_mut(content_view)?
            .set_frame(CGRect::new(0.0, 0.0, frame.width(), frame.height()));
        self.add_subview(id, content_view)?;
        self.visual_effect_views
            .insert(id, UIVisualEffectView::new(id, effect, content_view));
        Ok(id)
    }

    /// The visual effect view at `id`, if it is one.
    pub fn visual_effect_view(&self, id: ViewId) -> Option<&UIVisualEffectView> {
        self.visual_effect_views.get(&id)
    }

    /// Replace the effect on a visual effect view.
    pub fn set_visual_effect(
        &mut self,
        id: ViewId,
        effect: Option<UIVisualEffect>,
    ) -> Result<(), UIKitError> {
        let view = self
            .visual_effect_views
            .get_mut(&id)
            .ok_or(UIKitError::UnknownView(id.0))?;
        view.effect = effect;
        Ok(())
    }

    pub fn set_toolbar_items(
        &mut self,
        id: ViewId,
        items: Vec<UIBarButtonItem>,
    ) -> Result<(), UIKitError> {
        let toolbar = self
            .toolbars
            .get_mut(&id)
            .ok_or(UIKitError::UnknownToolbar(id.0))?;
        toolbar.set_items(items);
        Ok(())
    }

    /// Tap a toolbar item: returns the title, or None for a
    /// disabled item or an out-of-range index.
    pub fn tap_toolbar_item(
        &mut self,
        id: ViewId,
        index: usize,
    ) -> Result<Option<String>, UIKitError> {
        let toolbar = self
            .toolbars
            .get_mut(&id)
            .ok_or(UIKitError::UnknownToolbar(id.0))?;
        Ok(toolbar.tap_item(index))
    }

    /// Create a navigation bar at `frame`.
    pub fn create_navigation_bar(&mut self, frame: CGRect) -> Result<ViewId, UIKitError> {
        if self.objc.class_id("UINavigationBar").is_none() {
            return Err(UIKitError::UnknownClass(
                "UINavigationBar".to_string(),
            ));
        }
        let id = self.alloc_view("UINavigationBar")?;
        self.view_mut(id)?.set_frame(frame);
        self.nav_bars.insert(id, UINavigationBar::new(id));
        Ok(id)
    }

    pub fn set_navigation_bar_title(
        &mut self,
        id: ViewId,
        title: impl Into<String>,
    ) -> Result<(), UIKitError> {
        let bar = self
            .nav_bars
            .get_mut(&id)
            .ok_or(UIKitError::UnknownNavigationBar(id.0))?;
        bar.set_title(title);
        Ok(())
    }

    pub fn push_navigation_item(
        &mut self,
        id: ViewId,
        title: impl Into<String>,
    ) -> Result<(), UIKitError> {
        let title = title.into();
        let bar = self
            .nav_bars
            .get_mut(&id)
            .ok_or(UIKitError::UnknownNavigationBar(id.0))?;
        bar.push_item(title.clone());
        // Mirror into the Wave 2 item stack.
        self.setup_view_state(id, "UINavigationBar");
        let item = self.alloc_aux("UINavigationItem");
        self.setup_aux_state(item, "UINavigationItem");
        if let Some(state) = self.wave2.nav_items.get_mut(&item) {
            state.title = title;
        }
        if let Some(ext) = self.wave2.nav_bar_ext.get_mut(&id) {
            ext.items_stack.push(item);
        }
        Ok(())
    }

    pub fn pop_navigation_item(&mut self, id: ViewId) -> Result<Option<String>, UIKitError> {
        let bar = self
            .nav_bars
            .get_mut(&id)
            .ok_or(UIKitError::UnknownNavigationBar(id.0))?;
        Ok(bar.pop_item())
    }

    /// Create a tab bar with `items` at `frame`.
    pub fn create_tab_bar(
        &mut self,
        frame: CGRect,
        items: Vec<UITabBarItem>,
    ) -> Result<ViewId, UIKitError> {
        if self.objc.class_id("UITabBar").is_none() {
            return Err(UIKitError::UnknownClass("UITabBar".to_string()));
        }
        let id = self.alloc_view("UITabBar")?;
        self.view_mut(id)?.set_frame(frame);
        self.tab_bars.insert(id, UITabBar::new(id, items));
        Ok(id)
    }

    pub fn select_tab_bar_item(
        &mut self,
        id: ViewId,
        index: usize,
    ) -> Result<bool, UIKitError> {
        let bar = self
            .tab_bars
            .get_mut(&id)
            .ok_or(UIKitError::UnknownTabBar(id.0))?;
        Ok(bar.select_item(index))
    }

    pub fn set_tab_bar_badge(
        &mut self,
        id: ViewId,
        index: usize,
        badge: Option<String>,
    ) -> Result<bool, UIKitError> {
        let bar = self
            .tab_bars
            .get_mut(&id)
            .ok_or(UIKitError::UnknownTabBar(id.0))?;
        Ok(bar.set_badge(index, badge))
    }

    /// Set a tab bar controller's items: titles and badges.
    pub fn set_tab_controller_items(
        &mut self,
        id: TabBarControllerId,
        items: Vec<UITabBarItem>,
    ) -> Result<(), UIKitError> {
        let tab = self
            .tab_controllers
            .get_mut(&id)
            .ok_or(UIKitError::UnknownTabBarController(id.0))?;
        tab.tab_items = items;
        Ok(())
    }

    pub fn set_tab_controller_badge(
        &mut self,
        id: TabBarControllerId,
        index: usize,
        badge: Option<String>,
    ) -> Result<bool, UIKitError> {
        let tab = self
            .tab_controllers
            .get_mut(&id)
            .ok_or(UIKitError::UnknownTabBarController(id.0))?;
        match tab.tab_items.get_mut(index) {
            Some(item) => {
                item.badge = badge;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    /// Create a cloud sharing controller for `share_title`.
    pub fn create_cloud_sharing(
        &mut self,
        share_title: impl Into<String>,
    ) -> Result<CloudSharingId, UIKitError> {
        if self.objc.class_id("UICloudSharingController").is_none() {
            return Err(UIKitError::UnknownClass(
                "UICloudSharingController".to_string(),
            ));
        }
        let id = CloudSharingId(self.alloc_id());
        self.cloud_sharing
            .insert(id, UICloudSharingController::new(id, share_title));
        Ok(id)
    }

    /// Show the share sheet. False when there is no container.
    pub fn present_cloud_sharing(&mut self, id: CloudSharingId) -> Result<bool, UIKitError> {
        let sharing = self
            .cloud_sharing
            .get_mut(&id)
            .ok_or(UIKitError::UnknownCloudSharing(id.0))?;
        Ok(sharing.present())
    }

    pub fn add_cloud_sharing_participant(
        &mut self,
        id: CloudSharingId,
        name: impl Into<String>,
    ) -> Result<(), UIKitError> {
        let sharing = self
            .cloud_sharing
            .get_mut(&id)
            .ok_or(UIKitError::UnknownCloudSharing(id.0))?;
        sharing.add_participant(name);
        Ok(())
    }

    /// Create a reference library view controller for `term`.
    pub fn create_reference_library(
        &mut self,
        term: impl Into<String>,
    ) -> Result<ReferenceLibraryId, UIKitError> {
        if self
            .objc
            .class_id("UIReferenceLibraryViewController")
            .is_none()
        {
            return Err(UIKitError::UnknownClass(
                "UIReferenceLibraryViewController".to_string(),
            ));
        }
        let id = ReferenceLibraryId(self.alloc_id());
        self.reference_libraries.insert(
            id,
            UIReferenceLibraryViewController::for_term(id, term),
        );
        Ok(id)
    }

    /// Create a document browser allowing `allowed_types`
    /// (UTIs, empty means any type).
    pub fn create_document_browser(
        &mut self,
        allowed_types: Vec<String>,
    ) -> Result<DocumentBrowserId, UIKitError> {
        if self
            .objc
            .class_id("UIDocumentBrowserViewController")
            .is_none()
        {
            return Err(UIKitError::UnknownClass(
                "UIDocumentBrowserViewController".to_string(),
            ));
        }
        let id = DocumentBrowserId(self.alloc_id());
        let mut browser = UIDocumentBrowserViewController::new(id);
        browser.allowed_types = allowed_types;
        self.document_browsers.insert(id, browser);
        Ok(id)
    }

    pub fn add_document_browser_document(
        &mut self,
        id: DocumentBrowserId,
        name: impl Into<String>,
        url: impl Into<String>,
        size: u64,
    ) -> Result<(), UIKitError> {
        let browser = self
            .document_browsers
            .get_mut(&id)
            .ok_or(UIKitError::UnknownDocumentBrowser(id.0))?;
        browser.add_document(name, url, size);
        Ok(())
    }

    pub fn open_document_browser_document(
        &mut self,
        id: DocumentBrowserId,
        index: usize,
    ) -> Result<Option<DocumentEntry>, UIKitError> {
        let browser = self
            .document_browsers
            .get_mut(&id)
            .ok_or(UIKitError::UnknownDocumentBrowser(id.0))?;
        Ok(browser.open_document(index))
    }

    pub fn create_document_browser_document(
        &mut self,
        id: DocumentBrowserId,
        name: impl Into<String>,
    ) -> Result<Option<DocumentEntry>, UIKitError> {
        let browser = self
            .document_browsers
            .get_mut(&id)
            .ok_or(UIKitError::UnknownDocumentBrowser(id.0))?;
        Ok(browser.create_document(name))
    }

    pub fn delete_document_browser_document(
        &mut self,
        id: DocumentBrowserId,
        index: usize,
    ) -> Result<bool, UIKitError> {
        let browser = self
            .document_browsers
            .get_mut(&id)
            .ok_or(UIKitError::UnknownDocumentBrowser(id.0))?;
        Ok(browser.delete_document(index))
    }

    pub fn present_popover(
        &mut self,
        id: PopoverId,
        controller: ControllerId,
        source_view: ViewId,
        rect: CGRect,
    ) -> Result<(), UIKitError> {
        if !self.controllers.contains_key(&controller) {
            return Err(UIKitError::UnknownController(controller.0));
        }
        if !self.views.contains_key(&source_view) {
            return Err(UIKitError::UnknownView(source_view.0));
        }
        let popover = self
            .popovers
            .get_mut(&id)
            .ok_or(UIKitError::UnknownPopover(id.0))?;
        popover.present(controller, source_view, rect);
        Ok(())
    }

    pub fn dismiss_popover(&mut self, id: PopoverId) -> Result<(), UIKitError> {
        let popover = self
            .popovers
            .get_mut(&id)
            .ok_or(UIKitError::UnknownPopover(id.0))?;
        popover.dismiss();
        Ok(())
    }

    pub fn create_document_interaction(
        &mut self,
        url: impl Into<String>,
    ) -> Result<DocumentInteractionId, UIKitError> {
        if self
            .objc
            .class_id("UIDocumentInteractionController")
            .is_none()
        {
            return Err(UIKitError::UnknownClass(
                "UIDocumentInteractionController".to_string(),
            ));
        }
        let id = DocumentInteractionId(self.alloc_id());
        self.document_interactions
            .insert(id, UIDocumentInteractionController::new(id, url));
        Ok(id)
    }

    pub fn create_print_interaction(
        &mut self,
        job_name: impl Into<String>,
    ) -> Result<PrintInteractionId, UIKitError> {
        if self.objc.class_id("UIPrintInteractionController").is_none() {
            return Err(UIKitError::UnknownClass(
                "UIPrintInteractionController".to_string(),
            ));
        }
        let id = PrintInteractionId(self.alloc_id());
        self.print_interactions
            .insert(id, UIPrintInteractionController::new(id, job_name));
        Ok(id)
    }

    pub fn create_text_field(
        &mut self,
        frame: CGRect,
        placeholder: &str,
    ) -> Result<ViewId, UIKitError> {
        let id = self.create_view("UITextField", frame)?;
        self.text_fields.insert(
            id,
            UITextField {
                view: id,
                text: String::new(),
                placeholder: placeholder.to_string(),
                is_first_responder: false,
                editing: false,
                delegate_events: Vec::new(),
            },
        );
        Ok(id)
    }

    /// The keyboard appears: observers of
    /// UIKeyboardWillShowNotification get the frame in the user
    /// info. Returns the observers that were notified.
    pub fn show_keyboard(&mut self, frame: CGRect) -> Vec<u64> {
        self.notifications
            .post("UIKeyboardWillShowNotification", Some(frame))
    }

    /// The keyboard hides: observers of
    /// UIKeyboardWillHideNotification are notified.
    pub fn hide_keyboard(&mut self) -> Vec<u64> {
        self.notifications
            .post("UIKeyboardWillHideNotification", None)
    }

    /// Create a search controller over `items`. The initial
    /// results are all items, with no query set.
    pub fn create_search_controller(
        &mut self,
        items: Vec<String>,
    ) -> Result<SearchControllerId, UIKitError> {
        if self.objc.class_id("UISearchController").is_none() {
            return Err(UIKitError::UnknownClass(
                "UISearchController".to_string(),
            ));
        }
        let id = SearchControllerId(self.alloc_id());
        self.search_controllers.insert(
            id,
            UISearchController {
                id,
                filtered: items.clone(),
                items,
                search_text: String::new(),
                active: false,
            },
        );
        Ok(id)
    }

    /// Update a search controller's query and return the filtered
    /// results.
    pub fn update_search_text(
        &mut self,
        id: SearchControllerId,
        text: &str,
    ) -> Result<Vec<String>, UIKitError> {
        let controller = self
            .search_controllers
            .get_mut(&id)
            .ok_or(UIKitError::UnknownSearchController(id.0))?;
        controller.update_search_text(text);
        Ok(controller.filtered.clone())
    }

    /// Create a share sheet over `items`.
    pub fn create_activity_view_controller(
        &mut self,
        items: Vec<String>,
    ) -> Result<ActivityId, UIKitError> {
        if self.objc.class_id("UIActivityViewController").is_none() {
            return Err(UIKitError::UnknownClass(
                "UIActivityViewController".to_string(),
            ));
        }
        let id = ActivityId(self.alloc_id());
        self.activities.insert(
            id,
            UIActivityViewController {
                id,
                activity_items: items,
                presented: false,
                completed: None,
                completed_activity: None,
            },
        );
        Ok(id)
    }

    /// Present a share sheet.
    pub fn present_activity(&mut self, id: ActivityId) -> Result<(), UIKitError> {
        let activity = self
            .activities
            .get_mut(&id)
            .ok_or(UIKitError::UnknownActivityController(id.0))?;
        activity.presented = true;
        Ok(())
    }

    /// Complete a presented share sheet with the chosen activity.
    pub fn complete_activity(
        &mut self,
        id: ActivityId,
        activity: &str,
    ) -> Result<(), UIKitError> {
        let sheet = self
            .activities
            .get_mut(&id)
            .ok_or(UIKitError::UnknownActivityController(id.0))?;
        if !sheet.presented {
            return Err(UIKitError::InvalidState(
                "activity view controller was not presented".to_string(),
            ));
        }
        sheet.complete(activity);
        Ok(())
    }

    /// Cancel a presented share sheet.
    pub fn cancel_activity(&mut self, id: ActivityId) -> Result<(), UIKitError> {
        let sheet = self
            .activities
            .get_mut(&id)
            .ok_or(UIKitError::UnknownActivityController(id.0))?;
        if !sheet.presented {
            return Err(UIKitError::InvalidState(
                "activity view controller was not presented".to_string(),
            ));
        }
        sheet.cancel();
        Ok(())
    }

    /// Create a document picker that returns `canned_url` when
    /// the user picks.
    pub fn create_document_picker(
        &mut self,
        canned_url: &str,
    ) -> Result<DocumentPickerId, UIKitError> {
        if self
            .objc
            .class_id("UIDocumentPickerViewController")
            .is_none()
        {
            return Err(UIKitError::UnknownClass(
                "UIDocumentPickerViewController".to_string(),
            ));
        }
        let id = DocumentPickerId(self.alloc_id());
        self.document_pickers.insert(
            id,
            UIDocumentPickerViewController {
                id,
                presented: false,
                picked: None,
                canned_url: canned_url.to_string(),
            },
        );
        Ok(id)
    }

    /// Present a document picker.
    pub fn present_document_picker(&mut self, id: DocumentPickerId) -> Result<(), UIKitError> {
        let picker = self
            .document_pickers
            .get_mut(&id)
            .ok_or(UIKitError::UnknownDocumentPicker(id.0))?;
        picker.presented = true;
        Ok(())
    }

    /// Pick the canned document. The picker must be presented.
    pub fn pick_document(&mut self, id: DocumentPickerId) -> Result<String, UIKitError> {
        let picker = self
            .document_pickers
            .get_mut(&id)
            .ok_or(UIKitError::UnknownDocumentPicker(id.0))?;
        if !picker.presented {
            return Err(UIKitError::InvalidState(
                "document picker was not presented".to_string(),
            ));
        }
        picker.presented = false;
        picker.picked = Some(picker.canned_url.clone());
        Ok(picker.canned_url.clone())
    }

    // -----------------------------------------------------------
    // Round 5 controls.
    // -----------------------------------------------------------

    /// Create a segmented control over `segments`, with no
    /// segment selected.
    pub fn create_segmented_control(
        &mut self,
        segments: Vec<String>,
    ) -> Result<ViewId, UIKitError> {
        let id = self.alloc_object("UISegmentedControl")? as u32;
        let view = ViewId(id);
        self.segmented_controls.get_mut(&view).unwrap().segments = segments;
        Ok(view)
    }

    /// Select a segment. -1 clears the selection.
    pub fn select_segment(&mut self, id: ViewId, index: i32) -> Result<(), UIKitError> {
        let control = self
            .segmented_controls
            .get_mut(&id)
            .ok_or(UIKitError::UnknownSegmentedControl(id.0))?;
        control.select_segment(index)
    }

    /// Create a slider between `minimum` and `maximum`, starting
    /// at `value` (clamped).
    pub fn create_slider(
        &mut self,
        minimum: f32,
        maximum: f32,
        value: f32,
    ) -> Result<ViewId, UIKitError> {
        if maximum <= minimum {
            return Err(UIKitError::InvalidState(
                "slider maximum must be above its minimum".to_string(),
            ));
        }
        let id = self.alloc_object("UISlider")? as u32;
        let view = ViewId(id);
        let slider = self.sliders.get_mut(&view).unwrap();
        slider.minimum_value = minimum;
        slider.maximum_value = maximum;
        // Creation sets the value without firing: the event
        // counts changes after creation.
        slider.value = value.clamp(minimum, maximum);
        Ok(view)
    }

    /// Set a slider's value (clamped, counts a value-changed
    /// event when it moves).
    pub fn set_slider_value(&mut self, id: ViewId, value: f32) -> Result<(), UIKitError> {
        let slider = self
            .sliders
            .get_mut(&id)
            .ok_or(UIKitError::UnknownSlider(id.0))?;
        slider.set_value(value);
        Ok(())
    }

    /// Create a switch, on or off.
    pub fn create_switch(&mut self, on: bool) -> Result<ViewId, UIKitError> {
        let id = self.alloc_object("UISwitch")? as u32;
        let view = ViewId(id);
        self.switches.get_mut(&view).unwrap().on = on;
        Ok(view)
    }

    /// Flip a switch.
    pub fn set_switch_on(&mut self, id: ViewId, on: bool) -> Result<(), UIKitError> {
        let switch = self
            .switches
            .get_mut(&id)
            .ok_or(UIKitError::UnknownSwitch(id.0))?;
        switch.set_on(on);
        Ok(())
    }

    /// Create a stepper over [`minimum`, `maximum`] with the
    /// given step, starting at `value` (clamped).
    pub fn create_stepper(
        &mut self,
        minimum: f64,
        maximum: f64,
        step: f64,
        wraps: bool,
        value: f64,
    ) -> Result<ViewId, UIKitError> {
        if maximum <= minimum || step <= 0.0 {
            return Err(UIKitError::InvalidState(
                "stepper needs maximum above minimum and a positive step".to_string(),
            ));
        }
        let id = self.alloc_object("UIStepper")? as u32;
        let view = ViewId(id);
        let stepper = self.steppers.get_mut(&view).unwrap();
        stepper.minimum_value = minimum;
        stepper.maximum_value = maximum;
        stepper.step_value = step;
        stepper.wraps = wraps;
        stepper.value = value.clamp(minimum, maximum);
        Ok(view)
    }

    /// Step a stepper up by one step.
    pub fn stepper_increment(&mut self, id: ViewId) -> Result<(), UIKitError> {
        let stepper = self
            .steppers
            .get_mut(&id)
            .ok_or(UIKitError::UnknownStepper(id.0))?;
        stepper.increment();
        Ok(())
    }

    /// Step a stepper down by one step.
    pub fn stepper_decrement(&mut self, id: ViewId) -> Result<(), UIKitError> {
        let stepper = self
            .steppers
            .get_mut(&id)
            .ok_or(UIKitError::UnknownStepper(id.0))?;
        stepper.decrement();
        Ok(())
    }

    /// Create a picker view with one row list per component. Each
    /// component starts at row 0.
    pub fn create_picker(
        &mut self,
        components: Vec<Vec<String>>,
    ) -> Result<ViewId, UIKitError> {
        let id = self.alloc_object("UIPickerView")? as u32;
        let view = ViewId(id);
        let count = components.len();
        let picker = self.pickers.get_mut(&view).unwrap();
        picker.components = components;
        picker.selected_rows = vec![0; count];
        Ok(view)
    }

    /// Select a picker row, recording a delegate event.
    pub fn select_picker_row(
        &mut self,
        id: ViewId,
        row: i32,
        component: usize,
    ) -> Result<(), UIKitError> {
        let picker = self
            .pickers
            .get_mut(&id)
            .ok_or(UIKitError::UnknownPicker(id.0))?;
        picker.select_row(row, component)
    }

    /// Create a date picker in `mode`, starting at `date` (unix
    /// seconds, clamped to the bounds).
    pub fn create_date_picker(
        &mut self,
        mode: UIDatePickerMode,
        date: i64,
        minimum_date: Option<i64>,
        maximum_date: Option<i64>,
    ) -> Result<ViewId, UIKitError> {
        let id = self.alloc_object("UIDatePicker")? as u32;
        let view = ViewId(id);
        let picker = self.date_pickers.get_mut(&view).unwrap();
        picker.mode = mode;
        picker.minimum_date = minimum_date;
        picker.maximum_date = maximum_date;
        // Creation sets the date without firing: the event
        // counts changes after creation.
        let mut clamped = date;
        if let Some(min) = minimum_date {
            clamped = clamped.max(min);
        }
        if let Some(max) = maximum_date {
            clamped = clamped.min(max);
        }
        picker.date = clamped;
        Ok(view)
    }

    /// Set a date picker's date (clamped to its bounds).
    pub fn set_date_picker_date(&mut self, id: ViewId, date: i64) -> Result<(), UIKitError> {
        let picker = self
            .date_pickers
            .get_mut(&id)
            .ok_or(UIKitError::UnknownDatePicker(id.0))?;
        picker.set_date(date);
        Ok(())
    }

    /// Create a text view with `text`, editable or not.
    pub fn create_text_view(&mut self, text: &str, editable: bool) -> Result<ViewId, UIKitError> {
        let id = self.alloc_object("UITextView")? as u32;
        let view = ViewId(id);
        let text_view = self.text_views.get_mut(&view).unwrap();
        text_view.text = text.to_string();
        text_view.editable = editable;
        text_view.selected_range = (text.chars().count(), 0);
        Ok(view)
    }

    /// Replace a text view's text.
    pub fn set_text_view_text(&mut self, id: ViewId, text: &str) -> Result<(), UIKitError> {
        let text_view = self
            .text_views
            .get_mut(&id)
            .ok_or(UIKitError::UnknownTextView(id.0))?;
        text_view.set_text(text);
        Ok(())
    }

    /// Create a spinner in `style`, stopped.
    pub fn create_activity_indicator(
        &mut self,
        style: ActivityIndicatorStyle,
    ) -> Result<ViewId, UIKitError> {
        let id = self.alloc_object("UIActivityIndicatorView")? as u32;
        let view = ViewId(id);
        self.activity_indicators.get_mut(&view).unwrap().style = style;
        Ok(view)
    }

    /// Start or stop a spinner.
    pub fn set_activity_indicator_animating(
        &mut self,
        id: ViewId,
        animating: bool,
    ) -> Result<(), UIKitError> {
        let indicator = self
            .activity_indicators
            .get_mut(&id)
            .ok_or(UIKitError::UnknownActivityIndicator(id.0))?;
        if animating {
            indicator.start_animating();
        } else {
            indicator.stop_animating();
        }
        Ok(())
    }

    /// Create a progress bar at `progress` (clamped to [0, 1]).
    pub fn create_progress_view(&mut self, progress: f32) -> Result<ViewId, UIKitError> {
        let id = self.alloc_object("UIProgressView")? as u32;
        let view = ViewId(id);
        self.progress_views.get_mut(&view).unwrap().progress = progress.clamp(0.0, 1.0);
        Ok(view)
    }

    /// Set a progress bar's progress.
    pub fn set_progress_view_progress(
        &mut self,
        id: ViewId,
        progress: f32,
        animated: bool,
    ) -> Result<(), UIKitError> {
        let bar = self
            .progress_views
            .get_mut(&id)
            .ok_or(UIKitError::UnknownProgressView(id.0))?;
        bar.set_progress(progress, animated);
        Ok(())
    }

    /// Create a page control with `pages` pages, on page 0.
    pub fn create_page_control(&mut self, pages: u32) -> Result<ViewId, UIKitError> {
        let id = self.alloc_object("UIPageControl")? as u32;
        let view = ViewId(id);
        self.page_controls.get_mut(&view).unwrap().number_of_pages = pages;
        Ok(view)
    }

    /// Move a page control to `page`. False when out of range.
    pub fn set_page_control_page(&mut self, id: ViewId, page: u32) -> Result<bool, UIKitError> {
        let control = self
            .page_controls
            .get_mut(&id)
            .ok_or(UIKitError::UnknownPageControl(id.0))?;
        Ok(control.set_current_page(page))
    }

    /// Create a search bar with a placeholder and scope titles.
    pub fn create_search_bar(
        &mut self,
        placeholder: &str,
        scope_titles: Vec<String>,
    ) -> Result<ViewId, UIKitError> {
        let id = self.alloc_object("UISearchBar")? as u32;
        let view = ViewId(id);
        let bar = self.search_bars.get_mut(&view).unwrap();
        bar.placeholder = placeholder.to_string();
        bar.scope_titles = scope_titles;
        Ok(view)
    }

    /// Replace a search bar's text.
    pub fn set_search_bar_text(&mut self, id: ViewId, text: &str) -> Result<(), UIKitError> {
        let bar = self
            .search_bars
            .get_mut(&id)
            .ok_or(UIKitError::UnknownSearchBar(id.0))?;
        bar.set_text(text);
        Ok(())
    }

    /// Create a refresh control, not refreshing.
    pub fn create_refresh_control(&mut self) -> Result<RefreshControlId, UIKitError> {
        if self.objc.class_id("UIRefreshControl").is_none() {
            return Err(UIKitError::UnknownClass(
                "UIRefreshControl".to_string(),
            ));
        }
        let id = RefreshControlId(self.alloc_id());
        self.refresh_controls.insert(
            id,
            UIRefreshControl {
                id,
                refreshing: false,
                value_changed_count: 0,
            },
        );
        Ok(id)
    }

    /// Begin refreshing. Counts a value-changed event.
    pub fn begin_refreshing(&mut self, id: RefreshControlId) -> Result<(), UIKitError> {
        let control = self
            .refresh_controls
            .get_mut(&id)
            .ok_or(UIKitError::UnknownRefreshControl(id.0))?;
        control.begin_refreshing();
        Ok(())
    }

    /// End refreshing.
    pub fn end_refreshing(&mut self, id: RefreshControlId) -> Result<(), UIKitError> {
        let control = self
            .refresh_controls
            .get_mut(&id)
            .ok_or(UIKitError::UnknownRefreshControl(id.0))?;
        control.end_refreshing();
        Ok(())
    }

    /// Create a context menu with `actions` and an optional
    /// preview title.
    pub fn create_context_menu(
        &mut self,
        actions: Vec<UIAction>,
        preview: Option<String>,
    ) -> Result<ContextMenuId, UIKitError> {
        if self.objc.class_id("UIContextMenuConfiguration").is_none() {
            return Err(UIKitError::UnknownClass(
                "UIContextMenuConfiguration".to_string(),
            ));
        }
        let id = ContextMenuId(self.alloc_id());
        self.context_menus.insert(
            id,
            UIContextMenuConfiguration {
                id,
                actions,
                preview,
                presented: false,
                committed: None,
            },
        );
        Ok(id)
    }

    /// Present a context menu.
    pub fn present_context_menu(&mut self, id: ContextMenuId) -> Result<(), UIKitError> {
        let menu = self
            .context_menus
            .get_mut(&id)
            .ok_or(UIKitError::UnknownContextMenu(id.0))?;
        menu.present();
        Ok(())
    }

    /// Dismiss a context menu without committing.
    pub fn dismiss_context_menu(&mut self, id: ContextMenuId) -> Result<(), UIKitError> {
        let menu = self
            .context_menus
            .get_mut(&id)
            .ok_or(UIKitError::UnknownContextMenu(id.0))?;
        menu.dismiss();
        Ok(())
    }

    /// Commit a context menu action by identifier.
    pub fn commit_context_menu(
        &mut self,
        id: ContextMenuId,
        identifier: &str,
    ) -> Result<(), UIKitError> {
        let menu = self
            .context_menus
            .get_mut(&id)
            .ok_or(UIKitError::UnknownContextMenu(id.0))?;
        menu.commit(identifier)
    }

    /// Attach a drag interaction to a view.
    pub fn create_drag_interaction(
        &mut self,
        view: ViewId,
    ) -> Result<DragInteractionId, UIKitError> {
        if !self.views.contains_key(&view) {
            return Err(UIKitError::UnknownView(view.0));
        }
        let id = DragInteractionId(self.alloc_id());
        self.drag_interactions.insert(
            id,
            UIDragInteraction {
                id,
                view,
                sessions: Vec::new(),
            },
        );
        Ok(id)
    }

    /// Begin a drag session carrying `items`. Returns the session
    /// index.
    pub fn begin_drag(
        &mut self,
        id: DragInteractionId,
        items: Vec<String>,
    ) -> Result<usize, UIKitError> {
        let interaction = self
            .drag_interactions
            .get_mut(&id)
            .ok_or(UIKitError::UnknownDragInteraction(id.0))?;
        interaction.sessions.push(items);
        Ok(interaction.sessions.len() - 1)
    }

    /// Attach a drop interaction to a view.
    pub fn create_drop_interaction(
        &mut self,
        view: ViewId,
    ) -> Result<DropInteractionId, UIKitError> {
        if !self.views.contains_key(&view) {
            return Err(UIKitError::UnknownView(view.0));
        }
        let id = DropInteractionId(self.alloc_id());
        self.drop_interactions.insert(
            id,
            UIDropInteraction {
                id,
                view,
                received: Vec::new(),
                proposals: Vec::new(),
            },
        );
        Ok(id)
    }

    /// Offer a proposal for a drop of `items`: Copy when there
    /// is something to drop, Forbidden when there is not.
    pub fn propose_drop(
        &mut self,
        id: DropInteractionId,
        items: &[String],
    ) -> Result<UIDropProposal, UIKitError> {
        let interaction = self
            .drop_interactions
            .get_mut(&id)
            .ok_or(UIKitError::UnknownDropInteraction(id.0))?;
        let proposal = if items.is_empty() {
            UIDropProposal::Forbidden
        } else {
            UIDropProposal::Copy
        };
        interaction.proposals.push(proposal);
        Ok(proposal)
    }

    /// Perform the drop: the items land in the interaction only
    /// when the latest proposal allows it. Returns how many
    /// items were received.
    pub fn perform_drop(
        &mut self,
        id: DropInteractionId,
        items: &[String],
    ) -> Result<usize, UIKitError> {
        let interaction = self
            .drop_interactions
            .get_mut(&id)
            .ok_or(UIKitError::UnknownDropInteraction(id.0))?;
        match interaction.proposals.last() {
            Some(UIDropProposal::Copy) | Some(UIDropProposal::Move) => {
                interaction.received.extend(items.iter().cloned());
                Ok(items.len())
            }
            _ => Err(UIKitError::InvalidState(
                "no drop proposal allows this drop".to_string(),
            )),
        }
    }

    /// Set a view's accessibility label.
    pub fn set_accessibility_label(
        &mut self,
        id: ViewId,
        label: &str,
    ) -> Result<(), UIKitError> {
        if !self.views.contains_key(&id) {
            return Err(UIKitError::UnknownView(id.0));
        }
        self.accessibility_labels
            .insert(id, label.to_string());
        Ok(())
    }

    /// A view's accessibility label, if one was set.
    pub fn accessibility_label(&self, id: ViewId) -> Option<&str> {
        self.accessibility_labels.get(&id).map(|s| s.as_str())
    }

    /// Set a view's accessibility trait bits.
    pub fn set_accessibility_traits(
        &mut self,
        id: ViewId,
        traits: u64,
    ) -> Result<(), UIKitError> {
        if !self.views.contains_key(&id) {
            return Err(UIKitError::UnknownView(id.0));
        }
        self.accessibility_traits.insert(id, traits);
        Ok(())
    }

    /// A view's accessibility trait bits, or 0 when unset.
    pub fn accessibility_traits(&self, id: ViewId) -> u64 {
        self.accessibility_traits.get(&id).copied().unwrap_or(0)
    }

    /// Announce text through VoiceOver. The announcement is
    /// recorded in order; nothing is spoken on this VM.
    pub fn announce(&mut self, text: &str) {
        self.announcements.push(text.to_string());
    }

    /// The current trait collection.
    pub fn trait_collection(&self) -> &UITraitCollection {
        &self.trait_collection
    }

    /// Replace the current trait collection.
    pub fn set_trait_collection(&mut self, traits: UITraitCollection) {
        self.trait_collection = traits;
    }

    /// Change only the appearance (light or dark).
    pub fn set_user_interface_style(&mut self, style: UserInterfaceStyle) {
        self.trait_collection.user_interface_style = style;
    }

    /// Change only the Dynamic Type size category.
    pub fn set_preferred_content_size_category(&mut self, category: &str) {
        self.trait_collection.preferred_content_size_category = category.to_string();
    }

    /// Make a text field the first responder: it starts editing
    /// and the keyboard shows with the default 390x300 frame.
    pub fn become_first_responder(&mut self, id: ViewId) -> Result<bool, UIKitError> {
        if !self.text_fields.contains_key(&id) {
            return Err(UIKitError::UnknownView(id.0));
        }
        if let Some(prev) = self.first_responder.take() {
            if prev != id && self.text_fields.contains_key(&prev) {
                self.resign_first_responder(prev)?;
            }
        }
        self.first_responder = Some(id);
        let field = self.text_fields.get_mut(&id).unwrap();
        field.is_first_responder = true;
        field.begin_editing();
        self.show_keyboard(CGRect::new(0.0, 544.0, 390.0, 300.0));
        Ok(true)
    }

    pub fn resign_first_responder(&mut self, id: ViewId) -> Result<bool, UIKitError> {
        let field = self
            .text_fields
            .get_mut(&id)
            .ok_or(UIKitError::UnknownView(id.0))?;
        if !field.is_first_responder {
            return Ok(false);
        }
        field.is_first_responder = false;
        field.end_editing();
        if self.first_responder == Some(id) {
            self.first_responder = None;
        }
        self.hide_keyboard();
        Ok(true)
    }

    pub fn create_controller(&mut self, class_name: &str) -> ControllerId {
        let id = ControllerId(self.alloc_id());
        self.controllers.insert(
            id,
            UIViewController {
                id,
                class_name: class_name.to_string(),
                view: None,
                lifecycle: Vec::new(),
                loaded: false,
                memory_warnings: 0,
            },
        );
        id
    }

    pub fn create_window(&mut self) -> WindowId {
        let id = WindowId(self.alloc_id());
        self.windows.insert(
            id,
            UIWindow {
                id,
                root_view_controller: None,
                visible: false,
                level: 0.0,
                frame: CGRect::new(0.0, 0.0, 0.0, 0.0),
            },
        );
        // A window is a view: give it a backing view under
        // the same id so UIView dispatch (background color,
        // hidden, alpha, subviews) works on windows. Ids
        // come from one counter, so ViewId(id.0) is free.
        let frame = CGRect::new(0.0, 0.0, 0.0, 0.0);
        let layer = CALayer::new(LayerId(id.0), "UIWindow", frame);
        self.views.insert(
            ViewId(id.0),
            UIView {
                id: ViewId(id.0),
                class_name: "UIWindow".to_string(),
                frame,
                background_color: None,
                hidden: false,
                alpha: 1.0,
                tag: 0,
                subviews: Vec::new(),
                superview: None,
                layer,
                user_interaction_enabled: true,
                border_width: 0.0,
                border_color: None,
            },
        );
        id
    }

    /// +alloc: create the object for a class with a zero frame
    /// and default state. Unlike `create_view` this does not
    /// reject zero frames: a freshly allocated view has none.
    pub fn alloc_object(&mut self, class_name: &str) -> Result<u64, UIKitError> {
        if self.objc.class_id(class_name).is_none() {
            return Err(UIKitError::UnknownClass(class_name.to_string()));
        }
        match class_name {
            "UIView" | "UIImageView" => Ok(self.alloc_view(class_name)?.0 as u64),
            "UILabel" => {
                let id = self.alloc_view("UILabel")?;
                self.labels.insert(
                    id,
                    UILabel {
                        view: id,
                        text: String::new(),
                        font: CGFont::test_font(17.0),
                        text_color: CGColor::black(),
                        number_of_lines: 1,
                        text_alignment: 0,
                    },
                );
                Ok(id.0 as u64)
            }
            "UIButton" => {
                let id = self.alloc_view("UIButton")?;
                self.buttons.insert(
                    id,
                    UIButton {
                        view: id,
                        title: String::new(),
                        title_color: CGColor::blue(),
                        tap_count: 0,
                        enabled: true,
                        targets: Vec::new(),
                    },
                );
                Ok(id.0 as u64)
            }
            "UITableView" => {
                let id = self.alloc_view("UITableView")?;
                self.tables.insert(
                    id,
                    UITableView {
                        view: id,
                        sections: Vec::new(),
                        selected: None,
                        reload_count: 0,
                        header_titles: Vec::new(),
                        footer_titles: Vec::new(),
                        delegate_events: Vec::new(),
                        reuse_pool: HashMap::new(),
                        next_cell_id: 1,
                        editing: false,
                        row_height: 44.0,
                    },
                );
                Ok(id.0 as u64)
            }
            "UICollectionView" => {
                let id = self.alloc_view("UICollectionView")?;
                self.collections.insert(
                    id,
                    UICollectionView {
                        view: id,
                        sections: Vec::new(),
                        item_size: CGSize::new(50.0, 50.0),
                        spacing: 0.0,
                        line_spacing: 0.0,
                        selected: None,
                        reload_count: 0,
                        reuse_pool: HashMap::new(),
                        next_cell_id: 1,
                    },
                );
                Ok(id.0 as u64)
            }
            "UITabBarController" => {
                let id = TabBarControllerId(self.alloc_id());
                self.tab_controllers.insert(
                    id,
                    UITabBarController {
                        id,
                        controllers: Vec::new(),
                        selected_index: 0,
                        tab_items: Vec::new(),
                    },
                );
                Ok(id.0 as u64)
            }
            "UISplitViewController" => {
                let id = SplitViewControllerId(self.alloc_id());
                self.split_controllers
                    .insert(id, UISplitViewController::new(id, None, None));
                Ok(id.0 as u64)
            }
            "UIPageViewController" => {
                let id = PageViewControllerId(self.alloc_id());
                self.page_controllers.insert(
                    id,
                    UIPageViewController::new(
                        id,
                        Vec::new(),
                        PageTransitionStyle::Scroll,
                        PageNavigationOrientation::Horizontal,
                    ),
                );
                Ok(id.0 as u64)
            }
            "UIPopoverPresentationController" => {
                let id = PopoverId(self.alloc_id());
                self.popovers
                    .insert(id, UIPopoverPresentationController::new(id));
                Ok(id.0 as u64)
            }
            "UIDocumentInteractionController" => {
                let id = DocumentInteractionId(self.alloc_id());
                self.document_interactions.insert(
                    id,
                    UIDocumentInteractionController::new(id, ""),
                );
                Ok(id.0 as u64)
            }
            "UIPrintInteractionController" => {
                let id = PrintInteractionId(self.alloc_id());
                self.print_interactions.insert(
                    id,
                    UIPrintInteractionController::new(id, ""),
                );
                Ok(id.0 as u64)
            }
            "UIToolbar" => {
                let id = self.alloc_view("UIToolbar")?;
                self.toolbars
                    .insert(id, UIToolbar::new(id, Vec::new()));
                Ok(id.0 as u64)
            }
            "UIVisualEffectView" => {
                let id = self.alloc_view("UIVisualEffectView")?;
                let content_view = self.alloc_view("UIView")?;
                self.add_subview(id, content_view)?;
                self.visual_effect_views.insert(
                    id,
                    UIVisualEffectView::new(id, None, content_view),
                );
                Ok(id.0 as u64)
            }
            "UIBarButtonItem" => {
                let handle = self.next_aux;
                self.next_aux += 1;
                self.bar_button_items
                    .insert(handle, UIBarButtonItem::new(""));
                Ok(handle)
            }
            "UINavigationBar" => {
                let id = self.alloc_view("UINavigationBar")?;
                self.nav_bars.insert(id, UINavigationBar::new(id));
                Ok(id.0 as u64)
            }
            "UITabBar" => {
                let id = self.alloc_view("UITabBar")?;
                self.tab_bars.insert(id, UITabBar::new(id, Vec::new()));
                Ok(id.0 as u64)
            }
            "UITabBarItem" => {
                let handle = self.next_aux;
                self.next_aux += 1;
                self.tab_bar_items
                    .insert(handle, UITabBarItem::new(""));
                Ok(handle)
            }
            "UICloudSharingController" => {
                let id = CloudSharingId(self.alloc_id());
                self.cloud_sharing
                    .insert(id, UICloudSharingController::new(id, ""));
                Ok(id.0 as u64)
            }
            "UIReferenceLibraryViewController" => {
                let id = ReferenceLibraryId(self.alloc_id());
                self.reference_libraries.insert(
                    id,
                    UIReferenceLibraryViewController::for_term(id, ""),
                );
                Ok(id.0 as u64)
            }
            "UIDocumentBrowserViewController" => {
                let id = DocumentBrowserId(self.alloc_id());
                self.document_browsers
                    .insert(id, UIDocumentBrowserViewController::new(id));
                Ok(id.0 as u64)
            }
            "UITextField" => {
                let id = self.alloc_view("UITextField")?;
                self.text_fields.insert(
                    id,
                    UITextField {
                        view: id,
                        text: String::new(),
                        placeholder: String::new(),
                        is_first_responder: false,
                        editing: false,
                        delegate_events: Vec::new(),
                    },
                );
                Ok(id.0 as u64)
            }
            "UIScrollView" => {
                let id = self.alloc_view("UIScrollView")?;
                self.scroll_views.insert(
                    id,
                    UIScrollView {
                        view: id,
                        content_size: CGSize::new(0.0, 0.0),
                        content_offset: CGPoint::new(0.0, 0.0),
                    },
                );
                Ok(id.0 as u64)
            }
            "UIStackView" => {
                let id = self.alloc_view("UIStackView")?;
                self.stacks.insert(
                    id,
                    UIStackView {
                        view: id,
                        axis: StackAxis::Vertical,
                        spacing: 0.0,
                        arranged_subviews: Vec::new(),
                    },
                );
                Ok(id.0 as u64)
            }
            "UISegmentedControl" => {
                let id = self.alloc_view("UISegmentedControl")?;
                self.segmented_controls.insert(
                    id,
                    UISegmentedControl {
                        view: id,
                        segments: Vec::new(),
                        selected_segment_index: -1,
                        value_changed_count: 0,
                    },
                );
                Ok(id.0 as u64)
            }
            "UISlider" => {
                let id = self.alloc_view("UISlider")?;
                self.sliders.insert(
                    id,
                    UISlider {
                        view: id,
                        value: 0.0,
                        minimum_value: 0.0,
                        maximum_value: 1.0,
                        continuous: true,
                        value_changed_count: 0,
                    },
                );
                Ok(id.0 as u64)
            }
            "UISwitch" => {
                let id = self.alloc_view("UISwitch")?;
                self.switches.insert(
                    id,
                    UISwitch {
                        view: id,
                        on: false,
                        value_changed_count: 0,
                    },
                );
                Ok(id.0 as u64)
            }
            "UIStepper" => {
                let id = self.alloc_view("UIStepper")?;
                self.steppers.insert(
                    id,
                    UIStepper {
                        view: id,
                        value: 0.0,
                        minimum_value: 0.0,
                        maximum_value: 100.0,
                        step_value: 1.0,
                        wraps: false,
                        value_changed_count: 0,
                    },
                );
                Ok(id.0 as u64)
            }
            "UIPickerView" => {
                let id = self.alloc_view("UIPickerView")?;
                self.pickers.insert(
                    id,
                    UIPickerView {
                        view: id,
                        components: Vec::new(),
                        selected_rows: Vec::new(),
                        delegate_events: Vec::new(),
                    },
                );
                Ok(id.0 as u64)
            }
            "UIDatePicker" => {
                let id = self.alloc_view("UIDatePicker")?;
                self.date_pickers.insert(
                    id,
                    UIDatePicker {
                        view: id,
                        date: 0,
                        mode: UIDatePickerMode::DateAndTime,
                        minimum_date: None,
                        maximum_date: None,
                        value_changed_count: 0,
                    },
                );
                Ok(id.0 as u64)
            }
            "UITextView" => {
                let id = self.alloc_view("UITextView")?;
                self.text_views.insert(
                    id,
                    UITextView {
                        view: id,
                        text: String::new(),
                        editable: true,
                        selected_range: (0, 0),
                        delegate_events: Vec::new(),
                    },
                );
                Ok(id.0 as u64)
            }
            "UIActivityIndicatorView" => {
                let id = self.alloc_view("UIActivityIndicatorView")?;
                self.activity_indicators.insert(
                    id,
                    UIActivityIndicatorView {
                        view: id,
                        animating: false,
                        style: ActivityIndicatorStyle::Medium,
                        hides_when_stopped: true,
                    },
                );
                Ok(id.0 as u64)
            }
            "UIProgressView" => {
                let id = self.alloc_view("UIProgressView")?;
                self.progress_views.insert(
                    id,
                    UIProgressView {
                        view: id,
                        progress: 0.0,
                        animated_sets: 0,
                    },
                );
                Ok(id.0 as u64)
            }
            "UIPageControl" => {
                let id = self.alloc_view("UIPageControl")?;
                self.page_controls.insert(
                    id,
                    UIPageControl {
                        view: id,
                        number_of_pages: 0,
                        current_page: 0,
                        hides_for_single_page: false,
                        value_changed_count: 0,
                    },
                );
                Ok(id.0 as u64)
            }
            "UISearchBar" => {
                let id = self.alloc_view("UISearchBar")?;
                self.search_bars.insert(
                    id,
                    UISearchBar {
                        view: id,
                        text: String::new(),
                        placeholder: String::new(),
                        scope_titles: Vec::new(),
                        selected_scope: 0,
                        delegate_events: Vec::new(),
                    },
                );
                Ok(id.0 as u64)
            }
            "UIViewController" => Ok(self.create_controller(class_name).0 as u64),
            "UINavigationController" => {
                let id = NavigationControllerId(self.alloc_id());
                self.nav_controllers.insert(
                    id,
                    UINavigationController {
                        id,
                        stack: Vec::new(),
                    },
                );
                Ok(id.0 as u64)
            }
            "UIAlertController" => {
                let id = AlertId(self.alloc_id());
                self.alerts.insert(
                    id,
                    UIAlertController {
                        id,
                        title: String::new(),
                        message: String::new(),
                        style: AlertStyle::Alert,
                        actions: Vec::new(),
                        presented: false,
                        chosen: None,
                    },
                );
                Ok(id.0 as u64)
            }
            "UIWindow" => Ok(self.create_window().0 as u64),
            _ => self.wave2_alloc(class_name),
        }
    }

    /// Allocate a view without frame validation. `create_view`
    /// keeps rejecting zero frames; alloc must not.
    fn alloc_view(&mut self, class_name: &str) -> Result<ViewId, UIKitError> {
        let id = ViewId(self.alloc_id());
        let frame = CGRect::new(0.0, 0.0, 0.0, 0.0);
        let layer = CALayer::new(LayerId(id.0), class_name, frame);
        self.views.insert(
            id,
            UIView {
                id,
                class_name: class_name.to_string(),
                frame,
                background_color: None,
                hidden: false,
                alpha: 1.0,
                tag: 0,
                subviews: Vec::new(),
                superview: None,
                layer,
                user_interaction_enabled: true,
                border_width: 0.0,
                border_color: None,
            },
        );
        Ok(id)
    }

    /// -initWithFrame: on an allocated view: set the frame.
    pub fn init_with_frame(&mut self, id: ViewId, frame: CGRect) -> Result<ViewId, UIKitError> {
        self.view_mut(id)?.set_frame(frame);
        Ok(id)
    }

    /// Register a UIColor, returning its host handle.
    pub fn register_color(&mut self, color: CGColor) -> u64 {
        let handle = self.alloc_aux("UIColor");
        self.colors.insert(handle, color);
        handle
    }

    pub fn color(&self, handle: u64) -> Option<CGColor> {
        self.colors.get(&handle).copied()
    }

    /// Register a UIFont, returning its host handle.
    pub fn register_font(&mut self, font: CGFont) -> u64 {
        let handle = self.alloc_aux("UIFont");
        self.fonts.insert(handle, font);
        handle
    }

    pub fn font(&self, handle: u64) -> Option<CGFont> {
        self.fonts.get(&handle).cloned()
    }

    /// Drain the recorded button target/action firings.
    pub fn take_fired_actions(&mut self) -> Vec<FiredAction> {
        std::mem::take(&mut self.fired_actions)
    }

    pub fn view(&self, id: ViewId) -> Result<&UIView, UIKitError> {
        self.views.get(&id).ok_or(UIKitError::UnknownView(id.0))
    }

    pub fn view_mut(&mut self, id: ViewId) -> Result<&mut UIView, UIKitError> {
        self.views.get_mut(&id).ok_or(UIKitError::UnknownView(id.0))
    }

    pub fn add_subview(&mut self, parent: ViewId, child: ViewId) -> Result<(), UIKitError> {
        if !self.views.contains_key(&parent) {
            return Err(UIKitError::UnknownView(parent.0));
        }
        if !self.views.contains_key(&child) {
            return Err(UIKitError::UnknownView(child.0));
        }
        if let Some(c) = self.views.get_mut(&child) {
            c.superview = Some(parent);
        }
        let parent_view = self.views.get_mut(&parent).unwrap();
        if !parent_view.subviews.contains(&child) {
            parent_view.subviews.push(child);
        }
        Ok(())
    }

    pub fn remove_from_superview(&mut self, id: ViewId) -> Result<(), UIKitError> {
        let parent = self.view(id)?.superview;
        if let Some(p) = parent {
            if let Some(parent_view) = self.views.get_mut(&p) {
                parent_view.subviews.retain(|v| *v != id);
            }
        }
        if let Some(v) = self.views.get_mut(&id) {
            v.superview = None;
        }
        Ok(())
    }

    pub fn set_frame(&mut self, id: ViewId, frame: CGRect) -> Result<(), UIKitError> {
        if frame.width() <= 0.0 || frame.height() <= 0.0 {
            return Err(UIKitError::InvalidFrame);
        }
        self.view_mut(id)?.set_frame(frame);
        Ok(())
    }

    /// Build a fresh layer tree mirroring the view hierarchy.
    pub fn layer_tree(&self, id: ViewId) -> Result<CALayer, UIKitError> {
        let view = self.view(id)?;
        let mut layer = view.layer.clone();
        layer.sublayers.clear();
        for child in &view.subviews {
            layer.sublayers.push(self.layer_tree(*child)?);
        }
        Ok(layer)
    }

    /// Allocate a standalone host layer for the guest
    /// QuartzCore bridge. The layer starts detached; it
    /// renders once attached under a view's layer tree.
    pub fn alloc_guest_layer(&mut self, name: &str) -> u32 {
        let id = 1_000_000 + self.wave2.next_layer_id;
        self.wave2.next_layer_id += 1;
        let layer = CALayer::new(
            LayerId(id),
            name,
            coregraphics::CGRect::new(0.0, 0.0, 0.0, 0.0),
        );
        self.wave2.detached_layers.insert(id, layer);
        id
    }

    /// Mutable access to a guest layer by id: the detached
    /// pool first, then the tree under `root` (a view id;
    /// the view's own layer id equals its view id).
    pub fn guest_layer_mut(&mut self, root: Option<ViewId>, id: u32) -> Option<&mut CALayer> {
        if let Some(layer) = self.wave2.detached_layers.get_mut(&id) {
            return Some(layer);
        }
        let root = root?;
        let view = self.views.get_mut(&root)?;
        find_layer_mut(&mut view.layer, id)
    }

    /// Attach `child` under `parent` in the tree rooted at
    /// `root` (the parent may be the root view's own
    /// layer). The child leaves wherever it was (detached
    /// pool or another spot in the same tree). `index` -1
    /// appends. Returns false when parent or child is
    /// missing.
    pub fn guest_layer_attach(
        &mut self,
        root: ViewId,
        parent_id: u32,
        child_id: u32,
        index: i64,
    ) -> bool {
        let child = match self.guest_layer_take(Some(root), child_id) {
            Some(child) => child,
            None => return false,
        };
        let Some(parent) = self.guest_layer_mut(Some(root), parent_id) else {
            self.wave2.detached_layers.insert(child_id, child);
            return false;
        };
        let at = if index < 0 {
            parent.sublayers.len()
        } else {
            (index as usize).min(parent.sublayers.len())
        };
        parent.sublayers.insert(at, child);
        true
    }

    /// Detach a layer from the tree under `root` back into
    /// the detached pool.
    pub fn guest_layer_detach(&mut self, root: Option<ViewId>, id: u32) {
        if let Some(layer) = self.guest_layer_take(root, id) {
            self.wave2.detached_layers.insert(id, layer);
        }
    }

    /// Remove and return a layer from the detached pool or
    /// the tree under `root`. A view's own layer (id ==
    /// root view id) never leaves its view.
    fn guest_layer_take(&mut self, root: Option<ViewId>, id: u32) -> Option<CALayer> {
        if let Some(layer) = self.wave2.detached_layers.remove(&id) {
            return Some(layer);
        }
        let root = root?;
        if id == root.0 {
            return None;
        }
        let view = self.views.get_mut(&root)?;
        remove_layer(&mut view.layer, id)
    }

    /// Where a guest layer lives: `Some(None)` detached,
    /// `Some(Some(view))` under that view's tree, `None`
    /// unknown.
    pub fn guest_layer_root_of(&self, id: u32) -> Option<Option<ViewId>> {
        if self.wave2.detached_layers.contains_key(&id) {
            return Some(None);
        }
        for (view_id, view) in &self.views {
            if find_layer(&view.layer, id).is_some() {
                return Some(Some(*view_id));
            }
        }
        None
    }

    /// A clone of a guest layer (mask snapshots).
    pub fn guest_layer_clone(&self, id: u32) -> Option<CALayer> {
        if let Some(layer) = self.wave2.detached_layers.get(&id) {
            return Some(layer.clone());
        }
        for view in self.views.values() {
            if let Some(layer) = find_layer(&view.layer, id) {
                return Some(layer.clone());
            }
        }
        None
    }

    /// Attach `child` under a detached `parent` (both in
    /// the detached pool, or the child pulled out of a
    /// view tree first).
    pub fn guest_layer_attach_detached(&mut self, parent_id: u32, child_id: u32, index: i64) -> bool {
        let child = match self.guest_layer_root_of(child_id) {
            Some(root) => match self.guest_layer_take(root, child_id) {
                Some(child) => child,
                None => return false,
            },
            None => return false,
        };
        let Some(parent) = self.wave2.detached_layers.get_mut(&parent_id) else {
            self.wave2.detached_layers.insert(child_id, child);
            return false;
        };
        let at = if index < 0 {
            parent.sublayers.len()
        } else {
            (index as usize).min(parent.sublayers.len())
        };
        parent.sublayers.insert(at, child);
        true
    }

    /// Attach a controller's view as the window backing
    /// view's first subview, sized to the window, so
    /// presentations overlay it and layout covers it.
    pub fn attach_root_view(
        &mut self,
        window: WindowId,
        controller: ControllerId,
    ) -> Result<(), UIKitError> {
        if !self.controllers.contains_key(&controller) {
            return Err(UIKitError::UnknownController(controller.0));
        }
        wave2::containers::load_controller_view(self, controller)?;
        let backing = ViewId(window.0);
        let view = self
            .controllers
            .get(&controller)
            .and_then(|c| c.view)
            .ok_or(UIKitError::UnknownController(controller.0))?;
        // A zero-frame window adopts its root view's size.
        let frame = self
            .windows
            .get(&window)
            .map(|w| w.frame)
            .filter(|f| f.width() > 0.0 && f.height() > 0.0)
            .or_else(|| {
                self.views
                    .get(&view)
                    .map(|v| v.frame)
                    .filter(|f| f.width() > 0.0 && f.height() > 0.0)
            })
            .unwrap_or_else(main_screen_bounds);
        if let Some(window) = self.windows.get_mut(&window) {
            window.frame = frame;
        }
        if let Some(backing_view) = self.views.get_mut(&backing) {
            backing_view.set_frame(frame);
        }
        // Detach the previous root view.
        if let Some(previous) = self
            .windows
            .get(&window)
            .and_then(|w| w.root_view_controller)
        {
            if previous != controller {
                if let Some(previous_view) =
                    self.controllers.get(&previous).and_then(|c| c.view)
                {
                    let _ = self.remove_view_from_superview(previous_view);
                }
            }
        }
        if self.views.contains_key(&backing) {
            let _ = self.insert_subview(backing, view, 0);
        }
        self.set_frame(view, CGRect::new(0.0, 0.0, frame.width(), frame.height()))?;
        if let Some(window) = self.windows.get_mut(&window) {
            window.root_view_controller = Some(controller);
        }
        self.wave2.key_window = window.0 as u64;
        Ok(())
    }

    /// Make a window key and visible: run the root controller
    /// lifecycle in order, viewDidLoad, viewWillAppear, viewDidAppear.
    pub fn make_key_and_visible(
        &mut self,
        window: WindowId,
        controller: ControllerId,
    ) -> Result<Vec<String>, UIKitError> {
        self.attach_root_view(window, controller)?;
        wave2::containers::begin_appearance(self, controller, true);
        wave2::containers::end_appearance(self, controller);
        let lifecycle = self.controllers[&controller].lifecycle.clone();
        let window = self
            .windows
            .get_mut(&window)
            .ok_or(UIKitError::UnknownWindow(window.0))?;
        window.visible = true;
        Ok(lifecycle)
    }

    /// A touch on a view makes it the first responder.
    pub fn touches_began(&mut self, id: ViewId) -> Result<(), UIKitError> {
        if !self.views.contains_key(&id) {
            return Err(UIKitError::UnknownView(id.0));
        }
        self.first_responder = Some(id);
        self.touch_log.push(format!("touchesBegan:view {}", id.0));
        Ok(())
    }

    /// A touch moving over a view. The view must exist; the log
    /// records the move in order with began and ended.
    pub fn touches_moved(&mut self, id: ViewId) -> Result<(), UIKitError> {
        if !self.views.contains_key(&id) {
            return Err(UIKitError::UnknownView(id.0));
        }
        self.touch_log.push(format!("touchesMoved:view {}", id.0));
        Ok(())
    }

    /// A touch lifting off a view.
    pub fn touches_ended(&mut self, id: ViewId) -> Result<(), UIKitError> {
        if !self.views.contains_key(&id) {
            return Err(UIKitError::UnknownView(id.0));
        }
        self.touch_log.push(format!("touchesEnded:view {}", id.0));
        Ok(())
    }

    /// A touch cancelled by the system (scroll takeover,
    /// interruption). The view gets no press from it.
    pub fn touches_cancelled(&mut self, id: ViewId) -> Result<(), UIKitError> {
        if !self.views.contains_key(&id) {
            return Err(UIKitError::UnknownView(id.0));
        }
        self.touch_log.push(format!("touchesCancelled:view {}", id.0));
        Ok(())
    }

    /// Look a method up on a class, walking the superclass chain
    /// like the Objective-C runtime does: a UILabel answers
    /// UIView methods, every class answers NSObject's alloc/init.
    fn lookup_in_chain(&self, class_name: &str, selector: &str) -> Result<(), UIKitError> {
        let sel_id = self
            .objc
            .selector_id(selector)
            .ok_or_else(|| UIKitError::UnknownSelector(selector.to_string()))?;
        let mut current = Some(class_name.to_string());
        while let Some(name) = current {
            // A superclass outside this registry (NSTextStorage
            // inherits from Foundation's NSMutableAttributedString)
            // ends the walk: the bridge continues its own chain
            // into the other registry.
            let Some(class_id) = self.objc.class_id(&name) else {
                break;
            };
            if self.objc.lookup_method(class_id, sel_id).is_some() {
                return Ok(());
            }
            current = self
                .objc
                .class(class_id)
                .and_then(|c| c.superclass.clone());
        }
        Err(UIKitError::NoMethod {
            class: class_name.to_string(),
            selector: selector.to_string(),
        })
    }

    fn arg_err(selector: &str) -> UIKitError {
        UIKitError::UnsupportedDispatch {
            selector: selector.to_string(),
        }
    }

    fn bool_arg(args: &[DispatchArg], selector: &str) -> Result<bool, UIKitError> {
        match args.first() {
            Some(DispatchArg::Bool(b)) => Ok(*b),
            _ => Err(Self::arg_err(selector)),
        }
    }

    fn number_arg(args: &[DispatchArg], selector: &str) -> Result<f64, UIKitError> {
        match args.first() {
            Some(DispatchArg::Number(n)) => Ok(*n),
            Some(DispatchArg::Int(n)) => Ok(*n as f64),
            _ => Err(Self::arg_err(selector)),
        }
    }

    fn int_arg(args: &[DispatchArg], selector: &str) -> Result<i64, UIKitError> {
        match args.first() {
            Some(DispatchArg::Int(n)) => Ok(*n),
            Some(DispatchArg::Number(n)) => Ok(*n as i64),
            _ => Err(Self::arg_err(selector)),
        }
    }

    fn text_arg(args: &[DispatchArg], selector: &str) -> Result<String, UIKitError> {
        match args.first() {
            Some(DispatchArg::Text(t)) => Ok(t.clone()),
            _ => Err(Self::arg_err(selector)),
        }
    }

    fn object_arg(args: &[DispatchArg], selector: &str) -> Result<u64, UIKitError> {
        match args.first() {
            Some(DispatchArg::Object(h)) => Ok(*h),
            _ => Err(Self::arg_err(selector)),
        }
    }

    fn rect_arg(args: &[DispatchArg], selector: &str) -> Result<CGRect, UIKitError> {
        match args.first() {
            Some(DispatchArg::Rect(r)) => Ok(*r),
            _ => Err(Self::arg_err(selector)),
        }
    }

    fn point_arg(args: &[DispatchArg], selector: &str) -> Result<CGPoint, UIKitError> {
        match args.first() {
            Some(DispatchArg::Point(p)) => Ok(*p),
            _ => Err(Self::arg_err(selector)),
        }
    }

    /// Dispatch a class method: +alloc, +buttonWithType:,
    /// +lightGrayColor, +systemFontOfSize:, +mainScreen.
    pub fn dispatch_class(
        &mut self,
        class_name: &str,
        selector: &str,
        args: &[DispatchArg],
    ) -> Result<DispatchValue, UIKitError> {
        if self.objc.class_id(class_name).is_none() {
            return Err(UIKitError::UnknownClass(class_name.to_string()));
        }
        self.lookup_in_chain(class_name, selector)?;
        if selector == "alloc" {
            return Ok(DispatchValue::Object(self.alloc_object(class_name)?));
        }
        if let Some(result) = self.wave2_try_dispatch_class(class_name, selector, args) {
            return result;
        }
        match (class_name, selector) {
            (_, "alloc") => Ok(DispatchValue::Object(self.alloc_object(class_name)?)),
            ("UIButton", "buttonWithType:") => {
                let _button_type = Self::int_arg(args, selector)?;
                let id = self.alloc_object("UIButton")?;
                Ok(DispatchValue::Object(id))
            }
            ("UIColor", "lightGrayColor") => Ok(DispatchValue::Object(
                self.register_color(CGColor::rgb(0.667, 0.667, 0.667)),
            )),
            ("UIColor", "blackColor") => {
                Ok(DispatchValue::Object(self.register_color(CGColor::black())))
            }
            ("UIColor", "whiteColor") => {
                Ok(DispatchValue::Object(self.register_color(CGColor::white())))
            }
            ("UIColor", "clearColor") => {
                Ok(DispatchValue::Object(self.register_color(CGColor::clear())))
            }
            ("UIFont", "systemFontOfSize:") => {
                let size = Self::number_arg(args, selector)? as f32;
                Ok(DispatchValue::Object(
                    self.register_font(CGFont::new("System", size)),
                ))
            }
            ("UIScreen", "mainScreen") => Ok(DispatchValue::Object(MAIN_SCREEN_HANDLE)),
            _ => Err(UIKitError::UnsupportedDispatch {
                selector: selector.to_string(),
            }),
        }
    }

    /// Dispatch through the Objective-C registry: the class and
    /// selector must be registered, and the method must exist on
    /// the class or a superclass. The framework implementation
    /// then runs in Rust. `object` is the host handle of the
    /// receiver: a view, controller, window, or screen handle.
    pub fn dispatch_value(
        &mut self,
        class_name: &str,
        selector: &str,
        object: u64,
        args: &[DispatchArg],
    ) -> Result<DispatchValue, UIKitError> {
        if self.objc.class_id(class_name).is_none() {
            return Err(UIKitError::UnknownClass(class_name.to_string()));
        }
        self.lookup_in_chain(class_name, selector)?;
        // Wave 2 handles the real UIKit surface; the arms
        // below remain for host-only selectors (press,
        // goToNextPage) and lib-model helpers.
        if let Some(result) = self.wave2_try_dispatch_value(class_name, selector, object, args) {
            return result;
        }
        let view = ViewId(object as u32);
        match selector {
            "init" => Ok(DispatchValue::Object(object)),
            "initWithFrame:" => {
                let frame = Self::rect_arg(args, selector)?;
                // A window has no view entry; its frame lives
                // on the window itself.
                if let Some(window) = self.windows.get_mut(&WindowId(object as u32)) {
                    window.frame = frame;
                    if let Some(view) = self.views.get_mut(&ViewId(object as u32)) {
                        view.set_frame(frame);
                    }
                    return Ok(DispatchValue::Object(object));
                }
                let id = self.init_with_frame(view, frame)?;
                Ok(DispatchValue::Object(id.0 as u64))
            }
            "setFrame:" => {
                let frame = Self::rect_arg(args, selector)?;
                if let Some(window) = self.windows.get_mut(&WindowId(object as u32)) {
                    window.frame = frame;
                    if let Some(view) = self.views.get_mut(&ViewId(object as u32)) {
                        view.set_frame(frame);
                    }
                    return Ok(DispatchValue::Void);
                }
                self.view_mut(view)?.set_frame(frame);
                Ok(DispatchValue::Void)
            }
            "frame" => {
                if let Some(window) = self.windows.get(&WindowId(object as u32)) {
                    Ok(DispatchValue::Rect(window.frame))
                } else {
                    Ok(DispatchValue::Rect(self.view(view)?.frame))
                }
            }
            "bounds" => {
                if class_name == "UIScreen" && object == MAIN_SCREEN_HANDLE {
                    Ok(DispatchValue::Rect(main_screen_bounds()))
                } else if let Some(window) = self.windows.get(&WindowId(object as u32)) {
                    Ok(DispatchValue::Rect(CGRect::new(
                        0.0,
                        0.0,
                        window.frame.width(),
                        window.frame.height(),
                    )))
                } else {
                    Ok(DispatchValue::Rect(self.view(view)?.bounds()))
                }
            }
            "setBackgroundColor:" => {
                let handle = Self::object_arg(args, selector)?;
                let color = self.color(handle).ok_or(UIKitError::UnknownObject(handle))?;
                self.view_mut(view)?.background_color = Some(color);
                Ok(DispatchValue::Void)
            }
            "backgroundColor" => Ok(DispatchValue::Object(
                self.view(view)?
                    .background_color
                    .map(|c| self.register_color(c))
                    .unwrap_or(0),
            )),
            "setHidden:" => {
                let hidden = Self::bool_arg(args, selector)?;
                self.view_mut(view)?.hidden = hidden;
                Ok(DispatchValue::Int(hidden as u64))
            }
            "setAlpha:" => {
                let alpha = Self::number_arg(args, selector)? as f32;
                self.view_mut(view)?.alpha = alpha.clamp(0.0, 1.0);
                Ok(DispatchValue::Void)
            }
            "alpha" => Ok(DispatchValue::Double(self.view(view)?.alpha as f64)),
            "tag" => Ok(DispatchValue::Int(self.view(view)?.tag as u64)),
            "setTag:" => {
                let tag = Self::int_arg(args, selector)? as i32;
                self.view_mut(view)?.tag = tag;
                Ok(DispatchValue::Void)
            }
            "addSubview:" => {
                let child = ViewId(Self::object_arg(args, selector)? as u32);
                self.add_subview(view, child)?;
                Ok(DispatchValue::Void)
            }
            "setText:" => {
                let text = Self::text_arg(args, selector)?;
                if self.text_fields.contains_key(&view) {
                    self.text_fields.get_mut(&view).unwrap().set_text(&text);
                    return Ok(DispatchValue::Void);
                }
                if self.text_views.contains_key(&view) {
                    self.text_views.get_mut(&view).unwrap().set_text(&text);
                    return Ok(DispatchValue::Void);
                }
                if self.search_bars.contains_key(&view) {
                    self.search_bars.get_mut(&view).unwrap().set_text(&text);
                    return Ok(DispatchValue::Void);
                }
                let label = self
                    .labels
                    .get_mut(&view)
                    .ok_or(UIKitError::UnknownView(view.0))?;
                label.text = text;
                Ok(DispatchValue::Void)
            }
            "text" => {
                if let Some(field) = self.text_fields.get(&view) {
                    return Ok(DispatchValue::Text(field.text.clone()));
                }
                if let Some(text_view) = self.text_views.get(&view) {
                    return Ok(DispatchValue::Text(text_view.text.clone()));
                }
                if let Some(bar) = self.search_bars.get(&view) {
                    return Ok(DispatchValue::Text(bar.text.clone()));
                }
                let label = self
                    .labels
                    .get(&view)
                    .ok_or(UIKitError::UnknownView(view.0))?;
                Ok(DispatchValue::Text(label.text.clone()))
            }
            "setEditable:" => {
                let editable = Self::bool_arg(args, selector)?;
                let text_view = self
                    .text_views
                    .get_mut(&view)
                    .ok_or(UIKitError::UnknownTextView(view.0))?;
                text_view.editable = editable;
                Ok(DispatchValue::Void)
            }
            "isEditable" => {
                let text_view = self
                    .text_views
                    .get(&view)
                    .ok_or(UIKitError::UnknownTextView(view.0))?;
                Ok(DispatchValue::Int(text_view.editable as u64))
            }
            "startAnimating" => {
                let indicator = self
                    .activity_indicators
                    .get_mut(&view)
                    .ok_or(UIKitError::UnknownActivityIndicator(view.0))?;
                indicator.start_animating();
                Ok(DispatchValue::Void)
            }
            "stopAnimating" => {
                let indicator = self
                    .activity_indicators
                    .get_mut(&view)
                    .ok_or(UIKitError::UnknownActivityIndicator(view.0))?;
                indicator.stop_animating();
                Ok(DispatchValue::Void)
            }
            "isAnimating" => {
                let indicator = self
                    .activity_indicators
                    .get(&view)
                    .ok_or(UIKitError::UnknownActivityIndicator(view.0))?;
                Ok(DispatchValue::Int(indicator.animating as u64))
            }
            "setProgress:animated:" => {
                // Arg helpers read args[0] only, like the existing
                // setValue:animated: arm: the animated flag is
                // not visible to dispatch; the direct
                // set_progress_view_progress method takes it.
                let progress = Self::number_arg(args, selector)? as f32;
                let bar = self
                    .progress_views
                    .get_mut(&view)
                    .ok_or(UIKitError::UnknownProgressView(view.0))?;
                bar.set_progress(progress, false);
                Ok(DispatchValue::Void)
            }
            "progress" => {
                let bar = self
                    .progress_views
                    .get(&view)
                    .ok_or(UIKitError::UnknownProgressView(view.0))?;
                Ok(DispatchValue::Double(bar.progress as f64))
            }
            "numberOfPages" => {
                let control = self
                    .page_controls
                    .get(&view)
                    .ok_or(UIKitError::UnknownPageControl(view.0))?;
                Ok(DispatchValue::Int(control.number_of_pages as u64))
            }
            "setNumberOfPages:" => {
                let pages = Self::int_arg(args, selector)?;
                let control = self
                    .page_controls
                    .get_mut(&view)
                    .ok_or(UIKitError::UnknownPageControl(view.0))?;
                control.number_of_pages = pages.max(0) as u32;
                if control.current_page >= control.number_of_pages {
                    control.current_page = control.number_of_pages.saturating_sub(1);
                }
                Ok(DispatchValue::Void)
            }
            "currentPage" => {
                if let Some(pager) = self.page_controllers.get(&PageViewControllerId(object as u32)) {
                    return Ok(DispatchValue::Int(pager.current as u64));
                }
                let control = self
                    .page_controls
                    .get(&view)
                    .ok_or(UIKitError::UnknownPageControl(view.0))?;
                Ok(DispatchValue::Int(control.current_page as u64))
            }
            "setCurrentPage:" => {
                let page = Self::int_arg(args, selector)?;
                let control = self
                    .page_controls
                    .get_mut(&view)
                    .ok_or(UIKitError::UnknownPageControl(view.0))?;
                if !control.set_current_page(page.max(0) as u32) {
                    return Err(UIKitError::InvalidState(format!(
                        "page {page} is out of range"
                    )));
                }
                Ok(DispatchValue::Void)
            }
            "setPlaceholder:" => {
                let placeholder = Self::text_arg(args, selector)?;
                let bar = self
                    .search_bars
                    .get_mut(&view)
                    .ok_or(UIKitError::UnknownSearchBar(view.0))?;
                bar.placeholder = placeholder;
                Ok(DispatchValue::Void)
            }
            "placeholder" => {
                let bar = self
                    .search_bars
                    .get(&view)
                    .ok_or(UIKitError::UnknownSearchBar(view.0))?;
                Ok(DispatchValue::Text(bar.placeholder.clone()))
            }
            "setTextColor:" => {
                let handle = Self::object_arg(args, selector)?;
                let color = self.color(handle).ok_or(UIKitError::UnknownObject(handle))?;
                let label = self
                    .labels
                    .get_mut(&view)
                    .ok_or(UIKitError::UnknownView(view.0))?;
                label.text_color = color;
                Ok(DispatchValue::Void)
            }
            "setFont:" => {
                let handle = Self::object_arg(args, selector)?;
                let font = self.font(handle).ok_or(UIKitError::UnknownObject(handle))?;
                let label = self
                    .labels
                    .get_mut(&view)
                    .ok_or(UIKitError::UnknownView(view.0))?;
                label.font = font;
                Ok(DispatchValue::Void)
            }
            "setTextAlignment:" => {
                let align = Self::int_arg(args, selector)? as i32;
                let label = self
                    .labels
                    .get_mut(&view)
                    .ok_or(UIKitError::UnknownView(view.0))?;
                label.text_alignment = align;
                Ok(DispatchValue::Void)
            }
            "textAlignment" => {
                let label = self
                    .labels
                    .get(&view)
                    .ok_or(UIKitError::UnknownView(view.0))?;
                Ok(DispatchValue::Int(label.text_alignment as u64))
            }
            "selectedSegmentIndex" => {
                let control = self
                    .segmented_controls
                    .get(&view)
                    .ok_or(UIKitError::UnknownSegmentedControl(view.0))?;
                // -1 (no selection) reads back as u64::MAX; the
                // struct field holds the signed value.
                Ok(DispatchValue::Int(control.selected_segment_index as u64))
            }
            "setSelectedSegmentIndex:" => {
                let index = Self::int_arg(args, selector)? as i32;
                let control = self
                    .segmented_controls
                    .get_mut(&view)
                    .ok_or(UIKitError::UnknownSegmentedControl(view.0))?;
                control.select_segment(index)?;
                Ok(DispatchValue::Void)
            }
            "titleForSegmentAtIndex:" => {
                let index = Self::int_arg(args, selector)?;
                let control = self
                    .segmented_controls
                    .get(&view)
                    .ok_or(UIKitError::UnknownSegmentedControl(view.0))?;
                let title = control.segments.get(index as usize).ok_or_else(|| {
                    UIKitError::InvalidState(format!("no segment {index}"))
                })?;
                Ok(DispatchValue::Text(title.clone()))
            }
            "setTitle:" => {
                let title = Self::text_arg(args, selector)?;
                let bar = self
                    .nav_bars
                    .get_mut(&view)
                    .ok_or(UIKitError::UnknownNavigationBar(view.0))?;
                bar.set_title(title);
                Ok(DispatchValue::Void)
            }
            "topItem" => {
                let bar = self
                    .nav_bars
                    .get(&view)
                    .ok_or(UIKitError::UnknownNavigationBar(view.0))?;
                Ok(DispatchValue::Text(
                    bar.top_item().unwrap_or("").to_string(),
                ))
            }
            "setPrefersLargeTitles:" => {
                let large = Self::bool_arg(args, selector)?;
                let bar = self
                    .nav_bars
                    .get_mut(&view)
                    .ok_or(UIKitError::UnknownNavigationBar(view.0))?;
                bar.prefers_large_titles = large;
                Ok(DispatchValue::Void)
            }
            "prefersLargeTitles" => {
                let bar = self
                    .nav_bars
                    .get(&view)
                    .ok_or(UIKitError::UnknownNavigationBar(view.0))?;
                Ok(DispatchValue::Int(bar.prefers_large_titles as u64))
            }
            "setTranslucent:" => {
                let translucent = Self::bool_arg(args, selector)?;
                let toolbar = self
                    .toolbars
                    .get_mut(&view)
                    .ok_or(UIKitError::UnknownToolbar(view.0))?;
                toolbar.translucent = translucent;
                Ok(DispatchValue::Void)
            }
            "isTranslucent" => {
                let toolbar = self
                    .toolbars
                    .get(&view)
                    .ok_or(UIKitError::UnknownToolbar(view.0))?;
                Ok(DispatchValue::Int(toolbar.translucent as u64))
            }
            "items" => {
                // Item count, not an NSArray handle: there is no
                // NSArray object registry in this runtime.
                if let Some(toolbar) = self.toolbars.get(&view) {
                    return Ok(DispatchValue::Int(toolbar.items.len() as u64));
                }
                let bar = self
                    .tab_bars
                    .get(&view)
                    .ok_or(UIKitError::UnknownTabBar(view.0))?;
                Ok(DispatchValue::Int(bar.items.len() as u64))
            }
            "selectedItem" => {
                let bar = self
                    .tab_bars
                    .get(&view)
                    .ok_or(UIKitError::UnknownTabBar(view.0))?;
                // No selection reads back as u64::MAX, following
                // the segmented control convention.
                Ok(DispatchValue::Int(
                    bar.selected_item.map(|i| i as u64).unwrap_or(u64::MAX),
                ))
            }
            "setSelectedItem:" => {
                let index = Self::int_arg(args, selector)? as usize;
                let bar = self
                    .tab_bars
                    .get_mut(&view)
                    .ok_or(UIKitError::UnknownTabBar(view.0))?;
                bar.select_item(index);
                Ok(DispatchValue::Void)
            }
            "term" => {
                let library = self
                    .reference_libraries
                    .get(&ReferenceLibraryId(view.0))
                    .ok_or(UIKitError::UnknownReferenceLibrary(view.0))?;
                Ok(DispatchValue::Text(library.term.clone()))
            }
            "hasDefinition" => {
                let library = self
                    .reference_libraries
                    .get(&ReferenceLibraryId(view.0))
                    .ok_or(UIKitError::UnknownReferenceLibrary(view.0))?;
                Ok(DispatchValue::Int(library.has_definition() as u64))
            }
            "documentCount" => {
                let browser = self
                    .document_browsers
                    .get(&DocumentBrowserId(view.0))
                    .ok_or(UIKitError::UnknownDocumentBrowser(view.0))?;
                Ok(DispatchValue::Int(browser.document_count() as u64))
            }
            "value" => {
                if let Some(slider) = self.sliders.get(&view) {
                    return Ok(DispatchValue::Double(slider.value as f64));
                }
                let stepper = self
                    .steppers
                    .get(&view)
                    .ok_or(UIKitError::UnknownStepper(view.0))?;
                Ok(DispatchValue::Double(stepper.value))
            }
            "setValue:animated:" => {
                let value = Self::number_arg(args, selector)?;
                let slider = self
                    .sliders
                    .get_mut(&view)
                    .ok_or(UIKitError::UnknownSlider(view.0))?;
                slider.set_value(value as f32);
                Ok(DispatchValue::Void)
            }
            "minimumValue" => {
                let slider = self
                    .sliders
                    .get(&view)
                    .ok_or(UIKitError::UnknownSlider(view.0))?;
                Ok(DispatchValue::Double(slider.minimum_value as f64))
            }
            "maximumValue" => {
                let slider = self
                    .sliders
                    .get(&view)
                    .ok_or(UIKitError::UnknownSlider(view.0))?;
                Ok(DispatchValue::Double(slider.maximum_value as f64))
            }
            "isOn" => {
                let switch = self
                    .switches
                    .get(&view)
                    .ok_or(UIKitError::UnknownSwitch(view.0))?;
                Ok(DispatchValue::Int(switch.on as u64))
            }
            "setOn:animated:" => {
                let on = Self::bool_arg(args, selector)?;
                let switch = self
                    .switches
                    .get_mut(&view)
                    .ok_or(UIKitError::UnknownSwitch(view.0))?;
                switch.set_on(on);
                Ok(DispatchValue::Void)
            }
            "stepValue" => {
                let stepper = self
                    .steppers
                    .get(&view)
                    .ok_or(UIKitError::UnknownStepper(view.0))?;
                Ok(DispatchValue::Double(stepper.step_value))
            }
            "setValue:" => {
                let value = Self::number_arg(args, selector)?;
                let stepper = self
                    .steppers
                    .get_mut(&view)
                    .ok_or(UIKitError::UnknownStepper(view.0))?;
                let clamped =
                    value.clamp(stepper.minimum_value, stepper.maximum_value);
                if clamped != stepper.value {
                    stepper.value = clamped;
                    stepper.value_changed_count += 1;
                }
                Ok(DispatchValue::Void)
            }
            "numberOfComponents" => {
                let picker = self
                    .pickers
                    .get(&view)
                    .ok_or(UIKitError::UnknownPicker(view.0))?;
                Ok(DispatchValue::Int(picker.number_of_components() as u64))
            }
            "numberOfRowsInComponent:" => {
                let component = Self::int_arg(args, selector)? as usize;
                let picker = self
                    .pickers
                    .get(&view)
                    .ok_or(UIKitError::UnknownPicker(view.0))?;
                Ok(DispatchValue::Int(picker.number_of_rows(component) as u64))
            }
            "selectRow:inComponent:animated:" => {
                let row = Self::int_arg(args, selector)? as i32;
                let component = match args.get(1) {
                    Some(DispatchArg::Int(n)) => *n as usize,
                    Some(DispatchArg::Number(n)) => *n as usize,
                    _ => {
                        return Err(UIKitError::UnsupportedDispatch {
                            selector: selector.to_string(),
                        })
                    }
                };
                let picker = self
                    .pickers
                    .get_mut(&view)
                    .ok_or(UIKitError::UnknownPicker(view.0))?;
                picker.select_row(row, component)?;
                Ok(DispatchValue::Void)
            }
            "selectedRowInComponent:" => {
                let component = Self::int_arg(args, selector)? as usize;
                let picker = self
                    .pickers
                    .get(&view)
                    .ok_or(UIKitError::UnknownPicker(view.0))?;
                let row = picker.selected_row(component).ok_or_else(|| {
                    UIKitError::InvalidState(format!("no picker component {component}"))
                })?;
                Ok(DispatchValue::Int(row as u64))
            }
            "date" => {
                let picker = self
                    .date_pickers
                    .get(&view)
                    .ok_or(UIKitError::UnknownDatePicker(view.0))?;
                Ok(DispatchValue::Int(picker.date as u64))
            }
            "setDate:animated:" => {
                // The bridge passes the date as unix seconds.
                let date = Self::number_arg(args, selector)? as i64;
                let picker = self
                    .date_pickers
                    .get_mut(&view)
                    .ok_or(UIKitError::UnknownDatePicker(view.0))?;
                picker.set_date(date);
                Ok(DispatchValue::Void)
            }
            "datePickerMode" => {
                let picker = self
                    .date_pickers
                    .get(&view)
                    .ok_or(UIKitError::UnknownDatePicker(view.0))?;
                Ok(DispatchValue::Int(picker.mode as u64))
            }
            "beginRefreshing" => {
                let control = self
                    .refresh_controls
                    .get_mut(&RefreshControlId(object as u32))
                    .ok_or(UIKitError::UnknownRefreshControl(object as u32))?;
                control.begin_refreshing();
                Ok(DispatchValue::Void)
            }
            "endRefreshing" => {
                let control = self
                    .refresh_controls
                    .get_mut(&RefreshControlId(object as u32))
                    .ok_or(UIKitError::UnknownRefreshControl(object as u32))?;
                control.end_refreshing();
                Ok(DispatchValue::Void)
            }
            "isRefreshing" => {
                let control = self
                    .refresh_controls
                    .get(&RefreshControlId(object as u32))
                    .ok_or(UIKitError::UnknownRefreshControl(object as u32))?;
                Ok(DispatchValue::Int(control.refreshing as u64))
            }
            "isEnabled" => {
                self.drag_interactions
                    .get(&DragInteractionId(object as u32))
                    .ok_or(UIKitError::UnknownDragInteraction(object as u32))?;
                Ok(DispatchValue::Int(1))
            }
            "allowsMoveOperation" => {
                self.drop_interactions
                    .get(&DropInteractionId(object as u32))
                    .ok_or(UIKitError::UnknownDropInteraction(object as u32))?;
                Ok(DispatchValue::Int(1))
            }
            "setTitle:forState:" => {
                let title = Self::text_arg(args, selector)?;
                let _state = match args.get(1) {
                    Some(DispatchArg::Int(n)) => *n,
                    Some(DispatchArg::Number(n)) => *n as i64,
                    _ => 0,
                };
                let button = self
                    .buttons
                    .get_mut(&view)
                    .ok_or(UIKitError::UnknownView(view.0))?;
                button.title = title;
                Ok(DispatchValue::Void)
            }
            "titleForState:" => {
                let button = self
                    .buttons
                    .get(&view)
                    .ok_or(UIKitError::UnknownView(view.0))?;
                Ok(DispatchValue::Text(button.title.clone()))
            }
            "addTarget:action:forControlEvents:" => {
                let target = Self::object_arg(args, selector)?;
                let action = match args.get(1) {
                    Some(DispatchArg::Text(t)) => t.clone(),
                    _ => return Err(Self::arg_err(selector)),
                };
                let events = match args.get(2) {
                    Some(DispatchArg::Int(n)) => *n as u64,
                    Some(DispatchArg::Number(n)) => *n as u64,
                    _ => return Err(Self::arg_err(selector)),
                };
                let button = self
                    .buttons
                    .get_mut(&view)
                    .ok_or(UIKitError::UnknownView(view.0))?;
                button.targets.push(ButtonTarget {
                    target,
                    action,
                    events,
                });
                Ok(DispatchValue::Void)
            }
            "press" => Ok(DispatchValue::Int(self.press_button(view)? as u64)),
            "reloadData" => {
                if self.collections.contains_key(&view) {
                    let collection = self.collections.get_mut(&view).unwrap();
                    collection.reload_data();
                    return Ok(DispatchValue::Int(collection.reload_count as u64));
                }
                let table = self
                    .tables
                    .get_mut(&view)
                    .ok_or(UIKitError::UnknownView(view.0))?;
                table.reload_data();
                Ok(DispatchValue::Int(table.reload_count as u64))
            }
            "numberOfSections" => {
                if let Some(collection) = self.collections.get(&view) {
                    return Ok(DispatchValue::Int(collection.number_of_sections() as u64));
                }
                let table = self
                    .tables
                    .get(&view)
                    .ok_or(UIKitError::UnknownView(view.0))?;
                Ok(DispatchValue::Int(table.number_of_sections() as u64))
            }
            "numberOfRowsInSection:" => {
                let section = Self::int_arg(args, selector)? as usize;
                let table = self
                    .tables
                    .get(&view)
                    .ok_or(UIKitError::UnknownView(view.0))?;
                Ok(DispatchValue::Int(
                    table.number_of_rows(section).unwrap_or(0) as u64,
                ))
            }
            "numberOfItemsInSection:" => {
                let section = Self::int_arg(args, selector)? as usize;
                let collection = self
                    .collections
                    .get(&view)
                    .ok_or(UIKitError::UnknownView(view.0))?;
                Ok(DispatchValue::Int(
                    collection.number_of_items(section).unwrap_or(0) as u64,
                ))
            }
            "cellForItemAtIndexPath:" => {
                // Cells are not modeled: the collection returns nil.
                let _ = self
                    .collections
                    .get(&view)
                    .ok_or(UIKitError::UnknownView(view.0))?;
                Ok(DispatchValue::Object(0))
            }
            "cellForRowAtIndexPath:" => {
                // Cells are not modeled: the table returns nil.
                let _ = self
                    .tables
                    .get(&view)
                    .ok_or(UIKitError::UnknownView(view.0))?;
                Ok(DispatchValue::Object(0))
            }
            "setSelectedIndex:" => {
                let index = Self::int_arg(args, selector)? as usize;
                let tab = TabBarControllerId(object as u32);
                let selected = self.select_tab(tab, index)?;
                Ok(DispatchValue::Int(selected as u64))
            }
            "selectedIndex" => {
                let tab = self
                    .tab_controllers
                    .get(&TabBarControllerId(object as u32))
                    .ok_or(UIKitError::UnknownTabBarController(object as u32))?;
                Ok(DispatchValue::Int(tab.selected_index as u64))
            }
            "isCollapsed" => {
                let split = self
                    .split_controllers
                    .get(&SplitViewControllerId(object as u32))
                    .ok_or(UIKitError::UnknownSplitViewController(object as u32))?;
                Ok(DispatchValue::Int(split.collapsed as u64))
            }
            "displayMode" => {
                let split = self
                    .split_controllers
                    .get(&SplitViewControllerId(object as u32))
                    .ok_or(UIKitError::UnknownSplitViewController(object as u32))?;
                Ok(DispatchValue::Int(split.display_mode as u64))
            }
            "goToNextPage" => {
                let next = self.turn_page_next(PageViewControllerId(object as u32))?;
                Ok(DispatchValue::Int(next as u64))
            }
            "goToPreviousPage" => {
                let prev = self.turn_page_previous(PageViewControllerId(object as u32))?;
                Ok(DispatchValue::Int(prev as u64))
            }
            "isPresented" => {
                let popover = self
                    .popovers
                    .get(&PopoverId(object as u32))
                    .ok_or(UIKitError::UnknownPopover(object as u32))?;
                Ok(DispatchValue::Int(popover.presented as u64))
            }
            "arrowDirection" => {
                let popover = self
                    .popovers
                    .get(&PopoverId(object as u32))
                    .ok_or(UIKitError::UnknownPopover(object as u32))?;
                Ok(DispatchValue::Int(popover.arrow_direction))
            }
            "presentPreviewAnimated:" => {
                let shown = {
                    let doc = self
                        .document_interactions
                        .get_mut(&DocumentInteractionId(object as u32))
                        .ok_or(UIKitError::UnknownDocumentInteraction(object as u32))?;
                    doc.present_preview()
                };
                Ok(DispatchValue::Int(shown as u64))
            }
            "name" => {
                let doc = self
                    .document_interactions
                    .get(&DocumentInteractionId(object as u32))
                    .ok_or(UIKitError::UnknownDocumentInteraction(object as u32))?;
                Ok(DispatchValue::Text(doc.name.clone()))
            }
            "printJobName" => {
                let job = self
                    .print_interactions
                    .get(&PrintInteractionId(object as u32))
                    .ok_or(UIKitError::UnknownPrintInteraction(object as u32))?;
                Ok(DispatchValue::Text(job.job_name.clone()))
            }
            "becomeFirstResponder" => {
                let became = self.become_first_responder(view)?;
                Ok(DispatchValue::Int(became as u64))
            }
            "resignFirstResponder" => {
                let resigned = self.resign_first_responder(view)?;
                Ok(DispatchValue::Int(resigned as u64))
            }
            "viewDidLoad" => {
                let controller = self
                    .controllers
                    .get_mut(&ControllerId(object as u32))
                    .ok_or(UIKitError::UnknownController(object as u32))?;
                if !controller.loaded {
                    controller.loaded = true;
                    controller.lifecycle.push("viewDidLoad".to_string());
                }
                Ok(DispatchValue::Void)
            }
            "viewWillAppear:" => {
                let controller = self
                    .controllers
                    .get_mut(&ControllerId(object as u32))
                    .ok_or(UIKitError::UnknownController(object as u32))?;
                controller.view_will_appear();
                Ok(DispatchValue::Void)
            }
            "viewDidAppear:" => {
                let controller = self
                    .controllers
                    .get_mut(&ControllerId(object as u32))
                    .ok_or(UIKitError::UnknownController(object as u32))?;
                controller.view_did_appear();
                Ok(DispatchValue::Void)
            }
            "didReceiveMemoryWarning" => {
                let controller = self
                    .controllers
                    .get_mut(&ControllerId(object as u32))
                    .ok_or(UIKitError::UnknownController(object as u32))?;
                controller.memory_warnings += 1;
                controller
                    .lifecycle
                    .push("didReceiveMemoryWarning".to_string());
                Ok(DispatchValue::Void)
            }
            "view" => {
                let controller = self
                    .controllers
                    .get(&ControllerId(object as u32))
                    .ok_or(UIKitError::UnknownController(object as u32))?;
                Ok(DispatchValue::Object(
                    controller.view.map(|v| v.0 as u64).unwrap_or(0),
                ))
            }
            "setView:" => {
                let child = ViewId(Self::object_arg(args, selector)? as u32);
                if !self.views.contains_key(&child) {
                    return Err(UIKitError::UnknownView(child.0));
                }
                let controller = self
                    .controllers
                    .get_mut(&ControllerId(object as u32))
                    .ok_or(UIKitError::UnknownController(object as u32))?;
                controller.view = Some(child);
                Ok(DispatchValue::Void)
            }
            "makeKeyAndVisible" => {
                let window = WindowId(object as u32);
                let root = self
                    .windows
                    .get(&window)
                    .and_then(|w| w.root_view_controller)
                    .ok_or(UIKitError::UnknownController(0))?;
                let _ = self.make_key_and_visible(window, root)?;
                Ok(DispatchValue::Void)
            }
            "setRootViewController:" => {
                let controller = ControllerId(Self::object_arg(args, selector)? as u32);
                let window = WindowId(object as u32);
                if !self.windows.contains_key(&window) {
                    return Err(UIKitError::UnknownWindow(object as u32));
                }
                self.attach_root_view(window, controller)?;
                Ok(DispatchValue::Void)
            }
            "rootViewController" => {
                let window = self
                    .windows
                    .get(&WindowId(object as u32))
                    .ok_or(UIKitError::UnknownWindow(object as u32))?;
                Ok(DispatchValue::Object(
                    window.root_view_controller.map(|c| c.0 as u64).unwrap_or(0),
                ))
            }
            "pushViewController:animated:" => {
                let controller = ControllerId(Self::object_arg(args, selector)? as u32);
                let nav = NavigationControllerId(object as u32);
                self.push_view_controller(nav, controller)?;
                Ok(DispatchValue::Void)
            }
            "popViewControllerAnimated:" => {
                let _animated = Self::bool_arg(args, selector)?;
                let nav = NavigationControllerId(object as u32);
                let popped = self.pop_view_controller(nav)?;
                Ok(DispatchValue::Object(
                    popped.map(|c| c.0 as u64).unwrap_or(0),
                ))
            }
            "setContentOffset:" => {
                let offset = Self::point_arg(args, selector)?;
                self.set_content_offset(view, offset)?;
                Ok(DispatchValue::Void)
            }
            "contentOffset" => {
                let scroll = self
                    .scroll_views
                    .get(&view)
                    .ok_or(UIKitError::UnknownView(view.0))?;
                Ok(DispatchValue::Point(scroll.content_offset))
            }
            "state" => {
                let gesture = self
                    .gestures
                    .get(&GestureId(object as u32))
                    .ok_or(UIKitError::UnknownGesture(object as u32))?;
                let code = match gesture.state {
                    GestureState::Possible => 0,
                    GestureState::Began => 1,
                    GestureState::Changed => 2,
                    GestureState::Ended => 3,
                    GestureState::Cancelled => 4,
                    GestureState::Failed => 5,
                };
                Ok(DispatchValue::Int(code))
            }
            "addArrangedSubview:" => {
                let child = ViewId(Self::object_arg(args, selector)? as u32);
                self.add_arranged_subview(view, child)?;
                Ok(DispatchValue::Void)
            }
            "presentViewController:animated:completion:" => {
                let presented = Self::object_arg(args, selector)? as u32;
                if let Some(alert) = self.alerts.get_mut(&AlertId(presented)) {
                    alert.present()?;
                } else if !self.controllers.contains_key(&ControllerId(presented)) {
                    return Err(UIKitError::UnknownController(presented));
                }
                // A plain controller presents with no extra state.
                Ok(DispatchValue::Void)
            }
            _ => Err(UIKitError::UnsupportedDispatch {
                selector: selector.to_string(),
            }),
        }
    }

    /// Dispatch an instance method, flattened to a u64: integers
    /// pass through, void returns 1, objects return the handle,
    /// doubles truncate, rects and text return 0.
    pub fn dispatch(
        &mut self,
        class_name: &str,
        selector: &str,
        object: u64,
        args: &[DispatchArg],
    ) -> Result<u64, UIKitError> {
        match self.dispatch_value(class_name, selector, object, args)? {
            DispatchValue::Void => Ok(1),
            DispatchValue::Int(n) => Ok(n),
            DispatchValue::Double(d) => Ok(d as u64),
            DispatchValue::Object(h) => Ok(h),
            DispatchValue::Guest(addr) => Ok(addr),
            DispatchValue::Range(location, _) => Ok(location),
            DispatchValue::IndexPath(section, _) => Ok(section as u64),
            DispatchValue::Rect(_)
            | DispatchValue::Point(_)
            | DispatchValue::Text(_)
            | DispatchValue::Size(_)
            | DispatchValue::Insets(..)
            | DispatchValue::Transform(_)
            | DispatchValue::Data(_)
            | DispatchValue::Objects(_)
            | DispatchValue::Texts(_)
            | DispatchValue::Attributed(_)
            | DispatchValue::Attrs(_)
            | DispatchValue::Date(_) => Ok(0),
        }
    }

    // ------------------------------------------------ navigation

    pub fn create_navigation_controller(
        &mut self,
        root: ControllerId,
    ) -> Result<NavigationControllerId, UIKitError> {
        if !self.controllers.contains_key(&root) {
            return Err(UIKitError::UnknownController(root.0));
        }
        let id = NavigationControllerId(self.alloc_id());
        self.nav_controllers.insert(
            id,
            UINavigationController {
                id,
                stack: vec![root],
            },
        );
        Ok(id)
    }

    fn controller_mut(&mut self, id: ControllerId) -> Result<&mut UIViewController, UIKitError> {
        self.controllers
            .get_mut(&id)
            .ok_or(UIKitError::UnknownController(id.0))
    }

    /// Push a controller: the outgoing top disappears, the new top
    /// appears. The pushed controller must already have a view.
    pub fn push_view_controller(
        &mut self,
        nav: NavigationControllerId,
        controller: ControllerId,
    ) -> Result<(), UIKitError> {
        if self.objc.class_id("UINavigationController").is_none() {
            return Err(UIKitError::UnknownClass(
                "UINavigationController".to_string(),
            ));
        }
        let top = self
            .nav_controllers
            .get(&nav)
            .ok_or(UIKitError::UnknownNavigationController(nav.0))?
            .stack
            .last()
            .copied();
        if !self.controllers.contains_key(&controller) {
            return Err(UIKitError::UnknownController(controller.0));
        }
        if self.controllers[&controller].view.is_none() {
            return Err(UIKitError::UnknownController(controller.0));
        }
        if let Some(top) = top {
            self.controller_mut(top)?.view_will_disappear();
            self.controller_mut(top)?.view_did_disappear();
        }
        self.nav_controllers
            .get_mut(&nav)
            .unwrap()
            .stack
            .push(controller);
        self.controller_mut(controller)?.view_will_appear();
        self.controller_mut(controller)?.view_did_appear();
        Ok(())
    }

    /// Pop the top controller. The root stays: popping a stack of
    /// one returns `None`.
    pub fn pop_view_controller(
        &mut self,
        nav: NavigationControllerId,
    ) -> Result<Option<ControllerId>, UIKitError> {
        let (popped, new_top) = {
            let nav_ctrl = self
                .nav_controllers
                .get_mut(&nav)
                .ok_or(UIKitError::UnknownNavigationController(nav.0))?;
            if nav_ctrl.stack.len() <= 1 {
                return Ok(None);
            }
            let popped = nav_ctrl.stack.pop().unwrap();
            (popped, nav_ctrl.stack.last().copied())
        };
        self.controller_mut(popped)?.view_will_disappear();
        self.controller_mut(popped)?.view_did_disappear();
        if let Some(top) = new_top {
            self.controller_mut(top)?.view_will_appear();
            self.controller_mut(top)?.view_did_appear();
        }
        Ok(Some(popped))
    }

    /// Pop back to the root, returning the controllers removed.
    pub fn pop_to_root(
        &mut self,
        nav: NavigationControllerId,
    ) -> Result<Vec<ControllerId>, UIKitError> {
        let mut popped = Vec::new();
        while let Some(c) = self.pop_view_controller(nav)? {
            popped.push(c);
        }
        Ok(popped)
    }

    // ------------------------------------------------ scroll view

    pub fn create_scroll_view(
        &mut self,
        frame: CGRect,
        content_size: CGSize,
    ) -> Result<ViewId, UIKitError> {
        let id = self.create_view("UIScrollView", frame)?;
        self.scroll_views.insert(
            id,
            UIScrollView {
                view: id,
                content_size,
                content_offset: CGPoint::new(0.0, 0.0),
            },
        );
        Ok(id)
    }

    pub fn set_content_offset(
        &mut self,
        id: ViewId,
        offset: CGPoint,
    ) -> Result<(), UIKitError> {
        let viewport = self.view(id)?.frame;
        let scroll = self
            .scroll_views
            .get_mut(&id)
            .ok_or(UIKitError::UnknownView(id.0))?;
        scroll.set_content_offset(offset, CGSize::new(viewport.width(), viewport.height()));
        Ok(())
    }

    pub fn scroll_rect_to_visible(
        &mut self,
        id: ViewId,
        rect: CGRect,
    ) -> Result<(), UIKitError> {
        let viewport = self.view(id)?.frame;
        let scroll = self
            .scroll_views
            .get_mut(&id)
            .ok_or(UIKitError::UnknownView(id.0))?;
        scroll.scroll_rect_to_visible(
            rect,
            CGSize::new(viewport.width(), viewport.height()),
        );
        Ok(())
    }

    // ------------------------------------------------ gestures

    pub fn create_gesture(
        &mut self,
        view: ViewId,
        kind: GestureKind,
    ) -> Result<GestureId, UIKitError> {
        if !self.views.contains_key(&view) {
            return Err(UIKitError::UnknownView(view.0));
        }
        let id = GestureId(self.alloc_id());
        self.gestures.insert(
            id,
            UIGestureRecognizer {
                id,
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
            },
        );
        Ok(id)
    }

    pub fn gesture(&self, id: GestureId) -> Result<&UIGestureRecognizer, UIKitError> {
        self.gestures
            .get(&id)
            .ok_or(UIKitError::UnknownGesture(id.0))
    }

    // ------------------------------------------------ stack view

    pub fn create_stack_view(
        &mut self,
        frame: CGRect,
        axis: StackAxis,
        spacing: f32,
    ) -> Result<ViewId, UIKitError> {
        let id = self.create_view("UIStackView", frame)?;
        self.stacks.insert(
            id,
            UIStackView {
                view: id,
                axis,
                spacing,
                arranged_subviews: Vec::new(),
            },
        );
        Ok(id)
    }

    pub fn add_arranged_subview(
        &mut self,
        stack: ViewId,
        child: ViewId,
    ) -> Result<(), UIKitError> {
        if !self.views.contains_key(&child) {
            return Err(UIKitError::UnknownView(child.0));
        }
        let stack_view = self
            .stacks
            .get_mut(&stack)
            .ok_or(UIKitError::UnknownView(stack.0))?;
        if !stack_view.arranged_subviews.contains(&child) {
            stack_view.arranged_subviews.push(child);
        }
        self.add_subview(stack, child)
    }

    /// Lay the arranged subviews out with the Wave 2 stack
    /// layout (axis, distribution, alignment, spacing) and
    /// write the frames back.
    pub fn layout_stack(&mut self, stack: ViewId) -> Result<(), UIKitError> {
        if !self.stacks.contains_key(&stack) {
            return Err(UIKitError::UnknownView(stack.0));
        }
        let frame = self.view(stack)?.frame;
        for (child, child_frame) in self.stack_layout_frames(stack, frame) {
            self.set_frame(child, child_frame)?;
        }
        Ok(())
    }

    /// Set the spacing after one arranged subview, overriding
    /// the stack's uniform spacing for that pair. The SwiftUI
    /// layer uses this for its per-neighbor default gaps.
    pub fn set_custom_spacing(
        &mut self,
        stack: ViewId,
        after: ViewId,
        spacing: f32,
    ) -> Result<(), UIKitError> {
        if !self.stacks.contains_key(&stack) {
            return Err(UIKitError::UnknownView(stack.0));
        }
        if !self.views.contains_key(&after) {
            return Err(UIKitError::UnknownView(after.0));
        }
        self.wave2
            .stack_ext
            .entry(stack)
            .or_default()
            .custom_spacing
            .insert(after, spacing);
        Ok(())
    }

    /// The custom spacing set after `after`, if any. `None`
    /// means the pair uses the stack's uniform spacing.
    pub fn custom_spacing_after(&self, stack: ViewId, after: ViewId) -> Option<f32> {
        self.wave2
            .stack_ext
            .get(&stack)
            .and_then(|ext| ext.custom_spacing.get(&after).copied())
    }

    // ------------------------------------------------ alert

    pub fn create_alert(
        &mut self,
        title: &str,
        message: &str,
        style: AlertStyle,
    ) -> AlertId {
        let id = AlertId(self.alloc_id());
        self.alerts.insert(
            id,
            UIAlertController {
                id,
                title: title.to_string(),
                message: message.to_string(),
                style,
                actions: Vec::new(),
                presented: false,
                chosen: None,
            },
        );
        id
    }

    pub fn add_alert_action(
        &mut self,
        alert: AlertId,
        title: &str,
        style: AlertActionStyle,
    ) -> Result<(), UIKitError> {
        let alert = self
            .alerts
            .get_mut(&alert)
            .ok_or(UIKitError::UnknownAlert(alert.0))?;
        alert.actions.push(AlertAction {
            title: title.to_string(),
            style,
        });
        Ok(())
    }

    /// Draw a view and its subviews into a context, painter order.
    pub fn draw_view(&self, id: ViewId, ctx: &mut CGContext) -> Result<(), UIKitError> {
        let view = self.view(id)?;
        if !view.hidden && view.alpha > 0.0 {
            if let Some(color) = view.background_color {
                let old = ctx.fill_color();
                ctx.set_fill_color(color.with_alpha(color.a * view.alpha));
                ctx.fill_rect(view.frame);
                ctx.set_fill_color(old);
            }
            for child in view.subviews.clone() {
                self.draw_view(child, ctx)?;
            }
        }
        Ok(())
    }

    /// Draw a view and its subviews with everything visible:
    /// background (rounded by the layer corner radius), layer
    /// contents image, border, label text, button title, then
    /// children in order. Hidden or fully transparent views and
    /// their subtrees are skipped.
    pub fn draw_hierarchy(&self, id: ViewId, ctx: &mut CGContext) -> Result<(), UIKitError> {
        self.view(id)?;
        let frames = self.layout_frames(id);
        wave2::draw::draw_hierarchy_frames(self, id, ctx, &frames, &mut |_, _, _| false)
    }

    /// Render a view tree into a PNG file. Returns the pixel
    /// size. The view's point space scales to fill the output,
    /// matching `render_window_to_rgba`, so a window rendered
    /// at 2x fills the PNG instead of sitting 1:1 in the
    /// top-left.
    pub fn render_view_to_png(
        &self,
        id: ViewId,
        width: usize,
        height: usize,
        path: &std::path::Path,
    ) -> Result<(usize, usize), UIKitError> {
        let frame = self.view(id)?.frame;
        let mut ctx = CGContext::new(width, height)
            .map_err(|e| UIKitError::RenderError(e.to_string()))?;
        ctx.clear(CGColor::white());
        if frame.width() > 0.0 && frame.height() > 0.0 {
            ctx.scale_ctm(
                width as f32 / frame.width(),
                height as f32 / frame.height(),
            );
            ctx.translate_ctm(-frame.x(), -frame.y());
        }
        self.draw_hierarchy(id, &mut ctx)?;
        self.draw_input_accessory(&mut ctx, frame.height());
        std::fs::write(path, ctx.to_png_bytes())
            .map_err(|e| UIKitError::RenderError(e.to_string()))?;
        Ok((width, height))
    }

    /// The root view of a window's root view controller.
    pub fn root_view(&self, window: WindowId) -> Result<ViewId, UIKitError> {
        let root = self
            .windows
            .get(&window)
            .ok_or(UIKitError::UnknownWindow(window.0))?
            .root_view_controller
            .ok_or(UIKitError::UnknownController(0))?;
        self.controllers
            .get(&root)
            .and_then(|c| c.view)
            .ok_or(UIKitError::UnknownController(root.0))
    }

    /// Render a window's root view controller view into a PNG file.
    pub fn render_window_to_png(
        &self,
        window: WindowId,
        width: usize,
        height: usize,
        path: &std::path::Path,
    ) -> Result<(usize, usize), UIKitError> {
        let view = self.root_view(window)?;
        self.render_view_to_png(view, width, height, path)
    }

    /// Draw the first responder's input accessory view as a
    /// bar directly above the keyboard (300 pt tall), when
    /// one is set. The accessory view is not part of the
    /// window hierarchy; it renders at window width.
    fn draw_input_accessory(&self, ctx: &mut CGContext, window_height: f32) {
        let Some(first) = self.first_responder else {
            return;
        };
        let Some(accessory) = self.wave2.input_accessory_views.get(&first).copied() else {
            return;
        };
        let Ok(acc_view) = self.view(accessory) else {
            return;
        };
        if acc_view.hidden {
            return;
        }
        let acc_frame = acc_view.frame;
        let height = if acc_frame.height() > 0.0 { acc_frame.height() } else { 44.0 };
        let y = window_height - 300.0 - height;
        ctx.translate_ctm(-acc_frame.x(), y - acc_frame.y());
        let _ = self.draw_hierarchy(accessory, ctx);
        ctx.translate_ctm(acc_frame.x(), acc_frame.y() - y);
    }

    /// Render a window's root view controller view into raw RGBA
    /// bytes, row-major, top to bottom. The Android bridge hands
    /// these bytes to the surface callback; no PNG is written.
    pub fn render_window_to_rgba(
        &self,
        window: WindowId,
        width: usize,
        height: usize,
    ) -> Result<RenderedFrame, UIKitError> {
        let view = self.root_view(window)?;
        let frame = self.view(view)?.frame;
        let mut ctx = CGContext::new(width, height)
            .map_err(|e| UIKitError::RenderError(e.to_string()))?;
        ctx.clear(CGColor::white());
        if frame.width() > 0.0 && frame.height() > 0.0 {
            // Scale the window's point space to fill the output,
            // so a 200x200 window rendered at 600x600 fills the
            // frame instead of sitting 1:1 in the top-left.
            ctx.scale_ctm(
                width as f32 / frame.width(),
                height as f32 / frame.height(),
            );
            ctx.translate_ctm(-frame.x(), -frame.y());
        }
        self.draw_hierarchy(view, &mut ctx)?;
        self.draw_input_accessory(&mut ctx, frame.height());
        Ok(RenderedFrame {
            width,
            height,
            stride: width * 4,
            rgba: ctx.rgba_pixels().to_vec(),
        })
    }

    /// Hit-test a point in window coordinates against the view
    /// tree rooted at `root`. The frontmost view wins: subviews
    /// are checked last-added first. Hidden views, views with
    /// alpha below 0.01, and views with user interaction off are
    /// skipped, as in UIKit.
    pub fn hit_test(&self, root: ViewId, point: CGPoint) -> Option<ViewId> {
        let frames = self.layout_frames(root);
        let root_abs = self.frame_in_window(root, &frames);
        self.hit_test_frames(root, root_abs, &frames, point)
    }

    fn hit_test_frames(
        &self,
        id: ViewId,
        abs: CGRect,
        frames: &std::collections::HashMap<ViewId, CGRect>,
        point: CGPoint,
    ) -> Option<ViewId> {
        let view = self.views.get(&id)?;
        if view.hidden || view.alpha < 0.01 || !view.user_interaction_enabled {
            return None;
        }
        if !abs.contains(point) {
            return None;
        }
        for child in view.subviews.iter().rev() {
            let rel = frames
                .get(child)
                .copied()
                .unwrap_or_else(|| self.views.get(child).map(|v| v.frame).unwrap_or(CGRect::new(0.0, 0.0, 0.0, 0.0)));
            let mut ox = abs.x();
            let mut oy = abs.y();
            if let Some(scroll) = self.scroll_views.get(&id) {
                ox -= scroll.content_offset.x;
                oy -= scroll.content_offset.y;
            }
            let child_abs = CGRect::new(ox + rel.x(), oy + rel.y(), rel.width(), rel.height());
            if let Some(hit) = self.hit_test_frames(*child, child_abs, frames, point) {
                return Some(hit);
            }
        }
        Some(id)
    }

    /// Press a button view and return its tap count. A disabled
    /// button does not count the press. A counted press records
    /// one fired action per registered target, for the caller
    /// to deliver to the target's action method.
    pub fn press_button(&mut self, id: ViewId) -> Result<u32, UIKitError> {
        if !self.buttons.contains_key(&id) {
            return Err(UIKitError::UnknownView(id.0));
        }
        let enabled = self.buttons.get(&id).map(|b| b.enabled).unwrap_or(false)
            && self
                .wave2
                .control_ext
                .get(&id)
                .map(|c| c.enabled)
                .unwrap_or(true);
        if enabled {
            if let Some(button) = self.buttons.get_mut(&id) {
                button.tap_count += 1;
            }
            // TouchUpInside delivery through the Wave 2
            // control machinery; lib-model targets (added
            // before Wave 2 state existed) fire too.
            self.fire_control_events(id, 1 << 6);
            let lib_targets = self
                .buttons
                .get(&id)
                .map(|b| b.targets.clone())
                .unwrap_or_default();
            let wave2_targets = self
                .wave2
                .control_ext
                .get(&id)
                .map(|c| c.targets.len())
                .unwrap_or(0);
            if wave2_targets == 0 {
                for t in lib_targets {
                    if t.events & (1 << 6) != 0 {
                        self.fired_actions.push(FiredAction {
                            button: id,
                            target: t.target,
                            action: t.action,
                            events: 1 << 6,
                        });
                    }
                }
            }
        }
        Ok(self.buttons.get(&id).map(|b| b.tap_count).unwrap_or(0))
    }

    /// Animate a view's layer opacity from `from` to `to`.
    pub fn animate_opacity(
        &mut self,
        id: ViewId,
        from: f64,
        to: f64,
        duration: f64,
        progress: f64,
    ) -> Result<f32, UIKitError> {
        let anim = CABasicAnimation::new("opacity", from, to, duration)
            .map_err(|_| UIKitError::UnsupportedDispatch {
                selector: "opacity".to_string(),
            })?;
        let view = self.view_mut(id)?;
        view.layer.apply_animation(&anim, progress);
        Ok(view.layer.opacity)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::GenericImageView;

    fn frame() -> CGRect {
        CGRect::new(0.0, 0.0, 200.0, 200.0)
    }

    #[test]
    fn hierarchy_and_frames() {
        let mut rt = UIKitRuntime::new();
        let root = rt.create_view("UIView", frame()).unwrap();
        let child = rt.create_view("UIView", CGRect::new(10.0, 10.0, 50.0, 50.0)).unwrap();
        rt.add_subview(root, child).unwrap();
        assert_eq!(rt.view(child).unwrap().superview, Some(root));
        assert_eq!(rt.view(root).unwrap().subviews, vec![child]);
        assert_eq!(rt.view(child).unwrap().bounds().width(), 50.0);
        assert_eq!(rt.view(child).unwrap().center().x, 35.0);
        rt.set_frame(child, CGRect::new(20.0, 20.0, 60.0, 60.0)).unwrap();
        assert_eq!(rt.view(child).unwrap().frame.width(), 60.0);
        assert_eq!(rt.view(child).unwrap().layer.frame.width(), 60.0);
        rt.remove_from_superview(child).unwrap();
        assert_eq!(rt.view(root).unwrap().subviews.len(), 0);
        assert_eq!(rt.view(child).unwrap().superview, None);
    }

    #[test]
    fn lifecycle_runs_in_order() {
        let mut rt = UIKitRuntime::new();
        let root = rt.create_view("UIView", frame()).unwrap();
        let vc = rt.create_controller("MainViewController");
        rt.controllers.get_mut(&vc).unwrap().load_view(root);
        let window = rt.create_window();
        let lifecycle = rt.make_key_and_visible(window, vc).unwrap();
        assert_eq!(
            lifecycle,
            vec!["viewDidLoad", "viewWillAppear", "viewDidAppear"]
        );
        assert!(rt.windows[&window].visible);
        assert_eq!(rt.windows[&window].root_view_controller, Some(vc));
    }

    #[test]
    fn label_text_and_button_press() {
        let mut rt = UIKitRuntime::new();
        let label = rt.create_label(CGRect::new(0.0, 0.0, 100.0, 30.0), "Hello", 17.0).unwrap();
        assert_eq!(rt.labels[&label].text, "Hello");
        let measured = rt.labels[&label].font.measure_text("Hello");
        assert!((rt.labels[&label].text_width() - measured).abs() < 0.01);
        assert!(measured > 30.0 && measured < 60.0);
        let button = rt.create_button(CGRect::new(0.0, 40.0, 80.0, 30.0), "Tap").unwrap();
        rt.buttons.get_mut(&button).unwrap().press();
        rt.buttons.get_mut(&button).unwrap().press();
        assert_eq!(rt.buttons[&button].tap_count, 2);
        rt.buttons.get_mut(&button).unwrap().enabled = false;
        rt.buttons.get_mut(&button).unwrap().press();
        assert_eq!(rt.buttons[&button].tap_count, 2);
    }

    #[test]
    fn table_sections_rows_and_selection() {
        let mut rt = UIKitRuntime::new();
        let table = rt
            .create_table(
                CGRect::new(0.0, 0.0, 200.0, 200.0),
                vec![
                    vec!["a".to_string(), "b".to_string()],
                    vec!["c".to_string()],
                ],
            )
            .unwrap();
        let t = &rt.tables[&table];
        assert_eq!(t.number_of_sections(), 2);
        assert_eq!(t.number_of_rows(0), Some(2));
        assert_eq!(t.cell_for_row(0, 1), Some("b"));
        assert_eq!(t.cell_for_row(1, 0), Some("c"));
        assert_eq!(t.cell_for_row(2, 0), None);
        assert!(rt.tables.get_mut(&table).unwrap().select_row(0, 1));
        assert_eq!(rt.tables[&table].selected, Some((0, 1)));
        assert!(!rt.tables.get_mut(&table).unwrap().select_row(0, 9));
    }

    #[test]
    fn collection_flow_layout_wraps_rows() {
        let mut rt = UIKitRuntime::new();
        let collection = rt
            .create_collection_view(
                CGRect::new(0.0, 0.0, 390.0, 200.0),
                vec![(0..5).map(|i| format!("item {i}")).collect()],
                CGSize::new(100.0, 44.0),
                8.0,
            )
            .unwrap();
        let c = &rt.collections[&collection];
        assert_eq!(c.number_of_sections(), 1);
        assert_eq!(c.number_of_items(0), Some(5));
        assert_eq!(c.cell_for_item(0, 4), Some("item 4"));
        assert_eq!(c.cell_for_item(0, 5), None);
        // 390 wide, 100 wide items with 8 spacing: 3 per row.
        let positions = c.layout_positions(0, 390.0);
        assert_eq!(positions.len(), 5);
        assert_eq!(positions[0], CGRect::new(0.0, 0.0, 100.0, 44.0));
        assert_eq!(positions[2], CGRect::new(216.0, 0.0, 100.0, 44.0));
        assert_eq!(positions[3], CGRect::new(0.0, 52.0, 100.0, 44.0));
        assert_eq!(positions[4], CGRect::new(108.0, 52.0, 100.0, 44.0));
        assert!(rt.collections.get_mut(&collection).unwrap().select_item(0, 2));
        assert_eq!(rt.collections[&collection].selected, Some((0, 2)));
        assert!(!rt.collections.get_mut(&collection).unwrap().select_item(0, 9));
    }

    #[test]
    fn collection_reuse_pool_hands_back_recycled_cells() {
        let mut rt = UIKitRuntime::new();
        let collection = rt
            .create_collection_view(
                CGRect::new(0.0, 0.0, 390.0, 200.0),
                vec![vec!["a".to_string()]],
                CGSize::new(100.0, 44.0),
                8.0,
            )
            .unwrap();
        let first = rt.collections.get_mut(&collection).unwrap().dequeue_reusable_cell("cell");
        let second = rt.collections.get_mut(&collection).unwrap().dequeue_reusable_cell("cell");
        assert_ne!(first, second);
        rt.collections
            .get_mut(&collection)
            .unwrap()
            .recycle_cell("cell", first);
        let reused = rt.collections.get_mut(&collection).unwrap().dequeue_reusable_cell("cell");
        assert_eq!(reused, first);
    }

    #[test]
    fn collection_dispatch_counts_items_and_reloads() {
        let mut rt = UIKitRuntime::new();
        let collection = rt
            .create_collection_view(
                CGRect::new(0.0, 0.0, 390.0, 200.0),
                vec![vec!["a".to_string(), "b".to_string()]],
                CGSize::new(100.0, 44.0),
                8.0,
            )
            .unwrap();
        assert_eq!(
            rt.dispatch_value("UICollectionView", "numberOfSections", collection.0 as u64, &[])
                .unwrap(),
            DispatchValue::Int(1)
        );
        assert_eq!(
            rt.dispatch_value(
                "UICollectionView",
                "numberOfItemsInSection:",
                collection.0 as u64,
                &[DispatchArg::Int(0)],
            )
            .unwrap(),
            DispatchValue::Int(2)
        );
        assert_eq!(
            rt.dispatch_value("UICollectionView", "reloadData", collection.0 as u64, &[])
                .unwrap(),
            DispatchValue::Void
        );
        assert_eq!(rt.collections[&collection].reload_count, 1);
    }

    #[test]
    fn feedback_generators_enqueue_haptic_intents() {
        use crate::haptics::{HapticIntent, ImpactStyle, NotificationKind};
        let mut rt = UIKitRuntime::new();
        let impact = match rt.dispatch_class("UIImpactFeedbackGenerator", "alloc", &[]).unwrap() {
            DispatchValue::Object(id) => id,
            other => panic!("alloc returned {other:?}"),
        };
        rt.dispatch_value(
            "UIImpactFeedbackGenerator",
            "initWithStyle:",
            impact,
            &[DispatchArg::Int(2)],
        )
        .unwrap();
        rt.dispatch_value("UIImpactFeedbackGenerator", "prepare", impact, &[]).unwrap();
        assert!(rt.wave2.haptic_prepared.contains(&impact));
        assert!(rt.wave2.haptic_queue.is_empty(), "prepare plays nothing");
        rt.dispatch_value("UIImpactFeedbackGenerator", "impactOccurred", impact, &[]).unwrap();
        rt.dispatch_value(
            "UIImpactFeedbackGenerator",
            "impactOccurredWithIntensity:",
            impact,
            &[DispatchArg::Number(0.5)],
        )
        .unwrap();
        // The second impact coalesces into the pending slot.
        assert_eq!(rt.wave2.haptic_queue.len(), 1);
        assert_eq!(
            rt.wave2.haptic_queue[0],
            HapticIntent::Impact { style: ImpactStyle::Heavy, intensity: 0.5 }
        );

        let selection = match rt.dispatch_class("UISelectionFeedbackGenerator", "alloc", &[]).unwrap() {
            DispatchValue::Object(id) => id,
            other => panic!("alloc returned {other:?}"),
        };
        rt.dispatch_value("UISelectionFeedbackGenerator", "selectionChanged", selection, &[])
            .unwrap();
        assert_eq!(rt.wave2.haptic_queue.len(), 1, "selection coalesces with pending impact");
        assert_eq!(rt.wave2.haptic_queue[0], HapticIntent::Selection);

        let notification =
            match rt.dispatch_class("UINotificationFeedbackGenerator", "alloc", &[]).unwrap() {
                DispatchValue::Object(id) => id,
                other => panic!("alloc returned {other:?}"),
            };
        rt.dispatch_value(
            "UINotificationFeedbackGenerator",
            "notificationOccurred:",
            notification,
            &[DispatchArg::Int(2)],
        )
        .unwrap();
        assert_eq!(rt.wave2.haptic_queue.len(), 2, "notifications queue behind taps");
        assert_eq!(
            rt.wave2.haptic_queue[1],
            HapticIntent::Notification { kind: NotificationKind::Error }
        );
    }

    #[test]
    fn tab_bar_selects_and_runs_lifecycle() {
        let mut rt = UIKitRuntime::new();
        let first = rt.create_controller("UIViewController");
        let second = rt.create_controller("UIViewController");
        let first_view = rt.create_view("UIView", frame()).unwrap();
        let second_view = rt.create_view("UIView", frame()).unwrap();
        rt.controllers.get_mut(&first).unwrap().load_view(first_view);
        rt.controllers.get_mut(&second).unwrap().load_view(second_view);
        let tab = rt.create_tab_bar_controller(vec![first, second]).unwrap();
        assert_eq!(rt.tab_controllers[&tab].selected_controller(), Some(first));
        assert!(rt.select_tab(tab, 1).unwrap());
        assert_eq!(rt.tab_controllers[&tab].selected_index, 1);
        assert_eq!(rt.tab_controllers[&tab].selected_controller(), Some(second));
        assert!(rt.controllers[&first]
            .lifecycle
            .ends_with(&["viewWillDisappear".to_string(), "viewDidDisappear".to_string()]));
        assert!(rt.controllers[&second]
            .lifecycle
            .ends_with(&["viewWillAppear".to_string(), "viewDidAppear".to_string()]));
        assert!(!rt.select_tab(tab, 5).unwrap());
        assert_eq!(rt.tab_controllers[&tab].selected_index, 1);
        assert_eq!(
            rt.dispatch_value(
                "UITabBarController",
                "selectedIndex",
                tab.0 as u64,
                &[]
            )
            .unwrap(),
            DispatchValue::Int(1)
        );
    }

    #[test]
    fn split_view_collapses_under_600_points() {
        let mut rt = UIKitRuntime::new();
        let master = rt.create_controller("MasterViewController");
        let detail = rt.create_controller("DetailViewController");
        let split = rt
            .create_split_view_controller(Some(master), Some(detail))
            .unwrap();
        assert_eq!(
            rt.split_controllers[&split].visible_controllers(),
            vec![master, detail]
        );
        assert!(!rt.set_split_width(split, 1024.0).unwrap());
        assert_eq!(
            rt.dispatch_value(
                "UISplitViewController",
                "isCollapsed",
                split.0 as u64,
                &[]
            )
            .unwrap(),
            DispatchValue::Int(0)
        );
        assert!(rt.set_split_width(split, 390.0).unwrap());
        assert_eq!(
            rt.split_controllers[&split].visible_controllers(),
            vec![detail]
        );
        assert_eq!(
            rt.dispatch_value(
                "UISplitViewController",
                "isCollapsed",
                split.0 as u64,
                &[]
            )
            .unwrap(),
            DispatchValue::Int(1)
        );
        let replacement = rt.create_controller("OtherDetailViewController");
        rt.show_split_detail(split, replacement).unwrap();
        assert_eq!(
            rt.split_controllers[&split].visible_controllers(),
            vec![replacement]
        );
    }

    #[test]
    fn page_view_turns_pages_and_runs_lifecycle() {
        let mut rt = UIKitRuntime::new();
        let pages: Vec<ControllerId> = (0..3)
            .map(|i| rt.create_controller(&format!("Page{i}ViewController")))
            .collect();
        for (i, page) in pages.iter().enumerate() {
            let view = rt.create_view("UIView", frame()).unwrap();
            rt.controllers.get_mut(page).unwrap().load_view(view);
            let _ = i;
        }
        let pager = rt
            .create_page_view_controller(
                pages.clone(),
                PageTransitionStyle::Scroll,
                PageNavigationOrientation::Horizontal,
            )
            .unwrap();
        assert_eq!(
            rt.page_controllers[&pager].current_controller(),
            Some(pages[0])
        );
        assert!(rt.turn_page(pager, 1).unwrap());
        assert_eq!(rt.page_controllers[&pager].current, 1);
        assert!(rt.controllers[&pages[0]]
            .lifecycle
            .ends_with(&["viewWillDisappear".to_string(), "viewDidDisappear".to_string()]));
        assert!(rt.controllers[&pages[1]]
            .lifecycle
            .ends_with(&["viewWillAppear".to_string(), "viewDidAppear".to_string()]));
        assert!(rt.turn_page_next(pager).unwrap());
        assert_eq!(rt.page_controllers[&pager].current, 2);
        assert!(!rt.turn_page_next(pager).unwrap());
        assert_eq!(rt.page_controllers[&pager].current, 2);
        assert!(rt.turn_page_previous(pager).unwrap());
        assert_eq!(
            rt.dispatch_value(
                "UIPageViewController",
                "currentPage",
                pager.0 as u64,
                &[]
            )
            .unwrap(),
            DispatchValue::Int(1)
        );
        assert!(!rt.turn_page(pager, 9).unwrap());
        assert_eq!(rt.page_controllers[&pager].current, 1);
    }

    #[test]
    fn popover_presents_anchored_and_dismisses() {
        let mut rt = UIKitRuntime::new();
        let controller = rt.create_controller("PopoverContentViewController");
        let source = rt.create_view("UIView", frame()).unwrap();
        let popover = rt.create_popover().unwrap();
        rt.present_popover(
            popover,
            controller,
            source,
            CGRect::new(10.0, 20.0, 44.0, 44.0),
        )
        .unwrap();
        let presented = &rt.popovers[&popover];
        assert!(presented.presented);
        assert_eq!(presented.presented_controller, Some(controller));
        assert_eq!(presented.source_view, Some(source));
        assert_eq!(presented.source_rect, CGRect::new(10.0, 20.0, 44.0, 44.0));
        assert_eq!(presented.arrow_direction, popover_arrow::DOWN);
        assert_eq!(
            rt.dispatch_value(
                "UIPopoverPresentationController",
                "isPresented",
                popover.0 as u64,
                &[]
            )
            .unwrap(),
            DispatchValue::Int(1)
        );
        rt.dismiss_popover(popover).unwrap();
        assert!(!rt.popovers[&popover].presented);
        assert_eq!(
            rt.dispatch_value(
                "UIPopoverPresentationController",
                "arrowDirection",
                popover.0 as u64,
                &[]
            )
            .unwrap(),
            DispatchValue::Int(0)
        );
    }

    #[test]
    fn document_interaction_previews_and_lists_apps() {
        let mut rt = UIKitRuntime::new();
        let pdf = rt
            .create_document_interaction("file:///tmp/report.pdf")
            .unwrap();
        assert_eq!(rt.document_interactions[&pdf].name, "report.pdf");
        let apps = rt
            .document_interactions
            .get_mut(&pdf)
            .unwrap()
            .present_open_in_menu();
        assert_eq!(apps, vec!["Files", "Mail", "Books"]);
        assert!(rt
            .document_interactions
            .get_mut(&pdf)
            .unwrap()
            .present_preview());
        assert_eq!(
            rt.dispatch_value(
                "UIDocumentInteractionController",
                "name",
                pdf.0 as u64,
                &[]
            )
            .unwrap(),
            DispatchValue::Text("report.pdf".to_string())
        );
        let txt = rt
            .create_document_interaction("file:///tmp/notes.txt")
            .unwrap();
        assert_eq!(
            rt.document_interactions
                .get_mut(&txt)
                .unwrap()
                .present_open_in_menu(),
            vec!["Files", "Mail"]
        );
        let empty = rt.create_document_interaction("").unwrap();
        assert!(!rt
            .document_interactions
            .get_mut(&empty)
            .unwrap()
            .present_preview());
    }

    #[test]
    fn print_interaction_prints_one_page_per_item() {
        let mut rt = UIKitRuntime::new();
        let job = rt.create_print_interaction("Invoice 42").unwrap();
        rt.print_interactions
            .get_mut(&job)
            .unwrap()
            .add_item("page one");
        rt.print_interactions
            .get_mut(&job)
            .unwrap()
            .add_item("page two");
        let printed = rt.print_interactions[&job].present();
        assert_eq!(printed.job_name, "Invoice 42");
        assert_eq!(printed.pages_printed, 2);
        assert_eq!(printed.status, PrintJobStatus::Completed);
        let cancelled = rt.print_interactions[&job].cancel();
        assert_eq!(cancelled.pages_printed, 0);
        assert_eq!(cancelled.status, PrintJobStatus::Cancelled);
        assert_eq!(
            rt.dispatch_value(
                "UIPrintInteractionController",
                "printJobName",
                job.0 as u64,
                &[]
            )
            .unwrap(),
            DispatchValue::Text("Invoice 42".to_string())
        );
    }

    #[test]
    fn text_field_editing_fires_delegate_events() {
        let mut rt = UIKitRuntime::new();
        let field = rt
            .create_text_field(CGRect::new(0.0, 0.0, 200.0, 44.0), "Search")
            .unwrap();
        assert_eq!(rt.text_fields[&field].placeholder, "Search");
        rt.become_first_responder(field).unwrap();
        assert!(rt.text_fields[&field].is_first_responder);
        assert_eq!(rt.first_responder, Some(field));
        rt.text_fields.get_mut(&field).unwrap().set_text("hello");
        assert_eq!(rt.text_fields[&field].text, "hello");
        rt.text_fields.get_mut(&field).unwrap().press_return();
        rt.resign_first_responder(field).unwrap();
        assert!(!rt.text_fields[&field].is_first_responder);
        assert_eq!(
            rt.text_fields[&field].delegate_events,
            vec![
                "didBeginEditing",
                "didChange:hello",
                "shouldReturn",
                "didEndEditing"
            ]
        );
    }

    #[test]
    fn text_field_dispatch_sets_text_and_responder() {
        let mut rt = UIKitRuntime::new();
        let field = rt
            .create_text_field(CGRect::new(0.0, 0.0, 200.0, 44.0), "Name")
            .unwrap();
        assert_eq!(
            rt.dispatch_value(
                "UITextField",
                "becomeFirstResponder",
                field.0 as u64,
                &[]
            )
            .unwrap(),
            DispatchValue::Int(1)
        );
        rt.dispatch_value(
            "UITextField",
            "setText:",
            field.0 as u64,
            &[DispatchArg::Text("typed".to_string())],
        )
        .unwrap();
        assert_eq!(
            rt.dispatch_value("UITextField", "text", field.0 as u64, &[])
                .unwrap(),
            DispatchValue::Text("typed".to_string())
        );
        assert_eq!(
            rt.dispatch_value(
                "UITextField",
                "resignFirstResponder",
                field.0 as u64,
                &[]
            )
            .unwrap(),
            DispatchValue::Int(1)
        );
    }

    #[test]
    fn keyboard_notifications_carry_the_frame_to_observers() {
        let mut rt = UIKitRuntime::new();
        rt.notifications.add_observer("UIKeyboardWillShowNotification", 7);
        rt.notifications.add_observer("UIKeyboardWillHideNotification", 7);
        rt.notifications.add_observer("UIKeyboardWillShowNotification", 9);
        let shown = rt.show_keyboard(CGRect::new(0.0, 544.0, 390.0, 300.0));
        assert_eq!(shown, vec![7, 9]);
        let posted = rt.notifications.posted("UIKeyboardWillShowNotification");
        assert_eq!(posted.len(), 1);
        assert_eq!(posted[0].frame, Some(CGRect::new(0.0, 544.0, 390.0, 300.0)));
        assert_eq!(
            posted[0].user_info.get("frame").map(|s| s.as_str()),
            Some("0,544,390,300")
        );
        let hidden = rt.hide_keyboard();
        assert_eq!(hidden, vec![7]);
        assert_eq!(rt.notifications.posted("UIKeyboardWillHideNotification").len(), 1);
    }

    #[test]
    fn responder_chain_records_touches() {
        let mut rt = UIKitRuntime::new();
        let view = rt.create_view("UIView", frame()).unwrap();
        rt.touches_began(view).unwrap();
        assert_eq!(rt.first_responder, Some(view));
        assert_eq!(rt.touch_log, vec![format!("touchesBegan:view {}", view.0)]);
        assert!(rt.touches_began(ViewId(999)).is_err());
    }

    #[test]
    fn touch_lifecycle_logs_in_order() {
        let mut rt = UIKitRuntime::new();
        let view = rt.create_view("UIView", frame()).unwrap();
        rt.touches_began(view).unwrap();
        rt.touches_moved(view).unwrap();
        rt.touches_moved(view).unwrap();
        rt.touches_ended(view).unwrap();
        assert_eq!(
            rt.touch_log,
            vec![
                format!("touchesBegan:view {}", view.0),
                format!("touchesMoved:view {}", view.0),
                format!("touchesMoved:view {}", view.0),
                format!("touchesEnded:view {}", view.0),
            ]
        );
        assert!(rt.touches_moved(ViewId(999)).is_err());
        assert!(rt.touches_ended(ViewId(999)).is_err());
    }

    #[test]
    fn hit_test_picks_frontmost_view() {
        let mut rt = UIKitRuntime::new();
        let root = rt.create_view("UIView", frame()).unwrap();
        let back = rt
            .create_view("UIView", CGRect::new(10.0, 10.0, 100.0, 100.0))
            .unwrap();
        let front = rt
            .create_view("UIView", CGRect::new(50.0, 50.0, 100.0, 100.0))
            .unwrap();
        rt.add_subview(root, back).unwrap();
        rt.add_subview(root, front).unwrap();
        // The overlap belongs to the front view, added last.
        assert_eq!(
            rt.hit_test(root, CGPoint::new(60.0, 60.0)),
            Some(front)
        );
        // Only the back view covers this point.
        assert_eq!(rt.hit_test(root, CGPoint::new(20.0, 20.0)), Some(back));
        // No view covers this point.
        assert_eq!(rt.hit_test(root, CGPoint::new(190.0, 190.0)), Some(root));
        assert_eq!(rt.hit_test(root, CGPoint::new(250.0, 250.0)), None);
    }

    #[test]
    fn hit_test_skips_hidden_and_disabled_views() {
        let mut rt = UIKitRuntime::new();
        let root = rt.create_view("UIView", frame()).unwrap();
        let top = rt
            .create_view("UIView", CGRect::new(0.0, 0.0, 200.0, 200.0))
            .unwrap();
        rt.add_subview(root, top).unwrap();
        rt.view_mut(top).unwrap().hidden = true;
        assert_eq!(rt.hit_test(root, CGPoint::new(100.0, 100.0)), Some(root));
        rt.view_mut(top).unwrap().hidden = false;
        rt.view_mut(top).unwrap().user_interaction_enabled = false;
        assert_eq!(rt.hit_test(root, CGPoint::new(100.0, 100.0)), Some(root));
        rt.view_mut(top).unwrap().user_interaction_enabled = true;
        rt.view_mut(top).unwrap().alpha = 0.0;
        assert_eq!(rt.hit_test(root, CGPoint::new(100.0, 100.0)), Some(root));
    }

    #[test]
    fn press_button_counts_taps() {
        let mut rt = UIKitRuntime::new();
        let button = rt
            .create_button(CGRect::new(10.0, 50.0, 80.0, 30.0), "Tap")
            .unwrap();
        assert_eq!(rt.press_button(button).unwrap(), 1);
        assert_eq!(rt.press_button(button).unwrap(), 2);
        let view = rt.create_view("UIView", frame()).unwrap();
        assert!(rt.press_button(view).is_err());
        rt.buttons.get_mut(&button).unwrap().enabled = false;
        assert_eq!(rt.press_button(button).unwrap(), 2);
    }

    #[test]
    fn press_button_records_fired_actions() {
        let mut rt = UIKitRuntime::new();
        let button = rt
            .create_button(CGRect::new(10.0, 50.0, 80.0, 30.0), "Tap")
            .unwrap();
        rt.dispatch_value(
            "UIButton",
            "addTarget:action:forControlEvents:",
            button.0 as u64,
            &[
                DispatchArg::Object(4242),
                DispatchArg::Text("buttonPressed:".to_string()),
                DispatchArg::Int(64),
            ],
        )
        .unwrap();
        assert_eq!(rt.press_button(button).unwrap(), 1);
        let fired = rt.take_fired_actions();
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].button, button);
        assert_eq!(fired[0].target, 4242);
        assert_eq!(fired[0].action, "buttonPressed:");
        assert_eq!(fired[0].events, 64);
        // Drained: a second take is empty, and a disabled press
        // fires nothing.
        assert!(rt.take_fired_actions().is_empty());
        rt.buttons.get_mut(&button).unwrap().enabled = false;
        assert_eq!(rt.press_button(button).unwrap(), 1);
        assert!(rt.take_fired_actions().is_empty());
    }

    #[test]
    fn render_window_to_rgba_matches_png_pixels() {
        let mut rt = UIKitRuntime::new();
        let root = rt.create_view("UIView", frame()).unwrap();
        rt.view_mut(root).unwrap().background_color = Some(CGColor::white());
        let label = rt
            .create_label(CGRect::new(10.0, 10.0, 100.0, 30.0), "Hello", 17.0)
            .unwrap();
        rt.view_mut(label).unwrap().background_color = Some(CGColor::red());
        let button = rt
            .create_button(CGRect::new(10.0, 50.0, 80.0, 30.0), "Tap")
            .unwrap();
        rt.add_subview(root, label).unwrap();
        rt.add_subview(root, button).unwrap();
        let vc = rt.create_controller("MainViewController");
        rt.controllers.get_mut(&vc).unwrap().load_view(root);
        let window = rt.create_window();
        rt.make_key_and_visible(window, vc).unwrap();
        let frame = rt.render_window_to_rgba(window, 200, 200).unwrap();
        assert_eq!((frame.width, frame.height, frame.stride), (200, 200, 800));
        assert_eq!(frame.rgba.len(), 200 * 200 * 4);
        assert_eq!(frame.pixel(60, 25), Some([255, 0, 0, 255]));
        assert_eq!(frame.pixel(190, 190), Some([255, 255, 255, 255]));
        assert_eq!(frame.pixel(200, 200), None);
        assert!(rt
            .render_window_to_rgba(WindowId(999), 200, 200)
            .is_err());
    }

    #[test]
    fn render_window_to_rgba_scales_window_to_fill_output() {
        let mut rt = UIKitRuntime::new();
        let root = rt.create_view("UIView", frame()).unwrap();
        rt.view_mut(root).unwrap().background_color = Some(CGColor::white());
        let label = rt
            .create_label(CGRect::new(10.0, 10.0, 100.0, 30.0), "Hello", 17.0)
            .unwrap();
        rt.view_mut(label).unwrap().background_color = Some(CGColor::red());
        rt.add_subview(root, label).unwrap();
        let vc = rt.create_controller("MainViewController");
        rt.controllers.get_mut(&vc).unwrap().load_view(root);
        let window = rt.create_window();
        rt.make_key_and_visible(window, vc).unwrap();
        // The 200x200 window rendered at 600x600 scales 3x: the
        // label spans x 30..330, y 30..120 in device pixels.
        let frame = rt.render_window_to_rgba(window, 600, 600).unwrap();
        assert_eq!(frame.pixel(180, 75), Some([255, 0, 0, 255]));
        assert_eq!(frame.pixel(320, 75), Some([255, 0, 0, 255]));
        assert_eq!(frame.pixel(340, 75), Some([255, 255, 255, 255]));
        assert_eq!(frame.pixel(590, 590), Some([255, 255, 255, 255]));
    }

    #[test]
    fn render_window_to_png_scales_root_background_to_fill_output() {
        let mut rt = UIKitRuntime::new();
        let root = rt.create_view("UIView", frame()).unwrap();
        rt.view_mut(root).unwrap().background_color = Some(CGColor::red());
        let label = rt
            .create_label(CGRect::new(10.0, 10.0, 100.0, 30.0), "Hello", 17.0)
            .unwrap();
        rt.view_mut(label).unwrap().background_color = Some(CGColor::white());
        rt.add_subview(root, label).unwrap();
        let vc = rt.create_controller("MainViewController");
        rt.controllers.get_mut(&vc).unwrap().load_view(root);
        let window = rt.create_window();
        rt.make_key_and_visible(window, vc).unwrap();
        // The 200x200 window rendered at 600x600 scales 3x: the
        // root background fills the whole PNG, including the
        // bottom-right corner the unscaled render left white.
        let path = std::env::temp_dir().join("ios-runtime-render-scale-test.png");
        let (w, h) = rt.render_window_to_png(window, 600, 600, &path).unwrap();
        assert_eq!((w, h), (600, 600));
        let bytes = std::fs::read(&path).unwrap();
        let decoded = image::load_from_memory(&bytes).unwrap();
        assert_eq!(decoded.get_pixel(590, 590), image::Rgba([255, 0, 0, 255]));
        assert_eq!(decoded.get_pixel(590, 10), image::Rgba([255, 0, 0, 255]));
        // The white label background sits at its scaled rect.
        assert_eq!(decoded.get_pixel(320, 75), image::Rgba([255, 255, 255, 255]));
        assert_eq!(decoded.get_pixel(340, 75), image::Rgba([255, 0, 0, 255]));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn objc_registry_holds_uikit_classes_and_selectors() {
        let rt = UIKitRuntime::new();
        let class = rt.objc.class_id("UIView").unwrap();
        let sel = rt.objc.selector_id("addSubview:").unwrap();
        assert!(rt.objc.lookup_method(class, sel).is_some());
        assert!(rt.objc.class_id("NSNoSuchClass").is_none());
        assert!(rt.objc.selector_id("noSuchSelector:").is_none());
    }

    #[test]
    fn dispatch_routes_through_objc_registry() {
        let mut rt = UIKitRuntime::new();
        let root = rt.create_view("UIView", frame()).unwrap();
        let child = rt.create_view("UIView", CGRect::new(0.0, 0.0, 10.0, 10.0)).unwrap();
        assert_eq!(
            rt.dispatch(
                "UIView",
                "addSubview:",
                root.0 as u64,
                &[DispatchArg::Object(child.0 as u64)]
            )
            .unwrap(),
            1
        );
        assert_eq!(rt.view(root).unwrap().subviews, vec![child]);
        rt.dispatch(
            "UIView",
            "setHidden:",
            child.0 as u64,
            &[DispatchArg::Bool(true)],
        )
        .unwrap();
        assert!(rt.view(child).unwrap().hidden);
        rt.dispatch(
            "UIView",
            "setAlpha:",
            child.0 as u64,
            &[DispatchArg::Number(0.5)],
        )
        .unwrap();
        assert_eq!(rt.view(child).unwrap().alpha, 0.5);
        assert!(rt
            .dispatch("UIView", "noSuchSelector:", child.0 as u64, &[])
            .is_err());
        assert!(rt
            .dispatch(
                "NSNoSuchClass",
                "setHidden:",
                child.0 as u64,
                &[DispatchArg::Bool(true)]
            )
            .is_err());
    }

    #[test]
    fn dispatch_label_text_and_button_press() {
        let mut rt = UIKitRuntime::new();
        let label = rt.create_label(CGRect::new(0.0, 0.0, 100.0, 30.0), "Old", 17.0).unwrap();
        rt.dispatch(
            "UILabel",
            "setText:",
            label.0 as u64,
            &[DispatchArg::Text("New".to_string())],
        )
        .unwrap();
        assert_eq!(rt.labels[&label].text, "New");
        let button = rt.create_button(CGRect::new(0.0, 0.0, 80.0, 30.0), "Tap").unwrap();
        assert_eq!(
            rt.dispatch("UIButton", "press", button.0 as u64, &[])
                .unwrap(),
            1
        );
        assert_eq!(rt.buttons[&button].tap_count, 1);
    }

    #[test]
    fn alloc_init_frame_and_properties() {
        let mut rt = UIKitRuntime::new();
        // [[UILabel alloc] init] then initWithFrame:.
        let label = rt
            .dispatch_class("UILabel", "alloc", &[])
            .unwrap();
        assert_eq!(label, DispatchValue::Object(1));
        let frame = CGRect::new(0.0, 0.0, 390.0, 60.0);
        let back = rt
            .dispatch_value("UILabel", "initWithFrame:", 1, &[DispatchArg::Rect(frame)])
            .unwrap();
        assert_eq!(back, DispatchValue::Object(1));
        assert_eq!(rt.view(ViewId(1)).unwrap().frame, frame);
        // Inherited UIView methods resolve on the label.
        assert_eq!(
            rt.dispatch_value("UILabel", "frame", 1, &[]).unwrap(),
            DispatchValue::Rect(frame)
        );
        assert_eq!(
            rt.dispatch_value("UILabel", "bounds", 1, &[]).unwrap(),
            DispatchValue::Rect(CGRect::new(0.0, 0.0, 390.0, 60.0))
        );
        rt.dispatch_value("UILabel", "setTag:", 1, &[DispatchArg::Int(7)])
            .unwrap();
        assert_eq!(
            rt.dispatch_value("UILabel", "tag", 1, &[]).unwrap(),
            DispatchValue::Int(7)
        );
        rt.dispatch_value(
            "UILabel",
            "setTextAlignment:",
            1,
            &[DispatchArg::Int(1)],
        )
        .unwrap();
        assert_eq!(rt.labels[&ViewId(1)].text_alignment, 1);
        // UIColor and UIFont class methods.
        let gray = rt
            .dispatch_class("UIColor", "lightGrayColor", &[])
            .unwrap();
        let gray_handle = match gray {
            DispatchValue::Object(h) => h,
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(
            rt.color(gray_handle).unwrap(),
            CGColor::rgb(0.667, 0.667, 0.667)
        );
        rt.dispatch_value(
            "UILabel",
            "setBackgroundColor:",
            1,
            &[DispatchArg::Object(gray_handle)],
        )
        .unwrap();
        assert_eq!(
            rt.view(ViewId(1)).unwrap().background_color,
            Some(CGColor::rgb(0.667, 0.667, 0.667))
        );
        let font = rt
            .dispatch_class("UIFont", "systemFontOfSize:", &[DispatchArg::Number(24.0)])
            .unwrap();
        let font_handle = match font {
            DispatchValue::Object(h) => h,
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(rt.font(font_handle).unwrap().size, 24.0);
        rt.dispatch_value("UILabel", "setFont:", 1, &[DispatchArg::Object(font_handle)])
            .unwrap();
        assert_eq!(rt.labels[&ViewId(1)].font.size, 24.0);
        // UIScreen.
        let screen = rt
            .dispatch_class("UIScreen", "mainScreen", &[])
            .unwrap();
        assert_eq!(screen, DispatchValue::Object(MAIN_SCREEN_HANDLE));
        assert_eq!(
            rt.dispatch_value("UIScreen", "bounds", MAIN_SCREEN_HANDLE, &[])
                .unwrap(),
            DispatchValue::Rect(CGRect::new(0.0, 0.0, 390.0, 844.0))
        );
    }

    #[test]
    fn button_target_action_and_window_root() {
        let mut rt = UIKitRuntime::new();
        // +buttonWithType: then addTarget:action:forControlEvents:.
        let button = rt
            .dispatch_class("UIButton", "buttonWithType:", &[DispatchArg::Int(0)])
            .unwrap();
        let button_id = match button {
            DispatchValue::Object(h) => h,
            other => panic!("unexpected {other:?}"),
        };
        let target = 0xdead_0001u64;
        rt.dispatch_value(
            "UIButton",
            "addTarget:action:forControlEvents:",
            button_id,
            &[
                DispatchArg::Object(target),
                DispatchArg::Text("digitPressed:".to_string()),
                DispatchArg::Int(64),
            ],
        )
        .unwrap();
        rt.dispatch_value(
            "UIButton",
            "setTitle:forState:",
            button_id,
            &[DispatchArg::Text("7".to_string()), DispatchArg::Int(0)],
        )
        .unwrap();
        assert_eq!(rt.buttons[&ViewId(button_id as u32)].title, "7");
        rt.dispatch_value("UIButton", "press", button_id, &[])
            .unwrap();
        let fired = rt.take_fired_actions();
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].target, target);
        assert_eq!(fired[0].action, "digitPressed:");
        assert_eq!(fired[0].button, ViewId(button_id as u32));
        // Window root view controller through dispatch.
        let window = rt
            .dispatch_class("UIWindow", "alloc", &[])
            .unwrap();
        let window_id = match window {
            DispatchValue::Object(h) => h,
            other => panic!("unexpected {other:?}"),
        };
        let controller = rt
            .dispatch_class("UIViewController", "alloc", &[])
            .unwrap();
        let controller_id = match controller {
            DispatchValue::Object(h) => h,
            other => panic!("unexpected {other:?}"),
        };
        let view = rt
            .dispatch_class("UIView", "alloc", &[])
            .unwrap();
        let view_id = match view {
            DispatchValue::Object(h) => h,
            other => panic!("unexpected {other:?}"),
        };
        rt.dispatch_value(
            "UIViewController",
            "setView:",
            controller_id,
            &[DispatchArg::Object(view_id)],
        )
        .unwrap();
        rt.dispatch_value(
            "UIWindow",
            "setRootViewController:",
            window_id,
            &[DispatchArg::Object(controller_id)],
        )
        .unwrap();
        assert_eq!(
            rt.dispatch_value("UIWindow", "rootViewController", window_id, &[])
                .unwrap(),
            DispatchValue::Object(controller_id)
        );
        rt.dispatch_value("UIWindow", "makeKeyAndVisible", window_id, &[])
            .unwrap();
        assert!(rt.windows[&WindowId(window_id as u32)].visible);
        assert_eq!(
            rt.controllers[&ControllerId(controller_id as u32)].lifecycle,
            vec!["viewDidLoad", "viewWillAppear", "viewDidAppear"]
        );
        rt.dispatch_value(
            "UIViewController",
            "didReceiveMemoryWarning",
            controller_id,
            &[],
        )
        .unwrap();
        assert_eq!(
            rt.controllers[&ControllerId(controller_id as u32)].memory_warnings,
            1
        );
    }

    #[test]
    fn window_init_with_frame_sets_window_frame() {
        let mut rt = UIKitRuntime::new();
        let window = rt.dispatch_class("UIWindow", "alloc", &[]).unwrap();
        let window_id = match window {
            DispatchValue::Object(h) => h,
            other => panic!("unexpected {other:?}"),
        };
        let frame = CGRect::new(0.0, 0.0, 390.0, 844.0);
        let inited = rt
            .dispatch_value("UIWindow", "initWithFrame:", window_id, &[DispatchArg::Rect(frame)])
            .unwrap();
        assert_eq!(inited, DispatchValue::Object(window_id));
        assert_eq!(
            rt.dispatch_value("UIWindow", "frame", window_id, &[]).unwrap(),
            DispatchValue::Rect(frame)
        );
        assert_eq!(
            rt.dispatch_value("UIWindow", "bounds", window_id, &[]).unwrap(),
            DispatchValue::Rect(frame)
        );
    }

    #[test]
    fn dispatch_registered_but_unmodeled_selectors() {
        let mut rt = UIKitRuntime::new();
        // numberOfSections on an empty table, cellForRow returns nil.
        let table = rt
            .create_table(CGRect::new(0.0, 0.0, 100.0, 100.0), vec![vec!["a".to_string()]])
            .unwrap();
        assert_eq!(
            rt.dispatch_value("UITableView", "numberOfSections", table.0 as u64, &[])
                .unwrap(),
            DispatchValue::Int(1)
        );
        // The one counted row materializes a real cell; a row
        // outside the counts stays nil.
        let cell = rt
            .dispatch_value(
                "UITableView",
                "cellForRowAtIndexPath:",
                table.0 as u64,
                &[DispatchArg::IndexPath(0, 0)],
            )
            .unwrap();
        assert!(matches!(cell, DispatchValue::Object(handle) if handle != 0));
        assert_eq!(
            rt.dispatch_value(
                "UITableView",
                "cellForRowAtIndexPath:",
                table.0 as u64,
                &[DispatchArg::IndexPath(0, 5)],
            )
            .unwrap(),
            DispatchValue::Object(0)
        );
        // Scroll view offset round-trips through dispatch.
        let scroll = rt
            .create_scroll_view(CGRect::new(0.0, 0.0, 100.0, 100.0), CGSize::new(100.0, 400.0))
            .unwrap();
        rt.dispatch_value(
            "UIScrollView",
            "setContentOffset:",
            scroll.0 as u64,
            &[DispatchArg::Point(CGPoint::new(0.0, 50.0))],
        )
        .unwrap();
        assert_eq!(
            rt.dispatch_value("UIScrollView", "contentOffset", scroll.0 as u64, &[])
                .unwrap(),
            DispatchValue::Point(CGPoint::new(0.0, 50.0))
        );
    }

    #[test]
    fn draw_view_paints_backgrounds_in_order() {
        let mut rt = UIKitRuntime::new();
        let root = rt.create_view("UIView", frame()).unwrap();
        rt.view_mut(root).unwrap().background_color = Some(CGColor::white());
        let label = rt.create_label(CGRect::new(10.0, 10.0, 100.0, 30.0), "Hi", 17.0).unwrap();
        rt.view_mut(label).unwrap().background_color = Some(CGColor::red());
        rt.add_subview(root, label).unwrap();
        let mut ctx = CGContext::new(200, 200).unwrap();
        ctx.clear(CGColor::black());
        rt.draw_view(root, &mut ctx).unwrap();
        assert_eq!(ctx.pixel(50, 20), Some([255, 0, 0, 255]));
        assert_eq!(ctx.pixel(190, 190), Some([255, 255, 255, 255]));
        assert_eq!(ctx.pixel(5, 5), Some([255, 255, 255, 255]));
    }

    #[test]
    fn draw_hierarchy_paints_text_border_and_corners() {
        let mut rt = UIKitRuntime::new();
        let root = rt.create_view("UIView", frame()).unwrap();
        rt.view_mut(root).unwrap().background_color = Some(CGColor::white());
        let label = rt.create_label(CGRect::new(10.0, 10.0, 100.0, 30.0), "Hello", 17.0).unwrap();
        rt.view_mut(label).unwrap().background_color = Some(CGColor::red());
        rt.add_subview(root, label).unwrap();
        let button = rt.create_button(CGRect::new(10.0, 50.0, 80.0, 30.0), "Tap").unwrap();
        rt.view_mut(button).unwrap().background_color = Some(CGColor::white());
        rt.add_subview(root, button).unwrap();
        let mut ctx = CGContext::new(200, 200).unwrap();
        ctx.clear(CGColor::black());
        rt.draw_hierarchy(root, &mut ctx).unwrap();
        // Label center is red: the text glyphs end before x=60.
        assert_eq!(ctx.pixel(60, 25), Some([255, 0, 0, 255]));
        // Real glyphs paint dark ink inside the label.
        let dark_in_label = (10..110)
            .flat_map(|x| (10..40).map(move |y| (x, y)))
            .filter(|&(x, y)| ctx.pixel(x, y).map(|p| p[0] < 128).unwrap_or(false))
            .count();
        assert!(dark_in_label > 30, "label glyphs paint, got {dark_in_label}");
        // The button title paints blue ink inside the button.
        let blue_in_button = (10..90)
            .flat_map(|x| (50..80).map(move |y| (x, y)))
            .filter(|&(x, y)| {
                ctx.pixel(x, y)
                    .map(|p| p[2] > 128 && p[0] < 128)
                    .unwrap_or(false)
            })
            .count();
        assert!(blue_in_button > 20, "button title paints, got {blue_in_button}");
        // Outside the views the root stays white.
        assert_eq!(ctx.pixel(190, 190), Some([255, 255, 255, 255]));

        // Border and corner radius: a rounded red view keeps its
        // corner pixel white and its edge pixel red.
        let mut rt2 = UIKitRuntime::new();
        let rounded = rt2.create_view("UIView", CGRect::new(0.0, 0.0, 40.0, 40.0)).unwrap();
        rt2.view_mut(rounded).unwrap().background_color = Some(CGColor::red());
        rt2.view_mut(rounded).unwrap().layer.corner_radius = 10.0;
        rt2.view_mut(rounded).unwrap().border_width = 2.0;
        rt2.view_mut(rounded).unwrap().border_color = Some(CGColor::blue());
        let mut ctx2 = CGContext::new(40, 40).unwrap();
        ctx2.clear(CGColor::white());
        rt2.draw_hierarchy(rounded, &mut ctx2).unwrap();
        assert_eq!(ctx2.pixel(0, 0), Some([255, 255, 255, 255]));
        assert_eq!(ctx2.pixel(20, 20), Some([255, 0, 0, 255]));
        assert_eq!(ctx2.pixel(20, 0), Some([0, 0, 255, 255]));
        // A hidden view draws nothing, not even its children.
        rt2.view_mut(rounded).unwrap().hidden = true;
        let mut ctx3 = CGContext::new(40, 40).unwrap();
        ctx3.clear(CGColor::white());
        rt2.draw_hierarchy(rounded, &mut ctx3).unwrap();
        assert_eq!(ctx3.pixel(20, 20), Some([255, 255, 255, 255]));
    }

    #[test]
    fn render_window_to_png_writes_a_valid_png() {
        let mut rt = UIKitRuntime::new();
        let root = rt.create_view("UIView", frame()).unwrap();
        rt.view_mut(root).unwrap().background_color = Some(CGColor::white());
        let label = rt.create_label(CGRect::new(10.0, 10.0, 100.0, 30.0), "Hello", 17.0).unwrap();
        rt.view_mut(label).unwrap().background_color = Some(CGColor::red());
        rt.add_subview(root, label).unwrap();
        let vc = rt.create_controller("MainViewController");
        rt.controllers.get_mut(&vc).unwrap().load_view(root);
        let window = rt.create_window();
        rt.make_key_and_visible(window, vc).unwrap();
        let path = std::env::temp_dir().join("ios-runtime-render-test.png");
        let (w, h) = rt.render_window_to_png(window, 200, 200, &path).unwrap();
        assert_eq!((w, h), (200, 200));
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        let decoded = image::load_from_memory(&bytes).unwrap();
        assert_eq!(decoded.width(), 200);
        assert_eq!(decoded.height(), 200);
        assert_eq!(decoded.get_pixel(60, 25), image::Rgba([255, 0, 0, 255]));
        // Real glyphs paint dark ink inside the label.
        let dark_in_label = (10..110)
            .flat_map(|x| (10..40).map(move |y| (x, y)))
            .filter(|&(x, y)| decoded.get_pixel(x, y).0[0] < 128)
            .count();
        assert!(dark_in_label > 30, "label glyphs paint, got {dark_in_label}");
        assert_eq!(decoded.get_pixel(190, 190), image::Rgba([255, 255, 255, 255]));
        assert!(rt
            .render_window_to_png(WindowId(999), 200, 200, &path)
            .is_err());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn layer_tree_mirrors_view_hierarchy() {
        let mut rt = UIKitRuntime::new();
        let root = rt.create_view("UIView", frame()).unwrap();
        let child = rt.create_view("UIView", CGRect::new(0.0, 0.0, 10.0, 10.0)).unwrap();
        rt.add_subview(root, child).unwrap();
        let tree = rt.layer_tree(root).unwrap();
        assert_eq!(tree.sublayer_count(), 1);
        assert_eq!(tree.find(LayerId(child.0)).unwrap().id, LayerId(child.0));
    }

    #[test]
    fn opacity_animation_moves_layer() {
        let mut rt = UIKitRuntime::new();
        let view = rt.create_view("UIView", frame()).unwrap();
        rt.view_mut(view).unwrap().layer.set_opacity(0.0);
        assert_eq!(
            rt.animate_opacity(view, 0.0, 1.0, 0.25, 0.5).unwrap(),
            0.5
        );
        assert_eq!(
            rt.animate_opacity(view, 0.0, 1.0, 0.25, 1.0).unwrap(),
            1.0
        );
    }

    #[test]
    fn invalid_frames_are_rejected() {
        let mut rt = UIKitRuntime::new();
        assert!(rt.create_view("UIView", CGRect::new(0.0, 0.0, 0.0, 10.0)).is_err());
        assert!(rt.create_view("NSNoSuchClass", frame()).is_err());
    }

    fn controller_with_view(rt: &mut UIKitRuntime, name: &str) -> ControllerId {
        let view = rt.create_view("UIView", frame()).unwrap();
        let vc = rt.create_controller(name);
        rt.controllers.get_mut(&vc).unwrap().load_view(view);
        vc
    }

    #[test]
    fn navigation_push_pop_and_pop_to_root() {
        let mut rt = UIKitRuntime::new();
        let root = controller_with_view(&mut rt, "Root");
        let second = controller_with_view(&mut rt, "Second");
        let third = controller_with_view(&mut rt, "Third");
        let nav = rt.create_navigation_controller(root).unwrap();
        assert_eq!(rt.nav_controllers[&nav].depth(), 1);
        assert_eq!(rt.nav_controllers[&nav].top(), Some(root));
        rt.push_view_controller(nav, second).unwrap();
        assert_eq!(rt.nav_controllers[&nav].depth(), 2);
        assert_eq!(rt.nav_controllers[&nav].top(), Some(second));
        assert_eq!(
            rt.controllers[&second].lifecycle,
            vec!["viewDidLoad", "viewWillAppear", "viewDidAppear"]
        );
        assert_eq!(
            rt.controllers[&root].lifecycle,
            vec!["viewDidLoad", "viewWillDisappear", "viewDidDisappear"]
        );
        rt.push_view_controller(nav, third).unwrap();
        assert_eq!(rt.nav_controllers[&nav].depth(), 3);
        let popped = rt.pop_view_controller(nav).unwrap();
        assert_eq!(popped, Some(third));
        assert_eq!(rt.nav_controllers[&nav].top(), Some(second));
        let popped_all = rt.pop_to_root(nav).unwrap();
        assert_eq!(popped_all, vec![second]);
        assert_eq!(rt.nav_controllers[&nav].depth(), 1);
        assert_eq!(rt.pop_view_controller(nav).unwrap(), None);
        assert!(rt
            .push_view_controller(nav, ControllerId(999))
            .is_err());
    }

    #[test]
    fn scroll_view_offsets_clamp_and_rect_scrolls() {
        let mut rt = UIKitRuntime::new();
        let scroll = rt
            .create_scroll_view(frame(), CGSize::new(200.0, 600.0))
            .unwrap();
        rt.set_content_offset(scroll, CGPoint::new(0.0, 500.0)).unwrap();
        assert_eq!(rt.scroll_views[&scroll].content_offset.y, 400.0);
        rt.set_content_offset(scroll, CGPoint::new(-50.0, -10.0)).unwrap();
        assert_eq!(rt.scroll_views[&scroll].content_offset.x, 0.0);
        assert_eq!(rt.scroll_views[&scroll].content_offset.y, 0.0);
        rt.scroll_rect_to_visible(
            scroll,
            CGRect::new(0.0, 550.0, 100.0, 100.0),
        )
        .unwrap();
        assert_eq!(rt.scroll_views[&scroll].content_offset.y, 400.0);
        rt.scroll_rect_to_visible(scroll, CGRect::new(0.0, 0.0, 100.0, 100.0))
            .unwrap();
        assert_eq!(rt.scroll_views[&scroll].content_offset.y, 0.0);
    }

    #[test]
    fn gesture_state_machine() {
        let mut rt = UIKitRuntime::new();
        let view = rt.create_view("UIView", frame()).unwrap();
        let tap = rt.create_gesture(view, GestureKind::Tap).unwrap();
        rt.gestures.get_mut(&tap).unwrap().recognize_tap().unwrap();
        assert_eq!(rt.gesture(tap).unwrap().state, GestureState::Ended);
        assert!(rt
            .gestures
            .get_mut(&tap)
            .unwrap()
            .recognize_tap()
            .is_err());
        let swipe = rt.create_gesture(view, GestureKind::Swipe).unwrap();
        assert!(rt
            .gestures
            .get_mut(&swipe)
            .unwrap()
            .recognize_tap()
            .is_err());
        assert!(rt.gestures.get_mut(&swipe).unwrap().end().is_err());
        rt.gestures.get_mut(&swipe).unwrap().begin().unwrap();
        rt.gestures.get_mut(&swipe).unwrap().change().unwrap();
        rt.gestures.get_mut(&swipe).unwrap().end().unwrap();
        assert_eq!(rt.gesture(swipe).unwrap().state, GestureState::Ended);
        let long = rt.create_gesture(view, GestureKind::LongPress).unwrap();
        rt.gestures.get_mut(&long).unwrap().begin().unwrap();
        rt.gestures.get_mut(&long).unwrap().cancel().unwrap();
        assert_eq!(rt.gesture(long).unwrap().state, GestureState::Cancelled);
        assert!(rt.gesture(GestureId(999)).is_err());
    }

    #[test]
    fn continuous_gestures_carry_values() {
        let mut rt = UIKitRuntime::new();
        let view = rt.create_view("UIView", frame()).unwrap();
        let pinch = rt.create_gesture(view, GestureKind::Pinch).unwrap();
        let g = rt.gestures.get_mut(&pinch).unwrap();
        assert_eq!(g.scale, 1.0);
        assert!(g.set_rotation(0.5).is_err());
        assert!(g.set_pinch_scale(0.0).is_err());
        g.set_pinch_scale(1.5).unwrap();
        g.begin().unwrap();
        g.change().unwrap();
        g.set_pinch_scale(2.0).unwrap();
        g.end().unwrap();
        assert_eq!(rt.gesture(pinch).unwrap().scale, 2.0);
        assert_eq!(rt.gesture(pinch).unwrap().state, GestureState::Ended);

        let rotation = rt.create_gesture(view, GestureKind::Rotation).unwrap();
        let g = rt.gestures.get_mut(&rotation).unwrap();
        assert!(g.set_pinch_scale(1.5).is_err());
        g.set_rotation(1.25).unwrap();
        assert_eq!(g.rotation, 1.25);

        let pan = rt.create_gesture(view, GestureKind::Pan).unwrap();
        let g = rt.gestures.get_mut(&pan).unwrap();
        g.set_translation(10.0, -5.0).unwrap();
        g.set_velocity(120.0, 0.0).unwrap();
        assert_eq!(g.translation_x, 10.0);
        assert_eq!(g.velocity_x, 120.0);
        assert!(g.set_pinch_scale(2.0).is_err());

        let hover = rt.create_gesture(view, GestureKind::Hover).unwrap();
        let g = rt.gestures.get_mut(&hover).unwrap();
        g.begin().unwrap();
        g.change().unwrap();
        g.end().unwrap();
        assert_eq!(rt.gesture(hover).unwrap().state, GestureState::Ended);

        let edge = rt
            .create_gesture(view, GestureKind::ScreenEdgePan)
            .unwrap();
        let g = rt.gestures.get_mut(&edge).unwrap();
        g.set_translation(0.0, 40.0).unwrap();
        assert_eq!(g.translation_y, 40.0);
    }

    #[test]
    fn edit_menu_presents_and_chooses() {
        let mut rt = UIKitRuntime::new();
        let view = rt.create_view("UIView", frame()).unwrap();
        let mut menu = UIEditMenuInteraction::new(
            view,
            vec!["Copy".to_string(), "Paste".to_string()],
        );
        assert!(menu.choose(0).is_err());
        menu.present().unwrap();
        assert!(menu.present().is_err());
        assert_eq!(menu.choose(0).unwrap(), "Copy");
        assert_eq!(menu.chosen.as_deref(), Some("Copy"));
        assert!(!menu.presented);
        menu.present().unwrap();
        assert!(menu.choose(5).is_err());
        menu.dismiss();
        assert!(!menu.presented);

        let mut empty = UIEditMenuInteraction::new(view, vec![]);
        assert!(empty.present().is_err());
    }

    #[test]
    fn find_interaction_steps_and_wraps() {
        let mut rt = UIKitRuntime::new();
        let view = rt.create_view("UIView", frame()).unwrap();
        let mut find = UIFindInteraction::new(view);
        assert_eq!(find.find_next(), None);
        find.set_query("hello", 3);
        assert_eq!(find.find_next(), Some(0));
        assert_eq!(find.find_next(), Some(1));
        assert_eq!(find.find_next(), Some(2));
        assert_eq!(find.find_next(), Some(0));
        assert_eq!(find.find_previous(), Some(2));
        assert_eq!(find.find_previous(), Some(1));
        find.set_query("other", 0);
        assert_eq!(find.current_match, None);
        assert_eq!(find.find_next(), None);
    }

    #[test]
    fn stack_view_lays_children_out_in_order() {
        let mut rt = UIKitRuntime::new();
        let stack = rt
            .create_stack_view(frame(), StackAxis::Vertical, 8.0)
            .unwrap();
        let a = rt.create_view("UIView", CGRect::new(0.0, 0.0, 100.0, 30.0)).unwrap();
        let b = rt.create_view("UIView", CGRect::new(0.0, 0.0, 100.0, 40.0)).unwrap();
        rt.add_arranged_subview(stack, a).unwrap();
        rt.add_arranged_subview(stack, b).unwrap();
        rt.layout_stack(stack).unwrap();
        assert_eq!(rt.view(a).unwrap().frame.y(), 0.0);
        // Fill distribution stretches the first child to fill
        // the stack: 200 - 8 spacing - 40 = 152, so b sits at 160.
        assert_eq!(rt.view(a).unwrap().frame.height(), 152.0);
        assert_eq!(rt.view(b).unwrap().frame.y(), 160.0);
        let hstack = rt
            .create_stack_view(frame(), StackAxis::Horizontal, 10.0)
            .unwrap();
        let c = rt.create_view("UIView", CGRect::new(0.0, 0.0, 50.0, 20.0)).unwrap();
        let d = rt.create_view("UIView", CGRect::new(0.0, 0.0, 60.0, 20.0)).unwrap();
        rt.add_arranged_subview(hstack, c).unwrap();
        rt.add_arranged_subview(hstack, d).unwrap();
        rt.layout_stack(hstack).unwrap();
        assert_eq!(rt.view(c).unwrap().frame.x(), 0.0);
        assert_eq!(rt.view(c).unwrap().frame.width(), 130.0);
        assert_eq!(rt.view(d).unwrap().frame.x(), 140.0);
    }

    #[test]
    fn alert_present_tap_and_dismiss() {
        let mut rt = UIKitRuntime::new();
        let alert = rt.create_alert("Title", "Message", AlertStyle::Alert);
        rt.add_alert_action(alert, "OK", AlertActionStyle::Default)
            .unwrap();
        rt.add_alert_action(alert, "Cancel", AlertActionStyle::Cancel)
            .unwrap();
        assert!(rt
            .alerts
            .get_mut(&alert)
            .unwrap()
            .tap_action(0)
            .is_err());
        rt.alerts.get_mut(&alert).unwrap().present().unwrap();
        assert!(rt
            .alerts
            .get_mut(&alert)
            .unwrap()
            .present()
            .is_err());
        let chosen = rt.alerts.get_mut(&alert).unwrap().tap_action(1).unwrap();
        assert_eq!(chosen, "Cancel");
        assert_eq!(rt.alerts[&alert].chosen, Some("Cancel".to_string()));
        assert!(!rt.alerts[&alert].presented);
    }
    #[test]
    fn search_controller_filters_case_insensitively() {
        let mut rt = UIKitRuntime::new();
        let items = vec![
            "Apple Pie".to_string(),
            "banana".to_string(),
            "apple juice".to_string(),
            "Cherry".to_string(),
        ];
        let search = rt.create_search_controller(items).unwrap();
        assert!(!rt.search_controllers[&search].active);
        assert_eq!(rt.search_controllers[&search].results().len(), 4);
        let results = rt.update_search_text(search, "APPLE").unwrap();
        assert_eq!(results.len(), 2);
        assert!(rt.search_controllers[&search].active);
        let results = rt.update_search_text(search, "").unwrap();
        assert_eq!(results.len(), 4);
        assert!(!rt.search_controllers[&search].active);
        let results = rt.update_search_text(search, "zzz").unwrap();
        assert!(results.is_empty());
        assert!(matches!(
            rt.update_search_text(SearchControllerId(999), "x"),
            Err(UIKitError::UnknownSearchController(_))
        ));
    }

    #[test]
    fn activity_sheet_completes_and_cancels() {
        let mut rt = UIKitRuntime::new();
        let sheet = rt
            .create_activity_view_controller(vec!["https://example.com".to_string()])
            .unwrap();
        assert!(matches!(
            rt.complete_activity(sheet, "Mail"),
            Err(UIKitError::InvalidState(_))
        ));
        rt.present_activity(sheet).unwrap();
        assert!(rt.activities[&sheet].presented);
        rt.complete_activity(sheet, "Mail").unwrap();
        assert_eq!(rt.activities[&sheet].completed, Some(true));
        assert_eq!(
            rt.activities[&sheet].completed_activity.as_deref(),
            Some("Mail")
        );
        let other = rt
            .create_activity_view_controller(vec!["photo.png".to_string()])
            .unwrap();
        rt.present_activity(other).unwrap();
        rt.cancel_activity(other).unwrap();
        assert_eq!(rt.activities[&other].completed, Some(false));
        assert!(rt.activities[&other].completed_activity.is_none());
        assert!(matches!(
            rt.present_activity(ActivityId(999)),
            Err(UIKitError::UnknownActivityController(_))
        ));
    }

    #[test]
    fn document_picker_returns_the_canned_url() {
        let mut rt = UIKitRuntime::new();
        let picker = rt
            .create_document_picker("file:///tmp/picked-document.txt")
            .unwrap();
        assert!(matches!(
            rt.pick_document(picker),
            Err(UIKitError::InvalidState(_))
        ));
        rt.present_document_picker(picker).unwrap();
        assert_eq!(
            rt.pick_document(picker).unwrap(),
            "file:///tmp/picked-document.txt"
        );
        assert_eq!(
            rt.document_pickers[&picker].picked.as_deref(),
            Some("file:///tmp/picked-document.txt")
        );
        assert!(matches!(
            rt.pick_document(DocumentPickerId(999)),
            Err(UIKitError::UnknownDocumentPicker(_))
        ));
    }

    #[test]
    fn segmented_control_selects_and_counts_events() {
        let mut rt = UIKitRuntime::new();
        let control = rt
            .create_segmented_control(vec![
                "One".to_string(),
                "Two".to_string(),
                "Three".to_string(),
            ])
            .unwrap();
        assert_eq!(rt.segmented_controls[&control].selected_segment_index, -1);
        assert!(rt.segmented_controls[&control].selected_title().is_none());
        rt.select_segment(control, 1).unwrap();
        assert_eq!(rt.segmented_controls[&control].selected_title(), Some("Two"));
        assert_eq!(rt.segmented_controls[&control].value_changed_count, 1);
        // Selecting the same segment again fires no event.
        rt.select_segment(control, 1).unwrap();
        assert_eq!(rt.segmented_controls[&control].value_changed_count, 1);
        rt.select_segment(control, -1).unwrap();
        assert!(rt.segmented_controls[&control].selected_title().is_none());
        assert!(matches!(
            rt.select_segment(control, 3),
            Err(UIKitError::InvalidState(_))
        ));
        // Dispatch mirrors the direct calls.
        rt.select_segment(control, 2).unwrap();
        assert_eq!(
            rt.dispatch_value(
                "UISegmentedControl",
                "selectedSegmentIndex",
                control.0 as u64,
                &[]
            )
            .unwrap(),
            DispatchValue::Int(2)
        );
        assert_eq!(
            rt.dispatch_value(
                "UISegmentedControl",
                "titleForSegmentAtIndex:",
                control.0 as u64,
                &[DispatchArg::Int(0)]
            )
            .unwrap(),
            DispatchValue::Text("One".to_string())
        );
        rt.dispatch_value(
            "UISegmentedControl",
            "setSelectedSegmentIndex:",
            control.0 as u64,
            &[DispatchArg::Int(0)],
        )
        .unwrap();
        assert_eq!(rt.segmented_controls[&control].selected_segment_index, 0);
    }

    #[test]
    fn slider_clamps_and_counts_events() {
        let mut rt = UIKitRuntime::new();
        let slider = rt.create_slider(0.0, 100.0, 50.0).unwrap();
        assert_eq!(rt.sliders[&slider].value, 50.0);
        rt.set_slider_value(slider, 150.0).unwrap();
        assert_eq!(rt.sliders[&slider].value, 100.0);
        assert_eq!(rt.sliders[&slider].value_changed_count, 1);
        rt.set_slider_value(slider, 100.0).unwrap();
        assert_eq!(rt.sliders[&slider].value_changed_count, 1);
        rt.set_slider_value(slider, -5.0).unwrap();
        assert_eq!(rt.sliders[&slider].value, 0.0);
        assert!(matches!(
            rt.create_slider(10.0, 10.0, 10.0),
            Err(UIKitError::InvalidState(_))
        ));
        assert_eq!(
            rt.dispatch_value("UISlider", "value", slider.0 as u64, &[])
                .unwrap(),
            DispatchValue::Double(0.0)
        );
        rt.dispatch_value(
            "UISlider",
            "setValue:animated:",
            slider.0 as u64,
            &[DispatchArg::Number(42.0), DispatchArg::Bool(true)],
        )
        .unwrap();
        assert_eq!(rt.sliders[&slider].value, 42.0);
    }

    #[test]
    fn switch_flips_and_counts_events() {
        let mut rt = UIKitRuntime::new();
        let switch = rt.create_switch(false).unwrap();
        assert!(!rt.switches[&switch].on);
        rt.set_switch_on(switch, true).unwrap();
        assert!(rt.switches[&switch].on);
        assert_eq!(rt.switches[&switch].value_changed_count, 1);
        rt.set_switch_on(switch, true).unwrap();
        assert_eq!(rt.switches[&switch].value_changed_count, 1);
        assert_eq!(
            rt.dispatch_value("UISwitch", "isOn", switch.0 as u64, &[])
                .unwrap(),
            DispatchValue::Int(1)
        );
        rt.dispatch_value(
            "UISwitch",
            "setOn:animated:",
            switch.0 as u64,
            &[DispatchArg::Bool(false), DispatchArg::Bool(true)],
        )
        .unwrap();
        assert!(!rt.switches[&switch].on);
    }

    #[test]
    fn stepper_clamps_and_wraps() {
        let mut rt = UIKitRuntime::new();
        let stepper = rt.create_stepper(0.0, 10.0, 1.0, false, 0.0).unwrap();
        rt.stepper_increment(stepper).unwrap();
        rt.stepper_increment(stepper).unwrap();
        rt.stepper_increment(stepper).unwrap();
        rt.stepper_decrement(stepper).unwrap();
        assert_eq!(rt.steppers[&stepper].value, 2.0);
        assert_eq!(rt.steppers[&stepper].value_changed_count, 4);
        for _ in 0..12 {
            rt.stepper_increment(stepper).unwrap();
        }
        assert_eq!(rt.steppers[&stepper].value, 10.0);
        assert_eq!(rt.steppers[&stepper].value_changed_count, 12);
        assert_eq!(
            rt.dispatch_value("UIStepper", "value", stepper.0 as u64, &[])
                .unwrap(),
            DispatchValue::Double(10.0)
        );
        let wrapping = rt.create_stepper(0.0, 10.0, 1.0, true, 10.0).unwrap();
        rt.stepper_increment(wrapping).unwrap();
        assert_eq!(rt.steppers[&wrapping].value, 0.0);
        rt.stepper_decrement(wrapping).unwrap();
        assert_eq!(rt.steppers[&wrapping].value, 10.0);
        assert_eq!(rt.steppers[&wrapping].value_changed_count, 2);
        assert!(matches!(
            rt.create_stepper(10.0, 0.0, 1.0, false, 0.0),
            Err(UIKitError::InvalidState(_))
        ));
    }

    #[test]
    fn picker_selects_rows_and_records_delegate_events() {
        let mut rt = UIKitRuntime::new();
        let picker = rt
            .create_picker(vec![
                vec!["a".to_string(), "b".to_string(), "c".to_string()],
                vec!["x".to_string(), "y".to_string()],
            ])
            .unwrap();
        assert_eq!(rt.pickers[&picker].number_of_components(), 2);
        assert_eq!(rt.pickers[&picker].number_of_rows(0), 3);
        rt.select_picker_row(picker, 2, 0).unwrap();
        rt.select_picker_row(picker, 1, 1).unwrap();
        assert_eq!(
            rt.pickers[&picker].delegate_events,
            vec![
                "didSelectRow 2 inComponent 0: c".to_string(),
                "didSelectRow 1 inComponent 1: y".to_string(),
            ]
        );
        assert!(matches!(
            rt.select_picker_row(picker, 5, 0),
            Err(UIKitError::InvalidState(_))
        ));
        assert!(matches!(
            rt.select_picker_row(picker, 0, 2),
            Err(UIKitError::InvalidState(_))
        ));
        assert_eq!(
            rt.dispatch_value(
                "UIPickerView",
                "numberOfComponents",
                picker.0 as u64,
                &[]
            )
            .unwrap(),
            DispatchValue::Int(2)
        );
        assert_eq!(
            rt.dispatch_value(
                "UIPickerView",
                "selectedRowInComponent:",
                picker.0 as u64,
                &[DispatchArg::Int(1)]
            )
            .unwrap(),
            DispatchValue::Int(1)
        );
        rt.dispatch_value(
            "UIPickerView",
            "selectRow:inComponent:animated:",
            picker.0 as u64,
            &[
                DispatchArg::Int(0),
                DispatchArg::Int(0),
                DispatchArg::Bool(true),
            ],
        )
        .unwrap();
        assert_eq!(rt.pickers[&picker].selected_row(0), Some(0));
    }

    #[test]
    fn date_picker_clamps_to_bounds() {
        let mut rt = UIKitRuntime::new();
        let picker = rt
            .create_date_picker(
                UIDatePickerMode::Date,
                1_700_000_000,
                Some(1_600_000_000),
                Some(1_800_000_000),
            )
            .unwrap();
        assert_eq!(rt.date_pickers[&picker].date, 1_700_000_000);
        rt.set_date_picker_date(picker, 1_900_000_000).unwrap();
        assert_eq!(rt.date_pickers[&picker].date, 1_800_000_000);
        assert_eq!(rt.date_pickers[&picker].value_changed_count, 1);
        rt.set_date_picker_date(picker, 1_500_000_000).unwrap();
        assert_eq!(rt.date_pickers[&picker].date, 1_600_000_000);
        assert_eq!(
            rt.dispatch_value(
                "UIDatePicker",
                "datePickerMode",
                picker.0 as u64,
                &[]
            )
            .unwrap(),
            DispatchValue::Int(1)
        );
    }

    #[test]
    fn refresh_control_begins_and_ends() {
        let mut rt = UIKitRuntime::new();
        let control = rt.create_refresh_control().unwrap();
        assert!(!rt.refresh_controls[&control].refreshing);
        rt.begin_refreshing(control).unwrap();
        assert!(rt.refresh_controls[&control].refreshing);
        assert_eq!(rt.refresh_controls[&control].value_changed_count, 1);
        rt.begin_refreshing(control).unwrap();
        assert_eq!(rt.refresh_controls[&control].value_changed_count, 1);
        assert_eq!(
            rt.dispatch_value(
                "UIRefreshControl",
                "isRefreshing",
                control.0 as u64,
                &[]
            )
            .unwrap(),
            DispatchValue::Int(1)
        );
        rt.end_refreshing(control).unwrap();
        assert!(!rt.refresh_controls[&control].refreshing);
        assert!(matches!(
            rt.begin_refreshing(RefreshControlId(999)),
            Err(UIKitError::UnknownRefreshControl(_))
        ));
    }

    #[test]
    fn context_menu_presents_and_commits() {
        let mut rt = UIKitRuntime::new();
        let menu = rt
            .create_context_menu(
                vec![
                    UIAction {
                        title: "Open".to_string(),
                        identifier: "open".to_string(),
                    },
                    UIAction {
                        title: "Delete".to_string(),
                        identifier: "delete".to_string(),
                    },
                ],
                Some("file.txt".to_string()),
            )
            .unwrap();
        assert_eq!(rt.context_menus[&menu].preview.as_deref(), Some("file.txt"));
        rt.present_context_menu(menu).unwrap();
        assert!(rt.context_menus[&menu].presented);
        assert!(matches!(
            rt.commit_context_menu(menu, "share"),
            Err(UIKitError::InvalidState(_))
        ));
        rt.commit_context_menu(menu, "delete").unwrap();
        assert_eq!(
            rt.context_menus[&menu].committed.as_deref(),
            Some("delete")
        );
        assert!(!rt.context_menus[&menu].presented);
        assert!(matches!(
            rt.present_context_menu(ContextMenuId(999)),
            Err(UIKitError::UnknownContextMenu(_))
        ));
    }

    #[test]
    fn drag_and_drop_carries_items_to_the_drop_target() {
        let mut rt = UIKitRuntime::new();
        let view = rt
            .create_view("UIView", CGRect::new(0.0, 0.0, 200.0, 200.0))
            .unwrap();
        let drag = rt.create_drag_interaction(view).unwrap();
        let session = rt
            .begin_drag(drag, vec!["apple".to_string(), "banana".to_string()])
            .unwrap();
        assert_eq!(session, 0);
        assert_eq!(
            rt.drag_interactions[&drag].sessions[0],
            vec!["apple".to_string(), "banana".to_string()]
        );
        let drop = rt.create_drop_interaction(view).unwrap();
        assert_eq!(
            rt.propose_drop(drop, &[]).unwrap(),
            UIDropProposal::Forbidden
        );
        assert!(matches!(
            rt.perform_drop(drop, &["apple".to_string()]),
            Err(UIKitError::InvalidState(_))
        ));
        assert_eq!(
            rt.propose_drop(drop, &["apple".to_string()]).unwrap(),
            UIDropProposal::Copy
        );
        assert_eq!(
            rt.perform_drop(drop, &["apple".to_string()]).unwrap(),
            1
        );
        assert_eq!(
            rt.drop_interactions[&drop].received,
            vec!["apple".to_string()]
        );
        assert_eq!(
            rt.dispatch_value("UIDragInteraction", "isEnabled", drag.0 as u64, &[])
                .unwrap(),
            DispatchValue::Int(1)
        );
        assert_eq!(
            rt.dispatch_value(
                "UIDropInteraction",
                "allowsMoveOperation",
                drop.0 as u64,
                &[]
            )
            .unwrap(),
            DispatchValue::Int(1)
        );
    }

    #[test]
    fn accessibility_labels_traits_and_announcements() {
        let mut rt = UIKitRuntime::new();
        let button = rt
            .create_button(CGRect::new(0.0, 0.0, 80.0, 30.0), "Tap")
            .unwrap();
        assert_eq!(rt.accessibility_label(button), None);
        assert_eq!(rt.accessibility_traits(button), 0);
        rt.set_accessibility_label(button, "Tap to continue").unwrap();
        rt.set_accessibility_traits(
            button,
            accessibility_traits::BUTTON | accessibility_traits::HEADER,
        )
        .unwrap();
        assert_eq!(
            rt.accessibility_label(button),
            Some("Tap to continue")
        );
        assert_eq!(
            rt.accessibility_traits(button),
            accessibility_traits::BUTTON | accessibility_traits::HEADER
        );
        rt.announce("Button focused");
        rt.announce("Button pressed");
        assert_eq!(
            rt.announcements,
            vec!["Button focused".to_string(), "Button pressed".to_string()]
        );
        assert!(matches!(
            rt.set_accessibility_label(ViewId(999), "x"),
            Err(UIKitError::UnknownView(_))
        ));
    }

    #[test]
    fn trait_collection_defaults_and_changes() {
        let mut rt = UIKitRuntime::new();
        let traits = rt.trait_collection();
        assert_eq!(traits.horizontal_size_class, SizeClass::Compact);
        assert_eq!(traits.vertical_size_class, SizeClass::Regular);
        assert_eq!(traits.user_interface_style, UserInterfaceStyle::Light);
        assert_eq!(traits.preferred_content_size_category, "large");
        rt.set_user_interface_style(UserInterfaceStyle::Dark);
        assert_eq!(
            rt.trait_collection().user_interface_style,
            UserInterfaceStyle::Dark
        );
        rt.set_preferred_content_size_category("extraExtraLarge");
        assert_eq!(
            rt.trait_collection().preferred_content_size_category,
            "extraExtraLarge"
        );
        rt.set_trait_collection(UITraitCollection {
            horizontal_size_class: SizeClass::Regular,
            vertical_size_class: SizeClass::Regular,
            user_interface_style: UserInterfaceStyle::Light,
            preferred_content_size_category: "medium".to_string(),
        });
        assert_eq!(
            rt.trait_collection().horizontal_size_class,
            SizeClass::Regular
        );
    }

    #[test]
    fn table_view_selection_records_delegate_events() {
        let mut rt = UIKitRuntime::new();
        let table = rt
            .create_table(
                CGRect::new(0.0, 0.0, 390.0, 844.0),
                vec![
                    vec!["a".to_string(), "b".to_string()],
                    vec!["c".to_string()],
                ],
            )
            .unwrap();
        assert!(rt.set_table_header_title(table, 0, "First").unwrap());
        assert!(rt.set_table_footer_title(table, 1, "End").unwrap());
        assert!(!rt.set_table_header_title(table, 5, "Nope").unwrap());
        assert_eq!(rt.tables[&table].header_title(0), Some("First"));
        assert_eq!(rt.tables[&table].footer_title(1), Some("End"));
        let t = rt.tables.get_mut(&table).unwrap();
        assert!(t.select_row(0, 1));
        assert_eq!(t.selected, Some((0, 1)));
        assert_eq!(
            t.delegate_events,
            vec!["tableView:didSelectRowAtIndexPath: 0 1".to_string()]
        );
        assert!(!t.select_row(0, 9));
        assert!(t.will_display_cell(1, 0));
        assert_eq!(t.delegate_events.len(), 2);
        // Dispatch mirrors the direct calls.
        assert_eq!(
            rt.dispatch_value(
                "UITableView",
                "numberOfRowsInSection:",
                table.0 as u64,
                &[DispatchArg::Int(0)]
            )
            .unwrap(),
            DispatchValue::Int(2)
        );
    }

    #[test]
    fn table_view_editing_and_reuse_pool() {
        let mut rt = UIKitRuntime::new();
        let table = rt
            .create_table(
                CGRect::new(0.0, 0.0, 390.0, 844.0),
                vec![vec![
                    "a".to_string(),
                    "b".to_string(),
                    "c".to_string(),
                ]],
            )
            .unwrap();
        // Editing is off by default: mutations refuse.
        assert!(!rt.tables.get_mut(&table).unwrap().delete_row(0, 0));
        rt.set_table_editing(table, true).unwrap();
        let t = rt.tables.get_mut(&table).unwrap();
        assert!(t.delete_row(0, 0));
        assert_eq!(t.number_of_rows(0), Some(2));
        assert!(t.insert_row(0, 2, "d"));
        assert_eq!(t.cell_for_row(0, 2), Some("d"));
        assert!(t.move_row(0, 2, 0));
        assert_eq!(t.cell_for_row(0, 0), Some("d"));
        assert!(!t.delete_row(0, 9));
        // Reuse: a recycled cell comes back out.
        let first = t.dequeue_reusable_cell("Cell");
        let second = t.dequeue_reusable_cell("Cell");
        assert_ne!(first, second);
        t.recycle_cell("Cell", first);
        assert_eq!(t.dequeue_reusable_cell("Cell"), first);
        // Visible rows at 44pt: a 100pt viewport from y=44 shows
        // rows 1 and 2.
        let visible = t.visible_rows(100.0, 44.0);
        assert_eq!(visible, vec![(0, 1), (0, 2)]);
    }

    #[test]
    fn table_view_reload_with_replaces_data_source() {
        let mut rt = UIKitRuntime::new();
        let table = rt
            .create_table(
                CGRect::new(0.0, 0.0, 100.0, 100.0),
                vec![vec!["a".to_string()]],
            )
            .unwrap();
        let t = rt.tables.get_mut(&table).unwrap();
        t.select_row(0, 0);
        t.reload_with(vec![vec!["x".to_string(), "y".to_string()]]);
        assert_eq!(t.reload_count, 1);
        assert_eq!(t.selected, None);
        assert_eq!(t.number_of_rows(0), Some(2));
    }

    #[test]
    fn text_view_edits_and_records_delegate_events() {
        let mut rt = UIKitRuntime::new();
        let view = rt.create_text_view("hello", true).unwrap();
        assert_eq!(rt.text_views[&view].selected_range, (5, 0));
        rt.set_text_view_text(view, "hello world").unwrap();
        assert_eq!(
            rt.text_views[&view].delegate_events,
            vec!["textViewDidChange".to_string()]
        );
        // Setting the same text fires nothing.
        rt.set_text_view_text(view, "hello world").unwrap();
        assert_eq!(rt.text_views[&view].delegate_events.len(), 1);
        let tv = rt.text_views.get_mut(&view).unwrap();
        tv.begin_editing();
        tv.set_selected_range(6, 5);
        assert_eq!(tv.selected_range, (6, 5));
        tv.end_editing();
        assert_eq!(tv.delegate_events.len(), 3);
        // Dispatch mirrors the direct calls.
        assert_eq!(
            rt.dispatch_value("UITextView", "text", view.0 as u64, &[])
                .unwrap(),
            DispatchValue::Text("hello world".to_string())
        );
        rt.dispatch_value(
            "UITextView",
            "setEditable:",
            view.0 as u64,
            &[DispatchArg::Bool(false)],
        )
        .unwrap();
        assert!(!rt.text_views[&view].editable);
    }

    #[test]
    fn activity_indicator_starts_stops_and_hides() {
        let mut rt = UIKitRuntime::new();
        let spinner = rt
            .create_activity_indicator(ActivityIndicatorStyle::Large)
            .unwrap();
        assert!(!rt.activity_indicators[&spinner].animating);
        assert!(rt.activity_indicators[&spinner].is_hidden());
        rt.set_activity_indicator_animating(spinner, true).unwrap();
        assert!(rt.activity_indicators[&spinner].animating);
        assert!(!rt.activity_indicators[&spinner].is_hidden());
        rt.dispatch_value(
            "UIActivityIndicatorView",
            "stopAnimating",
            spinner.0 as u64,
            &[],
        )
        .unwrap();
        assert_eq!(
            rt.dispatch_value(
                "UIActivityIndicatorView",
                "isAnimating",
                spinner.0 as u64,
                &[]
            )
            .unwrap(),
            DispatchValue::Int(0)
        );
    }

    #[test]
    fn progress_view_clamps_and_counts_animated_sets() {
        let mut rt = UIKitRuntime::new();
        let bar = rt.create_progress_view(0.25).unwrap();
        rt.set_progress_view_progress(bar, 1.5, true).unwrap();
        assert_eq!(rt.progress_views[&bar].progress, 1.0);
        assert_eq!(rt.progress_views[&bar].animated_sets, 1);
        rt.set_progress_view_progress(bar, -1.0, false).unwrap();
        assert_eq!(rt.progress_views[&bar].progress, 0.0);
        assert_eq!(rt.progress_views[&bar].animated_sets, 1);
        assert_eq!(
            rt.dispatch_value("UIProgressView", "progress", bar.0 as u64, &[])
                .unwrap(),
            DispatchValue::Double(0.0)
        );
    }

    #[test]
    fn page_control_moves_and_hides_for_single_page() {
        let mut rt = UIKitRuntime::new();
        let control = rt.create_page_control(3).unwrap();
        assert!(rt.set_page_control_page(control, 2).unwrap());
        assert_eq!(rt.page_controls[&control].current_page, 2);
        assert_eq!(rt.page_controls[&control].value_changed_count, 1);
        assert!(!rt.set_page_control_page(control, 3).unwrap());
        assert_eq!(
            rt.dispatch_value(
                "UIPageControl",
                "numberOfPages",
                control.0 as u64,
                &[]
            )
            .unwrap(),
            DispatchValue::Int(3)
        );
        let single = rt.create_page_control(1).unwrap();
        rt.page_controls.get_mut(&single).unwrap().hides_for_single_page = true;
        assert!(rt.page_controls[&single].is_hidden());
    }

    #[test]
    fn search_bar_text_scope_and_cancel() {
        let mut rt = UIKitRuntime::new();
        let bar = rt
            .create_search_bar(
                "Search",
                vec!["All".to_string(), "Apps".to_string()],
            )
            .unwrap();
        rt.set_search_bar_text(bar, "termx").unwrap();
        let sb = rt.search_bars.get_mut(&bar).unwrap();
        assert!(sb.select_scope(1));
        assert!(!sb.select_scope(5));
        assert_eq!(
            sb.delegate_events,
            vec![
                "searchBar:textDidChange: termx".to_string(),
                "searchBar:selectedScopeButtonIndexDidChange: 1".to_string(),
            ]
        );
        sb.tap_search_button();
        sb.tap_cancel_button();
        assert_eq!(sb.text, "");
        assert_eq!(sb.delegate_events.len(), 4);
        assert_eq!(
            rt.dispatch_value(
                "UISearchBar",
                "placeholder",
                bar.0 as u64,
                &[]
            )
            .unwrap(),
            DispatchValue::Text("Search".to_string())
        );
    }
    #[test]
    #[test]
    fn visual_effect_view_blur_and_vibrancy() {
        let mut rt = UIKitRuntime::new();
        let frame = CGRect::new(0.0, 0.0, 390.0, 200.0);

        // Blur styles carry their nominal radius.
        assert_eq!(UIBlurEffectStyle::SystemThinMaterial.radius(), 15.0);
        assert_eq!(UIBlurEffectStyle::Dark.radius(), 30.0);
        let blur = UIVisualEffect::Blur(UIBlurEffect::new(UIBlurEffectStyle::Light));
        assert_eq!(blur.blur_style(), Some(UIBlurEffectStyle::Light));

        // Create with a blur effect: content view exists already.
        let view = rt
            .create_visual_effect_view(frame, Some(blur))
            .unwrap();
        let effect_view = rt.visual_effect_view(view).unwrap();
        assert_eq!(effect_view.blur_radius(), 30.0);
        let content = effect_view.content_view;
        assert_eq!(rt.view(content).unwrap().frame.width(), 390.0);
        assert!(rt.view(view).unwrap().subviews.contains(&content));

        // Swap to vibrancy, then clear the effect.
        let vibrancy = UIVisualEffect::Vibrancy(UIVibrancyEffect::new(UIBlurEffect::new(
            UIBlurEffectStyle::SystemMaterial,
        )));
        rt.set_visual_effect(view, Some(vibrancy)).unwrap();
        assert_eq!(rt.visual_effect_view(view).unwrap().blur_radius(), 20.0);
        rt.set_visual_effect(view, None).unwrap();
        assert_eq!(rt.visual_effect_view(view).unwrap().blur_radius(), 0.0);
        assert_eq!(
            rt.visual_effect_view(view).unwrap().effect, None
        );

        // Unknown views are a typed error, not a panic.
        let plain = rt
            .create_view("UIView", CGRect::new(0.0, 0.0, 10.0, 10.0))
            .unwrap();
        assert!(rt.set_visual_effect(plain, None).is_err());
        assert!(rt.visual_effect_view(plain).is_none());
    }

    #[test]
    fn toolbar_nav_bar_tab_bar_round_8() {
        let mut rt = UIKitRuntime::new();
        let frame = CGRect::new(0.0, 0.0, 390.0, 44.0);

        // Toolbar: 42 items, one disabled.
        let items: Vec<UIBarButtonItem> = (0..42)
            .map(|i| UIBarButtonItem::new(format!("Item {i}")))
            .collect();
        let toolbar = rt.create_toolbar(frame, items).unwrap();
        assert_eq!(rt.toolbars[&toolbar].items.len(), 42);
        assert_eq!(
            rt.tap_toolbar_item(toolbar, 0).unwrap(),
            Some("Item 0".to_string())
        );
        let mut disabled = UIBarButtonItem::new("Off");
        disabled.enabled = false;
        rt.set_toolbar_items(toolbar, vec![disabled]).unwrap();
        assert_eq!(rt.tap_toolbar_item(toolbar, 0).unwrap(), None);
        assert_eq!(rt.tap_toolbar_item(toolbar, 99).unwrap(), None);
        assert_eq!(rt.toolbars[&toolbar].tapped, vec!["Item 0".to_string()]);

        // System items and flexible space.
        let done = UIBarButtonItem::new_system(bar_button_system_item::DONE);
        assert_eq!(done.title, "Done");
        assert_eq!(done.system_item, Some(bar_button_system_item::DONE));
        let space = UIBarButtonItem::flexible_space();
        assert_eq!(
            space.system_item,
            Some(bar_button_system_item::FLEXIBLE_SPACE)
        );
        assert!(!space.enabled);
        let fixed = UIBarButtonItem::fixed_space(20.0);
        assert_eq!(fixed.width, 20.0);

        // Navigation bar: title and item stack.
        let nav = rt.create_navigation_bar(frame).unwrap();
        rt.set_navigation_bar_title(nav, "Inbox").unwrap();
        rt.push_navigation_item(nav, "Inbox").unwrap();
        rt.push_navigation_item(nav, "Message").unwrap();
        assert_eq!(rt.nav_bars[&nav].top_item(), Some("Message"));
        assert_eq!(rt.pop_navigation_item(nav).unwrap(), Some("Message".to_string()));
        assert_eq!(rt.nav_bars[&nav].top_item(), Some("Inbox"));
        assert_eq!(rt.pop_navigation_item(nav).unwrap(), Some("Inbox".to_string()));
        assert_eq!(rt.pop_navigation_item(nav).unwrap(), None);

        // Tab bar: items, badges, selection.
        let tab_items = vec![
            UITabBarItem::new("Home"),
            UITabBarItem::new("Search").with_badge("3"),
            UITabBarItem::new("Settings"),
        ];
        let tab_bar = rt.create_tab_bar(frame, tab_items).unwrap();
        assert_eq!(rt.tab_bars[&tab_bar].items.len(), 3);
        assert_eq!(rt.tab_bars[&tab_bar].items[1].badge, Some("3".to_string()));
        assert!(rt.select_tab_bar_item(tab_bar, 1).unwrap());
        assert_eq!(
            rt.tab_bars[&tab_bar].selected_title(),
            Some("Search")
        );
        assert!(!rt.select_tab_bar_item(tab_bar, 9).unwrap());
        assert!(rt
            .set_tab_bar_badge(tab_bar, 0, Some("1".to_string()))
            .unwrap());
        assert_eq!(rt.tab_bars[&tab_bar].items[0].badge, Some("1".to_string()));
        assert!(!rt.set_tab_bar_badge(tab_bar, 9, None).unwrap());

        // Tab bar controller items and badges ride along.
        let first = rt.create_controller("FirstViewController");
        let second = rt.create_controller("SecondViewController");
        let tab = rt
            .create_tab_bar_controller(vec![first, second])
            .unwrap();
        rt.set_tab_controller_items(
            tab,
            vec![UITabBarItem::new("One"), UITabBarItem::new("Two")],
        )
        .unwrap();
        assert!(rt
            .set_tab_controller_badge(tab, 1, Some("7".to_string()))
            .unwrap());
        assert_eq!(
            rt.tab_controllers[&tab].tab_items[1].badge,
            Some("7".to_string())
        );
        assert!(!rt.set_tab_controller_badge(tab, 5, None).unwrap());
    }

    #[test]
    fn cloud_sharing_reference_library_document_browser_round_8() {
        let mut rt = UIKitRuntime::new();

        // Cloud sharing: present, participants, dismiss, and a
        // share with no container refuses to present.
        let sharing = rt.create_cloud_sharing("Trip Photos").unwrap();
        rt.add_cloud_sharing_participant(sharing, "Ana").unwrap();
        rt.add_cloud_sharing_participant(sharing, "Bo").unwrap();
        assert!(rt.present_cloud_sharing(sharing).unwrap());
        assert!(rt.cloud_sharing[&sharing].presented);
        assert_eq!(rt.cloud_sharing[&sharing].participants.len(), 2);
        rt.cloud_sharing.get_mut(&sharing).unwrap().dismiss();
        assert!(!rt.cloud_sharing[&sharing].presented);
        rt.cloud_sharing.get_mut(&sharing).unwrap().available = false;
        assert!(!rt.present_cloud_sharing(sharing).unwrap());

        // Reference library: known terms define, unknown ones do not.
        let known = rt.create_reference_library("dyld").unwrap();
        assert!(rt.reference_libraries[&known].has_definition());
        assert!(rt.reference_libraries[&known]
            .definition
            .as_ref()
            .unwrap()
            .contains("dynamic linker"));
        let unknown = rt.create_reference_library("florp").unwrap();
        assert!(!rt.reference_libraries[&unknown].has_definition());
        assert!(rt.reference_libraries[&unknown].definition.is_none());

        // Document browser: add, open, create, delete.
        let browser = rt
            .create_document_browser(vec!["public.text".to_string()])
            .unwrap();
        rt.add_document_browser_document(browser, "notes.txt", "Documents/notes.txt", 512)
            .unwrap();
        rt.add_document_browser_document(browser, "plan.pdf", "Documents/plan.pdf", 4096)
            .unwrap();
        assert_eq!(rt.document_browsers[&browser].document_count(), 2);
        let opened = rt
            .open_document_browser_document(browser, 1)
            .unwrap()
            .unwrap();
        assert_eq!(opened.name, "plan.pdf");
        assert_eq!(rt.document_browsers[&browser].selected, Some(1));
        assert_eq!(rt.document_browsers[&browser].opened, vec!["plan.pdf"]);
        assert!(rt
            .open_document_browser_document(browser, 9)
            .unwrap()
            .is_none());
        let created = rt
            .create_document_browser_document(browser, "new.txt")
            .unwrap()
            .unwrap();
        assert_eq!(created.url, "Documents/new.txt");
        assert_eq!(rt.document_browsers[&browser].document_count(), 3);
        assert!(rt.delete_document_browser_document(browser, 0).unwrap());
        assert_eq!(rt.document_browsers[&browser].document_count(), 2);
        assert!(!rt.delete_document_browser_document(browser, 9).unwrap());
        rt.document_browsers.get_mut(&browser).unwrap().allows_create = false;
        assert!(rt
            .create_document_browser_document(browser, "no.txt")
            .unwrap()
            .is_none());
    }

    #[test]
    fn dispatch_round_8_toolbar_nav_tab_reference_browser() {
        let mut rt = UIKitRuntime::new();
        let frame = CGRect::new(0.0, 0.0, 390.0, 44.0);

        let toolbar = rt.create_toolbar(frame, Vec::new()).unwrap();
        rt.dispatch_value(
            "UIToolbar",
            "setTranslucent:",
            toolbar.0 as u64,
            &[DispatchArg::Bool(false)],
        )
        .unwrap();
        assert_eq!(
            rt.dispatch_value("UIToolbar", "isTranslucent", toolbar.0 as u64, &[])
                .unwrap(),
            DispatchValue::Int(0)
        );

        let nav = rt.create_navigation_bar(frame).unwrap();
        rt.dispatch_value(
            "UINavigationBar",
            "setTitle:",
            nav.0 as u64,
            &[DispatchArg::Text("Root".to_string())],
        )
        .unwrap();
        assert_eq!(rt.nav_bars[&nav].title, "Root");
        rt.push_navigation_item(nav, "Root").unwrap();
        // topItem is the navigation item object; its title
        // carries the pushed title.
        let top = rt
            .dispatch_value("UINavigationBar", "topItem", nav.0 as u64, &[])
            .unwrap();
        let DispatchValue::Object(top_item) = top else {
            panic!("topItem should be an object, got {top:?}");
        };
        assert_ne!(top_item, 0);
        assert_eq!(
            rt.dispatch_value("UINavigationItem", "title", top_item, &[])
                .unwrap(),
            DispatchValue::Text("Root".to_string())
        );

        let tab_bar = rt
            .create_tab_bar(
                frame,
                vec![UITabBarItem::new("A"), UITabBarItem::new("B")],
            )
            .unwrap();
        let items = rt
            .dispatch_value("UITabBar", "items", tab_bar.0 as u64, &[])
            .unwrap();
        let DispatchValue::Objects(items) = items else {
            panic!("items should be objects, got {items:?}");
        };
        assert_eq!(items.len(), 2);
        rt.dispatch_value(
            "UITabBar",
            "setSelectedItem:",
            tab_bar.0 as u64,
            &[DispatchArg::Object(items[1])],
        )
        .unwrap();
        assert_eq!(
            rt.dispatch_value("UITabBar", "selectedItem", tab_bar.0 as u64, &[])
                .unwrap(),
            DispatchValue::Object(items[1])
        );

        let library = rt.create_reference_library("swift").unwrap();
        assert_eq!(
            rt.dispatch_value(
                "UIReferenceLibraryViewController",
                "term",
                library.0 as u64,
                &[]
            )
            .unwrap(),
            DispatchValue::Text("swift".to_string())
        );
        assert_eq!(
            rt.dispatch_value(
                "UIReferenceLibraryViewController",
                "hasDefinition",
                library.0 as u64,
                &[]
            )
            .unwrap(),
            DispatchValue::Int(1)
        );

        let browser = rt.create_document_browser(Vec::new()).unwrap();
        rt.add_document_browser_document(browser, "a.txt", "Documents/a.txt", 10)
            .unwrap();
        assert_eq!(
            rt.dispatch_value(
                "UIDocumentBrowserViewController",
                "documentCount",
                browser.0 as u64,
                &[]
            )
            .unwrap(),
            DispatchValue::Int(1)
        );
    }

    #[test]
    fn compositional_layout_lays_out_42_items() {
        use NSCollectionLayoutDimension::{Absolute, FractionalWidth};
        let group = NSCollectionLayoutGroup {
            direction: NSCollectionLayoutGroupDirection::Horizontal,
            count: 3,
            item_size: NSCollectionLayoutSize::new(FractionalWidth(1.0), Absolute(44.0)),
            inter_item_spacing: 8.0,
        };
        let mut section = NSCollectionLayoutSection::new(group);
        section.inter_group_spacing = 8.0;
        section.header_height = 30.0;
        let layout = UICollectionViewCompositionalLayout::new(vec![section, section]);
        let (frames, height) = layout.layout_frames(&[21, 21], 390.0);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].len(), 21);
        assert_eq!(frames[1].len(), 21);
        // First item starts under the 30-point header.
        assert_eq!(frames[0][0], CGRect::new(0.0, 30.0, 124.666664, 44.0));
        // Three per row: the fourth item starts the second row.
        assert_eq!(frames[0][3].origin.y, 30.0 + 44.0 + 8.0);
        // 7 rows per section: 7*44 + 6*8 spacing, plus header.
        assert_eq!(height, 2.0 * (30.0 + 7.0 * 44.0 + 6.0 * 8.0));
    }

    #[test]
    fn compositional_vertical_group_stacks() {
        use NSCollectionLayoutDimension::Absolute;
        let group = NSCollectionLayoutGroup {
            direction: NSCollectionLayoutGroupDirection::Vertical,
            count: 2,
            item_size: NSCollectionLayoutSize::new(Absolute(100.0), Absolute(20.0)),
            inter_item_spacing: 4.0,
        };
        let frames = group.frames(CGPoint::new(10.0, 20.0), 390.0);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0], CGRect::new(10.0, 20.0, 100.0, 20.0));
        assert_eq!(frames[1], CGRect::new(10.0, 44.0, 100.0, 20.0));
        assert_eq!(group.height(390.0), 44.0);
    }

    #[test]
    fn diffable_data_source_diff() {
        let mut ds = UIDiffableDataSource::new();
        let mut first = DiffableSnapshot::new();
        first.append_sections(&["main"]);
        first.append_items("main", &["a", "b", "c"]);
        let diff = ds.apply(first);
        assert_eq!(diff.inserted_sections, vec!["main".to_string()]);
        assert_eq!(diff.inserted_items, vec!["a", "b", "c"]);
        assert!(diff.deleted_items.is_empty());

        let mut second = DiffableSnapshot::new();
        second.append_sections(&["main", "extra"]);
        second.append_items("main", &["b", "a", "d"]);
        second.append_items("extra", &["x"]);
        let diff = ds.apply(second);
        assert_eq!(diff.inserted_sections, vec!["extra".to_string()]);
        assert_eq!(diff.inserted_items, vec!["d", "x"]);
        assert_eq!(diff.deleted_items, vec!["c"]);
        assert_eq!(diff.moved_items, vec!["b", "a"]);
    }

    #[test]
    fn focus_engine_moves_and_clamps() {
        let mut engine = UIFocusEngine::new();
        engine.set_items(&["a", "b", "c", "d", "e", "f"], 3);
        assert_eq!(engine.focused_item(), Some("a"));
        assert!(engine.move_focus(FocusDirection::Right));
        assert_eq!(engine.focused_item(), Some("b"));
        assert!(engine.move_focus(FocusDirection::Down));
        assert_eq!(engine.focused_item(), Some("e"));
        assert!(engine.move_focus(FocusDirection::Left));
        assert_eq!(engine.focused_item(), Some("d"));
        assert!(engine.move_focus(FocusDirection::Up));
        assert_eq!(engine.focused_item(), Some("a"));
        // Up and left at the top-left corner do not move.
        assert!(!engine.move_focus(FocusDirection::Up));
        assert!(!engine.move_focus(FocusDirection::Left));
        assert_eq!(engine.focused_item(), Some("a"));
        assert_eq!(engine.focus_log.len(), 4);
    }

    #[test]
    fn pointer_interaction_hover_and_leave() {
        let mut pointer = UIPointerInteraction::new();
        pointer.hover("cell-3", PointerStyle::Lift);
        assert_eq!(pointer.hovered_item(), Some("cell-3"));
        assert_eq!(pointer.style, Some(PointerStyle::Lift));
        pointer.hover("cell-4", PointerStyle::Hover);
        assert_eq!(pointer.hovered_item(), Some("cell-4"));
        pointer.leave();
        assert_eq!(pointer.hovered_item(), None);
        assert_eq!(pointer.style, None);
        assert_eq!(
            pointer.hover_log,
            vec!["hover: cell-3", "hover: cell-4", "leave: cell-4"]
        );
    }

    /// Selectors whose behavior only exists through guest
    /// code the bridge runs (blocks, data-source IMPs). The
    /// host handlers queue the work; the audit cannot run
    /// guest code, so these are exempt by name.
    const BRIDGE_ONLY_SELECTORS: &[&str] = &[
        // Rendering into a guest-provided context happens in
        // the bridge's drawRect: delivery.
        "drawRect:forViewPrintFormatter:",
    ];

    fn parse_dummy_type(chars: &[char], pos: &mut usize) -> String {
        while *pos < chars.len() && chars[*pos] == ' ' {
            *pos += 1;
        }
        if *pos >= chars.len() {
            return String::new();
        }
        let start = *pos;
        match chars[*pos] {
            '{' | '(' | '[' => {
                let open = chars[*pos];
                let close = match open {
                    '{' => '}',
                    '(' => ')',
                    _ => ']',
                };
                let mut depth = 0usize;
                while *pos < chars.len() {
                    if chars[*pos] == open {
                        depth += 1;
                    } else if chars[*pos] == close {
                        depth -= 1;
                        if depth == 0 {
                            *pos += 1;
                            break;
                        }
                    }
                    *pos += 1;
                }
            }
            '^' => {
                *pos += 1;
                let _ = parse_dummy_type(chars, pos);
            }
            'r' | 'n' | 'N' | 'o' | 'O' | 'R' | 'V' => {
                *pos += 1;
                return parse_dummy_type(chars, pos);
            }
            '@' => {
                *pos += 1;
                if *pos < chars.len() && chars[*pos] == '?' {
                    *pos += 1;
                } else if *pos < chars.len() && chars[*pos] == '"' {
                    *pos += 1;
                    while *pos < chars.len() && chars[*pos] != '"' {
                        *pos += 1;
                    }
                    *pos += 1;
                }
            }
            'b' => {
                *pos += 1;
                while *pos < chars.len() && chars[*pos].is_ascii_digit() {
                    *pos += 1;
                }
            }
            _ => {
                *pos += 1;
            }
        }
        chars[start..*pos].iter().collect()
    }

    fn dummy_args(types: &str) -> Vec<DispatchArg> {
        let chars: Vec<char> = types.chars().collect();
        let mut pos = 0usize;
        let _ = parse_dummy_type(&chars, &mut pos); // return
        let _ = parse_dummy_type(&chars, &mut pos); // self
        let _ = parse_dummy_type(&chars, &mut pos); // _cmd
        let mut args = Vec::new();
        while pos < chars.len() {
            let enc = parse_dummy_type(&chars, &mut pos);
            if enc.is_empty() {
                break;
            }
            args.push(match enc.chars().next() {
                Some('@') => DispatchArg::Object(0),
                Some('#') => DispatchArg::Text("UIView".to_string()),
                Some(':') => DispatchArg::Text("description".to_string()),
                Some('c' | 'B') => DispatchArg::Bool(false),
                Some('f' | 'd') => DispatchArg::Number(1.0),
                Some('*') => DispatchArg::Text(String::new()),
                Some('^') => DispatchArg::Object(0),
                Some('{') => {
                    if enc.contains("NSRange") {
                        DispatchArg::Range(0, 0)
                    } else if enc.contains("CGPoint") || enc.contains("UIOffset") || enc.contains("CGVector") {
                        DispatchArg::Point(coregraphics::CGPoint::new(0.0, 0.0))
                    } else if enc.contains("CGSize") {
                        DispatchArg::Size(CGSize::new(100.0, 100.0))
                    } else if enc.contains("CGRect") {
                        DispatchArg::Rect(CGRect::new(0.0, 0.0, 100.0, 100.0))
                    } else if enc.contains("CGAffineTransform") {
                        DispatchArg::Transform([1.0, 0.0, 0.0, 1.0, 0.0, 0.0])
                    } else if enc.contains("EdgeInsets") {
                        DispatchArg::Insets(0.0, 0.0, 0.0, 0.0)
                    } else {
                        DispatchArg::Rect(CGRect::new(0.0, 0.0, 0.0, 0.0))
                    }
                }
                _ => DispatchArg::Int(0),
            });
        }
        args
    }

    fn audit_receiver(rt: &mut UIKitRuntime, class: &str) -> Option<u64> {
        match class {
            "UIApplication" => Some(wave2::misc::APP_HANDLE),
            "UIDevice" => Some(wave2::misc::DEVICE_HANDLE),
            "UIScreen" => Some(MAIN_SCREEN_HANDLE),
            "UIPasteboard" => Some(wave2::misc::GENERAL_PASTEBOARD_HANDLE),
            "UIColor" => Some(rt.register_color(CGColor::black())),
            "UIFont" => Some(rt.register_font(CGFont::styled(".SFUI-Regular", 17.0, 0.0, false, false, false))),
            "UIImage" => {
                let image = coregraphics::CGImage::new(1, 1, vec![0, 0, 0, 255]).ok()?;
                Some(rt.register_image(wave2::ImageState {
                    image,
                    scale: 1.0,
                    orientation: 0,
                    rendering_mode: 0,
                    cap_insets: (0.0, 0.0, 0.0, 0.0),
                    resizing_mode: 0,
                    alignment_insets: (0.0, 0.0, 0.0, 0.0),
                    symbol: None,
                    tint: None,
                    name: String::new(),
                }))
            }
            _ => rt.alloc_object(class).ok(),
        }
    }

    #[test]
    fn wave2_declaration_honesty_audit() {
        let mut rt = UIKitRuntime::new();
        let classes: Vec<(String, Vec<(String, String)>)> = rt
            .objc
            .classes
            .iter()
            .map(|c| {
                (
                    c.name.clone(),
                    c.methods
                        .iter()
                        .map(|m| (m.name.clone(), m.types.clone()))
                        .collect(),
                )
            })
            .collect();
        let mut unimplemented: Vec<String> = Vec::new();
        for (class, methods) in &classes {
            for (selector, types) in methods {
                if BRIDGE_ONLY_SELECTORS.contains(&selector.as_str()) {
                    continue;
                }
                let args = dummy_args(types);
                let unimplemented_err = |e: &UIKitError| {
                    matches!(
                        e,
                        UIKitError::UnsupportedDispatch { .. }
                            | UIKitError::UnknownSelector(_)
                    )
                };
                let instance_ok = match audit_receiver(&mut rt, class) {
                    Some(receiver) => match rt.dispatch_value(class, selector, receiver, &args) {
                        Ok(_) => true,
                        Err(e) => !unimplemented_err(&e),
                    },
                    None => false,
                };
                let class_ok = match rt.dispatch_class(class, selector, &args) {
                    Ok(_) => true,
                    Err(e) => !unimplemented_err(&e),
                };
                if !instance_ok && !class_ok {
                    unimplemented.push(format!("{class} {selector}"));
                }
            }
        }
        assert!(
            unimplemented.is_empty(),
            "declared but unimplemented selectors:\n{}",
            unimplemented.join("\n")
        );
    }

}

/// Integration proof. AArch64 only: the trampoline is compiled out
/// on x86_64, and this test is excluded there.
#[cfg(all(test, target_arch = "aarch64"))]
mod integration {
    use super::*;
    use guest_memory::RealMapping;
    use image::GenericImageView;
    use native_executor::{enter_guest, GuestState};

    const GUEST_42: &[u8] = &[0x40, 0x05, 0x80, 0xd2, 0xc0, 0x03, 0x5f, 0xd6];

    #[test]
    fn window_label_button_draw_animate_returns_42() {
        let mut rt = UIKitRuntime::new();
        let root = rt
            .create_view("UIView", CGRect::new(0.0, 0.0, 200.0, 200.0))
            .unwrap();
        rt.view_mut(root).unwrap().background_color = Some(CGColor::white());
        let label = rt
            .create_label(CGRect::new(10.0, 10.0, 100.0, 30.0), "Hello", 17.0)
            .unwrap();
        rt.view_mut(label).unwrap().background_color = Some(CGColor::red());
        let button = rt
            .create_button(CGRect::new(10.0, 50.0, 80.0, 30.0), "Tap")
            .unwrap();
        rt.add_subview(root, label).unwrap();
        rt.add_subview(root, button).unwrap();
        rt.dispatch("UIButton", "press", button.0 as u64, &[])
            .unwrap();
        assert_eq!(rt.buttons[&button].tap_count, 1);

        let vc = rt.create_controller("MainViewController");
        rt.controllers.get_mut(&vc).unwrap().load_view(root);
        let window = rt.create_window();
        let lifecycle = rt.make_key_and_visible(window, vc).unwrap();
        assert_eq!(
            lifecycle,
            vec!["viewDidLoad", "viewWillAppear", "viewDidAppear"]
        );

        let mut ctx = CGContext::new(200, 200).unwrap();
        ctx.clear(CGColor::black());
        rt.draw_view(root, &mut ctx).unwrap();
        assert_eq!(ctx.pixel(50, 20), Some([255, 0, 0, 255]));
        assert_eq!(ctx.pixel(190, 190), Some([255, 255, 255, 255]));

        rt.view_mut(label).unwrap().layer.set_opacity(0.0);
        let end = rt.animate_opacity(label, 0.0, 1.0, 0.25, 1.0).unwrap();
        assert_eq!(end, 1.0);

        let exec = RealMapping::new_exec(GUEST_42).unwrap();
        let stack = RealMapping::new_stack(64 * 1024).unwrap();
        let top = stack.as_ptr() as u64 + stack.len() as u64;
        let mut state = GuestState {
            regs: [0; 31],
            sp: top,
            pc: exec.as_ptr() as u64,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        let ret = enter_guest(&mut state).expect("guest code runs");
        assert_eq!(ret, 42);
    }

    #[test]
    fn split_view_page_view_photo_edit_returns_42() {
        let mut rt = UIKitRuntime::new();

        // Split view: the master is a table with 42 rows.
        let rows: Vec<String> = (0..42).map(|i| format!("Item {i}")).collect();
        let table = rt
            .create_table(CGRect::new(0.0, 0.0, 320.0, 800.0), vec![rows])
            .unwrap();
        let master = rt.create_controller("MasterViewController");
        rt.controllers.get_mut(&master).unwrap().load_view(table);
        let detail = rt.create_controller("DetailViewController");
        let split = rt
            .create_split_view_controller(Some(master), Some(detail))
            .unwrap();
        let total_rows: usize = rt.tables[&table]
            .sections
            .iter()
            .map(|section| section.len())
            .sum();
        assert_eq!(total_rows, 42);
        assert_eq!(
            rt.split_controllers[&split].visible_controllers().len(),
            2
        );

        // Page view: 42 pages, turn to page 21.
        let pages: Vec<ControllerId> = (0..42)
            .map(|i| rt.create_controller(&format!("Page{i}ViewController")))
            .collect();
        let pager = rt
            .create_page_view_controller(
                pages,
                PageTransitionStyle::Scroll,
                PageNavigationOrientation::Horizontal,
            )
            .unwrap();
        assert!(rt.turn_page(pager, 21).unwrap());
        assert_eq!(rt.page_controllers[&pager].current, 21);

        // Photo edit: a 42x42 image cropped to 21x21.
        let mut library = photos::PHPhotoLibrary::new();
        library.request_authorization();
        let image = photos::UIImage::solid(42, 42, [7, 7, 7, 255]);
        let id = library.save_image(image).unwrap();
        let edited = library
            .edit_asset(
                id,
                &[photos::editing::EditTransform::Crop {
                    x: 0,
                    y: 0,
                    width: 21,
                    height: 21,
                }],
            )
            .unwrap();
        assert_eq!(edited.width, 21);

        assert_eq!(rt.page_controllers[&pager].current as u32 + edited.width, 42);
    }


    #[test]
    fn render_swizzle_kvo_returns_42() {
        let mut rt = UIKitRuntime::new();
        let root = rt
            .create_view("UIView", CGRect::new(0.0, 0.0, 200.0, 200.0))
            .unwrap();
        rt.view_mut(root).unwrap().background_color = Some(CGColor::white());
        let label = rt
            .create_label(CGRect::new(10.0, 10.0, 100.0, 30.0), "Hello", 17.0)
            .unwrap();
        rt.view_mut(label).unwrap().background_color = Some(CGColor::red());
        let button = rt
            .create_button(CGRect::new(10.0, 50.0, 80.0, 30.0), "Tap")
            .unwrap();
        rt.add_subview(root, label).unwrap();
        rt.add_subview(root, button).unwrap();
        let vc = rt.create_controller("MainViewController");
        rt.controllers.get_mut(&vc).unwrap().load_view(root);
        let window = rt.create_window();
        rt.make_key_and_visible(window, vc).unwrap();

        // Render the window to a PNG and check the label pixel.
        let path = std::env::temp_dir().join("ios-runtime-m15-integration.png");
        let (w, h) = rt.render_window_to_png(window, 200, 200, &path).unwrap();
        assert_eq!((w, h), (200, 200));
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        let decoded = image::load_from_memory(&bytes).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (200, 200));
        assert_eq!(decoded.get_pixel(60, 25), image::Rgba([255, 0, 0, 255]));
        let _ = std::fs::remove_file(&path);

        // Swizzle two methods on a synthetic class.
        rt.objc.register_class("SwizzleTarget", None);
        let method = |name: &str, imp: u64| ObjCMethod {
            name: name.to_string(),
            types: "v@:".to_string(),
            imp,
            sel_ptr: 0,
        };
        rt.objc
            .add_category(
                "SwizzleTarget",
                vec![method("first", 0x5000), method("second", 0x6000)],
            )
            .unwrap();
        rt.objc
            .exchange_implementations("SwizzleTarget", "first", "second")
            .unwrap();
        let class = rt.objc.class_id("SwizzleTarget").unwrap();
        let sel = rt.objc.selector_id("first").unwrap();
        assert_eq!(rt.objc.lookup_method(class, sel).unwrap().imp, 0x6000);

        // KVO: one change fires exactly one notification.
        rt.objc.add_observer(0x100, "count", 7);
        rt.objc
            .set_observed_value(0x100, "count", objc_runtime::KvoValue::Int(42));
        let notes = rt.objc.take_notifications();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].observer, 7);
        assert_eq!(notes[0].new, objc_runtime::KvoValue::Int(42));

        let exec = RealMapping::new_exec(GUEST_42).unwrap();
        let stack = RealMapping::new_stack(64 * 1024).unwrap();
        let top = stack.as_ptr() as u64 + stack.len() as u64;
        let mut state = GuestState {
            regs: [0; 31],
            sp: top,
            pc: exec.as_ptr() as u64,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        let ret = enter_guest(&mut state).expect("guest code runs");
        assert_eq!(ret, 42);
    }


}
