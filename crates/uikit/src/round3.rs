// UIKit round 14: view controllers round 3, views round 3, controls
// round 3, gestures round 3, animations round 3, layout round 3,
// accessibility round 3, traits round 3. These are host-side records
// of UIKit behaviour; no guest code runs here.

use crate::{GestureKind, SizeClass, UITraitCollection, UserInterfaceStyle, ViewId};
use coregraphics::{CGPoint, CGRect};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Round3Error {
    UnknownView(ViewId),
    UnknownController(u32),
    InvalidTransition(String),
    Unsatisfiable(String),
}

impl std::fmt::Display for Round3Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Round3Error::UnknownView(v) => write!(f, "unknown view {}", v.0),
            Round3Error::UnknownController(c) => write!(f, "unknown controller {c}"),
            Round3Error::InvalidTransition(s) => write!(f, "invalid transition: {s}"),
            Round3Error::Unsatisfiable(s) => write!(f, "unsatisfiable: {s}"),
        }
    }
}

impl std::error::Error for Round3Error {}

pub type Round3Result<T> = Result<T, Round3Error>;

// ---------- view controllers round 3 ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControllerLifecycle {
    NotLoaded,
    Loaded,
    Appearing,
    Visible,
    Disappearing,
    Gone,
}

#[derive(Debug, Clone)]
pub struct ControllerRecord {
    pub id: u32,
    pub title: String,
    pub lifecycle: ControllerLifecycle,
    pub children: Vec<u32>,
    pub presented: Option<u32>,
    pub events: Vec<String>,
}

#[derive(Debug, Default)]
pub struct ControllerStack {
    next: u32,
    controllers: HashMap<u32, ControllerRecord>,
    order: Vec<u32>,
}

impl ControllerStack {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn create(&mut self, title: &str) -> u32 {
        self.next += 1;
        let id = self.next;
        self.controllers.insert(
            id,
            ControllerRecord {
                id,
                title: title.to_string(),
                lifecycle: ControllerLifecycle::NotLoaded,
                children: vec![],
                presented: None,
                events: vec![],
            },
        );
        self.order.push(id);
        id
    }

    fn record(&mut self, id: u32) -> Round3Result<&mut ControllerRecord> {
        self.controllers
            .get_mut(&id)
            .ok_or(Round3Error::UnknownController(id))
    }

    pub fn load_view(&mut self, id: u32) -> Round3Result<()> {
        let rec = self.record(id)?;
        if rec.lifecycle != ControllerLifecycle::NotLoaded {
            return Err(Round3Error::InvalidTransition(format!(
                "controller {id} already loaded"
            )));
        }
        rec.lifecycle = ControllerLifecycle::Loaded;
        rec.events.push("viewDidLoad".to_string());
        Ok(())
    }

    pub fn appear(&mut self, id: u32) -> Round3Result<()> {
        let rec = self.record(id)?;
        if !matches!(
            rec.lifecycle,
            ControllerLifecycle::Loaded | ControllerLifecycle::Gone
        ) {
            return Err(Round3Error::InvalidTransition(format!(
                "controller {id} cannot appear from {:?}",
                rec.lifecycle
            )));
        }
        rec.lifecycle = ControllerLifecycle::Visible;
        rec.events.push("viewWillAppear".to_string());
        rec.events.push("viewDidAppear".to_string());
        Ok(())
    }

    pub fn disappear(&mut self, id: u32) -> Round3Result<()> {
        let rec = self.record(id)?;
        if rec.lifecycle != ControllerLifecycle::Visible {
            return Err(Round3Error::InvalidTransition(format!(
                "controller {id} cannot disappear from {:?}",
                rec.lifecycle
            )));
        }
        rec.lifecycle = ControllerLifecycle::Gone;
        rec.events.push("viewWillDisappear".to_string());
        rec.events.push("viewDidDisappear".to_string());
        Ok(())
    }

    pub fn add_child(&mut self, parent: u32, child: u32) -> Round3Result<()> {
        if !self.controllers.contains_key(&child) {
            return Err(Round3Error::UnknownController(child));
        }
        self.record(parent)?.children.push(child);
        Ok(())
    }

    pub fn present(&mut self, presenter: u32, presented: u32) -> Round3Result<()> {
        if !self.controllers.contains_key(&presented) {
            return Err(Round3Error::UnknownController(presented));
        }
        let rec = self.record(presenter)?;
        if rec.presented.is_some() {
            return Err(Round3Error::InvalidTransition(format!(
                "controller {presenter} already presenting"
            )));
        }
        rec.presented = Some(presented);
        Ok(())
    }

    pub fn dismiss(&mut self, presenter: u32) -> Round3Result<u32> {
        let rec = self.record(presenter)?;
        rec.presented
            .take()
            .ok_or(Round3Error::InvalidTransition(format!(
                "controller {presenter} presenting nothing"
            )))
    }

    pub fn controller(&self, id: u32) -> Option<&ControllerRecord> {
        self.controllers.get(&id)
    }

    pub fn visible(&self) -> Vec<u32> {
        self.order
            .iter()
            .copied()
            .filter(|id| {
                self.controllers
                    .get(id)
                    .map(|c| c.lifecycle == ControllerLifecycle::Visible)
                    .unwrap_or(false)
            })
            .collect()
    }
}

// ---------- views round 3: hierarchy, hit testing, responder chain ----------

#[derive(Debug, Default)]
pub struct ViewHierarchy {
    frames: HashMap<ViewId, CGRect>,
    children: HashMap<ViewId, Vec<ViewId>>,
    parent: HashMap<ViewId, ViewId>,
    hidden: HashMap<ViewId, bool>,
    first_responder: Option<ViewId>,
}

impl ViewHierarchy {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_view(&mut self, id: ViewId, frame: CGRect, parent: Option<ViewId>) {
        self.frames.insert(id, frame);
        self.hidden.insert(id, false);
        if let Some(p) = parent {
            self.children.entry(p).or_default().push(id);
            self.parent.insert(id, p);
        }
    }

    pub fn set_hidden(&mut self, id: ViewId, hidden: bool) -> Round3Result<()> {
        if !self.frames.contains_key(&id) {
            return Err(Round3Error::UnknownView(id));
        }
        self.hidden.insert(id, hidden);
        Ok(())
    }

    pub fn ancestors(&self, id: ViewId) -> Vec<ViewId> {
        let mut out = vec![];
        let mut cur = self.parent.get(&id).copied();
        while let Some(p) = cur {
            out.push(p);
            cur = self.parent.get(&p).copied();
        }
        out
    }

    /// Frontmost visible view containing the point, searching
    /// children in reverse (last added is frontmost).
    pub fn hit_test(&self, root: ViewId, point: CGPoint) -> Option<ViewId> {
        if self.hidden.get(&root).copied().unwrap_or(true) {
            return None;
        }
        let frame = self.frames.get(&root)?;
        if !frame.contains(point) {
            return None;
        }
        if let Some(children) = self.children.get(&root) {
            for child in children.iter().rev() {
                if let Some(hit) = self.hit_test(*child, point) {
                    return Some(hit);
                }
            }
        }
        Some(root)
    }

    pub fn make_first_responder(&mut self, id: ViewId) -> Round3Result<()> {
        if !self.frames.contains_key(&id) {
            return Err(Round3Error::UnknownView(id));
        }
        self.first_responder = Some(id);
        Ok(())
    }

    pub fn resign_first_responder(&mut self) -> Option<ViewId> {
        self.first_responder.take()
    }

    pub fn first_responder(&self) -> Option<ViewId> {
        self.first_responder
    }

    pub fn responder_chain(&self, id: ViewId) -> Vec<ViewId> {
        let mut chain = vec![id];
        chain.extend(self.ancestors(id));
        chain
    }
}

// ---------- controls round 3: state machine ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ControlState {
    pub enabled: bool,
    pub selected: bool,
    pub highlighted: bool,
}

impl ControlState {
    pub fn new() -> Self {
        Self {
            enabled: true,
            selected: false,
            highlighted: false,
        }
    }

    pub fn is_interactive(&self) -> bool {
        self.enabled && !self.highlighted
    }
}

#[derive(Debug, Default)]
pub struct ControlRegistry {
    states: HashMap<ViewId, ControlState>,
    actions: HashMap<ViewId, Vec<(u64, String, u64)>>,
    fired: Vec<(ViewId, u64, String)>,
}

impl ControlRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, view: ViewId) {
        self.states.entry(view).or_insert_with(ControlState::new);
    }

    pub fn set_state(&mut self, view: ViewId, state: ControlState) -> Round3Result<()> {
        if !self.states.contains_key(&view) {
            return Err(Round3Error::UnknownView(view));
        }
        self.states.insert(view, state);
        Ok(())
    }

    pub fn state(&self, view: ViewId) -> Round3Result<ControlState> {
        self.states
            .get(&view)
            .copied()
            .ok_or(Round3Error::UnknownView(view))
    }

    pub fn add_target(&mut self, view: ViewId, target: u64, action: &str, events: u64) {
        self.register(view);
        self.actions
            .entry(view)
            .or_default()
            .push((target, action.to_string(), events));
    }

    /// Fires every target registered for these events. A disabled
    /// control fires nothing.
    pub fn fire(&mut self, view: ViewId, events: u64) -> Round3Result<usize> {
        let state = self.state(view)?;
        if !state.enabled {
            return Ok(0);
        }
        let targets = self.actions.get(&view).cloned().unwrap_or_default();
        let mut fired = 0;
        for (target, action, mask) in targets {
            if mask & events != 0 {
                self.fired.push((view, target, action));
                fired += 1;
            }
        }
        Ok(fired)
    }

    pub fn fired_log(&self) -> &[(ViewId, u64, String)] {
        &self.fired
    }
}

// ---------- gestures round 3: recognition policy ----------

#[derive(Debug, Clone)]
pub struct GesturePolicy {
    pub view: ViewId,
    pub kind: GestureKind,
    pub taps_required: u32,
    pub touches_required: u32,
    pub simultaneous_with: Vec<ViewId>,
    pub require_to_fail: Vec<ViewId>,
    pub recognized: bool,
}

#[derive(Debug, Default)]
pub struct GestureSet {
    policies: HashMap<ViewId, GesturePolicy>,
}

impl GestureSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, view: ViewId, kind: GestureKind) {
        self.policies.insert(
            view,
            GesturePolicy {
                view,
                kind,
                taps_required: 1,
                touches_required: 1,
                simultaneous_with: vec![],
                require_to_fail: vec![],
                recognized: false,
            },
        );
    }

    pub fn set_taps_required(&mut self, view: ViewId, taps: u32) -> Round3Result<()> {
        self.policies
            .get_mut(&view)
            .ok_or(Round3Error::UnknownView(view))?
            .taps_required = taps;
        Ok(())
    }

    pub fn allow_simultaneous(&mut self, view: ViewId, other: ViewId) -> Round3Result<()> {
        self.policies
            .get_mut(&view)
            .ok_or(Round3Error::UnknownView(view))?
            .simultaneous_with
            .push(other);
        Ok(())
    }

    pub fn require_failure_of(&mut self, view: ViewId, other: ViewId) -> Round3Result<()> {
        self.policies
            .get_mut(&view)
            .ok_or(Round3Error::UnknownView(view))?
            .require_to_fail
            .push(other);
        Ok(())
    }

    /// A gesture recognizes only when every gesture it requires to
    /// fail has not recognized.
    pub fn recognize(&mut self, view: ViewId, taps: u32, touches: u32) -> Round3Result<bool> {
        let policy = self
            .policies
            .get(&view)
            .ok_or(Round3Error::UnknownView(view))?;
        if taps < policy.taps_required || touches < policy.touches_required {
            return Ok(false);
        }
        for other in &policy.require_to_fail {
            if self
                .policies
                .get(other)
                .map(|p| p.recognized)
                .unwrap_or(false)
            {
                return Ok(false);
            }
        }
        self.policies.get_mut(&view).unwrap().recognized = true;
        Ok(true)
    }

    pub fn recognized(&self, view: ViewId) -> bool {
        self.policies.get(&view).map(|p| p.recognized).unwrap_or(false)
    }
}

// ---------- animations round 3 ----------

#[derive(Debug, Clone, PartialEq)]
pub struct KeyframeAnimation {
    pub key: String,
    pub values: Vec<f64>,
    pub key_times: Vec<f64>,
    pub duration: f64,
    pub completions: u32,
}

impl KeyframeAnimation {
    pub fn new(key: &str, values: Vec<f64>, duration: f64) -> Round3Result<Self> {
        if values.is_empty() || duration <= 0.0 {
            return Err(Round3Error::Unsatisfiable(
                "keyframe animation needs values and a positive duration".to_string(),
            ));
        }
        let n = values.len();
        let key_times: Vec<f64> = (0..n).map(|i| i as f64 / (n - 1).max(1) as f64).collect();
        Ok(Self {
            key: key.to_string(),
            values,
            key_times,
            duration,
            completions: 0,
        })
    }

    /// Linear interpolation between keyframes at normalized time t.
    pub fn value_at(&self, t: f64) -> f64 {
        let t = t.clamp(0.0, 1.0);
        if self.values.len() == 1 {
            return self.values[0];
        }
        for w in 0..self.values.len() - 1 {
            let t0 = self.key_times[w];
            let t1 = self.key_times[w + 1];
            if t >= t0 && t <= t1 {
                let frac = if t1 > t0 { (t - t0) / (t1 - t0) } else { 0.0 };
                return self.values[w] + (self.values[w + 1] - self.values[w]) * frac;
            }
        }
        *self.values.last().unwrap()
    }

    pub fn complete(&mut self) {
        self.completions += 1;
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringParams {
    pub mass: f64,
    pub stiffness: f64,
    pub damping: f64,
}

impl SpringParams {
    /// Underdamped closed-form position at time t for a unit step.
    pub fn position_at(&self, t: f64) -> f64 {
        let omega = (self.stiffness / self.mass).sqrt();
        let zeta = self.damping / (2.0 * (self.stiffness * self.mass).sqrt());
        if zeta >= 1.0 {
            return 1.0 - (-omega * t).exp();
        }
        let wd = omega * (1.0 - zeta * zeta).sqrt();
        let envelope = (-zeta * omega * t).exp();
        1.0 - envelope * ((wd * t).cos() + zeta / (1.0 - zeta * zeta).sqrt() * (wd * t).sin())
    }
}

// ---------- layout round 3: anchors and constraints ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Anchor {
    Leading,
    Trailing,
    Top,
    Bottom,
    Width,
    Height,
    CenterX,
    CenterY,
}

#[derive(Debug, Clone)]
pub struct LayoutConstraint {
    pub view: ViewId,
    pub anchor: Anchor,
    pub constant: f32,
    pub active: bool,
}

#[derive(Debug)]
pub struct LayoutEngine {
    constraints: Vec<LayoutConstraint>,
    frames: HashMap<ViewId, CGRect>,
    safe_area: CGRect,
}

impl LayoutEngine {
    pub fn new(safe_area: CGRect) -> Self {
        Self {
            constraints: vec![],
            frames: HashMap::new(),
            safe_area,
        }
    }

    pub fn set_frame(&mut self, view: ViewId, frame: CGRect) {
        self.frames.insert(view, frame);
    }

    pub fn add_constraint(&mut self, constraint: LayoutConstraint) {
        self.constraints.push(constraint);
    }

    /// Applies active width/height/leading/top constants; returns
    /// the views whose frame changed.
    pub fn solve(&mut self) -> Vec<ViewId> {
        let mut changed = vec![];
        for c in self.constraints.iter().filter(|c| c.active) {
            if let Some(frame) = self.frames.get_mut(&c.view) {
                let before = *frame;
                match c.anchor {
                    Anchor::Width => frame.size.width = c.constant,
                    Anchor::Height => frame.size.height = c.constant,
                    Anchor::Leading => frame.origin.x = self.safe_area.origin.x + c.constant,
                    Anchor::Top => frame.origin.y = self.safe_area.origin.y + c.constant,
                    Anchor::Trailing => {
                        frame.origin.x = self.safe_area.origin.x + self.safe_area.size.width
                            - frame.size.width
                            - c.constant
                    }
                    Anchor::Bottom => {
                        frame.origin.y = self.safe_area.origin.y + self.safe_area.size.height
                            - frame.size.height
                            - c.constant
                    }
                    Anchor::CenterX => {
                        frame.origin.x = self.safe_area.origin.x
                            + (self.safe_area.size.width - frame.size.width) / 2.0
                            + c.constant
                    }
                    Anchor::CenterY => {
                        frame.origin.y = self.safe_area.origin.y
                            + (self.safe_area.size.height - frame.size.height) / 2.0
                            + c.constant
                    }
                }
                if *frame != before {
                    changed.push(c.view);
                }
            }
        }
        changed
    }

    pub fn frame(&self, view: ViewId) -> Option<CGRect> {
        self.frames.get(&view).copied()
    }
}

// ---------- accessibility round 3 ----------

#[derive(Debug, Clone)]
pub struct AccessibilityElement {
    pub view: ViewId,
    pub label: String,
    pub traits: u64,
    pub value: Option<String>,
    pub actions: Vec<String>,
}

#[derive(Debug, Default)]
pub struct AccessibilityTree {
    elements: HashMap<ViewId, AccessibilityElement>,
    announcements: Vec<String>,
}

impl AccessibilityTree {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, element: AccessibilityElement) {
        self.elements.insert(element.view, element);
    }

    pub fn element(&self, view: ViewId) -> Option<&AccessibilityElement> {
        self.elements.get(&view)
    }

    pub fn perform_action(&mut self, view: ViewId, action: &str) -> Round3Result<()> {
        let element = self
            .elements
            .get(&view)
            .ok_or(Round3Error::UnknownView(view))?;
        if !element.actions.iter().any(|a| a == action) {
            return Err(Round3Error::InvalidTransition(format!(
                "view {} has no action {action}",
                view.0
            )));
        }
        Ok(())
    }

    pub fn announce(&mut self, text: &str) {
        self.announcements.push(text.to_string());
    }

    pub fn announcements(&self) -> &[String] {
        &self.announcements
    }

    pub fn elements_with_trait(&self, trait_bit: u64) -> Vec<ViewId> {
        self.elements
            .values()
            .filter(|e| e.traits & trait_bit != 0)
            .map(|e| e.view)
            .collect()
    }
}

// ---------- traits round 3 ----------

#[derive(Debug, Default)]
pub struct TraitEnvironment {
    current: UITraitCollection,
    history: Vec<UITraitCollection>,
}

impl TraitEnvironment {
    pub fn new() -> Self {
        Self {
            current: UITraitCollection::default(),
            history: vec![UITraitCollection::default()],
        }
    }

    pub fn current(&self) -> &UITraitCollection {
        &self.current
    }

    pub fn apply(&mut self, next: UITraitCollection) -> Vec<&'static str> {
        let mut changes = vec![];
        if next.horizontal_size_class != self.current.horizontal_size_class {
            changes.push("horizontalSizeClass");
        }
        if next.vertical_size_class != self.current.vertical_size_class {
            changes.push("verticalSizeClass");
        }
        if next.user_interface_style != self.current.user_interface_style {
            changes.push("userInterfaceStyle");
        }
        if next.preferred_content_size_category != self.current.preferred_content_size_category {
            changes.push("preferredContentSizeCategory");
        }
        self.current = next.clone();
        self.history.push(next);
        changes
    }

    pub fn history(&self) -> &[UITraitCollection] {
        &self.history
    }

    pub fn is_compact_width(&self) -> bool {
        self.current.horizontal_size_class == SizeClass::Compact
    }

    pub fn is_dark(&self) -> bool {
        self.current.user_interface_style == UserInterfaceStyle::Dark
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accessibility_traits;

    #[test]
    fn controller_lifecycle_and_presentation() {
        let mut stack = ControllerStack::new();
        let root = stack.create("Root");
        let detail = stack.create("Detail");
        assert_eq!(stack.load_view(root), Ok(()));
        assert!(stack.load_view(root).is_err());
        stack.appear(root).unwrap();
        assert_eq!(stack.visible(), vec![root]);
        stack.add_child(root, detail).unwrap();
        assert_eq!(stack.controller(root).unwrap().children, vec![detail]);
        stack.present(root, detail).unwrap();
        assert!(stack.present(root, detail).is_err());
        assert_eq!(stack.dismiss(root).unwrap(), detail);
        assert!(stack.dismiss(root).is_err());
        stack.disappear(root).unwrap();
        assert!(stack.visible().is_empty());
        assert_eq!(
            stack.controller(root).unwrap().events,
            vec![
                "viewDidLoad",
                "viewWillAppear",
                "viewDidAppear",
                "viewWillDisappear",
                "viewDidDisappear"
            ]
        );
    }

    #[test]
    fn hierarchy_hit_test_and_responder_chain() {
        let mut h = ViewHierarchy::new();
        let root = ViewId(1);
        let child = ViewId(2);
        let grandchild = ViewId(3);
        h.add_view(root, CGRect::new(0.0, 0.0, 390.0, 844.0), None);
        h.add_view(child, CGRect::new(10.0, 10.0, 100.0, 100.0), Some(root));
        h.add_view(grandchild, CGRect::new(20.0, 20.0, 40.0, 40.0), Some(child));
        assert_eq!(
            h.hit_test(root, CGPoint::new(25.0, 25.0)),
            Some(grandchild)
        );
        assert_eq!(h.hit_test(root, CGPoint::new(5.0, 5.0)), Some(root));
        assert_eq!(h.hit_test(root, CGPoint::new(500.0, 500.0)), None);
        assert_eq!(h.ancestors(grandchild), vec![child, root]);
        assert_eq!(
            h.responder_chain(grandchild),
            vec![grandchild, child, root]
        );
        h.set_hidden(child, true).unwrap();
        assert_eq!(h.hit_test(root, CGPoint::new(25.0, 25.0)), Some(root));
        h.make_first_responder(grandchild).unwrap();
        assert_eq!(h.first_responder(), Some(grandchild));
        assert_eq!(h.resign_first_responder(), Some(grandchild));
        assert_eq!(h.first_responder(), None);
    }

    #[test]
    fn control_state_and_firing() {
        let mut reg = ControlRegistry::new();
        let button = ViewId(1);
        reg.register(button);
        reg.add_target(button, 99, "tapped:", 1);
        assert_eq!(reg.fire(button, 1).unwrap(), 1);
        assert_eq!(reg.fired_log().len(), 1);
        assert_eq!(reg.fire(button, 2).unwrap(), 0);
        let disabled = ControlState {
            enabled: false,
            selected: false,
            highlighted: false,
        };
        reg.set_state(button, disabled).unwrap();
        assert_eq!(reg.fire(button, 1).unwrap(), 0);
        assert!(!reg.state(button).unwrap().is_interactive());
        assert_eq!(reg.state(ViewId(9)), Err(Round3Error::UnknownView(ViewId(9))));
    }

    #[test]
    fn gesture_require_to_fail() {
        let mut set = GestureSet::new();
        let single = ViewId(1);
        let double = ViewId(2);
        set.add(single, GestureKind::Tap);
        set.add(double, GestureKind::Tap);
        set.set_taps_required(double, 2).unwrap();
        set.require_failure_of(single, double).unwrap();
        assert!(set.recognize(double, 2, 1).unwrap());
        assert!(!set.recognize(single, 1, 1).unwrap());
        let mut set2 = GestureSet::new();
        let a = ViewId(3);
        let b = ViewId(4);
        set2.add(a, GestureKind::Tap);
        set2.add(b, GestureKind::Tap);
        set2.require_failure_of(a, b).unwrap();
        assert!(set2.recognize(a, 1, 1).unwrap());
        assert!(set2.recognized(a));
        assert!(!set2.recognize(a, 0, 1).unwrap());
    }

    #[test]
    fn keyframe_interpolation_and_spring() {
        let mut anim = KeyframeAnimation::new("opacity", vec![0.0, 0.5, 1.0], 2.0).unwrap();
        assert_eq!(anim.value_at(0.0), 0.0);
        assert_eq!(anim.value_at(0.25), 0.25);
        assert_eq!(anim.value_at(0.5), 0.5);
        assert_eq!(anim.value_at(1.0), 1.0);
        assert_eq!(anim.value_at(2.0), 1.0);
        anim.complete();
        assert_eq!(anim.completions, 1);
        assert!(KeyframeAnimation::new("x", vec![], 1.0).is_err());
        let spring = SpringParams {
            mass: 1.0,
            stiffness: 100.0,
            damping: 10.0,
        };
        assert_eq!(spring.position_at(0.0), 0.0);
        let settled = spring.position_at(10.0);
        assert!((settled - 1.0).abs() < 0.001, "settled {settled}");
    }

    #[test]
    fn layout_constraints_solve() {
        let mut engine = LayoutEngine::new(CGRect::new(0.0, 0.0, 390.0, 844.0));
        let view = ViewId(1);
        engine.set_frame(view, CGRect::new(0.0, 0.0, 0.0, 0.0));
        engine.add_constraint(LayoutConstraint {
            view,
            anchor: Anchor::Width,
            constant: 100.0,
            active: true,
        });
        engine.add_constraint(LayoutConstraint {
            view,
            anchor: Anchor::Height,
            constant: 50.0,
            active: true,
        });
        engine.add_constraint(LayoutConstraint {
            view,
            anchor: Anchor::CenterX,
            constant: 0.0,
            active: true,
        });
        engine.add_constraint(LayoutConstraint {
            view,
            anchor: Anchor::Width,
            constant: 999.0,
            active: false,
        });
        let changed = engine.solve();
        assert_eq!(changed.len(), 3);
        let frame = engine.frame(view).unwrap();
        assert_eq!(frame.size.width, 100.0);
        assert_eq!(frame.size.height, 50.0);
        assert_eq!(frame.origin.x, 145.0);
    }

    #[test]
    fn accessibility_tree_actions_and_announcements() {
        let mut tree = AccessibilityTree::new();
        tree.add(AccessibilityElement {
            view: ViewId(1),
            label: "Buy".to_string(),
            traits: accessibility_traits::BUTTON,
            value: None,
            actions: vec!["activate".to_string()],
        });
        tree.add(AccessibilityElement {
            view: ViewId(2),
            label: "Title".to_string(),
            traits: accessibility_traits::STATIC_TEXT | accessibility_traits::HEADER,
            value: Some("Hello".to_string()),
            actions: vec![],
        });
        assert!(tree.perform_action(ViewId(1), "activate").is_ok());
        assert!(tree.perform_action(ViewId(1), "scroll").is_err());
        assert!(tree.perform_action(ViewId(9), "activate").is_err());
        tree.announce("Purchase complete");
        assert_eq!(tree.announcements(), vec!["Purchase complete"]);
        assert_eq!(
            tree.elements_with_trait(accessibility_traits::BUTTON),
            vec![ViewId(1)]
        );
        assert_eq!(tree.elements_with_trait(accessibility_traits::HEADER).len(), 1);
    }

    #[test]
    fn trait_environment_change_log() {
        let mut env = TraitEnvironment::new();
        assert!(env.is_compact_width());
        assert!(!env.is_dark());
        let mut dark = UITraitCollection::default();
        dark.user_interface_style = UserInterfaceStyle::Dark;
        dark.horizontal_size_class = SizeClass::Regular;
        let changes = env.apply(dark);
        assert_eq!(changes, vec!["horizontalSizeClass", "userInterfaceStyle"]);
        assert!(env.is_dark());
        assert_eq!(env.history().len(), 2);
        let same = env.apply(env.current().clone());
        assert!(same.is_empty());
    }
}
